//! Keeps a page that crashes Michi from crashing it at every start.
//!
//! A marker file is written before the first page opens, and goes once Michi
//! has run a while with a page open, or closes as it should. A marker found
//! at the start means Michi crashed soon after opening a page, so last
//! time's tabs come back without opening any.

use std::cell::Cell;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// How long Michi runs with a page open before the start counts as good.
const GOOD_AFTER: Duration = Duration::from_secs(30);

/// The marker, for the signal handler.
static MARKER: OnceLock<CString> = OnceLock::new();

pub struct StartGuard {
    marker: PathBuf,
    crashed: bool,
    /// Whether a page has opened since Michi started.
    opened: Cell<bool>,
}

impl StartGuard {
    pub fn new(profile_dir: &Path) -> Self {
        let marker = profile_dir.join("opening-page");
        let crashed = marker.exists();
        Self { marker, crashed, opened: Cell::new(false) }
    }

    /// Whether Michi crashed soon after it opened its first page last time.
    pub fn crashed(&self) -> bool {
        self.crashed
    }

    /// Being told to stop, as at logout, isn't a crash.
    pub fn watch_signals(&self) {
        let Ok(marker) = CString::new(self.marker.as_os_str().as_bytes()) else { return };
        if MARKER.set(marker).is_err() {
            return;
        }
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            unsafe { libc::signal(signal, stopped as *const () as libc::sighandler_t) };
        }
    }

    /// Called before each page opens. Only the first does anything.
    pub fn page_opens(&self, cx: &gpui::App) {
        if !self.mark() {
            return;
        }
        let marker = self.marker.clone();
        let timer = cx.background_executor().timer(GOOD_AFTER);
        cx.background_executor()
            .spawn(async move {
                timer.await;
                remove(&marker);
            })
            .detach();
    }

    fn mark(&self) -> bool {
        if self.opened.replace(true) {
            return false;
        }
        if let Err(error) = std::fs::write(&self.marker, "") {
            log::warn!("couldn't note that a page is opening: {error}");
        }
        true
    }

    /// Michi is closing as it should. After a crash the marker stays until a
    /// page has opened, as nothing shows yet that one can.
    pub fn closing(&self) {
        if self.opened.get() {
            remove(&self.marker);
        }
    }
}

fn remove(marker: &Path) {
    if let Err(error) = std::fs::remove_file(marker)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("couldn't note that Michi started well: {error}");
    }
}

/// Removes the marker, then stops as the signal asks. Only calls what a
/// signal handler may.
extern "C" fn stopped(signal: libc::c_int) {
    unsafe {
        if let Some(marker) = MARKER.get() {
            libc::unlink(marker.as_ptr());
        }
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("michi-start-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn notices_a_crash_with_a_page_open() {
        let dir = dir("crash");
        let first = StartGuard::new(&dir);
        assert!(!first.crashed());
        assert!(first.mark());
        assert!(!first.mark());
        assert!(StartGuard::new(&dir).crashed());
    }

    #[test]
    fn closing_isnt_a_crash() {
        let dir = dir("close");
        let first = StartGuard::new(&dir);
        first.mark();
        first.closing();
        assert!(!StartGuard::new(&dir).crashed());
    }

    #[test]
    fn stays_careful_until_a_page_opens() {
        let dir = dir("careful");
        StartGuard::new(&dir).mark();
        let held = StartGuard::new(&dir);
        held.closing();
        let still = StartGuard::new(&dir);
        assert!(still.crashed());
        still.mark();
        still.closing();
        assert!(!StartGuard::new(&dir).crashed());
    }
}
