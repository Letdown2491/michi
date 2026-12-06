//! Reads what pages write to the console, to count what the content
//! blocker stops on each page.
//!
//! WebKit tells the embedder nothing about blocked requests. It only
//! writes a console message for each, and only to standard error, which
//! its web processes share with Michi. So standard error becomes a pipe
//! that a thread reads: it picks out the blocked requests and passes
//! everything else on, page console messages only when `MICHI_CONSOLE` asks
//! for them. Michi's own log, and a panic's message, go straight to the
//! real standard error, so they still get out if Michi stops.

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
    let (tx, rx) = async_channel::unbounded();
    std::thread::Builder::new()
        .name("console".into())
        .spawn(move || {
            for line in BufReader::new(reader).split(b'\n') {
                let Ok(line) = line else { break };
                let text = String::from_utf8_lossy(&line);
                if let Some(blocked) = blocked(&text) {
                    tx.send_blocking(blocked).ok();
                }
                if show_console || !is_console(&text) {
                    out.write_all(&line).ok();
                    out.write_all(b"\n").ok();
                }
            }
        })
        .ok()?;
    Some(Console { blocked: rx, log })
}

/// Whether a line is a page's console message, as WebKit writes them:
/// `source:line:column: CONSOLE LEVEL message`, or without the source.
fn is_console(line: &str) -> bool {
    line.starts_with("CONSOLE ") || line.contains(": CONSOLE ")
}

/// Reads a console line about a request the content blocker stopped.
fn blocked(line: &str) -> Option<Blocked> {
    const PAGE: &str = "Content blocker prevented frame displaying ";
    const URL: &str = " from loading a resource from ";
    let rest = &line[line.find(PAGE)? + PAGE.len()..];
    let (page, url) = rest.split_once(URL)?;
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
        assert!(is_console(line));
        assert_eq!(blocked("CONSOLE JS ERROR Unhandled Promise Rejection"), None);
        assert!(is_console("CONSOLE NETWORK INFO Successfully preconnected to https://example.org/"));
        assert!(!is_console("[2026-12-06T06:59:14Z INFO  michi::blocklists] compiling"));
    }
}
