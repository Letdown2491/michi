//! Downloads: where they go, and news of how they're doing.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, c_char};
use std::path::{Path, PathBuf};
use std::ptr;
use std::rc::Rc;

use glib_sys::{GError, GTRUE, gboolean, gpointer};
use gobject_sys::{GClosure, g_object_ref, g_object_unref};
use wpe_webkit_sys as wk;

use crate::profile::{Profile, connect, path_cstring};

/// News about a download.
#[derive(Clone, Debug, PartialEq)]
pub enum DownloadEvent {
    /// A download began, saving to `path`.
    Started {
        id: u64,
        path: PathBuf,
    },
    /// How far it has got: `fraction` from 0 to 1, and `received` bytes.
    Progress {
        id: u64,
        fraction: f64,
        received: u64,
    },
    Finished {
        id: u64,
    },
    Failed {
        id: u64,
        cancelled: bool,
        message: String,
    },
}

type Listener = Rc<dyn Fn(DownloadEvent)>;
pub(crate) struct Downloads {
    dir: RefCell<PathBuf>,
    listener: RefCell<Option<Listener>>,
    /// Downloads in progress, each holding a reference.
    running: RefCell<HashMap<u64, *mut wk::WebKitDownload>>,
}

/// One download's signal data.
struct Tracked {
    downloads: Rc<Downloads>,
    session: *mut wk::WebKitNetworkSession,
    id: u64,
    failed: Cell<bool>,
    /// The last progress reported, so not every packet makes news.
    reported: Cell<f64>,
}

impl Downloads {
    pub(crate) fn new(session: *mut wk::WebKitNetworkSession, dir: PathBuf) -> Rc<Self> {
        let downloads =
            Rc::new(Self { dir: RefCell::new(dir), listener: RefCell::default(), running: RefCell::default() });
        unsafe {
            connect(
                session.cast(),
                c"download-started",
                download_started as *const (),
                Rc::into_raw(downloads.clone()) as gpointer,
                Some(free_downloads),
            );
        }
        downloads
    }

    pub(crate) fn dir(&self) -> PathBuf {
        self.dir.borrow().clone()
    }

    /// Sends this profile's news where `other`'s goes, and its files too.
    pub(crate) fn follow(&self, other: &Downloads) {
        *self.dir.borrow_mut() = other.dir.borrow().clone();
        *self.listener.borrow_mut() = other.listener.borrow().clone();
    }

    fn tell(&self, event: DownloadEvent) {
        let listener = self.listener.borrow().clone();
        if let Some(listener) = listener {
            listener(event);
        }
    }
}

impl Profile {
    /// Calls `listener` with news of every download in this profile.
    pub fn on_download(&self, listener: impl Fn(DownloadEvent) + 'static) {
        *self.downloads.listener.borrow_mut() = Some(Rc::new(listener));
    }

    /// Where new downloads are saved.
    pub fn set_downloads_dir(&self, dir: PathBuf) {
        if let Err(error) = std::fs::create_dir_all(&dir) {
            log::warn!("couldn't create {}: {error}", dir.display());
        }
        self.each_private(|private| *private.downloads.dir.borrow_mut() = dir.clone());
        *self.downloads.dir.borrow_mut() = dir;
    }

    /// Stops a download. It then fails as cancelled.
    pub fn cancel_download(&self, id: u64) {
        self.each_private(|private| private.cancel_download(id));
        // Not borrowed while cancelling: WebKit may say it finished at once.
        let download = self.downloads.running.borrow().get(&id).copied();
        if let Some(download) = download {
            unsafe { wk::webkit_download_cancel(download) };
        }
        crate::wake();
    }
}

unsafe extern "C" fn free_downloads(data: gpointer, _: *mut GClosure) {
    drop(unsafe { Rc::from_raw(data as *const Downloads) });
}

unsafe extern "C" fn free_tracked(data: gpointer, _: *mut GClosure) {
    drop(unsafe { Rc::from_raw(data as *const Tracked) });
}

unsafe extern "C" fn download_started(
    session: *mut wk::WebKitNetworkSession,
    download: *mut wk::WebKitDownload,
    data: gpointer,
) {
    let downloads = unsafe { &*(data as *const Downloads) };
    // Rebuild the Rc without taking the signal's own reference.
    let downloads = unsafe {
        Rc::increment_strong_count(downloads as *const Downloads);
        Rc::from_raw(downloads as *const Downloads)
    };
    // Numbered across profiles, as private ones share the list.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    unsafe {
        g_object_ref(download.cast());
        // Kept until it's done, so closing a private tab, which lets go of
        // its session, doesn't cut its downloads short.
        g_object_ref(session.cast());
    }
    downloads.running.borrow_mut().insert(id, download);
    let tracked = Rc::new(Tracked { downloads, session, id, failed: Cell::new(false), reported: Cell::new(0.) });
    let signals: [(&CStr, *const ()); 4] = [
        (c"decide-destination", decide_destination as *const ()),
        (c"received-data", received_data as *const ()),
        (c"failed", failed as *const ()),
        (c"finished", finished as *const ()),
    ];
    for (signal, handler) in signals {
        unsafe {
            connect(download.cast(), signal, handler, Rc::into_raw(tracked.clone()) as gpointer, Some(free_tracked));
        }
    }
}

unsafe extern "C" fn decide_destination(
    download: *mut wk::WebKitDownload,
    suggested: *const c_char,
    data: gpointer,
) -> gboolean {
    let tracked = unsafe { &*(data as *const Tracked) };
    let suggested = if suggested.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(suggested) }.to_string_lossy().into_owned()
    };
    // WebKit's PDF viewer saves every file as document.pdf; the address of
    // the PDF shown has its real name.
    let suggested = if suggested == "document.pdf" {
        let view = unsafe { wk::webkit_download_get_web_view(download) };
        let uri = if view.is_null() { ptr::null() } else { unsafe { wk::webkit_web_view_get_uri(view) } };
        let uri =
            if uri.is_null() { String::new() } else { unsafe { CStr::from_ptr(uri) }.to_string_lossy().into_owned() };
        pdf_name(&uri).unwrap_or(suggested)
    } else {
        suggested
    };
    let dir = tracked.downloads.dir.borrow().clone();
    let path = free_destination(&dir, &suggested);
    // Where a download goes says what was downloaded, which the log
    // keeps only when asked for more.
    log::debug!("downloading to {}", path.display());
    if let Ok(c_path) = path_cstring(&path) {
        unsafe {
            // The empty file free_destination made to claim the name.
            wk::webkit_download_set_allow_overwrite(download, GTRUE);
            wk::webkit_download_set_destination(download, c_path.as_ptr());
        }
    }
    tracked.downloads.tell(DownloadEvent::Started { id: tracked.id, path });
    GTRUE
}

unsafe extern "C" fn received_data(download: *mut wk::WebKitDownload, _: u64, data: gpointer) {
    let tracked = unsafe { &*(data as *const Tracked) };
    let fraction = unsafe { wk::webkit_download_get_estimated_progress(download) };
    if fraction - tracked.reported.get() >= 0.01 {
        tracked.reported.set(fraction);
        let received = unsafe { wk::webkit_download_get_received_data_length(download) };
        tracked.downloads.tell(DownloadEvent::Progress { id: tracked.id, fraction, received });
    }
}

unsafe extern "C" fn failed(download: *mut wk::WebKitDownload, error: *mut GError, data: gpointer) {
    let tracked = unsafe { &*(data as *const Tracked) };
    tracked.failed.set(true);
    // Not leaving behind the empty file that claimed the name.
    let destination = unsafe { wk::webkit_download_get_destination(download) };
    if !destination.is_null() {
        let path = PathBuf::from(unsafe { CStr::from_ptr(destination) }.to_string_lossy().into_owned());
        if std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() == 0) {
            let _ = std::fs::remove_file(&path);
        }
    }
    let (cancelled, message) = if error.is_null() {
        (false, "unknown error".to_string())
    } else {
        unsafe {
            (
                (*error).code == wk::WEBKIT_DOWNLOAD_ERROR_CANCELLED_BY_USER,
                CStr::from_ptr((*error).message).to_string_lossy().into_owned(),
            )
        }
    };
    if !cancelled {
        log::warn!("download failed: {message}");
    }
    tracked.downloads.tell(DownloadEvent::Failed { id: tracked.id, cancelled, message });
}

/// WebKit sends this after `failed` too; it's always the last word.
unsafe extern "C" fn finished(download: *mut wk::WebKitDownload, data: gpointer) {
    let tracked = unsafe { &*(data as *const Tracked) };
    if tracked.downloads.running.borrow_mut().remove(&tracked.id).is_some() {
        unsafe {
            g_object_unref(download.cast());
            g_object_unref(tracked.session.cast());
        }
    }
    if !tracked.failed.get() {
        log::info!("download finished");
        tracked.downloads.tell(DownloadEvent::Finished { id: tracked.id });
    }
}

/// The file name at the end of a PDF's address, as `report.pdf`.
fn pdf_name(uri: &str) -> Option<String> {
    crate::url::file_name(uri).filter(|name| name.len() > 4 && name.to_ascii_lowercase().ends_with(".pdf"))
}

/// A path in `dir` for `suggested` that didn't exist: `name.ext`, then
/// `name (1).ext`, `name (2).ext` and so on. An empty file claims it, so two
/// downloads can't pick the same name. The suggested name is reduced to its
/// last component, so a server can't write outside `dir`.
fn free_destination(dir: &Path, suggested: &str) -> PathBuf {
    let name = Path::new(suggested)
        .file_name()
        .map(|n| safe_name(&n.to_string_lossy()))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "download".into());
    let path = Path::new(&name);
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let claim = |path: &Path| {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
            // Can't claim it, as when the folder is missing: WebKit says why.
            Err(_) => !path.exists(),
        }
    };
    std::iter::once(dir.join(&name))
        .chain((1..10_000).map(|n| dir.join(format!("{stem} ({n}){ext}"))))
        .find(|p| claim(p))
        .unwrap_or_else(|| dir.join(format!("{stem} ({}){ext}", std::process::id())))
}

/// A file name that can't hide or mislead: no leading dots, which would
/// hide it, no control or direction characters, which can make
/// `invoice\u{202e}fdp.exe` read as `invoiceexe.pdf`, and short enough for
/// the file system, keeping its extension.
fn safe_name(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect();
    let name = name.trim().trim_start_matches('.').trim().to_string();
    const LIMIT: usize = 200;
    if name.len() <= LIMIT {
        return name;
    }
    let ext = Path::new(&name).extension().map(|e| e.to_string_lossy().into_owned()).filter(|e| e.len() <= 16);
    let keep = LIMIT - ext.as_ref().map_or(0, |e| e.len() + 1);
    let mut cut = keep;
    while !name.is_char_boundary(cut) {
        cut -= 1;
    }
    match ext {
        Some(ext) => format!("{}.{ext}", &name[..cut]),
        None => name[..cut].to_string(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_pdfs_after_their_address() {
        assert_eq!(pdf_name("https://a.example/papers/Annual%20Report.pdf?x=1").as_deref(), Some("Annual Report.pdf"));
        assert_eq!(pdf_name("file:///src/test.PDF").as_deref(), Some("test.PDF"));
        assert_eq!(pdf_name("https://a.example/view?id=3"), None);
        assert_eq!(pdf_name("https://a.example/a%2Fb.pdf"), None);
    }

    use super::{free_destination, pdf_name, safe_name};

    #[test]
    fn makes_names_safe() {
        assert_eq!(safe_name(".bashrc"), "bashrc");
        assert_eq!(safe_name("invoice\u{202e}fdp.exe"), "invoicefdp.exe");
        assert_eq!(safe_name("a\nb.txt"), "ab.txt");
        let long = format!("{}.pdf", "é".repeat(300));
        let safe = safe_name(&long);
        assert!(safe.len() <= 200 && safe.ends_with(".pdf"));
        assert_eq!(safe_name("..."), "");
    }

    #[test]
    fn picks_free_names_and_strips_directories() {
        let dir = std::env::temp_dir().join(format!("michi-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(free_destination(&dir, "report.pdf"), dir.join("report.pdf"));
        assert_eq!(free_destination(&dir, "report.pdf"), dir.join("report (1).pdf"));
        assert_eq!(free_destination(&dir, "report.pdf"), dir.join("report (2).pdf"));
        assert_eq!(free_destination(&dir, "../../etc/passwd"), dir.join("passwd"));
        assert_eq!(free_destination(&dir, ""), dir.join("download"));
        assert_eq!(free_destination(&dir, ".."), dir.join("download (1)"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
