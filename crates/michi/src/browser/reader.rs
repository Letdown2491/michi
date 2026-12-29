//! The reading view: the article alone, in clean text, picked out of the
//! page by Mozilla's Readability in a script world of Michi's own. It ends
//! with the page's next page, and going there keeps reading, so a series
//! reads as one.

use gpui::{Context, Window};
use serde::Deserialize;

use super::{Browser, ToggleReading};

/// Picks the article out of a copy of the page, so the page itself is
/// untouched.
const READER_SCRIPT: &str = concat!(
    include_str!("../../assets/reader/Readability.js"),
    r#"
(() => {
  const article = new Readability(document.cloneNode(true)).parse();
  if (!article || !article.content) return null;
  return {
    title: article.title || document.title || "",
    byline: article.byline || "",
    site: article.siteName || "",
    lang: article.lang || document.documentElement.lang || "",
    dir: article.dir || "",
    content: article.content,
  };
})()"#
);

/// What Readability found.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Article {
    title: String,
    byline: String,
    site: String,
    lang: String,
    dir: String,
    content: String,
}

/// How the reading view looks, from Settings.
struct Look {
    font: &'static str,
    width: u32,
}

/// The page next in the series, offered at the end.
struct Next<'a> {
    url: &'a str,
    title: &'a str,
}

pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// The reading view's page. Readability has already taken scripts out of
/// the article; the page's policy stops anything else from running, and
/// lets it load only images and media.
fn page(article: &Article, next: Option<Next>, look: &Look) -> String {
    let attribute = |name: &str, value: &str| {
        let ok = !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        if ok { format!(" {name}=\"{value}\"") } else { String::new() }
    };
    let about = [article.site.as_str(), article.byline.as_str()]
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .map(|part| escape(part.trim()))
        .collect::<Vec<_>>()
        .join(" · ");
    let next = next.map_or(String::new(), |next| {
        let title = if next.title.trim().is_empty() { "Next page".to_string() } else { escape(next.title.trim()) };
        format!("<nav class=\"next\"><a href=\"{}\"><span>Next page</span>{title}</a></nav>", escape(next.url))
    });
    format!(
        r#"<!doctype html>
<html{lang}{dir}>
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src * data:; media-src *; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'">
<meta name="referrer" content="no-referrer">
<meta name="viewport" content="width=device-width">
<meta name="michi-reading-view" content="">
<title>{title}</title>
<style>
:root {{ color-scheme: light dark; --text: #26231f; --muted: #6f6a62; --edge: #e4dfd6; --link: #9c4221; --bg: #faf8f4; }}
@media (prefers-color-scheme: dark) {{
  :root {{ --text: #e8e4dc; --muted: #a39d93; --edge: #3a3631; --link: #f0a37f; --bg: #1c1a17; }}
}}
html {{ background: var(--bg); color: var(--text); }}
body {{ margin: 0; padding: 56px 24px 96px; font: 1.2rem/1.65 {font}; }}
main {{ max-width: {width}em; margin: 0 auto; }}
header {{ margin-bottom: 2.5em; padding-bottom: 1.2em; border-bottom: 1px solid var(--edge); }}
h1 {{ font-size: 2em; line-height: 1.2; margin: 0 0 0.4em; }}
.about {{ color: var(--muted); font: 0.8em/1.4 system-ui, sans-serif; }}
h2, h3, h4 {{ line-height: 1.3; margin: 1.8em 0 0.6em; }}
p, ul, ol, blockquote, pre, figure, table {{ margin: 0 0 1.1em; }}
a {{ color: var(--link); }}
img, video, svg {{ max-width: 100%; height: auto; }}
figure {{ margin-left: 0; margin-right: 0; }}
figcaption {{ color: var(--muted); font-size: 0.8em; margin-top: 0.4em; }}
blockquote {{ margin-left: 0; padding-left: 1em; border-left: 3px solid var(--edge); color: var(--muted); }}
pre, code {{ font-family: "Noto Sans Mono", ui-monospace, monospace; font-size: 0.85em; }}
pre {{ overflow-x: auto; padding: 0.8em; border: 1px solid var(--edge); border-radius: 6px; }}
table {{ border-collapse: collapse; font-size: 0.9em; }}
td, th {{ border: 1px solid var(--edge); padding: 0.3em 0.6em; }}
.next {{ margin-top: 3em; padding-top: 1.5em; border-top: 1px solid var(--edge); }}
.next a {{ display: block; text-decoration: none; font-size: 1.1em; }}
.next span {{ display: block; color: var(--muted); font: 0.7em/1.6 system-ui, sans-serif; text-transform: uppercase; letter-spacing: 0.06em; }}
</style>
</head>
<body>
<main>
<header><h1>{title}</h1>{about}</header>
<article>{content}</article>
{next}
</main>
</body>
</html>
"#,
        lang = attribute("lang", &article.lang),
        dir = attribute("dir", &article.dir),
        title = escape(article.title.trim()),
        about = if about.is_empty() { String::new() } else { format!("<div class=\"about\">{about}</div>") },
        content = article.content,
        font = look.font,
        width = look.width,
    )
}

impl Browser {
    /// Turns the reading view on for the page shown, or off again.
    /// The site is remembered either way, once the view shows: its articles
    /// open in the reading view from now on, or no longer do.
    pub(super) fn toggle_reading(&mut self, _: &ToggleReading, _: &mut Window, cx: &mut Context<Self>) {
        let id = self.active;
        let Some(tab) = self.tab_mut(id) else { return };
        let host = michi_engine::url::host(tab.reading.as_deref().unwrap_or(&tab.uri));
        if let Some(uri) = tab.reading.take() {
            tab.read_next = None;
            if let Some(page) = tab.page.clone() {
                page.load_uri(&uri);
            }
            // A feed's source is shown only this once.
            if let Some(host) = host.filter(|_| !tab.links.feed && !tab.is_private()) {
                crate::sites::update(cx, |sites| sites.set_reading(&host, false));
            }
            cx.notify();
            return;
        }
        if tab.links.feed {
            self.show_feed(id, cx);
        } else if tab.links.article {
            self.read(id, true, cx);
        }
    }

    /// Shows the tab's page in the reading view. Asked for by hand, it also
    /// remembers the site, and says so when there's no article to show.
    pub(super) fn read(&mut self, id: u64, asked: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tab(id) else { return };
        let Some(page) = tab.page.clone() else { return };
        let uri = tab.uri.clone();
        let next = tab.links.next.clone();
        let (tx, rx) = async_channel::bounded(1);
        page.evaluate(READER_SCRIPT, Some("michi-reader"), false, move |result| {
            tx.try_send(result).ok();
        });
        cx.spawn(async move |browser, cx| {
            let article = match rx.recv().await {
                Ok(Ok(json)) => serde_json::from_str::<Option<Article>>(&json).ok().flatten(),
                _ => None,
            };
            browser
                .update(cx, |browser, cx| {
                    // Not if the reader has gone on to another page.
                    let Some(tab) = browser.tab_mut(id).filter(|tab| tab.uri == uri && !tab.loading) else { return };
                    let Some(article) = article else {
                        if asked {
                            crate::store::tell("Michi couldn't find an article on this page to show.".into());
                            cx.notify();
                        }
                        return;
                    };
                    let Some(page) = tab.page.clone() else { return };
                    if asked
                        && !tab.is_private()
                        && let Some(host) = michi_engine::url::host(&uri)
                    {
                        crate::sites::update(cx, |sites| sites.set_reading(&host, true));
                    }
                    let settings = crate::settings::get(cx);
                    let look = Look { font: settings.reading_font.css(), width: settings.reading_width.ems() };
                    let html = page_html(&article, next.as_ref(), &look);
                    tab.reading = Some(uri.clone());
                    tab.reading_load = true;
                    tab.read_next = next.map(|next| next.url);
                    page.show_html(&html, &uri);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// Once a page's links are read: an article opens in the reading view
    /// when it's the next page of one read there, or on a site whose
    /// articles open there, which also brings Back to it there. A feed
    /// always opens in the feed view.
    pub(super) fn keep_reading(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(tab) = self.tab_mut(id) else { return };
        if tab.links.feed {
            if tab.reading.is_none() {
                self.show_feed(id, cx);
            }
            return;
        }
        let next = tab.read_next.take();
        if tab.reading.is_some() || !tab.links.article {
            return;
        }
        let site_reads = michi_engine::url::host(&tab.uri).is_some_and(|host| crate::sites::get(cx).reads(&host));
        if next.as_deref() == Some(tab.uri.as_str()) || site_reads {
            self.read(id, false, cx);
        }
    }
}

fn page_html(article: &Article, next: Option<&crate::tabs::Link>, look: &Look) -> String {
    page(article, next.map(|link| Next { url: &link.url, title: &link.title }), look)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_page() {
        let article = Article {
            title: "Tea <and> \"you\"".into(),
            byline: "A. Writer".into(),
            site: "Slow Web".into(),
            lang: "en-GB".into(),
            dir: "ltr\" onload=\"x".into(),
            content: "<p>Leaves.</p>".into(),
        };
        let look = Look { font: "serif", width: 30 };
        let html = page(&article, Some(Next { url: "https://a.example/2?a=1&b=2", title: "" }), &look);
        assert!(html.contains("max-width: 30em"));
        assert!(html.contains("<html lang=\"en-GB\">"));
        assert!(html.contains("<h1>Tea &lt;and&gt; &quot;you&quot;</h1>"));
        assert!(html.contains("Slow Web · A. Writer"));
        assert!(html.contains("<article><p>Leaves.</p></article>"));
        assert!(html.contains("href=\"https://a.example/2?a=1&amp;b=2\"><span>Next page</span>Next page</a>"));
        assert!(html.contains("default-src 'none'"));
        let html = page(&Article { content: "<p>x</p>".into(), ..Default::default() }, None, &look);
        assert!(!html.contains("class=\"next\"") && !html.contains("class=\"about\""));
    }
}
