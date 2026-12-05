//! Whether niri floats Michi's window.
//!
//! On niri, the xdg tiled states say nothing about tiling: niri sets them
//! for windows it decorates, or for every window when `prefer-no-csd` is on,
//! floating or not. niri's IPC knows, so Michi follows its event stream.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use serde_json::Value;

/// The niri socket, if this is a niri session.
fn socket_path() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("NIRI_SOCKET")?);
    path.exists().then_some(path)
}

/// Starts following niri's events. The receiver gets whether Michi's
/// windows float, each time that changes. Returns `None` outside niri.
pub fn watch_floating() -> Option<async_channel::Receiver<bool>> {
    let path = socket_path()?;
    let (sender, receiver) = async_channel::unbounded();
    std::thread::Builder::new()
        .name("niri-events".into())
        .spawn(move || {
            if let Err(error) = follow(&path, &sender) {
                log::warn!("stopped following niri's events: {error}");
            }
        })
        .ok()?;
    Some(receiver)
}

fn follow(path: &PathBuf, sender: &async_channel::Sender<bool>) -> anyhow::Result<()> {
    let mut stream = UnixStream::connect(path)?;
    stream.write_all(b"\"EventStream\"\n")?;
    let mut lines = BufReader::new(stream).lines();
    let reply = lines.next().transpose()?.unwrap_or_default();
    anyhow::ensure!(reply.starts_with("{\"Ok\""), "niri refused the event stream: {reply}");

    let mut windows = OwnWindows::default();
    let mut last = None;
    for line in lines {
        let event: Value = serde_json::from_str(&line?)?;
        windows.apply(&event);
        let floating = windows.floating();
        if let Some(now) = floating
            && floating != last
        {
            last = floating;
            if sender.send_blocking(now).is_err() {
                break;
            }
        }
    }
    Ok(())
}

/// Michi's own windows, by niri's id, and whether each floats.
#[derive(Default)]
struct OwnWindows {
    floating: HashMap<u64, bool>,
}

impl OwnWindows {
    fn apply(&mut self, event: &Value) {
        if let Some(windows) = event["WindowsChanged"]["windows"].as_array() {
            self.floating.clear();
            windows.iter().for_each(|window| self.update(window));
        } else if event["WindowOpenedOrChanged"].is_object() {
            self.update(&event["WindowOpenedOrChanged"]["window"]);
        } else if let Some(id) = event["WindowClosed"]["id"].as_u64() {
            self.floating.remove(&id);
        }
    }

    fn update(&mut self, window: &Value) {
        let Some(id) = window["id"].as_u64() else { return };
        if window["pid"].as_u64() == Some(std::process::id() as u64) {
            self.floating.insert(id, window["is_floating"].as_bool().unwrap_or(false));
        }
    }

    /// Whether every window floats, or `None` before niri has listed one.
    /// Michi has one window for now.
    fn floating(&self) -> Option<bool> {
        (!self.floating.is_empty()).then(|| self.floating.values().all(|&f| f))
    }
}

/// Whether this is a niri session, so the controls can start hidden rather
/// than flash before niri's first answer.
pub fn present() -> bool {
    socket_path().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn follows_own_windows() {
        let me = std::process::id();
        let mut windows = OwnWindows::default();
        assert_eq!(windows.floating(), None);
        windows.apply(&json!({"WindowsChanged": {"windows": [
            {"id": 1, "pid": me, "is_floating": false},
            {"id": 2, "pid": 1, "is_floating": true},
        ]}}));
        assert_eq!(windows.floating(), Some(false));
        windows.apply(&json!({"WindowOpenedOrChanged": {"window": {"id": 1, "pid": me, "is_floating": true}}}));
        assert_eq!(windows.floating(), Some(true));
        windows.apply(&json!({"WindowClosed": {"id": 1}}));
        assert_eq!(windows.floating(), None);
    }
}
