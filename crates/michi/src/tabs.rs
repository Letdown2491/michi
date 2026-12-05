//! Tabs: pinned ones, which stay, and open ones, newest first.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{RenderImage, SharedString};
use michi_engine::{Frame, FrameSink, Page, Security};

use crate::presenter::Presenter;

pub struct Tab {
    pub id: u64,
    /// `None` for a pinned tab that hasn't been opened since Michi started,
    /// or whose page was closed.
    pub page: Option<Rc<Page>>,
    /// Whether this tab's frames go to the screen.
    pub shown: Rc<Cell<bool>>,
    pub title: SharedString,
    pub uri: String,
    /// The address the tab was pinned on.
    pub pinned: Option<String>,
    pub loading: bool,
    pub progress: f64,
    pub security: Security,
    /// The site whose zoom the page has.
    pub zoom_site: String,
    pub icon: Option<Arc<RenderImage>>,
    /// The site the icon belongs to.
    icon_site: String,
    /// The page's icons version the icon was read from.
    icons_version: usize,
}

impl Tab {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            page: None,
            shown: Rc::new(Cell::new(false)),
            title: SharedString::default(),
            uri: String::new(),
            pinned: None,
            loading: false,
            progress: 0.,
            security: Security::Local,
            zoom_site: String::new(),
            icon: None,
            icon_site: String::new(),
            icons_version: 0,
        }
    }

    /// Whether this is the settings tab rather than a web page.
    pub fn is_settings(&self) -> bool {
        self.uri == "michi:settings"
    }

    /// The title to show: the page's, or failing that its host.
    pub fn label(&self) -> SharedString {
        if !self.title.is_empty() {
            return self.title.clone();
        }
        match host(&self.uri) {
            Some(host) => host.to_string().into(),
            None => "New tab".into(),
        }
    }

    /// A pinned tab that has wandered away from the page it was pinned on.
    pub fn drifted(&self) -> bool {
        match &self.pinned {
            Some(pinned) => !self.uri.is_empty() && !same_page(pinned, &self.uri),
            None => false,
        }
    }

    /// Re-reads the page's state. Returns whether anything changed.
    pub fn refresh(&mut self) -> bool {
        let Some(page) = self.page.clone() else { return false };
        let title: SharedString = page.title().unwrap_or_default().into();
        let uri = page.uri().unwrap_or_default();
        let loading = page.is_loading();
        let progress = page.progress();
        let security = page.security();
        let changed = security != self.security
            || title != self.title
            || uri != self.uri
            || loading != self.loading
            || (loading && (progress - self.progress).abs() > 0.02);
        if loading != self.loading {
            log::debug!("{} {uri} ({:.0}%)", if loading { "loading" } else { "loaded" }, progress * 100.);
        }
        self.title = title;
        self.uri = uri;
        self.loading = loading;
        self.progress = progress;
        self.security = security;
        changed | self.refresh_icon(&page)
    }

    /// Picks up a new icon from the page. The old one stays while the tab is
    /// on the same site, so it doesn't flicker between pages.
    fn refresh_icon(&mut self, page: &Page) -> bool {
        let site = host(&self.uri).unwrap_or_default();
        let version = page.icons_version();
        if version != self.icons_version {
            self.icons_version = version;
            if let Some(icon) = page.icon().and_then(render_image) {
                self.icon = Some(icon);
                self.icon_site = site.to_string();
                return true;
            }
        }
        if self.icon.is_some() && site != self.icon_site {
            self.icon = None;
            return true;
        }
        false
    }
}

fn same_page(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// The host part of a URL, without a leading `www.`.
pub fn host(uri: &str) -> Option<&str> {
    let rest = uri.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit('@').next()?;
    let host = host.strip_prefix("www.").unwrap_or(host);
    (!host.is_empty()).then_some(host)
}

/// Sends a tab's frames to the screen while the tab is shown, and hands
/// them straight back to WebKit otherwise.
pub struct TabSink {
    pub presenter: Rc<RefCell<Presenter>>,
    pub shown: Rc<Cell<bool>>,
}

impl FrameSink for TabSink {
    fn frame(&mut self, frame: Frame) {
        if self.shown.get() {
            self.presenter.borrow_mut().present(frame);
        } else {
            frame.rendered();
            frame.release();
        }
    }
}

/// Pinned tabs are kept in the profile as a JSON list of `{url, title}`.
pub struct PinnedStore {
    path: PathBuf,
}

impl PinnedStore {
    pub fn new(profile_dir: &Path) -> Self {
        Self { path: profile_dir.join("pinned.json") }
    }

    pub fn load(&self) -> Vec<(String, String)> {
        let Ok(text) = std::fs::read_to_string(&self.path) else { return Vec::new() };
        let Ok(serde_json::Value::Array(items)) = serde_json::from_str(&text) else {
            log::warn!("couldn't read {}", self.path.display());
            return Vec::new();
        };
        items
            .iter()
            .filter_map(|item| {
                let url = item["url"].as_str()?.to_string();
                let title = item["title"].as_str().unwrap_or_default().to_string();
                Some((url, title))
            })
            .collect()
    }

    pub fn save<'a>(&self, pinned: impl Iterator<Item = (&'a str, &'a str)>) {
        let items: Vec<_> = pinned.map(|(url, title)| serde_json::json!({ "url": url, "title": title })).collect();
        let text = serde_json::to_string_pretty(&items).expect("JSON values always serialize");
        if let Err(error) = std::fs::write(&self.path, text) {
            log::warn!("couldn't save pinned tabs: {error}");
        }
    }
}

/// What to load for text typed into the address bar: an address as is, a
/// bare domain over HTTPS, anything else as a search through `search`, an
/// address with `%s` where the words go.
pub fn address_for(input: &str, search: &str) -> Option<String> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    let looks_like_scheme = input
        .split_once(':')
        .is_some_and(|(scheme, _)| matches!(scheme, "http" | "https" | "file" | "about" | "data" | "michi"));
    if looks_like_scheme {
        return Some(input.to_string());
    }
    let first = input.split('/').next().unwrap_or_default();
    let is_host = !input.contains(char::is_whitespace)
        && (first.contains('.') || first.starts_with("localhost"))
        && !first.starts_with('.')
        && !first.ends_with('.');
    if is_host {
        return Some(format!("https://{input}"));
    }
    Some(search.replacen("%s", &percent_encode(input), 1))
}

/// Encodes everything but unreserved characters, for a query string.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const DDG: &str = "https://duckduckgo.com/?q=%s";

    #[test]
    fn reads_addresses_and_searches() {
        assert_eq!(address_for("https://a.org/x", DDG).unwrap(), "https://a.org/x");
        assert_eq!(address_for("wikipedia.org", DDG).unwrap(), "https://wikipedia.org");
        assert_eq!(address_for("localhost:8080/x", DDG).unwrap(), "https://localhost:8080/x");
        assert_eq!(address_for("about:blank", DDG).unwrap(), "about:blank");
        assert_eq!(
            address_for("rust borrow checker", DDG).unwrap(),
            "https://duckduckgo.com/?q=rust%20borrow%20checker"
        );
        assert_eq!(address_for("a.b c", DDG).unwrap(), "https://duckduckgo.com/?q=a.b%20c");
        assert_eq!(address_for("  ", DDG), None);
        assert_eq!(address_for("tea", "https://kagi.com/search?q=%s").unwrap(), "https://kagi.com/search?q=tea");
        assert_eq!(address_for("michi:settings", DDG).unwrap(), "michi:settings");
    }

    #[test]
    fn finds_hosts() {
        assert_eq!(host("https://www.example.org/a?b"), Some("example.org"));
        assert_eq!(host("https://user@host.net:8080/"), Some("host.net:8080"));
        assert_eq!(host("about:blank"), None);
    }
}

/// Turns an engine icon into an image GPUI can draw.
pub fn render_image(icon: michi_engine::Icon) -> Option<Arc<RenderImage>> {
    let buffer = image::RgbaImage::from_raw(icon.width, icon.height, icon.bgra)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

/// Small settings for the window, kept in the profile.
pub struct UiState {
    path: PathBuf,
    pub sidebar_collapsed: bool,
}

impl UiState {
    pub fn load(profile_dir: &Path) -> Self {
        let path = profile_dir.join("window.json");
        let value: serde_json::Value =
            std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Self { path, sidebar_collapsed: value["sidebar_collapsed"].as_bool().unwrap_or(false) }
    }

    pub fn save(&self) {
        let text = serde_json::json!({ "sidebar_collapsed": self.sidebar_collapsed }).to_string();
        if let Err(error) = std::fs::write(&self.path, text) {
            log::warn!("couldn't save window settings: {error}");
        }
    }
}

/// The open tabs, kept in the profile as `session.json` so they come back
/// after a restart. Pinned tabs have their own file.
pub struct SessionStore {
    path: PathBuf,
    /// What was last written, so unchanged sessions aren't written again.
    written: RefCell<String>,
}

/// A saved session: open tabs as `(url, title)`, and which tab was active.
#[derive(Debug, Default, PartialEq)]
pub struct Session {
    pub open: Vec<(String, String)>,
    pub active: Active,
}

/// The tab that was active, by its place in its section.
#[derive(Debug, Default, PartialEq, Clone, Copy)]
pub enum Active {
    #[default]
    None,
    Pinned(usize),
    Open(usize),
}

impl SessionStore {
    pub fn new(profile_dir: &Path) -> Self {
        Self { path: profile_dir.join("session.json"), written: RefCell::default() }
    }

    pub fn load(&self) -> Session {
        let Ok(text) = std::fs::read_to_string(&self.path) else { return Session::default() };
        *self.written.borrow_mut() = text.clone();
        parse_session(&text).unwrap_or_else(|| {
            log::warn!("couldn't read {}", self.path.display());
            Session::default()
        })
    }

    /// Saves the tabs, if they've changed since the last save.
    pub fn save(&self, tabs: &[Tab], active: u64) {
        let text = session_json(tabs, active);
        if *self.written.borrow() == text {
            return;
        }
        // Written beside the old file and moved over it, so a crash mid-write
        // can't lose the session.
        let temporary = self.path.with_extension("json.new");
        match std::fs::write(&temporary, &text).and_then(|()| std::fs::rename(&temporary, &self.path)) {
            Ok(()) => *self.written.borrow_mut() = text,
            Err(error) => log::warn!("couldn't save the session: {error}"),
        }
    }
}

fn session_json(tabs: &[Tab], active: u64) -> String {
    let open: Vec<&Tab> = tabs.iter().filter(|tab| tab.pinned.is_none() && !tab.uri.is_empty()).collect();
    let pinned: Vec<&Tab> = tabs.iter().filter(|tab| tab.pinned.is_some()).collect();
    let active = match (pinned.iter().position(|tab| tab.id == active), open.iter().position(|tab| tab.id == active)) {
        (Some(index), _) => serde_json::json!({ "pinned": index }),
        (_, Some(index)) => serde_json::json!({ "open": index }),
        _ => serde_json::Value::Null,
    };
    let open: Vec<_> =
        open.iter().map(|tab| serde_json::json!({ "url": tab.uri, "title": tab.title.as_ref() })).collect();
    serde_json::to_string_pretty(&serde_json::json!({ "open": open, "active": active }))
        .expect("JSON values always serialize")
}

fn parse_session(text: &str) -> Option<Session> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let open = value["open"]
        .as_array()?
        .iter()
        .filter_map(|tab| {
            Some((tab["url"].as_str()?.to_string(), tab["title"].as_str().unwrap_or_default().to_string()))
        })
        .collect();
    let index = |key: &str| value["active"][key].as_u64().map(|i| i as usize);
    let active = match (index("pinned"), index("open")) {
        (Some(i), _) => Active::Pinned(i),
        (_, Some(i)) => Active::Open(i),
        _ => Active::None,
    };
    Some(Session { open, active })
}

#[cfg(test)]
mod session_tests {
    use super::*;

    fn tab(id: u64, uri: &str, pinned: bool) -> Tab {
        let mut tab = Tab::new(id);
        tab.uri = uri.into();
        tab.title = format!("Title {id}").into();
        tab.pinned = pinned.then(|| uri.to_string());
        tab
    }

    #[test]
    fn round_trips_open_tabs_and_the_active_one() {
        let tabs = [
            tab(1, "https://p.org/", true),
            tab(2, "https://a.org/", false),
            tab(3, "", false),
            tab(4, "https://b.org/", false),
        ];
        let session = parse_session(&session_json(&tabs, 4)).unwrap();
        assert_eq!(
            session.open,
            [("https://a.org/".into(), "Title 2".into()), ("https://b.org/".into(), "Title 4".into())]
        );
        assert_eq!(session.active, Active::Open(1));
        assert_eq!(parse_session(&session_json(&tabs, 1)).unwrap().active, Active::Pinned(0));
        assert_eq!(parse_session(&session_json(&tabs, 3)).unwrap().active, Active::None);
    }
}
