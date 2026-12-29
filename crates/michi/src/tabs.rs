//! Tabs: pinned ones, which stay, and open ones, newest first.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui::{RenderImage, SharedString};
use michi_engine::url::site_of;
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
    /// Whether the icon is too dark to see on Michi's dark tab list, so it
    /// goes on a light tile.
    pub icon_dark: bool,
    /// The site the icon belongs to.
    icon_site: String,
    /// The page's icons version the icon was read from.
    icons_version: usize,
    /// When the tab was last hidden; `None` while it's shown.
    pub hidden_since: Option<Instant>,
    /// The history of a page put away to save memory, or from the last
    /// session, for when it's back.
    pub history: Option<Vec<u8>>,
    /// The tab's history as the session file keeps it, in base64: read
    /// again each time a page finishes loading or changes address, rather
    /// than each time the session is saved.
    pub saved_history: Option<Rc<str>>,
    /// Changes with `saved_history`, so the session knows to save it.
    pub history_version: u64,
    /// When the tab was last looked at: saved with the session, so a tab
    /// keeps its age across restarts.
    pub seen: SystemTime,
    /// The site the page is on, and when the tab came to it.
    pub site_since: Option<(String, SystemTime)>,
    /// What the content blocker stopped on the page, by host.
    pub blocked: Blocked,
    /// The next steps the page links to.
    pub links: PageLinks,
    /// The address `links` were read from.
    pub links_for: String,
    /// The address shown in the reading view, while it's on.
    pub reading: Option<String>,
    /// Whether the load under way is the reading view's own.
    pub reading_load: bool,
    /// The next page the reading view offered: going there keeps reading.
    pub read_next: Option<String>,
    /// Counts finished loads, so a page loaded again at the same address
    /// can be told apart.
    pub loads: u64,
    /// The page holds a frame from another site, which may be what opens
    /// a dialog, as WebKit doesn't say which frame did.
    pub embeds: bool,
    /// The throwaway identity a private tab lives in, shared with the tabs
    /// it opens and gone with the last of them. Nothing about the tab is
    /// written to disk.
    pub private: Option<Rc<michi_engine::Profile>>,
    /// A private tab's zoom, which its site isn't remembered by.
    pub own_zoom: Option<f64>,
    /// The tab's History entry, and the page in it last noted.
    pub entry: Option<i64>,
    pub entry_page: Option<i64>,
    /// The address and title last noted in History.
    pub noted: (String, SharedString),
    /// The step of the page's back and forward history last noted.
    pub noted_step: usize,
    /// When the title last noted was written to History.
    pub titled: Option<std::time::Instant>,
    /// The History page whose text was last read for search.
    pub text_for: Option<i64>,
    /// The bookmark for the page shown, if it has one.
    pub bookmark: Option<i64>,
}

/// What the content blocker stopped on a page, by host, most first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Blocked {
    /// The page the requests were for, without its fragment.
    pub page: String,
    pub hosts: Vec<(String, u32)>,
    /// Requests to hosts past the most listed.
    pub others: u32,
}

/// The most hosts listed for a page. A page can name any host it likes.
const MOST_HOSTS: usize = 100;

impl Blocked {
    pub fn total(&self) -> u32 {
        self.hosts.iter().map(|(_, n)| n).sum::<u32>() + self.others
    }

    /// Counts a request stopped on `page`, starting again for a new page.
    pub fn add(&mut self, page: &str, url: &str) {
        let page = without_fragment(page);
        if self.page != page {
            self.page = page.to_string();
            self.hosts.clear();
            self.others = 0;
        }
        let host = michi_engine::url::host(url).unwrap_or_else(|| url.to_string());
        let mut at = match self.hosts.iter().position(|(h, _)| *h == host) {
            Some(at) => {
                self.hosts[at].1 += 1;
                at
            }
            None if self.hosts.len() < MOST_HOSTS => {
                self.hosts.push((host, 1));
                self.hosts.len() - 1
            }
            None => {
                self.others = self.others.saturating_add(1);
                return;
            }
        };
        // Most first: only the one counted can have moved up.
        let before = |a: &(String, u32), b: &(String, u32)| a.1 > b.1 || (a.1 == b.1 && a.0 < b.0);
        while at > 0 && before(&self.hosts[at], &self.hosts[at - 1]) {
            self.hosts.swap(at, at - 1);
            at -= 1;
        }
    }
}

/// The next steps a page offers in its own links: `rel="next"` and the
/// like, feeds, and the same page in other languages.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct PageLinks {
    pub next: Option<Link>,
    pub prev: Option<Link>,
    pub up: Option<Link>,
    pub feeds: Vec<Link>,
    pub languages: Vec<Link>,
    /// The site's own search: a search address with `%s` where the words go
    /// (kind "template"), or where its OpenSearch description is, still to
    /// be read (kind "opensearch"). Its title is the site's name.
    pub search: Option<Link>,
    /// Whether the page looks like an article, for the reading view.
    pub article: bool,
    /// Whether the page is itself a feed, for the feed view.
    pub feed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct Link {
    pub url: String,
    /// The link's title or text, if it has one.
    pub title: String,
    /// For a feed, its kind: "atom" or "rss"; for a language, its code.
    pub kind: String,
}

impl PageLinks {
    /// Whether the page links nowhere to go next. Its search doesn't count:
    /// it shows only while typing.
    pub fn is_empty(&self) -> bool {
        !self.article
            && !self.feed
            && self.next.is_none()
            && self.prev.is_none()
            && self.up.is_none()
            && self.feeds.is_empty()
            && self.languages.is_empty()
    }

    /// The address that searches the page's own site for `words`, if it has
    /// a search that stays on that site: a page can't send what's typed to
    /// someone else under its own name.
    pub fn site_search(&self, page: &str, words: &str) -> Option<(String, String)> {
        let search = self.search.as_ref().filter(|search| search.kind == "template")?;
        let site = michi_engine::url::site_of(page)?;
        let goes_to = michi_engine::url::host(&search.url)?;
        if !michi_engine::url::within(&goes_to, &site) || !search.url.contains("%s") {
            return None;
        }
        let words = words.trim();
        if words.is_empty() {
            return None;
        }
        // The page names itself: without characters that could make the
        // label pass for something else.
        let title: String =
            search.title.chars().filter(|c| !c.is_control() && !michi_engine::url::is_deceptive(*c)).collect();
        let name = if title.trim().is_empty() { site } else { title.trim().to_string() };
        Some((name, search.url.replacen("%s", &percent_encode(words), 1)))
    }
}

/// Reads a site's OpenSearch description, at `HREF`, into its search
/// address. It runs as an awaited function in Michi's own world, only when
/// someone types while on the page, and sends no cookies.
pub const OPENSEARCH_SCRIPT: &str = r#"
const href = HREF;
const answer = await fetch(href, { credentials: "omit" });
if (!answer.ok) return null;
const doc = new DOMParser().parseFromString(await answer.text(), "application/xml");
const name = (doc.getElementsByTagName("ShortName")[0]?.textContent || "").trim().slice(0, 40);
for (const u of doc.getElementsByTagName("Url")) {
  if ((u.getAttribute("type") || "").toLowerCase() !== "text/html") continue;
  if ((u.getAttribute("method") || "get").toLowerCase() !== "get") continue;
  let template = u.getAttribute("template") || "";
  if (!template.includes("{searchTerms}")) continue;
  template = template.replace("{searchTerms}", "MICHIWORDS").replace(/\{(inputEncoding|outputEncoding)\??\}/g, "UTF-8")
    .replace(/([?&])[^=&?#]+=\{[^}]*\?\}(&|$)/g, (_, before, after) => after ? before : "").replace(/\{[^}]*\?\}/g, "");
  if (/\{[^}]*\}/.test(template)) continue;
  let url;
  try { url = new URL(template, href); } catch { continue; }
  if (!/^https?:$/.test(url.protocol)) continue;
  return { url: url.href.replace("MICHIWORDS", "%s"), title: name, kind: "template" };
}
return null;
"#;

/// Finds a page's links, and whether it's an article, with Readability's
/// own check. It runs in a world of Michi's own, so the page can't
/// interfere.
pub const LINKS_SCRIPT: &str = concat!(
    include_str!("../assets/reader/Readability-readerable.js"),
    r#"
(() => {
  // A feed opened in the tab: RSS, RSS 1.0, Atom or JSON Feed.
  const isFeed = () => {
    const type = (document.contentType || "").toLowerCase(), root = document.documentElement;
    if (type.includes("xml") && root) {
      return root.localName === "rss" || root.localName === "RDF"
        || (root.localName === "feed" && root.namespaceURI === "http://www.w3.org/2005/Atom");
    }
    if (type.includes("json")) {
      try { return /^https?:\/\/jsonfeed\.org\/version\//.test(JSON.parse(document.body?.textContent || "").version); } catch { return false; }
    }
    return false;
  };
  if (isFeed()) return { feed: true };
  const abs = (h) => { try { return new URL(h, document.baseURI).href; } catch { return null; } };
  const ok = (u) => u && /^https?:/.test(u);
  const text = (e) => (e.getAttribute("title") || e.textContent || "").trim().replace(/\s+/g, " ").slice(0, 80);
  const one = (rel) => {
    for (const e of document.querySelectorAll(`link[rel~="${rel}" i][href], a[rel~="${rel}" i][href]`)) {
      const url = abs(e.getAttribute("href"));
      if (ok(url) && url !== location.href) return { url, title: text(e), kind: "" };
    }
    return null;
  };
  const feeds = [], languages = [], seen = new Set();
  for (const e of document.querySelectorAll('link[rel~="alternate" i][href]')) {
    const url = abs(e.getAttribute("href"));
    if (!ok(url) || seen.has(url)) continue;
    const type = (e.getAttribute("type") || "").toLowerCase();
    const lang = (e.getAttribute("hreflang") || "").trim();
    const kind = type.includes("atom") ? "atom" : type.includes("rss") ? "rss" : "";
    if (kind) { seen.add(url); feeds.push({ url, title: (e.getAttribute("title") || "").trim(), kind }); }
    else if (lang && lang !== "x-default" && url !== location.href) {
      const own = (document.documentElement.lang || "").toLowerCase();
      if (own && lang.toLowerCase().split("-")[0] === own.split("-")[0]) continue;
      seen.add(url); languages.push({ url, title: "", kind: lang });
    }
  }
  // The site's own search: a search form in the page needs no request; an
  // OpenSearch description is read later, only if someone types.
  const siteName = () => (document.querySelector('meta[property="og:site_name" i]')?.content || "").trim().slice(0, 40);
  const searchForm = () => {
    const fields = document.querySelectorAll('form input[type="search" i][name], form[role="search" i] input[name], form input[name="q"], form input[name="query"], form input[name="search"], form input[name="s"]');
    for (const field of fields) {
      const form = field.form;
      if (!form || (form.getAttribute("method") || "get").toLowerCase() !== "get") continue;
      if (!["search", "text"].includes((field.type || "text").toLowerCase())) continue;
      const action = abs(form.getAttribute("action") || location.href);
      if (!ok(action)) continue;
      const url = new URL(action);
      url.search = ""; url.hash = "";
      const pairs = [];
      for (const e of form.elements) {
        if (e === field || !e.name || e.disabled || (e.type || "").toLowerCase() !== "hidden") continue;
        pairs.push(encodeURIComponent(e.name) + "=" + encodeURIComponent(e.value));
      }
      pairs.push(encodeURIComponent(field.name) + "=%s");
      return { url: url.href + "?" + pairs.join("&"), title: siteName(), kind: "template" };
    }
    return null;
  };
  const openSearch = () => {
    const e = document.querySelector('link[rel~="search" i][type="application/opensearchdescription+xml" i][href]');
    const url = e && abs(e.getAttribute("href"));
    return ok(url) ? { url, title: siteName(), kind: "opensearch" } : null;
  };
  return { next: one("next"), prev: one("prev") || one("previous"), up: one("up"), feeds: feeds.slice(0, 4), languages: languages.slice(0, 8), search: searchForm() || openSearch(), article: isProbablyReaderable(document) };
})()"#
);

fn without_fragment(uri: &str) -> &str {
    uri.split_once('#').map_or(uri, |(page, _)| page)
}

/// A count of unread things a page puts in its title, as "(3) Inbox" or
/// "Inbox (3)".
pub fn unread(title: &str) -> Option<u32> {
    let mut rest = title;
    while let Some(open) = rest.find('(') {
        let after = &rest[open + 1..];
        let close = after.find(')')?;
        let inside = after[..close].trim().trim_end_matches('+');
        if !inside.is_empty() && inside.bytes().all(|b| b.is_ascii_digit()) {
            return inside.parse().ok().filter(|n| *n > 0);
        }
        rest = &after[close + 1..];
    }
    None
}

/// How long ago a tab was looked at, as the tab list shows it once it's
/// been a while: "20h", or "3d" past two days.
pub fn age(seen: SystemTime, now: SystemTime) -> Option<String> {
    const SHOWN_AFTER: Duration = Duration::from_secs(12 * 60 * 60);
    let elapsed = now.duration_since(seen).ok()?;
    if elapsed < SHOWN_AFTER {
        return None;
    }
    let hours = elapsed.as_secs() / 3600;
    Some(if hours < 48 { format!("{hours}h") } else { format!("{}d", hours / 24) })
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
            icon_dark: false,
            icon_site: String::new(),
            icons_version: 0,
            hidden_since: Some(Instant::now()),
            history: None,
            saved_history: None,
            history_version: 0,
            seen: SystemTime::now(),
            site_since: None,
            blocked: Blocked::default(),
            links: PageLinks::default(),
            links_for: String::new(),
            reading: None,
            reading_load: false,
            read_next: None,
            loads: 0,
            embeds: false,
            private: None,
            own_zoom: None,
            entry: None,
            entry_page: None,
            noted: Default::default(),
            noted_step: 0,
            titled: None,
            text_for: None,
            bookmark: None,
        }
    }

    /// The title to show: the page's, or failing that its host.
    pub fn label(&self) -> SharedString {
        if !self.title.is_empty() {
            return self.title.clone();
        }
        // A file shown as it is, such as a PDF, goes by its name.
        let file = michi_engine::url::file_name(&self.uri)
            .filter(|name| self.uri.starts_with("file:") || name.to_ascii_lowercase().ends_with(".pdf"));
        match (file, site_of(&self.uri)) {
            (Some(name), _) => name.into(),
            (None, Some(site)) => site.into(),
            (None, None) => "New tab".into(),
        }
    }

    pub fn is_private(&self) -> bool {
        self.private.is_some()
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
        if loading != self.loading && !self.is_private() {
            log::debug!("{} {uri} ({:.0}%)", if loading { "loading" } else { "loaded" }, progress * 100.);
        }
        // Any load but the reading view's own, or another address, leaves it.
        if loading && !self.loading && !std::mem::take(&mut self.reading_load) {
            self.reading = None;
        }
        if self.reading.as_ref().is_some_and(|reading| *reading != uri) {
            self.reading = None;
            self.reading_load = false;
        }
        if !loading && self.loading {
            self.loads += 1;
            // The reading view's load, if this was it, is over.
            self.reading_load = false;
        }
        if !loading && (loading != self.loading || uri != self.uri) {
            self.set_saved_history(page.history().map(|bytes| crate::base64::encode(&bytes).into()));
        }
        let site = site_of(&uri);
        if site.is_some() && self.site_since.as_ref().map(|(s, _)| s) != site.as_ref() {
            self.site_since = site.map(|site| (site, SystemTime::now()));
        }
        self.title = title;
        self.uri = uri;
        self.loading = loading;
        self.progress = progress;
        self.security = security;
        changed | self.refresh_icon(&page)
    }

    pub fn set_saved_history(&mut self, history: Option<Rc<str>>) {
        thread_local! {
            static VERSION: Cell<u64> = const { Cell::new(0) };
        }
        self.saved_history = history;
        self.history_version = VERSION.with(|v| {
            v.set(v.get() + 1);
            v.get()
        });
    }

    /// Picks up a new icon from the page. The old one stays while the tab is
    /// on the same site, so it doesn't flicker between pages.
    /// Shows `icon` for the tab's site. Gives whether it could.
    pub fn take_icon(&mut self, icon: michi_engine::Icon) -> bool {
        let dark = too_dark(&icon.bgra);
        let Some(icon) = render_image(icon) else { return false };
        self.icon_dark = dark;
        if let Some(old) = self.icon.replace(icon) {
            retire(old);
        }
        self.icon_site = site_of(&self.uri).unwrap_or_default();
        true
    }

    fn refresh_icon(&mut self, page: &Page) -> bool {
        let site = site_of(&self.uri).unwrap_or_default();
        let version = page.icons_version();
        if version != self.icons_version {
            self.icons_version = version;
            if let Some(icon) = page.icon()
                && self.take_icon(icon)
            {
                return true;
            }
        }
        if site != self.icon_site
            && let Some(old) = self.icon.take()
        {
            retire(old);
            return true;
        }
        false
    }
}

/// Whether an icon would all but vanish on the dark tab list: most of what
/// shows of it is dark, and next to nothing is light. An icon with a light
/// mark on a dark tile shows fine as it is.
pub fn too_dark(bgra: &[u8]) -> bool {
    let (mut shown, mut dark, mut light) = (0u32, 0u32, 0u32);
    for pixel in bgra.as_chunks::<4>().0 {
        if pixel[3] < 128 {
            continue;
        }
        shown += 1;
        // Relative luminance, near enough, from 0 to 255.
        let luma = (pixel[2] as u32 * 54 + pixel[1] as u32 * 183 + pixel[0] as u32 * 19) >> 8;
        if luma < 70 {
            dark += 1;
        } else if luma > 140 {
            light += 1;
        }
    }
    shown > 0 && dark * 2 > shown && light * 10 < shown
}

fn same_page(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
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
        let items: Option<Vec<serde_json::Value>> =
            crate::store::load_with(&self.path, |bytes| serde_json::from_slice(bytes).ok());
        items
            .unwrap_or_default()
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
        let _ = crate::store::save(&self.path, &items, "your pinned tabs");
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
    Some(typed_address(input).unwrap_or_else(|| search.replacen("%s", &percent_encode(input), 1)))
}

/// The address typed, or `None` when it's words to search for. One on this
/// machine opens over HTTP, any other bare one over HTTPS.
pub fn typed_address(input: &str) -> Option<String> {
    let input = input.trim();
    let looks_like_scheme = input
        .split_once(':')
        .is_some_and(|(scheme, _)| matches!(scheme, "http" | "https" | "file" | "about" | "data" | "michi"));
    if looks_like_scheme {
        return Some(input.to_string());
    }
    let first = input.split('/').next().unwrap_or_default();
    if input.contains(char::is_whitespace) {
        return None;
    }
    // The host alone, without a port.
    let host = match first.strip_prefix('[') {
        Some(rest) => rest.split_once(']').map_or(first, |(host, _)| host),
        None => first.split_once(':').map_or(first, |(host, _)| host),
    };
    if michi_engine::url::is_loopback(host) {
        return Some(format!("http://{input}"));
    }
    if first.contains('.') && !first.starts_with('.') && !first.ends_with('.') {
        return Some(format!("https://{input}"));
    }
    None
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
    #[test]
    fn searches_the_site_itself() {
        let search = |url: &str, title: &str, kind: &str| super::PageLinks {
            search: Some(super::Link { url: url.into(), title: title.into(), kind: kind.into() }),
            ..Default::default()
        };
        let links = search("https://en.wikipedia.org/w/index.php?search=%s", "Wikipedia", "template");
        assert_eq!(
            links.site_search("https://en.wikipedia.org/wiki/Tea", " green tea "),
            Some(("Wikipedia".into(), "https://en.wikipedia.org/w/index.php?search=green%20tea".into()))
        );
        // Another part of the same site is fine, and the site names it.
        let links = search("https://search.example.org/?q=%s", "", "template");
        assert_eq!(
            links.site_search("https://www.example.org/", "a"),
            Some(("example.org".into(), "https://search.example.org/?q=a".into()))
        );
        // Not another site, not unread descriptions, not nothing.
        let links = search("https://elsewhere.example/?q=%s", "Example", "template");
        assert_eq!(links.site_search("https://www.example.org/", "a"), None);
        // Nor a neighbour on a shared domain.
        let links = search("https://other.github.io/?q=%s", "", "template");
        assert_eq!(links.site_search("https://mine.github.io/", "a"), None);
        let links = search("https://www.example.org/opensearch.xml", "", "opensearch");
        assert_eq!(links.site_search("https://www.example.org/", "a"), None);
        let links = search("https://www.example.org/?q=%s", "", "template");
        assert_eq!(links.site_search("https://www.example.org/", "  "), None);
        assert!(links.is_empty());
    }

    #[test]
    fn tells_addresses_from_searches() {
        for local in
            ["localhost", "localhost:5173", "app.localhost:3000/x", "127.0.0.1:3001", "[::1]:5173", "0.0.0.0:8000"]
        {
            assert_eq!(typed_address(local), Some(format!("http://{local}")));
        }
        assert_eq!(typed_address("localhost.example.com").as_deref(), Some("https://localhost.example.com"));
        assert_eq!(typed_address("192.168.1.1").as_deref(), Some("https://192.168.1.1"));
        assert_eq!(typed_address("example.com").as_deref(), Some("https://example.com"));
        assert_eq!(typed_address("michi:history").as_deref(), Some("michi:history"));
        assert_eq!(typed_address("rust borrow checker"), None);
        assert_eq!(typed_address("wikipedia"), None);
    }

    use super::*;

    const DDG: &str = "https://duckduckgo.com/?q=%s";

    #[test]
    fn reads_addresses_and_searches() {
        assert_eq!(address_for("https://a.org/x", DDG).unwrap(), "https://a.org/x");
        assert_eq!(address_for("wikipedia.org", DDG).unwrap(), "https://wikipedia.org");
        assert_eq!(address_for("localhost:8080/x", DDG).unwrap(), "http://localhost:8080/x");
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
}

thread_local! {
    static RETIRED: RefCell<Vec<Arc<RenderImage>>> = const { RefCell::new(Vec::new()) };
}

/// Hands over an image that's no longer shown, so GPUI frees its texture
/// on the next draw. GPUI keeps every image it has drawn otherwise.
pub fn retire(image: Arc<RenderImage>) {
    RETIRED.with(|retired| retired.borrow_mut().push(image));
}

/// Frees the textures of retired images. Call while drawing.
pub fn free_retired(window: &mut gpui::Window, cx: &mut gpui::App) {
    for image in RETIRED.with(|retired| std::mem::take(&mut *retired.borrow_mut())) {
        cx.drop_image(image, Some(window));
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        if let Some(icon) = self.icon.take() {
            retire(icon);
        }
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
        let value: serde_json::Value = crate::store::load(&path);
        Self { path, sidebar_collapsed: value["sidebar_collapsed"].as_bool().unwrap_or(false) }
    }

    pub fn save(&self) {
        let value = serde_json::json!({ "sidebar_collapsed": self.sidebar_collapsed });
        let _ = crate::store::save(&self.path, &value, "the window settings");
    }
}

/// The open tabs, kept in the profile as `session.json` so they come back
/// after a restart. Pinned tabs have their own file.
pub struct SessionStore {
    path: PathBuf,
    /// What was last written, so unchanged sessions aren't written again.
    written: RefCell<String>,
    /// A hash of what the last save was made from. The session is saved on
    /// every render, so it's only made again when this changes.
    made_from: Cell<u64>,
}

/// A saved session: the open tabs, and which tab was active.
#[derive(Debug, Default, PartialEq)]
pub struct Session {
    pub open: Vec<SavedTab>,
    pub active: Active,
}

/// An open tab as the session file keeps it.
#[derive(Debug, PartialEq)]
pub struct SavedTab {
    pub url: String,
    pub title: String,
    /// Its back and forward history, in base64, as `Page::history` gives
    /// it.
    pub history: Option<Rc<str>>,
    /// When it was last looked at.
    pub seen: Option<SystemTime>,
    /// Its History entry.
    pub entry: Option<i64>,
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
        Self { path: profile_dir.join("session.json"), written: RefCell::default(), made_from: Cell::new(0) }
    }

    pub fn load(&self) -> Session {
        crate::store::load_with(&self.path, |bytes| {
            let text = std::str::from_utf8(bytes).ok()?;
            let session = parse_session(text)?;
            *self.written.borrow_mut() = text.to_string();
            Some(session)
        })
        .unwrap_or_default()
    }

    /// Saves the tabs, if they've changed since the last save.
    pub fn save(&self, tabs: &[Tab], active: u64) {
        let made_from = session_hash(tabs, active);
        if made_from == self.made_from.get() {
            return;
        }
        self.made_from.set(made_from);
        let text = session_json(tabs, active);
        if *self.written.borrow() == text {
            return;
        }
        let result = crate::store::write(&self.path, text.as_bytes());
        crate::store::report("your open tabs", &result);
        if result.is_ok() {
            *self.written.borrow_mut() = text;
        }
    }
}

/// What the session file is made from, hashed.
fn session_hash(tabs: &[Tab], active: u64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    active.hash(&mut hasher);
    for tab in tabs.iter().filter(|tab| !tab.is_private()) {
        let seen = tab.seen.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        (tab.id, &tab.uri, tab.title.as_ref(), tab.pinned.is_some(), tab.history_version, seen, tab.entry)
            .hash(&mut hasher);
    }
    hasher.finish()
}

fn session_json(tabs: &[Tab], active: u64) -> String {
    let open: Vec<&Tab> =
        tabs.iter().filter(|tab| tab.pinned.is_none() && !tab.uri.is_empty() && !tab.is_private()).collect();
    let pinned: Vec<&Tab> = tabs.iter().filter(|tab| tab.pinned.is_some()).collect();
    let active = match (pinned.iter().position(|tab| tab.id == active), open.iter().position(|tab| tab.id == active)) {
        (Some(index), _) => serde_json::json!({ "pinned": index }),
        (_, Some(index)) => serde_json::json!({ "open": index }),
        _ => serde_json::Value::Null,
    };
    let open: Vec<_> = open
        .iter()
        .map(|tab| {
            let mut saved = serde_json::json!({ "url": tab.uri, "title": tab.title.as_ref() });
            if let Ok(seen) = tab.seen.duration_since(SystemTime::UNIX_EPOCH) {
                saved["seen"] = seen.as_secs().into();
            }
            if let Some(entry) = tab.entry {
                saved["entry"] = entry.into();
            }
            if let Some(history) = &tab.saved_history {
                saved["history"] = serde_json::Value::String(history.to_string());
            }
            saved
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({ "open": open, "active": active }))
        .expect("JSON values always serialize")
}

fn parse_session(text: &str) -> Option<Session> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let open = value["open"]
        .as_array()?
        .iter()
        .filter_map(|tab| {
            Some(SavedTab {
                url: tab["url"].as_str()?.to_string(),
                title: tab["title"].as_str().unwrap_or_default().to_string(),
                history: tab["history"].as_str().map(Rc::from),
                seen: tab["seen"].as_u64().map(|secs| SystemTime::UNIX_EPOCH + Duration::from_secs(secs)),
                entry: tab["entry"].as_i64(),
            })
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

    #[test]
    fn finds_icons_too_dark_to_see() {
        let icon = |pixels: &[[u8; 4]]| pixels.iter().flatten().copied().collect::<Vec<u8>>();
        let (black, white, clear, grey) = ([0, 0, 0, 255], [255, 255, 255, 255], [0, 0, 0, 0], [128, 128, 128, 255]);
        // GitHub's: a black mark on nothing.
        assert!(too_dark(&icon(&[black, black, clear, clear])));
        // A white mark on a black tile.
        assert!(!too_dark(&icon(&[black, black, white, white])));
        assert!(!too_dark(&icon(&[white, clear])));
        assert!(!too_dark(&icon(&[grey, grey])));
        assert!(!too_dark(&icon(&[clear, clear])));
    }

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
        let mut tabs = tabs;
        tabs[3].saved_history = Some("aGlzdG9yeQ==".into());
        let seen = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        for tab in &mut tabs {
            tab.seen = seen;
        }
        let session = parse_session(&session_json(&tabs, 4)).unwrap();
        let saved = |url: &str, title: &str, history: Option<&str>| SavedTab {
            url: url.into(),
            title: title.into(),
            history: history.map(Rc::from),
            seen: Some(seen),
            entry: None,
        };
        assert_eq!(
            session.open,
            [saved("https://a.org/", "Title 2", None), saved("https://b.org/", "Title 4", Some("aGlzdG9yeQ=="))]
        );
        assert_eq!(session.active, Active::Open(1));
        assert_eq!(parse_session(&session_json(&tabs, 1)).unwrap().active, Active::Pinned(0));
        assert_eq!(parse_session(&session_json(&tabs, 3)).unwrap().active, Active::None);
    }

    #[test]
    fn keeps_private_tabs_out_of_the_session() {
        let dir = std::env::temp_dir().join(format!("michi-private-{}", std::process::id()));
        let profile = michi_engine::Profile::ephemeral(&dir).unwrap();
        let mut tabs = [tab(1, "https://a.org/", false), tab(2, "https://secret.org/", false)];
        tabs[1].private = Some(profile.private().unwrap());
        assert!(tabs[1].private.as_ref().is_some_and(|private| private.is_private()));
        let text = session_json(&tabs, 2);
        assert!(!text.contains("secret") && !text.contains("Title 2"));
        let session = parse_session(&text).unwrap();
        assert_eq!((session.open.len(), session.active), (1, Active::None));
        // Not even a reason to write the file again.
        let before = session_hash(&tabs, 1);
        tabs[1].uri = "https://secret.org/more".into();
        assert_eq!(session_hash(&tabs, 1), before);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn counts_blocked_requests_for_each_page() {
        let mut blocked = Blocked::default();
        blocked.add("https://a.org/x#top", "https://ads.example/1.js");
        blocked.add("https://a.org/x", "https://track.example/p.gif");
        blocked.add("https://a.org/x", "https://ads.example/2.js");
        assert_eq!(blocked.total(), 3);
        assert_eq!(blocked.hosts[0], ("ads.example".to_string(), 2));
        blocked.add("https://a.org/y", "https://ads.example/1.js");
        assert_eq!(blocked.total(), 1);
    }

    #[test]
    fn lists_hosts_most_first_and_only_so_many() {
        let mut blocked = Blocked::default();
        for host in ["b", "a", "c", "c", "a", "c"] {
            blocked.add("https://p.org/", &format!("https://{host}.example/"));
        }
        let order: Vec<&str> = blocked.hosts.iter().map(|(h, _)| h.as_str()).collect();
        assert_eq!(order, ["c.example", "a.example", "b.example"]);
        for i in 0..1000 {
            blocked.add("https://p.org/", &format!("https://{i}.example/"));
        }
        assert_eq!(blocked.hosts.len(), MOST_HOSTS);
        assert_eq!(blocked.total(), 1006);
    }

    #[test]
    fn reads_unread_counts_from_titles() {
        assert_eq!(unread("(3) Inbox | Proton Mail"), Some(3));
        assert_eq!(unread("Inbox (12) - me@example.org - Gmail"), Some(12));
        assert_eq!(unread("Chat (99+)"), Some(99));
        assert_eq!(unread("Inbox (0)"), None);
        assert_eq!(unread("Rust (programming language)"), None);
        assert_eq!(unread("The use of what is not there"), None);
    }

    #[test]
    fn ages_tabs_after_half_a_day() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let ago = |hours: u64| now - Duration::from_secs(hours * 3600);
        assert_eq!(age(ago(2), now), None);
        assert_eq!(age(ago(20), now).as_deref(), Some("20h"));
        assert_eq!(age(ago(72), now).as_deref(), Some("3d"));
        assert_eq!(age(now + Duration::from_secs(60), now), None);
    }
}
