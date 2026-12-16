//! The feed view: an RSS, Atom or JSON feed opened in a tab shows as a list
//! of its stories, rather than as WebKit's tree of XML or a wall of JSON.
//! It works like the reading view: a script in a world of Michi's own reads
//! the feed, and Michi shows a page of its own making in its place. Only the
//! feed's text and the addresses of its links and pictures reach that page,
//! never its HTML, and the page's policy lets nothing run.

use gpui::Context;
use serde::Deserialize;

use super::Browser;
use super::reader::escape;

/// Reads the feed the tab shows, whichever of the three kinds it is.
const FEED_SCRIPT: &str = r#"
(() => {
  const clean = (s) => (s || "").replace(/\s+/g, " ").trim();
  const web = (u, base) => { if (!u || typeof u !== "string") return ""; try { const url = new URL(u, base); return /^https?:$/.test(url.protocol) ? url.href : ""; } catch { return ""; } };
  // Feeds carry HTML as text; only its words are kept.
  const words = (html) => clean(new DOMParser().parseFromString(html || "", "text/html").body?.textContent || "");
  // Without a picture of its own, a story takes the first in its text that
  // isn't a share button, an icon or a tracking pixel.
  const firstImage = (html, base) => {
    const small = (img) => ["width", "height"].some((side) => { const n = parseInt(img.getAttribute(side), 10); return n > 0 && n < 120; });
    const chrome = /(share|tweet|twitter|facebook|linkedin|feedburner|pixel|spacer|icon|badge|button|logo|emoji|gravatar|avatar)/i;
    for (const img of new DOMParser().parseFromString(html || "", "text/html").querySelectorAll("img[src]")) {
      const src = img.getAttribute("src");
      if (!small(img) && !chrome.test(src)) return web(src, base);
    }
    return "";
  };
  const shorten = (text) => text.length <= 320 ? text : text.slice(0, 320).replace(/\s+\S*$/, "") + "…";
  const when = (text) => {
    const date = new Date(clean(text));
    return isNaN(date) ? "" : new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" }).format(date);
  };
  const base = location.href;

  if (/json/i.test(document.contentType)) {
    // JSON is always UTF-8, but served without a charset WebKit reads it as
    // Windows-1252; its bytes are put back together and read again.
    let source = document.body?.textContent || "";
    if (document.characterSet.toLowerCase() !== "utf-8") {
      const back = { 0x20ac: 0x80, 0x201a: 0x82, 0x192: 0x83, 0x201e: 0x84, 0x2026: 0x85, 0x2020: 0x86, 0x2021: 0x87, 0x2c6: 0x88,
        0x2030: 0x89, 0x160: 0x8a, 0x2039: 0x8b, 0x152: 0x8c, 0x17d: 0x8e, 0x2018: 0x91, 0x2019: 0x92, 0x201c: 0x93, 0x201d: 0x94,
        0x2022: 0x95, 0x2013: 0x96, 0x2014: 0x97, 0x2dc: 0x98, 0x2122: 0x99, 0x161: 0x9a, 0x203a: 0x9b, 0x153: 0x9c, 0x17e: 0x9e, 0x178: 0x9f };
      const bytes = Uint8Array.from(source, (c) => { const n = c.charCodeAt(0); return n < 0x100 ? n : back[n] ?? 0x3f; });
      source = new TextDecoder("utf-8").decode(bytes);
    }
    const feed = JSON.parse(source);
    const home = web(feed.home_page_url, base);
    return {
      title: clean(feed.title), link: home, about: clean(feed.description),
      items: (Array.isArray(feed.items) ? feed.items : []).slice(0, 100).map((item) => {
        const html = item.content_html || "";
        return {
          title: clean(item.title), url: web(item.url || item.external_url, home || base),
          when: when(item.date_published || item.date_modified),
          author: clean((item.authors || [item.author]).filter(Boolean).map((a) => a.name).join(", ")),
          summary: shorten(clean(item.summary) || clean(item.content_text) || words(html)),
          image: web(item.image || item.banner_image, base) || firstImage(html, base),
        };
      }),
    };
  }

  const root = document.documentElement;
  const atom = root.localName === "feed";
  // Elements by local name, so namespace prefixes don't matter.
  const all = (node, name) => Array.from(node.getElementsByTagNameNS("*", name));
  const child = (node, name) => Array.from(node.children).find((e) => e.localName === name);
  // The first of the named children with any text, in the order named: an
  // RSS channel's <link> can follow an empty <atom:link>.
  const text = (node, ...names) => {
    if (!node) return "";
    for (const name of names) for (const e of Array.from(node.children)) if (e.localName === name && clean(e.textContent)) return e.textContent;
    return "";
  };
  const atomLink = (node) => {
    const links = Array.from(node.children).filter((e) => e.localName === "link");
    const link = links.find((e) => (e.getAttribute("rel") || "alternate") === "alternate") || links[0];
    return link ? web(link.getAttribute("href"), base) : "";
  };
  const picture = (node, html) => {
    for (const e of Array.from(node.children)) {
      const url = e.getAttribute("url") || e.getAttribute("href");
      if (!url) continue;
      const type = (e.getAttribute("type") || "").toLowerCase(), medium = e.getAttribute("medium") || "";
      if (e.localName === "thumbnail" || (e.localName === "content" && (medium === "image" || type.startsWith("image/")))
        || (e.localName === "enclosure" && type.startsWith("image/")) || (e.localName === "image" && e.prefix === "itunes")) {
        return web(url, base);
      }
      if (e.localName === "group") { const inner = picture(e, ""); if (inner) return inner; }
    }
    return firstImage(html, base);
  };
  const channel = atom ? root : (child(root, "channel") || root);
  const items = (atom ? all(root, "entry") : all(root, "item")).slice(0, 100);
  return {
    title: clean(text(channel, "title")),
    link: atom ? atomLink(root) : web(text(channel, "link"), base),
    about: words(text(channel, "subtitle", "description")),
    items: items.map((item) => {
      const html = text(item, "encoded", "content", "summary", "description");
      // RSS gives authors as an email address, often with the name after it.
      const author = atom ? text(child(item, "author"), "name")
        : text(item, "creator", "author").replace(/^\s*\S+@\S+\s*(?:\((.*)\))?\s*$/, "$1");
      return {
        title: words(text(item, "title")),
        url: atom ? atomLink(item) : web(text(item, "link") || text(item, "guid"), base),
        when: when(text(item, "published", "updated", "pubDate", "date")),
        author: clean(author),
        summary: shorten(words(text(item, "summary", "description")) || words(html)),
        image: picture(item, html),
      };
    }),
  };
})()"#;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Feed {
    title: String,
    link: String,
    about: String,
    items: Vec<Item>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Item {
    title: String,
    url: String,
    when: String,
    author: String,
    summary: String,
    image: String,
}

/// Only addresses on the web reach the page; the script checks too.
fn web(url: &str) -> Option<&str> {
    (url.starts_with("https://") || url.starts_with("http://")).then_some(url)
}

/// The feed view's page. Every piece of the feed in it is escaped text or
/// a web address, and the page's policy lets nothing run and loads only
/// pictures.
fn feed_page(feed: &Feed, font: &str) -> String {
    let title = if feed.title.is_empty() { "Feed".to_string() } else { escape(&feed.title) };
    let site = web(&feed.link).map_or(String::new(), |link| {
        let host = michi_engine::url::host(link).unwrap_or_default();
        format!("<a class=\"site\" href=\"{}\">{}</a>", escape(link), escape(&host))
    });
    let about =
        if feed.about.is_empty() { String::new() } else { format!("<p class=\"about\">{}</p>", escape(&feed.about)) };
    let mut stories = String::new();
    for item in &feed.items {
        let heading = if item.title.is_empty() { &item.summary } else { &item.title };
        if heading.is_empty() {
            continue;
        }
        let heading = match web(&item.url) {
            Some(url) => format!("<a href=\"{}\">{}</a>", escape(url), escape(heading)),
            None => escape(heading),
        };
        let meta = [item.when.as_str(), item.author.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .map(escape)
            .collect::<Vec<_>>()
            .join(" · ");
        let meta = if meta.is_empty() { String::new() } else { format!("<div class=\"meta\">{meta}</div>") };
        let summary = if item.title.is_empty() || item.summary.is_empty() {
            String::new()
        } else {
            format!("<p>{}</p>", escape(&item.summary))
        };
        let image = web(&item.image)
            .map_or(String::new(), |src| format!("<img src=\"{}\" alt=\"\" loading=\"lazy\">", escape(src)));
        stories.push_str(&format!("<li>{image}<div><h2>{heading}</h2>{meta}{summary}</div></li>\n"));
    }
    if stories.is_empty() {
        stories.push_str("<li class=\"empty\">This feed has no stories right now.</li>");
    }
    format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src * data:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'">
<meta name="referrer" content="no-referrer">
<meta name="viewport" content="width=device-width">
<meta name="michi-feed-view" content="">
<title>{title}</title>
<style>
:root {{ color-scheme: light dark; --text: #26231f; --muted: #6f6a62; --edge: #e4dfd6; --link: #9c4221; --bg: #faf8f4; }}
@media (prefers-color-scheme: dark) {{
  :root {{ --text: #e8e4dc; --muted: #a39d93; --edge: #3a3631; --link: #f0a37f; --bg: #1c1a17; }}
}}
html {{ background: var(--bg); color: var(--text); }}
body {{ margin: 0; padding: 56px 24px 96px; font: 1rem/1.55 system-ui, sans-serif; }}
main {{ max-width: 46em; margin: 0 auto; }}
header {{ margin-bottom: 1.5em; padding-bottom: 1.2em; border-bottom: 1px solid var(--edge); }}
h1 {{ font: 2em/1.2 {font}; margin: 0 0 0.3em; }}
.site {{ color: var(--muted); font-size: 0.85em; }}
.about {{ color: var(--muted); margin: 0.6em 0 0; }}
ul {{ list-style: none; margin: 0; padding: 0; }}
li {{ display: flex; gap: 1.2em; padding: 1.3em 0; border-bottom: 1px solid var(--edge); }}
li img {{ flex: none; width: 9em; height: 6em; object-fit: cover; border-radius: 6px; }}
h2 {{ font: 1.25em/1.3 {font}; margin: 0 0 0.3em; }}
h2 a {{ color: var(--text); text-decoration: none; }}
h2 a:hover {{ color: var(--link); text-decoration: underline; }}
a {{ color: var(--link); }}
.meta {{ color: var(--muted); font-size: 0.8em; margin-bottom: 0.4em; }}
li p {{ margin: 0; }}
.empty {{ color: var(--muted); }}
@media (max-width: 34em) {{ li {{ flex-direction: column; }} li img {{ width: 100%; height: 10em; }} }}
</style>
</head>
<body>
<main>
<header><h1>{title}</h1>{site}{about}</header>
<ul>
{stories}</ul>
</main>
</body>
</html>
"#
    )
}

impl Browser {
    /// Shows the tab's feed as a list of its stories.
    pub(super) fn show_feed(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(tab) = self.tab(id) else { return };
        let Some(page) = tab.page.clone() else { return };
        let uri = tab.uri.clone();
        let (tx, rx) = async_channel::bounded(1);
        page.evaluate(FEED_SCRIPT, Some("michi-reader"), false, move |result| {
            tx.try_send(result).ok();
        });
        cx.spawn(async move |browser, cx| {
            let Ok(Ok(json)) = rx.recv().await else { return };
            let Ok(feed) = serde_json::from_str::<Feed>(&json) else { return };
            browser
                .update(cx, |browser, cx| {
                    // Not if the reader has gone on to another page.
                    let Some(tab) = browser.tab_mut(id).filter(|tab| tab.uri == uri && !tab.loading) else { return };
                    let Some(page) = tab.page.clone() else { return };
                    let font = crate::settings::get(cx).reading_font.css();
                    tab.reading = Some(uri.clone());
                    tab.reading_load = true;
                    page.show_html(&feed_page(&feed, font), &uri);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_page() {
        let feed = Feed {
            title: "News <&> views".into(),
            link: "https://news.example/".into(),
            about: "All of it".into(),
            items: vec![
                Item {
                    title: "A \"story\"".into(),
                    url: "https://news.example/1?a=1&b=2".into(),
                    when: "15 Dec 2026, 10:00".into(),
                    author: "A. Writer".into(),
                    summary: "<script>alert(1)</script>".into(),
                    image: "https://news.example/1.jpg".into(),
                },
                Item {
                    title: "Not on the web".into(),
                    url: "javascript:alert(1)".into(),
                    image: "data:x".into(),
                    ..Default::default()
                },
                Item::default(),
            ],
        };
        let html = feed_page(&feed, "serif");
        assert!(html.contains("<h1>News &lt;&amp;&gt; views</h1>"));
        assert!(html.contains("<a class=\"site\" href=\"https://news.example/\">news.example</a>"));
        assert!(html.contains("<a href=\"https://news.example/1?a=1&amp;b=2\">A &quot;story&quot;</a>"));
        assert!(html.contains("15 Dec 2026, 10:00 · A. Writer"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("<img src=\"https://news.example/1.jpg\""));
        assert!(html.contains("<h2>Not on the web</h2>"));
        assert!(!html.contains("javascript:") && !html.contains("data:x"));
        assert_eq!(html.matches("<li>").count(), 2);
        assert!(html.contains("default-src 'none'"));
        let empty = feed_page(&Feed::default(), "serif");
        assert!(empty.contains("<title>Feed</title>") && empty.contains("no stories right now"));
    }
}
