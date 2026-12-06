//! Reads what pages write to the console, to count what the content
//! blocker stops on each page.
//!
//! WebKit tells the embedder nothing about blocked requests. It only
//! writes a console message for each, and only to standard error, which
//! its web processes share with Michi. So standard error becomes a pipe
//! that a thread reads: it picks out the blocked requests, and passes on
//! the web processes' own warnings. Pages write here too, and can write
//! any line they like, so a blocked request counts only in WebKit's own
//! wording, the count is bounded, and anything else, page console messages
//! included, is passed on only when `MICHI_CONSOLE` asks for it. Michi's
//! own log, and a panic's message, go straight to the real standard error,
//! so they still get out if Michi stops.

use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd};

/// A request the content blocker stopped.
#[derive(Debug, PartialEq)]
pub struct Blocked {
    /// The address of the frame that asked for it.
    pub page: String,
    /// What it asked for.
    pub url: String,
}

pub struct Console {
    pub blocked: async_channel::Receiver<Blocked>,
    /// The real standard error, for Michi's own log.
    pub log: File,
}

/// Starts reading standard error. Call it first thing, before any web
/// process starts, as they take Michi's standard error when they do.
pub fn watch() -> Option<Console> {
    let mut fds = [0; 2];
    // SAFETY: plain calls on file descriptors this function owns.
    let original = unsafe {
        if libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
            return None;
        }
        let original = libc::fcntl(2, libc::F_DUPFD_CLOEXEC, 3);
        if original < 0 || libc::dup2(fds[1], 2) < 0 {
            libc::close(fds[0]);
            libc::close(fds[1]);
            if original >= 0 {
                libc::close(original);
            }
            return None;
        }
        libc::close(fds[1]);
        original
    };
    // SAFETY: both descriptors are open, and each is owned only here.
    let (reader, mut out) = unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(original)) };
    let log = out.try_clone().ok()?;

    // A panic's message goes to the real standard error: the thread
    // passing on the pipe may not get to it before Michi stops.
    let fd = log.try_clone().ok()?;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // SAFETY: `fd` stays open for as long as the hook lives.
        unsafe { libc::dup2(fd.as_raw_fd(), 2) };
        default_hook(info);
    }));

    let show_console = std::env::var_os("MICHI_CONSOLE").is_some();
    // A page writing without end mustn't grow this without end: past the
    // bound, requests go uncounted.
    let (tx, rx) = async_channel::bounded(1024);
    std::thread::Builder::new()
        .name("console".into())
        .spawn(move || {
            for line in BufReader::new(reader).split(b'\n') {
                let Ok(line) = line else { break };
                let text = String::from_utf8_lossy(&line);
                if let Some(blocked) = blocked(&text) {
                    tx.try_send(blocked).ok();
                }
                if show_console || is_process_log(&text) {
                    out.write_all(&line).ok();
                    out.write_all(b"\n").ok();
                }
            }
        })
        .ok()?;
    Some(Console { blocked: rx, log })
}

/// Whether a line is a web process's own warning, as GLib writes them:
/// `(process:1234): Domain-WARNING **: message`.
fn is_process_log(line: &str) -> bool {
    let line = line.strip_prefix("** ").unwrap_or(line);
    line.strip_prefix('(').and_then(|rest| rest.split_once("): ")).is_some_and(|(process, _)| {
        process
            .split_once(':')
            .is_some_and(|(name, pid)| !name.is_empty() && !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// Reads a console line about a request the content blocker stopped. Only
/// WebKit's content blocker writes as `CONSOLE CONTENTBLOCKER`; a page's
/// own messages are `CONSOLE JS`.
fn blocked(line: &str) -> Option<Blocked> {
    const SOURCE: &str = "CONSOLE CONTENTBLOCKER ";
    const PAGE: &str = "Content blocker prevented frame displaying ";
    const URL: &str = " from loading a resource from ";
    let at = if line.starts_with(SOURCE) { 0 } else { line.find(&format!(": {SOURCE}"))? + 2 };
    let (_level, message) = line[at + SOURCE.len()..].split_once(' ')?;
    let (page, url) = message.strip_prefix(PAGE)?.split_once(URL)?;
    Some(Blocked { page: page.trim().to_string(), url: url.trim().to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_blocked_requests() {
        let line = "https://example.org/app.js:1:9603: CONSOLE CONTENTBLOCKER INFO Content blocker prevented frame displaying https://example.org/news from loading a resource from https://www.google-analytics.com/analytics.js";
        assert_eq!(
            blocked(line),
            Some(Blocked {
                page: "https://example.org/news".into(),
                url: "https://www.google-analytics.com/analytics.js".into()
            })
        );
        assert_eq!(blocked("CONSOLE JS ERROR Unhandled Promise Rejection"), None);
        // A page writing the wording itself.
        let page = "https://evil.example/a.js:1:1: CONSOLE JS LOG Content blocker prevented frame displaying https://example.org/news from loading a resource from https://x.example/";
        assert_eq!(blocked(page), None);
        assert_eq!(
            blocked("Content blocker prevented frame displaying https://a/ from loading a resource from https://b/"),
            None
        );
        assert!(is_process_log("(WPEWebProcess:4021): GLib-GObject-WARNING **: 10:01:02.003: invalid cast"));
        assert!(is_process_log("** (WPEWebProcess:4021): CRITICAL **: oops"));
        assert!(!is_process_log("[2026-12-06T06:59:14Z INFO  michi::blocklists] looks like Michi"));
        assert!(!is_process_log("(hello): world"));
    }
}
