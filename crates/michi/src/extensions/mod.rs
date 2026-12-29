//! Browser extensions: installing them from Firefox Add-ons, keeping the
//! list in the profile, and serving their files.
//!
//! Each extension lives in `extensions/<host>/` in the profile, where
//! `<host>` is a random name made at install. Its pages load from
//! `michi-extension://<host>/`, so a site can't guess the address to probe
//! for it. What the extension stores goes in `extension-data/<host>/`, kept
//! when the extension updates.

pub mod host;
mod install;
mod scripts;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{App, BorrowAppContext, Global, RenderImage};
use michi_engine::Served;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use install::{Downloaded, download};
pub use scripts::{MAIN_WORLD_SUPPORT, page_scripts, world as host_world};

pub const SCHEME: &str = "michi-extension";
/// The message channel extensions' own pages post to; content scripts each
/// get one of their own.
pub const PAGE_CHANNEL: &str = "michi";

/// An installed extension, as the profile lists it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Installed {
    /// The name its pages load under: `michi-extension://<host>/`.
    pub host: String,
    /// The extension's own ID, from its manifest.
    pub id: String,
    pub name: String,
    pub version: String,
    /// The Firefox Add-ons page it came from.
    #[serde(default)]
    pub source: String,
    /// Whether it can read and change every site.
    #[serde(default)]
    pub all_sites: bool,
    /// The sites it can read and change, when not all of them.
    #[serde(default)]
    pub sites: Vec<String>,
    /// Whether it has been told it was installed.
    #[serde(default)]
    pub welcomed: bool,
    /// Optional permissions it asked for and got, such as `tabs`.
    #[serde(default)]
    pub granted: Vec<String>,
    /// Whether private tabs exist for it.
    #[serde(default)]
    pub private_tabs: bool,
}

impl Installed {
    pub fn allowed_on(&self, host: &str) -> bool {
        self.all_sites || self.sites.iter().any(|site| michi_engine::url::within(host, site))
    }
}

/// The installed extensions, saved as `extensions.json`.
pub struct ExtensionStore {
    dir: PathBuf,
    pub list: Vec<Installed>,
}

impl Global for ExtensionStore {}

impl ExtensionStore {
    pub fn load(profile_dir: &Path) -> Self {
        let mut list: Vec<Installed> = crate::store::load(&profile_dir.join("extensions.json"));
        list.retain(|e| {
            let fine = valid_host(&e.host);
            if !fine {
                log::warn!("skipping extension {} with a malformed address", e.name);
            }
            fine
        });
        let store = Self { dir: profile_dir.to_path_buf(), list };
        store.tidy();
        store
    }

    fn save(&self) -> std::io::Result<()> {
        crate::store::save(&self.dir.join("extensions.json"), &self.list, "the extension list")
    }

    pub fn files_dir(&self) -> PathBuf {
        self.dir.join("extensions")
    }

    pub fn data_dir(&self, host: &str) -> PathBuf {
        self.dir.join("extension-data").join(host)
    }

    /// Adds a downloaded extension, or updates the one with its ID. If any
    /// step fails, what was installed before stays as it was.
    pub fn add(&mut self, downloaded: Downloaded) -> anyhow::Result<()> {
        let staged = downloaded.dir.clone();
        let result = self.place(downloaded);
        if staged.exists() {
            let _ = std::fs::remove_dir_all(&staged);
        }
        result
    }

    fn place(&mut self, downloaded: Downloaded) -> anyhow::Result<()> {
        let existing = self.list.iter().position(|e| e.id == downloaded.id);
        let host = existing.map(|i| self.list[i].host.clone()).unwrap_or_else(random_hex);
        let files = self.files_dir();
        let dir = files.join(&host);
        let old = files.join(format!("{host}.old"));
        std::fs::create_dir_all(&files)?;
        remove_if_there(&old)?;
        let had = dir.exists();
        if had {
            std::fs::rename(&dir, &old)?;
        }
        let put_back = |dir: &Path| {
            let _ = std::fs::remove_dir_all(dir);
            if had {
                let _ = std::fs::rename(&old, dir);
            }
        };
        if let Err(error) = std::fs::rename(&downloaded.dir, &dir) {
            put_back(&dir);
            return Err(error.into());
        }
        let before = self.list.clone();
        match existing {
            Some(i) => {
                let entry = &mut self.list[i];
                entry.name = downloaded.name;
                entry.version = downloaded.version;
                entry.source = downloaded.source;
            }
            None => self.list.push(Installed {
                host,
                id: downloaded.id,
                name: downloaded.name,
                version: downloaded.version,
                source: downloaded.source,
                all_sites: false,
                sites: Vec::new(),
                welcomed: false,
                granted: Vec::new(),
                private_tabs: false,
            }),
        }
        if let Err(error) = self.save() {
            self.list = before;
            put_back(&dir);
            return Err(anyhow::Error::new(error).context("couldn't save the extension list"));
        }
        let _ = std::fs::remove_dir_all(&old);
        Ok(())
    }

    /// Finishes or undoes what a crash interrupted: an update caught
    /// between moving the old copy aside and the new one in, and downloads
    /// never installed.
    fn tidy(&self) {
        let Ok(entries) = std::fs::read_dir(self.files_dir()) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(install::STAGING_PREFIX) {
                let _ = std::fs::remove_dir_all(entry.path());
            } else if let Some(host) = name.strip_suffix(".old")
                && valid_host(host)
            {
                let current = self.files_dir().join(host);
                if current.exists() {
                    let _ = std::fs::remove_dir_all(entry.path());
                } else if std::fs::rename(entry.path(), &current).is_ok() {
                    log::info!("restored an extension whose update was cut short");
                }
            }
        }
    }

    pub fn remove(&mut self, host: &str) {
        if !valid_host(host) {
            return;
        }
        self.list.retain(|e| e.host != host);
        if self.save().is_err() {
            return;
        }
        for dir in [self.files_dir().join(host), self.data_dir(host)] {
            if let Err(error) = std::fs::remove_dir_all(&dir)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                log::warn!("couldn't delete {}: {error}", dir.display());
            }
        }
    }

    pub fn change(&mut self, host: &str, f: impl FnOnce(&mut Installed)) {
        if let Some(entry) = self.list.iter_mut().find(|e| e.host == host) {
            f(entry);
            let _ = self.save();
        }
    }
}

pub fn get(cx: &App) -> &ExtensionStore {
    cx.global::<ExtensionStore>()
}

pub fn update(cx: &mut App, f: impl FnOnce(&mut ExtensionStore)) {
    cx.update_global::<ExtensionStore, _>(|store, _| f(store));
}

/// 128 random bits in hex: extension addresses, tokens and context IDs.
/// Without a random source Michi can't keep sites away from extensions, so
/// it stops rather than carry on with guessable values.
pub fn random_hex() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the system has no random source");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn remove_if_there(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Whether `host` has the shape of an extension address, so it's safe to
/// use in a path.
pub fn valid_host(host: &str) -> bool {
    host.len() == 32 && host.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// What an installed extension can do, in plain words, for the settings.
pub fn abilities(store: &ExtensionStore, installed: &Installed) -> Vec<String> {
    let path = store.files_dir().join(&installed.host).join("manifest.json");
    let Some(manifest) = std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else {
        return vec!["Michi couldn't read what it can do.".into()];
    };
    let has = |p: &str| {
        manifest["permissions"].as_array().into_iter().flatten().any(|v| v.as_str() == Some(p))
            || installed.granted.iter().any(|g| g == p)
    };
    let mut named: Vec<String> = manifest["content_scripts"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|entry| entry["matches"].as_array().into_iter().flatten().filter_map(Value::as_str))
        .filter_map(|p| p.split("://").nth(1)?.split('/').next().filter(|h| !h.contains('*')).map(str::to_string))
        .collect();
    named.sort();
    named.dedup();
    let mut said = Vec::new();
    if !named.is_empty() {
        said.push(format!("Works on {} without asking, as part of how it works.", named.join(", ")));
    }
    if has("scripting") {
        said.push("Can read and change pages on the sites you allow.".into());
    }
    if has("tabs") {
        said.push("Sees the address and title of every tab.".into());
    } else if has("activeTab") {
        said.push("Sees the address of the tab you're on when you use its button.".into());
    }
    if has("webNavigation") {
        said.push("Sees which pages you visit on the sites you allow.".into());
    }
    if said.is_empty() {
        said.push("Uses no special permissions.".into());
    }
    said
}

/// An extension read from disk, ready to run.
pub struct Extension {
    pub installed: Installed,
    pub dir: PathBuf,
    pub manifest: Value,
    /// Its messages in the interface language, keyed in lower case.
    pub messages: Map<String, Value>,
    pub name: String,
    pub icon: Option<Arc<RenderImage>>,
}

impl Extension {
    pub fn load(store: &ExtensionStore, installed: &Installed) -> anyhow::Result<Self> {
        let dir = store.files_dir().join(&installed.host);
        let manifest: Value = serde_json::from_slice(&std::fs::read(dir.join("manifest.json"))?)?;
        let messages = load_messages(&dir, &manifest);
        let mut manifest = manifest;
        localize(&mut manifest, &messages);
        let name = manifest["name"].as_str().unwrap_or(&installed.name).to_string();
        let mut extension = Self { installed: installed.clone(), dir, manifest, messages, name, icon: None };
        extension.icon = extension.icon_path(32).and_then(|path| extension.image(&path));
        Ok(extension)
    }

    pub fn host(&self) -> &str {
        &self.installed.host
    }

    pub fn url(&self, path: &str) -> String {
        format!("{SCHEME}://{}/{}", self.installed.host, path.trim_start_matches('/'))
    }

    /// The toolbar button's settings: `action` in Manifest V3, `browser_action` before.
    pub fn action(&self) -> Option<&Value> {
        self.manifest.get("action").or_else(|| self.manifest.get("browser_action"))
    }

    pub fn popup(&self) -> Option<String> {
        self.action()?.get("default_popup")?.as_str().filter(|p| !p.is_empty()).map(str::to_string)
    }

    /// The best icon for `size` pixels: from the button's icons, then the extension's.
    pub fn icon_path(&self, size: u32) -> Option<String> {
        let pick = |icons: &Value| -> Option<String> {
            if let Some(path) = icons.as_str() {
                return Some(path.to_string());
            }
            let icons = icons.as_object()?;
            let mut sizes: Vec<(u32, &str)> =
                icons.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str()?))).collect();
            sizes.sort();
            sizes.iter().find(|(s, _)| *s >= size).or(sizes.last()).map(|(_, p)| p.to_string())
        };
        self.action()
            .and_then(|a| a.get("default_icon"))
            .and_then(pick)
            .or_else(|| self.manifest.get("icons").and_then(pick))
    }

    /// Reads one of the extension's images.
    pub fn image(&self, path: &str) -> Option<Arc<RenderImage>> {
        let file = self.file(path)?;
        let bytes = std::fs::read(file).ok()?;
        decode_image(&bytes)
    }

    /// The file an address path points to, if it's inside the extension.
    /// A script of the extension's, for `executeScript`. Scripts are kept
    /// once read, as extensions run the same ones on every page.
    pub fn script(&self, path: &str) -> Option<Rc<str>> {
        thread_local! {
            static SCRIPTS: RefCell<HashMap<(PathBuf, String), Rc<str>>> = RefCell::default();
        }
        let file = self.file(path)?;
        let key = (file, self.installed.version.clone());
        if let Some(script) = SCRIPTS.with(|scripts| scripts.borrow().get(&key).cloned()) {
            return Some(script);
        }
        let script: Rc<str> = std::fs::read_to_string(&key.0).ok()?.into();
        SCRIPTS.with(|scripts| {
            let mut scripts = scripts.borrow_mut();
            // Kept small: old versions' scripts go once there are many.
            if scripts.len() >= 64 {
                scripts.clear();
            }
            scripts.insert(key, script.clone());
        });
        Some(script)
    }

    pub fn file(&self, path: &str) -> Option<PathBuf> {
        let path = path.split(['?', '#']).next().unwrap_or("");
        self.file_decoded(&percent_decode(path.trim_start_matches('/')))
    }

    fn file_decoded(&self, path: &str) -> Option<PathBuf> {
        let mut file = self.dir.clone();
        for part in path.split('/') {
            match part {
                "" | "." => {}
                ".." => return None,
                part => file.push(part),
            }
        }
        Some(file)
    }

    /// The pattern each content script and the background may read sites by.
    pub fn host_permissions(&self) -> Vec<String> {
        let mut patterns: Vec<String> = Vec::new();
        let mut add = |value: &Value| {
            for p in value.as_array().into_iter().flatten().filter_map(Value::as_str) {
                if p == "<all_urls>" {
                    patterns.push("*://*/*".into());
                } else if p.contains("://") {
                    patterns.push(p.to_string());
                }
            }
        };
        add(&self.manifest["host_permissions"]);
        add(&self.manifest["permissions"]);
        patterns.sort();
        patterns.dedup();
        patterns
    }

    /// Its API permissions, such as `tabs`: the manifest's, and the
    /// optional ones it was given.
    pub fn permissions(&self) -> Vec<String> {
        let mut permissions: Vec<String> = self.manifest["permissions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|p| !p.contains("://") && *p != "<all_urls>")
            .map(str::to_string)
            .chain(self.installed.granted.iter().cloned())
            .collect();
        permissions.sort();
        permissions.dedup();
        permissions
    }

    pub fn has_permission(&self, permission: &str) -> bool {
        self.permissions().iter().any(|p| p == permission)
    }

    /// The optional permissions it may ask for.
    pub fn optional_permissions(&self) -> Vec<String> {
        self.manifest["optional_permissions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|p| !p.contains("://") && *p != "<all_urls>")
            .map(str::to_string)
            .collect()
    }

    /// What its pages may read without the sites' consent: its host
    /// permissions, cut down to the sites it may use.
    pub fn cors_patterns(&self) -> Vec<String> {
        // The named sites its content scripts run on are part of how it
        // works, such as its maker's sign-in page, so it may read them too.
        let named = self.manifest["content_scripts"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|entry| entry["matches"].as_array().into_iter().flatten().filter_map(Value::as_str))
            .filter(|p| p.split("://").nth(1).is_some_and(|rest| !rest.split('/').next().unwrap_or("*").contains('*')))
            .filter(|p| self.host_permissions().iter().any(|h| url_matches(h, &p.replace('*', ""))))
            .map(str::to_string);
        let wanted: Vec<String> = self.host_permissions().into_iter().chain(named).collect();
        scripts::allowed_patterns(&wanted, &self.installed)
    }

    /// Whether it may read and change the page at `url`: one of its own,
    /// or a web page on a site it may use that its host permissions cover.
    pub fn may_access(&self, url: &str) -> bool {
        if url.starts_with(&format!("{}/", self.origin())) {
            return true;
        }
        if !michi_engine::url::is_web(url) {
            return false;
        }
        self.cors_patterns().iter().any(|p| url_matches(p, url))
    }

    /// The extension's origin: `michi-extension://<host>`.
    pub fn origin(&self) -> String {
        format!("{SCHEME}://{}", self.installed.host)
    }

    /// Serves one of the extension's files. Its own pages, which the page
    /// asking is trusted as, get any file; other pages, at `from`, only
    /// those the extension offers them.
    pub fn serve(&self, path: &str, trusted: Option<&str>, from: &str) -> Option<Served> {
        let raw = path.split(['?', '#']).next().unwrap_or("");
        let path = percent_decode(raw.trim_start_matches('/'));
        let own = trusted == Some(self.origin().as_str());
        let shared = !own && self.web_accessible(&path, Some(from));
        if !own && !shared {
            log::info!("blocked a page from loading {path} of {}", self.name);
            log::debug!("the page was {from}");
            return None;
        }
        if path == scripts::BACKGROUND_PAGE {
            let body = own.then(|| self.background_page().into_bytes())?;
            return Some(Served { body, mime: "text/html".into(), shared: false });
        }
        let file = self.file_decoded(&path)?;
        let body = std::fs::read(&file).ok()?;
        Some(Served { body, mime: mime_type(&path).into(), shared })
    }

    /// Whether the extension offers `path` to sites, or to the site at
    /// `from` when given: `web_accessible_resources`, whose Manifest V3
    /// entries can name the sites.
    pub fn web_accessible(&self, path: &str, from: Option<&str>) -> bool {
        let entries = self.manifest["web_accessible_resources"].as_array().cloned().unwrap_or_default();
        entries.iter().any(|entry| {
            let (resources, matches) = match entry {
                Value::String(_) => (vec![entry.clone()], None),
                _ => (
                    entry["resources"].as_array().cloned().unwrap_or_default(),
                    entry["matches"].as_array().map(|m| m.iter().filter_map(Value::as_str).collect::<Vec<_>>()),
                ),
            };
            let site_ok = match (from, matches) {
                (Some(from), Some(matches)) => matches.iter().any(|p| url_matches(p, from)),
                // Entries for other extensions only, by ID.
                (_, None) if entry.is_object() => false,
                _ => true,
            };
            site_ok
                && resources.iter().filter_map(Value::as_str).any(|pattern| glob(pattern.trim_start_matches('/'), path))
        })
    }

    /// The page the background scripts run in, when the manifest gives scripts.
    fn background_page(&self) -> String {
        let background = &self.manifest["background"];
        let module = background["type"].as_str() == Some("module");
        let mut scripts: Vec<String> = background["scripts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        if let Some(worker) = background["service_worker"].as_str() {
            scripts.push(worker.to_string());
        }
        let tags: String = scripts
            .iter()
            .map(|s| {
                format!(
                    "<script src=\"/{}\"{}></script>\n",
                    michi_engine::escape_html(s.trim_start_matches('/')),
                    if module { " type=\"module\"" } else { "" }
                )
            })
            .collect();
        format!("<!doctype html>\n<html><head><meta charset=\"utf-8\"></head><body>\n{tags}</body></html>\n")
    }

    /// Whether its background may sleep while idle: Manifest V3 backgrounds
    /// are event pages, as are V2 ones that say `"persistent": false`.
    pub fn background_may_sleep(&self) -> bool {
        self.manifest["manifest_version"].as_u64() == Some(3)
            || self.manifest["background"]["persistent"].as_bool() == Some(false)
    }

    /// The page the background runs in.
    pub fn background_url(&self) -> Option<String> {
        let background = self.manifest.get("background")?;
        if let Some(page) = background["page"].as_str() {
            return Some(self.url(page));
        }
        if background["scripts"].is_array() || background["service_worker"].is_string() {
            return Some(self.url(scripts::BACKGROUND_PAGE));
        }
        None
    }

    pub fn options_page(&self) -> Option<String> {
        let page = self.manifest["options_ui"]["page"].as_str().or(self.manifest["options_page"].as_str())?;
        Some(self.url(page))
    }

    /// Its keyboard shortcuts: the command name and the keys, such as `Ctrl+Shift+Y`.
    pub fn shortcuts(&self) -> Vec<(String, String)> {
        let Some(commands) = self.manifest["commands"].as_object() else { return Vec::new() };
        commands
            .iter()
            .filter_map(|(name, command)| {
                let keys = &command["suggested_key"];
                let key = keys["linux"].as_str().or(keys["default"].as_str())?;
                Some((name.clone(), key.to_string()))
            })
            .collect()
    }
}

pub fn decode_image(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let image = image::load_from_memory(bytes).ok()?.into_rgba8();
    Some(bgra_image(image))
}

/// GPUI draws images from BGRA pixels.
pub fn bgra_image(mut image: image::RgbaImage) -> Arc<RenderImage> {
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(image)]))
}

/// Whether `url` matches an extension match pattern, such as
/// `https://*.example.com/*` or `<all_urls>`.
pub fn url_matches(pattern: &str, url: &str) -> bool {
    let Some(parts) = michi_engine::url::parts(url) else { return false };
    let web = parts.scheme == "http" || parts.scheme == "https";
    if pattern == "<all_urls>" {
        return web;
    }
    let Some((p_scheme, p_rest)) = pattern.split_once("://") else { return false };
    let scheme_ok = if p_scheme == "*" { web } else { p_scheme.eq_ignore_ascii_case(&parts.scheme) };
    let (p_host, p_path) = p_rest.split_once('/').map_or((p_rest, "/"), |(h, _)| (h, &p_rest[h.len()..]));
    let p_host = p_host.split(':').next().unwrap_or(p_host).to_ascii_lowercase();
    let host_ok = match p_host.strip_prefix("*.") {
        _ if p_host == "*" => true,
        Some(domain) => michi_engine::url::within(&parts.host, domain),
        None => p_host == parts.host,
    };
    scheme_ok && host_ok && glob(p_path, parts.path())
}

/// Matches `*` wildcards, as tab title queries use them.
pub fn glob_matches(pattern: &str, text: &str) -> bool {
    glob(pattern, text)
}

/// Matches `*` wildcards, as `web_accessible_resources` uses them.
///
/// Each star takes the shortest run that lets the rest match, so this stays
/// linear in practice however many stars a pattern has.
fn glob(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = text.strip_prefix(first) else { return false };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else { return rest.is_empty() };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(&[high, low]) = bytes.get(i + 1..i + 3)
            && let (Some(high), Some(low)) = ((high as char).to_digit(16), (low as char).to_digit(16))
        {
            out.push((high * 16 + low) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn mime_type(path: &str) -> &'static str {
    let extension = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match extension.as_str() {
        "html" | "htm" => "text/html",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "wasm" => "application/wasm",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "csv" => "text/csv",
        "txt" => "text/plain",
        "xml" => "application/xml",
        _ => "application/octet-stream",
    }
}

/// The interface language, as `en-US`.
pub fn ui_language() -> String {
    let lang = std::env::var("LC_ALL")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var("LC_MESSAGES").ok().filter(|v| !v.is_empty()))
        .or_else(|| std::env::var("LANG").ok())
        .unwrap_or_default();
    let lang = lang.split(['.', '@']).next().unwrap_or("");
    if lang.is_empty() || lang == "C" || lang == "POSIX" { "en-US".into() } else { lang.replace('_', "-") }
}

/// Reads `_locales`: the interface language over the extension's default.
fn load_messages(dir: &Path, manifest: &Value) -> Map<String, Value> {
    let mut messages = Map::new();
    let read = |locale: &str| -> Option<Map<String, Value>> {
        let bytes = std::fs::read(dir.join("_locales").join(locale).join("messages.json")).ok()?;
        serde_json::from_slice::<Value>(&bytes).ok()?.as_object().cloned()
    };
    let lang = ui_language().replace('-', "_");
    let short = lang.split('_').next().unwrap_or("").to_string();
    let mut locales: Vec<String> = Vec::new();
    if let Some(default) = manifest["default_locale"].as_str() {
        locales.push(default.to_string());
    }
    locales.push(short);
    locales.push(lang);
    // Locale names become folder names.
    locales.retain(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
    for locale in locales {
        for (key, mut value) in read(&locale).unwrap_or_default() {
            if let Some(placeholders) = value.get_mut("placeholders").and_then(Value::as_object_mut) {
                let lowered: Map<String, Value> =
                    std::mem::take(placeholders).into_iter().map(|(k, v)| (k.to_lowercase(), v)).collect();
                *placeholders = lowered;
            }
            messages.insert(key.to_lowercase(), value);
        }
    }
    messages
}

/// Fills `__MSG_name__` in the manifest's strings.
fn localize(value: &mut Value, messages: &Map<String, Value>) {
    match value {
        Value::String(text) if text.contains("__MSG_") => {
            let mut out = String::new();
            let mut rest = text.as_str();
            while let Some(start) = rest.find("__MSG_") {
                out.push_str(&rest[..start]);
                let after = &rest[start + 6..];
                match after.find("__") {
                    Some(end) => {
                        let key = after[..end].to_lowercase();
                        out.push_str(messages.get(&key).and_then(|m| m["message"].as_str()).unwrap_or(""));
                        rest = &after[end + 2..];
                    }
                    None => {
                        out.push_str(&rest[start..]);
                        rest = "";
                    }
                }
            }
            out.push_str(rest);
            *text = out;
        }
        Value::Array(items) => items.iter_mut().for_each(|v| localize(v, messages)),
        Value::Object(map) => map.values_mut().for_each(|v| localize(v, messages)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_only_what_it_offers() {
        let dir = std::env::temp_dir().join(format!("michi-serve-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        for file in ["popup.html", "assets/icon.svg", "dropdown.html"] {
            std::fs::write(dir.join(file), file).unwrap();
        }
        let installed: Installed =
            serde_json::from_value(serde_json::json!({ "host": "abc", "id": "x@y", "name": "X", "version": "1" }))
                .unwrap();
        let extension = Extension {
            installed,
            dir: dir.clone(),
            manifest: serde_json::json!({
                "web_accessible_resources": [
                    { "resources": ["assets/*.svg"], "matches": ["https://*/*"] },
                    { "resources": ["dropdown.html"], "matches": ["https://good.example/*"] },
                ],
                "background": { "scripts": ["background.js"] },
            }),
            messages: Map::new(),
            name: "X".into(),
            icon: None,
        };
        let own = extension.origin();
        let site = "https://good.example/page";
        // Its own pages get everything.
        assert!(extension.serve("popup.html", Some(&own), &own).is_some());
        assert!(extension.serve(scripts::BACKGROUND_PAGE, Some(&own), &own).is_some());
        // Sites get only what's offered to them.
        assert!(extension.serve("assets/icon.svg", None, site).is_some());
        assert!(extension.serve("dropdown.html", None, site).is_some());
        assert!(extension.serve("dropdown.html", None, "https://other.example/").is_none());
        assert!(extension.serve("popup.html", None, site).is_none());
        assert!(extension.serve("popup%2Ehtml", None, site).is_none());
        assert!(extension.serve(scripts::BACKGROUND_PAGE, None, site).is_none());
        // Another page claiming trust it doesn't have gets nothing more.
        assert!(extension.serve("popup.html", Some("michi-extension://other"), site).is_none());
        assert!(extension.serve("assets/icon.svg", None, "http://plain.example/").is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn globs() {
        assert!(glob("assets/*.png", "assets/a.png"));
        assert!(!glob("assets/*.png", "assets/a.svg"));
        assert!(glob("*.wasm", "x/y.wasm"));
        assert!(glob("dropdown.html", "dropdown.html"));
        assert!(glob("a*b*c", "aXbYbZc"));
        assert!(!glob("a*a", "a"));
        assert!(!glob("a*b", "ab/c"));
        // Many stars must not take exponential time.
        let long = "a".repeat(5000);
        assert!(!glob(&format!("{}b", "*a".repeat(40)), &long));
    }

    #[test]
    fn matches_urls() {
        assert!(url_matches("https://*/*", "https://example.com/a"));
        assert!(url_matches("*://*.example.com/*", "http://a.example.com/"));
        assert!(url_matches("*://*.example.com/*", "https://example.com/x"));
        assert!(!url_matches("https://*/*", "http://example.com/"));
        assert!(url_matches("<all_urls>", "http://x/"));
        assert!(!url_matches("https://account.proton.me/*", "https://pass.proton.me/"));
        assert!(!url_matches("*://*.example.com/*", "https://evil.com?.example.com"));
        assert!(!url_matches("*://*.example.com/*", "https://evil.com#.example.com/"));
        assert!(!url_matches("*://*.example.com/*", "https://badexample.com/"));
        assert!(url_matches("https://example.com/a/*", "https://user@EXAMPLE.com:8443/a/b?c"));
        assert!(!url_matches("<all_urls>", "file:///etc/passwd"));
        assert!(url_matches("*://example.com/*", "https://example.com"));
    }

    #[test]
    fn localizes() {
        let mut messages = Map::new();
        messages.insert("appname".into(), serde_json::json!({"message": "Pass"}));
        let mut value = serde_json::json!({"name": "__MSG_appName__!"});
        localize(&mut value, &messages);
        assert_eq!(value["name"], "Pass!");
    }

    #[test]
    fn decodes_paths() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%2Ehtml"), ".html");
        assert_eq!(percent_decode("%+1x"), "%+1x");
        assert_eq!(percent_decode("%é1"), "%é1");
        assert_eq!(percent_decode("%1é"), "%1é");
    }
}
