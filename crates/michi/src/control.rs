//! For testing only, built with the `control` feature: a Unix socket that
//! answers questions about the page in plain text, so a test can check a
//! page without looking at it. It opens only when `MICHI_CONTROL` names a
//! socket path; release builds and the Flatpak never contain it.
//!
//! Each connection carries one request, a single line, and gets one answer,
//! then closes:
//!
//! - `page`: the current tab's address, title, load state, what the content
//!   blocker stopped, and what went wrong on the page
//! - `tabs`: one line per tab
//! - `go <address>`: loads an address in the current tab
//! - `eval <script>`: runs a script in the page and gives its result, as JSON

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a request waits for Michi, such as for a slow script.
const WAIT: Duration = Duration::from_secs(30);

pub struct Request {
    pub command: String,
    pub argument: String,
    reply: mpsc::Sender<String>,
}

impl Request {
    /// Answers the request. Dropping it unanswered says so.
    pub fn answer(self, text: impl Into<String>) {
        self.reply.send(text.into()).ok();
    }

    /// A way to answer later, such as when a script finishes.
    pub fn answer_later(self) -> mpsc::Sender<String> {
        self.reply
    }
}

#[derive(Clone, Default)]
pub struct Control {
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Control {
    /// Opens the socket `MICHI_CONTROL` names, if it names one.
    pub fn open() -> Option<Self> {
        let path = std::env::var_os("MICHI_CONTROL")?;
        std::fs::remove_file(&path).ok();
        let listener = match UnixListener::bind(&path) {
            Ok(listener) => listener,
            Err(error) => {
                log::warn!("couldn't open the control socket: {error}");
                return None;
            }
        };
        log::info!("control socket at {}", std::path::Path::new(&path).display());
        let control = Self::default();
        let requests = control.requests.clone();
        std::thread::Builder::new()
            .name("control".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let requests = requests.clone();
                    std::thread::spawn(move || serve(stream, &requests));
                }
            })
            .ok()?;
        Some(control)
    }

    /// The requests waiting for an answer.
    pub fn take(&self) -> Vec<Request> {
        std::mem::take(&mut *self.requests.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

fn serve(stream: std::os::unix::net::UnixStream, requests: &Mutex<Vec<Request>>) {
    let mut line = String::new();
    if BufReader::new(&stream).read_line(&mut line).is_err() {
        return;
    }
    let line = line.trim_end();
    let (command, argument) = line.split_once(' ').unwrap_or((line, ""));
    let (reply, answer) = mpsc::channel();
    requests.lock().unwrap_or_else(|e| e.into_inner()).push(Request {
        command: command.to_string(),
        argument: argument.to_string(),
        reply,
    });
    michi_engine::wake();
    let text = match answer.recv_timeout(WAIT) {
        Ok(text) => text,
        Err(mpsc::RecvTimeoutError::Timeout) => "error: no answer in time".to_string(),
        Err(mpsc::RecvTimeoutError::Disconnected) => "error: no answer".to_string(),
    };
    let mut stream = stream;
    stream.write_all(text.as_bytes()).ok();
    if !text.ends_with('\n') {
        stream.write_all(b"\n").ok();
    }
}
