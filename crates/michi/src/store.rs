//! Reading and writing the profile's files.
//!
//! Files are written beside the old one and moved over it, so a crash
//! mid-write can't lose them. A file that can't be read is moved aside
//! before anything can save over it, so what was in it isn't lost.
//! Failed saves are remembered, so the window can say so.

use std::cell::RefCell;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;

thread_local! {
    static PROBLEM: RefCell<Option<String>> = const { RefCell::new(None) };
}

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
fn set_aside(path: &Path) {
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
        PROBLEM.with(|p| *p.borrow_mut() = Some(format!("Michi couldn't save {what}: {error}")));
    }
}

/// The last save that failed, for the window to show.
pub fn problem() -> Option<String> {
    PROBLEM.with(|p| p.borrow().clone())
}

pub fn dismiss_problem() {
    PROBLEM.with(|p| *p.borrow_mut() = None);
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
}
