//! Tabs: pinned ones, which stay, and open ones, newest first.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::SharedString;
use michi_engine::{Frame, FrameSink, Page};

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
        }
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
        let Some(page) = &self.page else { return false };
        let title: SharedString = page.title().unwrap_or_default().into();
        let uri = page.uri().unwrap_or_default();
        let loading = page.is_loading();
        let progress = page.progress();
        let changed = title != self.title
            || uri != self.uri
            || loading != self.loading
            || (loading && (progress - self.progress).abs() > 0.02);
        self.title = title;
        self.uri = uri;
        self.loading = loading;
        self.progress = progress;
        changed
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
/// bare domain over HTTPS, anything else as a search.
pub fn address_for(input: &str) -> Option<String> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    let looks_like_scheme = input
        .split_once(':')
        .is_some_and(|(scheme, _)| matches!(scheme, "http" | "https" | "file" | "about" | "data"));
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
    Some(format!("https://duckduckgo.com/?q={}", percent_encode(input)))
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

    #[test]
    fn reads_addresses_and_searches() {
        assert_eq!(address_for("https://a.org/x").unwrap(), "https://a.org/x");
        assert_eq!(address_for("wikipedia.org").unwrap(), "https://wikipedia.org");
        assert_eq!(address_for("localhost:8080/x").unwrap(), "https://localhost:8080/x");
        assert_eq!(address_for("about:blank").unwrap(), "about:blank");
        assert_eq!(address_for("rust borrow checker").unwrap(), "https://duckduckgo.com/?q=rust%20borrow%20checker");
        assert_eq!(address_for("a.b c").unwrap(), "https://duckduckgo.com/?q=a.b%20c");
        assert_eq!(address_for("  "), None);
    }

    #[test]
    fn finds_hosts() {
        assert_eq!(host("https://www.example.org/a?b"), Some("example.org"));
        assert_eq!(host("https://user@host.net:8080/"), Some("host.net:8080"));
        assert_eq!(host("about:blank"), None);
    }
}
