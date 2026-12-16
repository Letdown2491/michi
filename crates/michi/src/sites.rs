//! What Michi remembers about each site, a file for each kind of choice:
//!
//! - its zoom, in `zoom.json`
//! - the permissions it was given or refused, in `permissions.json`
//! - whether ads and trackers are let through, in `unblocked.json`
//! - whether its data goes when its tab closes, in `delete-on-close.json`
//! - whether its articles open in the reading view, in `reading.json`
//! - which browser Michi says it is there, in `browsers.json`
//!
//! All are keyed by host. A lookup for `mail.example.org` also finds an
//! answer given for `example.org`, so a choice made for a whole site in the
//! settings covers its subdomains.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use gpui::{App, BorrowAppContext, Global};
use michi_engine::{BrowserName, Permission, SiteData};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Allow,
    Block,
}

pub fn permission_key(permission: Permission) -> &'static str {
    match permission {
        Permission::Camera => "camera",
        Permission::Microphone => "microphone",
        Permission::Location => "location",
        Permission::Notifications => "notifications",
        Permission::Cookies => "cookies",
    }
}

/// How a permission reads in a sentence: "wants to use your camera".
pub fn permission_noun(permission: Permission) -> &'static str {
    match permission {
        Permission::Camera => "camera",
        Permission::Microphone => "microphone",
        Permission::Location => "location",
        Permission::Notifications => "notifications",
        Permission::Cookies => "cookies and data",
    }
}

pub fn permission_title(permission: Permission) -> &'static str {
    match permission {
        Permission::Camera => "Camera",
        Permission::Microphone => "Microphone",
        Permission::Location => "Location",
        Permission::Notifications => "Notifications",
        Permission::Cookies => "Cookies in other sites",
    }
}

type Permissions = BTreeMap<String, BTreeMap<String, Decision>>;

/// A copy of the permission answers, for WebKit to consult between renders.
#[derive(Clone, Default)]
pub struct Answers(Permissions);

impl Answers {
    pub fn decision(&self, host: &str, permission: Permission) -> Option<Decision> {
        decision(&self.0, host, permission)
    }
}

fn decision(permissions: &Permissions, host: &str, permission: Permission) -> Option<Decision> {
    let key = permission_key(permission);
    and_parents(michi_engine::url::site(host)).find_map(|h| permissions.get(h)?.get(key).copied())
}

pub struct SiteStore {
    dir: PathBuf,
    zoom: BTreeMap<String, f64>,
    permissions: Permissions,
    /// Sites whose cookies and data go when their last tab closes.
    delete_on_close: BTreeSet<String>,
    /// Sites that ads and trackers aren't blocked on.
    unblocked: BTreeSet<String>,
    /// Sites whose articles open in the reading view.
    reading: BTreeSet<String>,
    /// Sites Michi gives another browser's name: `chrome` or `firefox`.
    browsers: BTreeMap<String, String>,
}

/// How a browser is kept in `browsers.json`.
fn browser_key(browser: BrowserName) -> &'static str {
    match browser {
        BrowserName::Safari => "safari",
        BrowserName::Chrome => "chrome",
        BrowserName::Firefox => "firefox",
    }
}

fn browser_named(key: &str) -> Option<BrowserName> {
    BrowserName::ALL.into_iter().find(|b| browser_key(*b) == key)
}

impl Global for SiteStore {}

/// `host` and the domains above it, nearest first, down to two labels:
/// `a.b.example.org`, `b.example.org`, `example.org`.
fn and_parents(host: &str) -> impl Iterator<Item = &str> {
    let mut next = Some(host);
    std::iter::from_fn(move || {
        let current = next?;
        next = current.split_once('.').map(|(_, rest)| rest).filter(|rest| rest.contains('.'));
        Some(current)
    })
}

impl SiteStore {
    /// A store that remembers nothing, for tests.
    #[cfg(test)]
    pub fn empty() -> Self {
        Self {
            dir: PathBuf::new(),
            zoom: BTreeMap::new(),
            permissions: BTreeMap::new(),
            delete_on_close: BTreeSet::new(),
            unblocked: BTreeSet::new(),
            reading: BTreeSet::new(),
            browsers: BTreeMap::new(),
        }
    }

    pub fn load(profile_dir: &Path) -> Self {
        Self {
            dir: profile_dir.to_path_buf(),
            zoom: crate::store::load(&profile_dir.join("zoom.json")),
            permissions: crate::store::load(&profile_dir.join("permissions.json")),
            delete_on_close: crate::store::load(&profile_dir.join("delete-on-close.json")),
            unblocked: crate::store::load(&profile_dir.join("unblocked.json")),
            reading: crate::store::load(&profile_dir.join("reading.json")),
            browsers: crate::store::load(&profile_dir.join("browsers.json")),
        }
    }

    fn save(&self, before: Snapshot) {
        if before.0 != self.zoom {
            let _ = crate::store::save(&self.dir.join("zoom.json"), &self.zoom, "site zoom levels");
        }
        if before.1 != self.permissions {
            let _ = crate::store::save(&self.dir.join("permissions.json"), &self.permissions, "site permissions");
        }
        if before.2 != self.delete_on_close {
            let _ = crate::store::save(
                &self.dir.join("delete-on-close.json"),
                &self.delete_on_close,
                "which sites' data to delete",
            );
        }
        if before.3 != self.unblocked {
            let _ = crate::store::save(&self.dir.join("unblocked.json"), &self.unblocked, "sites not blocked on");
        }
        if before.4 != self.reading {
            let _ = crate::store::save(&self.dir.join("reading.json"), &self.reading, "sites read in the reading view");
        }
        if before.5 != self.browsers {
            let _ = crate::store::save(&self.dir.join("browsers.json"), &self.browsers, "which browser sites are told");
        }
    }

    fn snapshot(&self) -> Snapshot {
        (
            self.zoom.clone(),
            self.permissions.clone(),
            self.delete_on_close.clone(),
            self.unblocked.clone(),
            self.reading.clone(),
            self.browsers.clone(),
        )
    }

    /// The zoom for `host`, if it or its site has one.
    pub fn zoom(&self, host: &str) -> Option<f64> {
        and_parents(host).find_map(|h| self.zoom.get(h).copied())
    }

    /// Sets `host`'s zoom; at `default` it no longer needs its own.
    pub fn set_zoom(&mut self, host: &str, level: f64, default: f64) {
        if (level - default).abs() < 1e-6 {
            self.zoom.remove(host);
        } else {
            self.zoom.insert(host.to_string(), level);
        }
    }

    /// The answer given for `permission` on `host` or its site.
    pub fn decision(&self, host: &str, permission: Permission) -> Option<Decision> {
        decision(&self.permissions, host, permission)
    }

    pub fn answers(&self) -> Answers {
        Answers(self.permissions.clone())
    }

    /// Remembers an answer for `host`, or forgets it with `None`.
    pub fn set_decision(&mut self, host: &str, permission: Permission, decision: Option<Decision>) {
        let key = permission_key(permission);
        let site = michi_engine::url::site(host).to_string();
        match decision {
            Some(decision) => {
                self.permissions.entry(site).or_default().insert(key.to_string(), decision);
            }
            None => {
                if let Some(answers) = self.permissions.get_mut(&site) {
                    answers.remove(key);
                    if answers.is_empty() {
                        self.permissions.remove(&site);
                    }
                }
            }
        }
    }

    /// Origins allowed and refused notifications, for WebKit.
    pub fn notification_origins(&self) -> (Vec<String>, Vec<String>) {
        let mut allowed = Vec::new();
        let mut blocked = Vec::new();
        for (site, answers) in &self.permissions {
            let Some(decision) = answers.get(permission_key(Permission::Notifications)) else { continue };
            let list = if *decision == Decision::Allow { &mut allowed } else { &mut blocked };
            for host in origin_hosts(site) {
                list.push(format!("https://{host}"));
                list.push(format!("http://{host}"));
            }
        }
        (allowed, blocked)
    }

    /// Every site Michi knows something about, merged with what WebKit says
    /// sites have stored.
    pub fn sites(&self, data: &[SiteData]) -> Vec<Site> {
        let mut sites: BTreeMap<String, Site> = data
            .iter()
            .map(|d| (d.domain.clone(), Site { name: d.domain.clone(), hosts: Vec::new(), data: Some(d.clone()) }))
            .collect();
        for host in self
            .zoom
            .keys()
            .chain(self.permissions.keys())
            .chain(&self.unblocked)
            .chain(&self.reading)
            .chain(self.browsers.keys())
        {
            let owner = and_parents(host).find(|h| sites.get(*h).is_some_and(|s| s.data.is_some()));
            let name = owner.map(str::to_string).unwrap_or_else(|| michi_engine::url::site(host).to_string());
            let site = sites.entry(name.clone()).or_insert_with(|| Site { name, hosts: Vec::new(), data: None });
            if !site.hosts.contains(host) && *host != site.name {
                site.hosts.push(host.clone());
            }
        }
        sites.into_values().collect()
    }

    /// The hosts a site's answers and zoom are kept under.
    fn keys(site: &Site) -> impl Iterator<Item = &str> {
        std::iter::once(site.name.as_str()).chain(site.hosts.iter().map(String::as_str))
    }

    pub fn site_decision(&self, site: &Site, permission: Permission) -> Option<Decision> {
        Self::keys(site).find_map(|h| self.permissions.get(h)?.get(permission_key(permission)).copied())
    }

    /// Sets an answer for the whole site, replacing any for its hosts.
    pub fn set_site_decision(&mut self, site: &Site, permission: Permission, decision: Option<Decision>) {
        for host in &site.hosts {
            self.set_decision(host, permission, None);
        }
        self.set_decision(&site.name, permission, decision);
    }

    pub fn site_zoom(&self, site: &Site) -> Option<f64> {
        Self::keys(site).find_map(|h| self.zoom.get(h).copied())
    }

    /// Sets the zoom for the whole site, replacing any for its hosts.
    pub fn set_site_zoom(&mut self, site: &Site, level: Option<f64>) {
        for host in Self::keys(site) {
            self.zoom.remove(host);
        }
        if let Some(level) = level {
            self.zoom.insert(site.name.clone(), level);
        }
    }

    /// Forgets the site's zoom, answers, blocking, reading view and browser.
    /// Whether its data goes when its tab closes stays, as forgetting a
    /// site shouldn't make Michi keep more of it.
    pub fn forget(&mut self, site: &Site) {
        for host in Self::keys(site) {
            self.zoom.remove(host);
            self.permissions.remove(host);
            self.unblocked.remove(host);
            self.reading.remove(host);
            self.browsers.remove(host);
        }
    }

    /// Whether the whole site's articles open in the reading view.
    pub fn site_reads(&self, site: &Site) -> bool {
        Self::keys(site).any(|h| self.reading.contains(h))
    }

    pub fn set_site_reading(&mut self, site: &Site, reading: bool) {
        for host in Self::keys(site) {
            self.reading.remove(host);
        }
        if reading {
            self.reading.insert(site.name.clone());
        }
    }

    /// Whether ads and trackers are blocked on the whole site.
    pub fn site_blocks(&self, site: &Site) -> bool {
        !Self::keys(site).any(|h| self.unblocked.contains(h))
    }

    /// Blocks ads and trackers on the whole site, or allows them.
    pub fn set_site_blocking(&mut self, site: &Site, block: bool) {
        for host in Self::keys(site) {
            self.unblocked.remove(host);
        }
        if !block {
            self.unblocked.insert(site.name.clone());
        }
    }

    /// Whether `host`'s cookies and data go when its last tab closes.
    pub fn deletes_on_close(&self, host: &str) -> bool {
        and_parents(michi_engine::url::site(host)).any(|h| self.delete_on_close.contains(h))
    }

    /// The sites whose data goes when their last tab closes.
    pub fn deleted_on_close(&self) -> impl Iterator<Item = &str> {
        self.delete_on_close.iter().map(String::as_str)
    }

    /// Sets whether `host`'s site deletes its data when its last tab closes.
    pub fn set_delete_on_close(&mut self, host: &str, delete: bool) {
        for h in and_parents(michi_engine::url::site(host)) {
            self.delete_on_close.remove(h);
        }
        if delete {
            self.delete_on_close.insert(michi_engine::url::site(host).to_string());
        }
    }
}

impl SiteStore {
    /// Whether articles on `host`'s site open in the reading view.
    pub fn reads(&self, host: &str) -> bool {
        and_parents(michi_engine::url::site(host)).any(|h| self.reading.contains(h))
    }

    /// Sets whether articles on `host`'s whole site open in the reading view.
    pub fn set_reading(&mut self, host: &str, reading: bool) {
        for h in and_parents(michi_engine::url::site(host)) {
            self.reading.remove(h);
        }
        if reading {
            self.reading.insert(michi_engine::url::site(host).to_string());
        }
    }

    /// The browser Michi says it is on `host`'s site: Safari unless the
    /// reader chose another.
    pub fn browser(&self, host: &str) -> BrowserName {
        and_parents(michi_engine::url::site(host))
            .find_map(|h| self.browsers.get(h).and_then(|key| browser_named(key)))
            .unwrap_or(BrowserName::Safari)
    }

    /// The browser Michi says it is on a site in Settings' list.
    pub fn site_browser(&self, site: &Site) -> BrowserName {
        Self::keys(site)
            .find_map(|h| self.browsers.get(h).and_then(|key| browser_named(key)))
            .unwrap_or(BrowserName::Safari)
    }

    /// Sets the browser Michi says it is for the whole site, replacing any
    /// for its hosts.
    pub fn set_site_browser(&mut self, site: &Site, browser: BrowserName) {
        for host in Self::keys(site) {
            self.browsers.remove(host);
        }
        if browser != BrowserName::Safari {
            self.browsers.insert(site.name.clone(), browser_key(browser).to_string());
        }
    }

    /// The sites given another browser's name, for WebKit.
    pub fn browsers(&self) -> BTreeMap<String, BrowserName> {
        self.browsers.iter().filter_map(|(site, key)| Some((site.clone(), browser_named(key)?))).collect()
    }

    /// Sets the browser Michi says it is on `host`'s whole site.
    pub fn set_browser(&mut self, host: &str, browser: BrowserName) {
        for h in and_parents(michi_engine::url::site(host)) {
            self.browsers.remove(h);
        }
        if browser != BrowserName::Safari {
            self.browsers.insert(michi_engine::url::site(host).to_string(), browser_key(browser).to_string());
        }
    }

    /// Whether ads and trackers are blocked on `host`'s site.
    pub fn blocks(&self, host: &str) -> bool {
        !and_parents(michi_engine::url::site(host)).any(|h| self.unblocked.contains(h))
    }

    /// The sites ads and trackers aren't blocked on.
    pub fn unblocked(&self) -> Vec<String> {
        self.unblocked.iter().cloned().collect()
    }

    /// Sets whether ads and trackers are blocked on `host`'s whole site.
    pub fn set_blocking(&mut self, host: &str, block: bool) {
        for h in and_parents(michi_engine::url::site(host)) {
            self.unblocked.remove(h);
        }
        if !block {
            self.unblocked.insert(michi_engine::url::site(host).to_string());
        }
    }
}

/// The hosts a site's notification answer covers, as they go in an origin:
/// the site, and its `www.` name if it's a domain name. An IP address has
/// no `www.` name, and WebKit stops Michi on the origin of one made up.
fn origin_hosts(site: &str) -> Vec<String> {
    if site.contains(':') {
        let bare = site.trim_start_matches('[').trim_end_matches(']');
        return vec![format!("[{bare}]")];
    }
    let numeric = site.rsplit('.').next().is_some_and(|label| label.chars().all(|c| c.is_ascii_digit()));
    if numeric || !site.contains('.') {
        return vec![site.to_string()];
    }
    vec![site.to_string(), format!("www.{site}")]
}

/// A site as the settings show it.
#[derive(Clone, Debug, PartialEq)]
pub struct Site {
    /// The registrable domain when WebKit knows it, or else the host.
    pub name: String,
    /// Other hosts with zoom or answers that belong to this site.
    pub hosts: Vec<String>,
    pub data: Option<SiteData>,
}

pub fn get(cx: &App) -> &SiteStore {
    cx.global::<SiteStore>()
}

/// What the store held before a change, to save only what changed.
type Snapshot = (
    BTreeMap<String, f64>,
    Permissions,
    BTreeSet<String>,
    BTreeSet<String>,
    BTreeSet<String>,
    BTreeMap<String, String>,
);

/// Changes what's remembered about sites, and saves it.
pub fn update(cx: &mut App, change: impl FnOnce(&mut SiteStore)) {
    cx.update_global::<SiteStore, _>(|store, _| {
        let before = store.snapshot();
        change(store);
        store.save(before);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> SiteStore {
        SiteStore::empty()
    }

    fn data(domain: &str) -> SiteData {
        SiteData { domain: domain.into(), cookies: true, storage: false, cache: false, bytes: 0 }
    }

    #[test]
    fn allows_ads_per_site() {
        let mut store = store();
        assert!(store.blocks("news.example.com"));
        store.set_blocking("www.example.com", false);
        assert!(!store.blocks("example.com"));
        assert!(!store.blocks("news.example.com"));
        assert!(store.blocks("example.org"));
        let site = store.sites(&[]).into_iter().find(|s| s.name == "example.com").unwrap();
        assert!(!store.site_blocks(&site));
        store.set_site_blocking(&site, true);
        assert!(store.blocks("news.example.com"));
    }

    #[test]
    fn notification_origins_are_real() {
        assert_eq!(origin_hosts("example.org"), ["example.org", "www.example.org"]);
        assert_eq!(origin_hosts("127.0.0.1"), ["127.0.0.1"]);
        assert_eq!(origin_hosts("localhost"), ["localhost"]);
        assert_eq!(origin_hosts("::1"), ["[::1]"]);
        assert_eq!(origin_hosts("[::1]"), ["[::1]"]);
    }

    #[test]
    fn reads_per_site() {
        let mut store = store();
        assert!(!store.reads("www.example.com"));
        store.set_reading("www.example.com", true);
        assert!(store.reads("example.com") && store.reads("news.example.com"));
        assert!(!store.reads("example.org"));
        let site = store.sites(&[]).into_iter().find(|s| s.name == "example.com").unwrap();
        assert!(store.site_reads(&site));
        store.set_reading("example.com", false);
        assert!(!store.reads("news.example.com"));
    }

    #[test]
    fn tells_each_site_its_browser() {
        let mut store = store();
        assert_eq!(store.browser("claude.ai"), BrowserName::Safari);
        store.set_browser("www.claude.ai", BrowserName::Chrome);
        assert_eq!(store.browser("claude.ai"), BrowserName::Chrome);
        assert_eq!(store.browser("app.claude.ai"), BrowserName::Chrome);
        assert_eq!(store.browsers().get("claude.ai"), Some(&BrowserName::Chrome));
        let site = store.sites(&[]).into_iter().find(|s| s.name == "claude.ai").unwrap();
        store.forget(&site);
        assert_eq!(store.browser("claude.ai"), BrowserName::Safari);
        store.set_browser("claude.ai", BrowserName::Firefox);
        store.set_browser("claude.ai", BrowserName::Safari);
        assert!(store.browsers().is_empty());
    }

    #[test]
    fn walks_up_to_the_site() {
        assert_eq!(
            and_parents("a.b.example.org").collect::<Vec<_>>(),
            ["a.b.example.org", "b.example.org", "example.org"]
        );
        assert_eq!(and_parents("localhost").collect::<Vec<_>>(), ["localhost"]);
    }

    #[test]
    fn answers_cover_subdomains() {
        let mut store = store();
        store.set_decision("www.example.org", Permission::Camera, Some(Decision::Allow));
        assert_eq!(store.decision("example.org", Permission::Camera), Some(Decision::Allow));
        assert_eq!(store.decision("meet.example.org", Permission::Camera), Some(Decision::Allow));
        assert_eq!(store.decision("example.org", Permission::Microphone), None);
        store.set_decision("example.org", Permission::Camera, None);
        assert!(store.permissions.is_empty());
    }

    #[test]
    fn groups_hosts_under_their_sites() {
        let mut store = store();
        store.zoom.insert("docs.example.org".into(), 1.25);
        store.zoom.insert("solo.net".into(), 0.9);
        store.set_decision("www.other.com", Permission::Location, Some(Decision::Block));
        let sites = store.sites(&[data("example.org")]);
        let names: Vec<_> = sites.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["example.org", "other.com", "solo.net"]);
        assert_eq!(sites[0].hosts, ["docs.example.org"]);
        assert_eq!(store.site_zoom(&sites[0]), Some(1.25));
        assert_eq!(store.site_decision(&sites[1], Permission::Location), Some(Decision::Block));
    }
}
