//! Reading and writing the profile's files.
//!
//! Files are written beside the old one and moved over it, so a crash
//! mid-write can't lose them. A file that can't be read is moved aside
//! before anything can save over it, so what was in it isn't lost.
//! Failed saves are remembered, so the window can say so.

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, SyncSender, channel, sync_channel};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;

static PROBLEM: Mutex<Option<String>> = Mutex::new(None);

/// Reads a JSON file. A missing file gives the default, and so does one
/// that can't be read, after it's moved aside.
pub fn load<T: DeserializeOwned + Default>(path: &Path) -> T {
    load_with(path, |bytes| serde_json::from_slice(bytes).ok()).unwrap_or_default()
}

/// Reads a file through `parse`. Gives `None` for a missing file, and for
/// one that can't be read or parsed, which is moved aside.
pub fn load_with<T>(path: &Path, parse: impl FnOnce(&[u8]) -> Option<T>) -> Option<T> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return None,
        Err(error) => {
            log::warn!("couldn't read {}: {error}", path.display());
            set_aside(path);
            return None;
        }
    };
    let parsed = parse(&bytes);
    if parsed.is_none() {
        set_aside(path);
    }
    parsed
}

/// Moves an unreadable file out of the way, keeping it for the user.
pub fn set_aside(path: &Path) {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let kept = with_suffix(path, &format!("broken-{seconds}"));
    match std::fs::rename(path, &kept) {
        Ok(()) => log::warn!("couldn't read {}, so it was kept as {}", path.display(), kept.display()),
        Err(error) => log::warn!("couldn't read {} or move it aside: {error}", path.display()),
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(suffix);
    path.with_file_name(name)
}

/// Saves a value as JSON. `what` names it for the user if saving fails.
pub fn save<T: Serialize + ?Sized>(path: &Path, value: &T, what: &str) -> std::io::Result<()> {
    let result = serde_json::to_vec_pretty(value).map_err(std::io::Error::other).and_then(|json| write(path, &json));
    report(what, &result);
    result
}

/// Writes a file in one piece: beside the old one, then moved over it.
pub fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temporary = with_suffix(path, "new");
    let mut file = std::fs::File::create(&temporary)?;
    file.write_all(bytes)?;
    file.sync_data()?;
    drop(file);
    std::fs::rename(&temporary, path)
}

/// Logs a save's result, and remembers a failure for the window.
pub fn report(what: &str, result: &std::io::Result<()>) {
    if let Err(error) = result {
        log::warn!("couldn't save {what}: {error}");
        *PROBLEM.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("Michi couldn't save {what}: {error}"));
    }
}

/// Tells the reader about a problem through the same bar as failed saves.
pub fn tell(message: String) {
    *PROBLEM.lock().unwrap_or_else(|e| e.into_inner()) = Some(message);
}

/// The last save that failed, for the window to show.
pub fn problem() -> Option<String> {
    PROBLEM.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn dismiss_problem() {
    *PROBLEM.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

enum Job {
    Write { path: PathBuf, bytes: Vec<u8>, what: String },
    Done(SyncSender<()>),
}

/// One thread writes in the background, in order, so the window never
/// waits on the disk for large files.
fn writer() -> &'static Mutex<Sender<Job>> {
    static WRITER: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
    WRITER.get_or_init(|| {
        let (sender, jobs) = channel::<Job>();
        std::thread::Builder::new()
            .name("michi-writer".into())
            .spawn(move || {
                for job in jobs {
                    match job {
                        Job::Write { path, bytes, what } => report(&what, &write(&path, &bytes)),
                        Job::Done(done) => {
                            let _ = done.send(());
                        }
                    }
                }
            })
            .expect("couldn't start the writer thread");
        Mutex::new(sender)
    })
}

/// Writes a file in the background, as [`write`] does.
pub fn write_later(path: PathBuf, bytes: Vec<u8>, what: &str) {
    let job = Job::Write { path, bytes, what: what.to_string() };
    let _ = writer().lock().unwrap_or_else(|e| e.into_inner()).send(job);
}

/// Waits for the background writes to finish, as Michi closes.
pub fn finish_writes() {
    let (done, finished) = sync_channel(1);
    if writer().lock().unwrap_or_else(|e| e.into_inner()).send(Job::Done(done)).is_ok() {
        let _ = finished.recv();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("michi-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_files_give_the_default() {
        let dir = dir("missing");
        let value: Vec<u32> = load(&dir.join("none.json"));
        assert!(value.is_empty());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn saves_and_loads() {
        let dir = dir("round");
        let path = dir.join("list.json");
        save(&path, &vec![1, 2, 3], "a list").unwrap();
        assert_eq!(load::<Vec<u32>>(&path), vec![1, 2, 3]);
        assert!(!with_suffix(&path, "new").exists());
    }

    #[test]
    fn keeps_broken_files() {
        let dir = dir("broken");
        let path = dir.join("list.json");
        std::fs::write(&path, "[1, 2").unwrap();
        assert!(load::<Vec<u32>>(&path).is_empty());
        assert!(!path.exists());
        let kept: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(kept.len(), 1);
        assert!(kept[0].to_string_lossy().starts_with("list.json.broken-"));
        save(&path, &vec![4], "a list").unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    }

    #[test]
    fn writes_in_the_background_in_order() {
        let dir = dir("later");
        let path = dir.join("value.json");
        for n in 0..20 {
            write_later(path.clone(), n.to_string().into_bytes(), "a value");
        }
        finish_writes();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "19");
    }
}
