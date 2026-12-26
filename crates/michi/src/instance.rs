//! One Michi at a time.
//!
//! The first Michi owns its app ID on the session bus and answers the
//! desktop's `org.freedesktop.Application` calls. A later one hands it the
//! addresses it was started with and exits. A lock on the profile backs this
//! up, so two copies never write the same files, with or without a bus.

use std::collections::HashMap;
use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use zbus::fdo::RequestNameFlags;
use zbus::{OwnedVariant, Variant};

const PATH: &str = "/io/github/Letdown2491/michi";
const INTERFACE: &str = "org.freedesktop.Application";
/// Where the desktop's activation token travels, for raising the window.
const TOKEN_KEY: &str = "activation-token";
/// How long a Michi that is closing gets to let go of the profile.
const CLOSING: Duration = Duration::from_secs(5);

/// Something another Michi, or the desktop, asked this one to open.
pub struct Open {
    /// The addresses, in order. None only brings the window forward.
    pub uris: Vec<String>,
    pub token: Option<String>,
}

/// What this process holds as the one Michi. Keep it until Michi quits.
pub struct Instance {
    pub requests: async_channel::Receiver<Open>,
    bus: Option<zbus::Connection>,
    _lock: File,
}

impl Instance {
    /// Lets go of the name, so a Michi started while this one closes waits
    /// for the profile rather than handing its addresses to it.
    pub fn release_name(&self) {
        if let Some(bus) = &self.bus {
            futures::executor::block_on(bus.release_name(crate::APP_ID)).ok();
        }
    }
}

struct Application {
    requests: async_channel::Sender<Open>,
}

#[zbus::interface(name = "org.freedesktop.Application")]
impl Application {
    fn activate(&self, platform_data: HashMap<String, OwnedVariant>) {
        self.send(Vec::new(), platform_data);
    }

    fn open(&self, uris: Vec<String>, platform_data: HashMap<String, OwnedVariant>) {
        self.send(uris.iter().filter_map(|uri| address(uri)).collect(), platform_data);
    }

    fn activate_action(
        &self,
        _name: String,
        _parameters: Vec<OwnedVariant>,
        platform_data: HashMap<String, OwnedVariant>,
    ) {
        self.send(Vec::new(), platform_data);
    }
}

impl Application {
    fn send(&self, uris: Vec<String>, mut platform_data: HashMap<String, OwnedVariant>) {
        let token = platform_data.remove(TOKEN_KEY).and_then(|value| String::try_from(value).ok());
        self.requests.try_send(Open { uris, token }).ok();
    }
}

/// Becomes the one Michi, or hands `uris` to the one already running and
/// gives `None`.
pub fn claim(uris: &[String], token: Option<String>, data_dir: &Path) -> Result<Option<Instance>> {
    let (tx, requests) = async_channel::unbounded();
    let bus = match futures::executor::block_on(own_name(tx)) {
        Ok(Some(bus)) => Some(bus),
        Ok(None) => {
            futures::executor::block_on(hand_over(uris, token))
                .context("Michi is already running, but didn't answer")?;
            return Ok(None);
        }
        Err(error) => {
            log::warn!("no session bus, so links can't reach a running Michi: {error}");
            None
        }
    };
    let lock = lock(data_dir)?;
    Ok(Some(Instance { requests, bus, _lock: lock }))
}

/// The connection that owns Michi's name, or `None` when another has it.
async fn own_name(requests: async_channel::Sender<Open>) -> zbus::Result<Option<zbus::Connection>> {
    // Served before the name is asked for, so no call can arrive too early.
    let bus = zbus::connection::Builder::session().serve_at(PATH, Application { requests }).build().await?;
    match bus.request_name_with_flags(crate::APP_ID, RequestNameFlags::DO_NOT_QUEUE).await {
        Ok(_) => Ok(Some(bus)),
        Err(zbus::Error::NameTaken) => Ok(None),
        Err(error) => Err(error),
    }
}

async fn hand_over(uris: &[String], token: Option<String>) -> zbus::Result<()> {
    let bus = zbus::connection::Builder::session().method_timeout(Duration::from_secs(10)).build().await?;
    let mut data: HashMap<&str, Variant> = HashMap::new();
    if let Some(token) = token {
        data.insert(TOKEN_KEY, token.into());
    }
    let to = Some(crate::APP_ID);
    if uris.is_empty() {
        bus.call_method(to, PATH, Some(INTERFACE), "Activate", &(data,)).await?;
    } else {
        bus.call_method(to, PATH, Some(INTERFACE), "Open", &(uris, data)).await?;
    }
    Ok(())
}

/// Holds the profile for this process: the lock goes when it ends, however
/// it ends.
fn lock(data_dir: &Path) -> Result<File> {
    std::fs::create_dir_all(data_dir).with_context(|| format!("couldn't create {}", data_dir.display()))?;
    let path = data_dir.join("lock");
    let file = File::options()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("couldn't open {}", path.display()))?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < CLOSING => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(std::fs::TryLockError::WouldBlock) => bail!("another Michi is using {}", data_dir.display()),
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(error).with_context(|| format!("couldn't lock {}", path.display()));
            }
        }
    }
}

/// What to load for an address or file given from outside: on the command
/// line, or by another app. `None` for what Michi can't open. A relative
/// path means this process's folder, so this runs before handing over.
pub fn address(given: &str) -> Option<String> {
    let given = given.trim();
    let scheme = given.split_once(':').map(|(scheme, _)| scheme.to_ascii_lowercase());
    if matches!(scheme.as_deref(), Some("http" | "https" | "file" | "michi")) {
        return Some(given.to_string());
    }
    if Path::new(given).exists() {
        let path = std::path::absolute(given).ok()?;
        return glib::filename_to_uri(path, None).ok().map(Into::into);
    }
    // A bare host, with or without a port. Anything else with a colon is a
    // scheme Michi doesn't open, such as mailto:.
    let port_or_host = given.split_once(':').is_none_or(|(before, after)| {
        before.contains('.') && after.starts_with(|c: char| c.is_ascii_digit())
            || before == "localhost"
            || before.starts_with('[')
    });
    let found = crate::tabs::typed_address(given).filter(|_| port_or_host);
    if found.is_none() {
        log::warn!("Michi can't open an address it was given");
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_what_it_can_from_outside() {
        assert_eq!(address("https://example.org/a").as_deref(), Some("https://example.org/a"));
        assert_eq!(address("file:///tmp/a.html").as_deref(), Some("file:///tmp/a.html"));
        assert_eq!(address("example.org").as_deref(), Some("https://example.org"));
        assert_eq!(address("example.org:8080/x").as_deref(), Some("https://example.org:8080/x"));
        assert_eq!(address("localhost:5173").as_deref(), Some("http://localhost:5173"));
        assert!(address("Cargo.toml").is_some_and(|uri| uri.starts_with("file:///") && uri.ends_with("/Cargo.toml")));
        for refused in ["mailto:someone@example.org", "javascript:alert(1)", "magnet:?xt=urn:btih:1", "two words", ""] {
            assert_eq!(address(refused), None, "{refused}");
        }
    }

    #[test]
    fn locks_the_profile_once() {
        let dir = std::env::temp_dir().join(format!("michi-lock-{}", std::process::id()));
        let first = lock(&dir).unwrap();
        let other = File::open(dir.join("lock")).unwrap();
        assert!(other.try_lock().is_err());
        drop(first);
        assert!(other.try_lock().is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
