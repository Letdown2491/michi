//! Bookmarks files: the HTML format every browser imports and exports.
//!
//! Michi has tags rather than folders. On import each folder a bookmark is
//! in gives it a tag, one for each level: a Rust folder inside Dev gives
//! the tags dev and rust. The folders browsers make themselves, such as
//! the bookmarks toolbar, give none. On export the tags go in the `TAGS`
//! attribute, which Firefox and Zen read.

use crate::history::{Bookmark, normal_tag};

/// Folders a browser makes itself, which say nothing about what's in them.
const ROOT_FOLDERS: [&str; 7] = [
    "bookmarks toolbar",
    "bookmarks bar",
    "bookmarks menu",
    "other bookmarks",
    "mobile bookmarks",
    "unsorted bookmarks",
    "favorites bar",
];

/// Reads the bookmarks in a bookmarks file.
pub fn read(html: &str) -> Vec<Bookmark> {
    let mut bookmarks = Vec::new();
    // The folders the reader is in: each one's tag, if it gives one.
    let mut folders: Vec<Option<String>> = Vec::new();
    // A folder named but whose list hasn't opened yet.
    let mut named: Option<Option<String>> = None;
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[1..end];
        let after = &rest[end + 1..];
        let name = tag.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
        match name.as_str() {
            "h3" => {
                let text = after.find('<').map_or(after, |close| &after[..close]);
                let title = decode(text.trim());
                let root = attribute(tag, "personal_toolbar_folder").is_some()
                    || attribute(tag, "unfiled_bookmarks_folder").is_some()
                    || ROOT_FOLDERS.contains(&title.to_lowercase().as_str());
                let tag = normal_tag(&title);
                named = Some((!root && !tag.is_empty()).then_some(tag));
            }
            "dl" => folders.push(named.take().flatten()),
            "/dl" => {
                folders.pop();
            }
            "a" => {
                if let Some(url) = attribute(tag, "href").map(|url| decode(&url))
                    && (url.starts_with("http://") || url.starts_with("https://"))
                {
                    let text = after.find('<').map_or(after, |close| &after[..close]);
                    let mut tags: Vec<String> = folders.iter().flatten().cloned().collect();
                    for extra in attribute(tag, "tags").unwrap_or_default().split(',') {
                        let extra = normal_tag(&decode(extra));
                        if !extra.is_empty() && !tags.contains(&extra) {
                            tags.push(extra);
                        }
                    }
                    let title = decode(text.trim());
                    bookmarks.push(Bookmark {
                        title: if title.is_empty() { url.clone() } else { title },
                        url,
                        added: attribute(tag, "add_date").and_then(|d| d.parse().ok()).unwrap_or(0),
                        tags,
                    });
                }
            }
            _ => {}
        }
        rest = after;
    }
    bookmarks
}

/// Writes bookmarks as a bookmarks file.
pub fn write(bookmarks: &[Bookmark]) -> String {
    let mut out = String::from(
        "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n\
         <META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n\
         <TITLE>Bookmarks</TITLE>\n<H1>Bookmarks</H1>\n<DL><p>\n",
    );
    for bookmark in bookmarks {
        out.push_str(&format!("    <DT><A HREF=\"{}\" ADD_DATE=\"{}\"", encode(&bookmark.url), bookmark.added));
        if !bookmark.tags.is_empty() {
            out.push_str(&format!(" TAGS=\"{}\"", encode(&bookmark.tags.join(","))));
        }
        out.push_str(&format!(">{}</A>\n", encode(&bookmark.title)));
    }
    out.push_str("</DL><p>\n");
    out
}

/// An attribute's value, by its name in any case.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find(name) {
        let start = from + at;
        from = start + name.len();
        let before = lower[..start].chars().next_back();
        if !before.is_some_and(char::is_whitespace) {
            continue;
        }
        let rest = tag[from..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else { continue };
        let rest = rest.trim_start();
        let value = match rest.chars().next() {
            Some(quote @ ('"' | '\'')) => rest[1..].split(quote).next().unwrap_or_default(),
            _ => rest.split_whitespace().next().unwrap_or_default(),
        };
        return Some(value.to_string());
    }
    None
}

fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';').filter(|&end| end <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let ch = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|n| n.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(ch) => {
                out.push(ch);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn encode(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIREFOX: &str = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<META HTTP-EQUIV="Content-Type" CONTENT="text/html; charset=UTF-8">
<TITLE>Bookmarks</TITLE>
<H1>Bookmarks Menu</H1>
<DL><p>
    <DT><H3 ADD_DATE="1" LAST_MODIFIED="2" PERSONAL_TOOLBAR_FOLDER="true">Bookmarks Toolbar</H3>
    <DL><p>
        <DT><A HREF="https://niri.example/wiki" ADD_DATE="1700000000">niri wiki</A>
        <DT><H3>Dev</H3>
        <DL><p>
            <DT><H3>Rust</H3>
            <DL><p>
                <DT><A HREF="https://doc.rust-lang.org/reference/" ADD_DATE="1700000001" TAGS="Reading">The Rust reference</A>
            </DL><p>
            <DT><A HREF="https://lore.kernel.org/" ADD_DATE="1700000002">Mail &amp; archives</A>
        </DL><p>
        <DT><A HREF="place:sort=8">Recent tags</A>
    </DL><p>
    <DT><H3>Other Bookmarks</H3>
    <DL><p>
        <DT><H3>dev</H3>
        <DL><p>
            <DT><A HREF='https://typst.app/'>Typst</A>
        </DL><p>
    </DL><p>
</DL>
"#;

    #[test]
    fn reads_folders_as_tags() {
        let read = read(FIREFOX);
        let found: Vec<(&str, Vec<&str>)> =
            read.iter().map(|b| (b.url.as_str(), b.tags.iter().map(String::as_str).collect())).collect();
        assert_eq!(
            found,
            [
                ("https://niri.example/wiki", vec![]),
                ("https://doc.rust-lang.org/reference/", vec!["dev", "rust", "reading"]),
                ("https://lore.kernel.org/", vec!["dev"]),
                ("https://typst.app/", vec!["dev"]),
            ]
        );
        assert_eq!(read[2].title, "Mail & archives");
        assert_eq!(read[0].added, 1_700_000_000);
    }

    #[test]
    fn writes_what_it_reads() {
        let bookmarks = vec![Bookmark {
            url: "https://a.org/?x=1&y=\"2\"".into(),
            title: "A <b> & c".into(),
            added: 5,
            tags: vec!["dev".into(), "rust".into()],
        }];
        assert_eq!(read(&write(&bookmarks)), bookmarks);
    }
}
