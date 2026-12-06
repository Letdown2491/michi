//! History and bookmarks, kept in the profile as `history.sqlite`.
//!
//! An entry is one tab's trail: the pages read in it, newest last, with
//! the tab's back and forward history so it can come back as it was.
//! Entries go once nobody has come back to them for [`KEPT_FOR`]. A
//! bookmark is an entry of its own that stays, for one page.
//!
//! Page text is indexed for search, on this device only, in an index that
//! keeps no copy of the text itself.

use std::path::Path;
use std::time::{Duration, SystemTime};

use rusqlite::{Connection, OptionalExtension, params};

/// How long an entry nobody comes back to stays.
pub const KEPT_FOR: Duration = Duration::from_secs(90 * 24 * 60 * 60);

/// The most pages an entry remembers; older ones go first.
const MOST_PAGES: i64 = 50;

/// The most page text indexed for one page, in characters.
pub const MOST_TEXT: usize = 20_000;

const SCHEMA: &str = "
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS entries (
    id INTEGER PRIMARY KEY,
    started INTEGER NOT NULL,
    visited INTEGER NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    site TEXT NOT NULL,
    kept INTEGER NOT NULL DEFAULT 0,
    name TEXT,
    settled INTEGER NOT NULL DEFAULT 0,
    history BLOB
);
CREATE INDEX IF NOT EXISTS entries_visited ON entries (visited);
CREATE INDEX IF NOT EXISTS entries_url ON entries (url);
CREATE TABLE IF NOT EXISTS pages (
    id INTEGER PRIMARY KEY,
    entry INTEGER NOT NULL REFERENCES entries (id) ON DELETE CASCADE,
    at INTEGER NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS pages_entry ON pages (entry);
CREATE TABLE IF NOT EXISTS tags (
    entry INTEGER NOT NULL REFERENCES entries (id) ON DELETE CASCADE,
    tag TEXT NOT NULL,
    PRIMARY KEY (entry, tag)
);
CREATE VIRTUAL TABLE IF NOT EXISTS text USING fts5 (body, content = '', contentless_delete = 1);
CREATE TRIGGER IF NOT EXISTS pages_text AFTER DELETE ON pages BEGIN
    DELETE FROM text WHERE rowid = old.id;
END;
";

/// One entry, as the History screen and the address panel show it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: i64,
    pub started: i64,
    /// When it was last visited, in seconds since 1970.
    pub visited: i64,
    /// Its page: the last one read in it.
    pub url: String,
    /// The page's title, or the name given to the bookmark.
    pub title: String,
    pub site: String,
    pub kept: bool,
    /// Whether its tab settled into History rather than being closed.
    pub settled: bool,
    pub pages: u32,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub id: i64,
    pub at: i64,
    pub url: String,
    pub title: String,
}

/// A page read, as History lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Visit {
    pub page: Page,
    /// The tab's entry, and when it was last visited, which is when it
    /// goes from.
    pub entry: i64,
    pub entry_visited: i64,
}

/// What to list.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    /// Words to search titles, addresses and page text for.
    pub query: String,
    pub kept_only: bool,
    pub tag: Option<String>,
    pub limit: usize,
}

/// A bookmark to import or export.
#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    /// When it was added, in seconds since 1970.
    pub added: i64,
    pub tags: Vec<String>,
}

pub struct History {
    db: Connection,
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

impl History {
    pub fn open(profile_dir: &Path) -> rusqlite::Result<Self> {
        let db = Connection::open(profile_dir.join("history.sqlite"))?;
        // A little less safe on power loss, a lot less writing to disk.
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        Self::with(db)
    }

    /// A History kept in memory only, for when the file can't be opened.
    pub fn in_memory() -> Self {
        Self::with(Connection::open_in_memory().expect("SQLite can always open memory")).expect("the schema is valid")
    }

    fn with(db: Connection) -> rusqlite::Result<Self> {
        db.execute_batch(SCHEMA)?;
        let history = Self { db };
        history.migrate()?;
        Ok(history)
    }

    /// Brings a History file from an earlier version up to date.
    fn migrate(&self) -> rusqlite::Result<()> {
        let version: i64 = self.db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < 1 {
            // Bookmarks were tabs' entries, marked to stay. Each becomes a
            // bookmark of its own for its page, and the tab's entry fades
            // like any other.
            self.db.execute_batch("BEGIN")?;
            let marked: Vec<i64> = {
                let mut query = self.db.prepare(
                    "SELECT id FROM entries e WHERE kept = 1 AND (SELECT count(*) FROM pages WHERE entry = e.id) > 1",
                )?;
                query.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
            };
            for id in marked {
                self.db.execute(
                    "INSERT INTO entries (started, visited, url, title, site, kept, name)
                     SELECT visited, visited, url, title, site, 1, name FROM entries WHERE id = ?1",
                    [id],
                )?;
                let bookmark = self.db.last_insert_rowid();
                self.db.execute(
                    "INSERT INTO pages (entry, at, url, title) SELECT ?2, visited, url, title FROM entries WHERE id = ?1",
                    params![id, bookmark],
                )?;
                self.db.execute("UPDATE tags SET entry = ?2 WHERE entry = ?1", params![id, bookmark])?;
                self.db.execute("UPDATE entries SET kept = 0, name = NULL WHERE id = ?1", [id])?;
            }
            self.db.execute_batch("PRAGMA user_version = 1; COMMIT")?;
        }
        Ok(())
    }

    /// Notes a visit to `url` in the tab whose entry is `entry`, if it has
    /// one. Gives the entry and the page: a new entry when the tab has
    /// none, or its entry has gone.
    pub fn visit(&self, entry: Option<i64>, url: &str, title: &str, at: i64) -> rusqlite::Result<(i64, i64)> {
        let site = michi_engine::url::site_of(url).unwrap_or_default();
        let entry = match entry.filter(|&id| self.is_open_entry(id)) {
            Some(id) => id,
            None => {
                self.db.execute(
                    "INSERT INTO entries (started, visited, url, title, site) VALUES (?1, ?1, ?2, ?3, ?4)",
                    params![at, url, title, site],
                )?;
                self.db.last_insert_rowid()
            }
        };
        let last: Option<(i64, String)> = self
            .db
            .query_row("SELECT id, url FROM pages WHERE entry = ?1 ORDER BY id DESC LIMIT 1", [entry], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let page = match last {
            Some((id, last_url)) if last_url == url => {
                self.db.execute("UPDATE pages SET at = ?2, title = ?3 WHERE id = ?1", params![id, at, title])?;
                id
            }
            _ => {
                self.db.execute(
                    "INSERT INTO pages (entry, at, url, title) VALUES (?1, ?2, ?3, ?4)",
                    params![entry, at, url, title],
                )?;
                let id = self.db.last_insert_rowid();
                self.db.execute(
                    "DELETE FROM pages WHERE entry = ?1 AND id NOT IN
                     (SELECT id FROM pages WHERE entry = ?1 ORDER BY id DESC LIMIT ?2)",
                    params![entry, MOST_PAGES],
                )?;
                id
            }
        };
        self.db.execute(
            "UPDATE entries SET visited = ?2, url = ?3, title = ?4, site = ?5, settled = 0 WHERE id = ?1",
            params![entry, at, url, title, site],
        )?;
        Ok((entry, page))
    }

    /// Whether a visit may join `entry`: it exists and isn't a bookmark.
    fn is_open_entry(&self, id: i64) -> bool {
        self.db
            .query_row("SELECT kept FROM entries WHERE id = ?1", [id], |r| r.get::<_, bool>(0))
            .is_ok_and(|kept| !kept)
    }

    /// A page's title, which often comes after its address.
    pub fn retitle(&self, entry: i64, page: i64, title: &str) -> rusqlite::Result<()> {
        self.db.execute("UPDATE pages SET title = ?2 WHERE id = ?1", params![page, title])?;
        self.db.execute(
            "UPDATE entries SET title = ?2 WHERE id = ?1 AND kept = 0 AND name IS NULL",
            params![entry, title],
        )?;
        Ok(())
    }

    /// Indexes a page's text for search.
    pub fn set_text(&self, page: i64, text: &str) -> rusqlite::Result<()> {
        let text: String = text.chars().take(MOST_TEXT).collect();
        self.db.execute("DELETE FROM text WHERE rowid = ?1", [page])?;
        self.db.execute("INSERT INTO text (rowid, body) VALUES (?1, ?2)", params![page, text])?;
        Ok(())
    }

    /// Keeps a tab's back and forward history with its entry, for when it
    /// comes back.
    pub fn set_tab_history(&self, entry: i64, history: Option<&[u8]>) -> rusqlite::Result<()> {
        self.db.execute("UPDATE entries SET history = ?2 WHERE id = ?1", params![entry, history])?;
        Ok(())
    }

    pub fn tab_history(&self, entry: i64) -> Option<Vec<u8>> {
        self.db.query_row("SELECT history FROM entries WHERE id = ?1", [entry], |r| r.get(0)).ok().flatten()
    }

    /// Marks an entry as a tab that settled into History by itself.
    pub fn settle(&self, entry: i64) -> rusqlite::Result<()> {
        self.db.execute("UPDATE entries SET settled = 1 WHERE id = ?1", [entry])?;
        Ok(())
    }

    /// How many tabs settled into History since `since`.
    pub fn settled_since(&self, since: i64) -> u32 {
        self.db
            .query_row("SELECT count(*) FROM entries WHERE settled = 1 AND visited >= ?1", [since], |r| r.get(0))
            .unwrap_or(0)
    }

    pub fn entry(&self, id: i64) -> Option<Entry> {
        self.entries_where("e.id = ?1", params![id], 1).ok()?.pop()
    }

    /// The bookmark for `url`, if it has one.
    pub fn bookmark_for(&self, url: &str) -> Option<i64> {
        self.db
            .query_row("SELECT id FROM entries WHERE kept = 1 AND url = ?1 ORDER BY id LIMIT 1", [url], |r| r.get(0))
            .ok()
    }

    /// Bookmarks a page, or gives its bookmark if it has one.
    pub fn bookmark(&self, url: &str, title: &str, at: i64) -> rusqlite::Result<i64> {
        if let Some(id) = self.bookmark_for(url) {
            return Ok(id);
        }
        let site = michi_engine::url::site_of(url).unwrap_or_default();
        self.db.execute(
            "INSERT INTO entries (started, visited, url, title, site, kept) VALUES (?1, ?1, ?2, ?3, ?4, 1)",
            params![at, url, title, site],
        )?;
        let id = self.db.last_insert_rowid();
        self.db.execute(
            "INSERT INTO pages (entry, at, url, title) VALUES (?1, ?2, ?3, ?4)",
            params![id, at, url, title],
        )?;
        Ok(id)
    }

    /// Removes a bookmark. The page's visits stay in History.
    pub fn unbookmark(&self, bookmark: i64) -> rusqlite::Result<()> {
        self.db.execute("DELETE FROM entries WHERE id = ?1 AND kept = 1", [bookmark])?;
        Ok(())
    }

    /// The addresses of every bookmarked page.
    pub fn bookmarked(&self) -> std::collections::HashSet<String> {
        let Ok(mut query) = self.db.prepare("SELECT url FROM entries WHERE kept = 1") else {
            return Default::default();
        };
        query.query_map([], |r| r.get(0)).map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default()
    }

    /// Pages read, for History: the newest tabs first, and each tab's pages
    /// newest first. With words, only the pages whose title, address or
    /// text has them all.
    pub fn visits(&self, query: &str, limit: usize) -> Vec<Visit> {
        let mut clauses = vec!["e.kept = 0".to_string()];
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        for word in query.split_whitespace().take(8) {
            values.push(format!("%{}%", word.replace(['%', '_'], "")).into());
            let like = values.len();
            values.push(fts_word(word).into());
            let text = values.len();
            clauses.push(format!(
                "(p.title LIKE ?{like} OR p.url LIKE ?{like} OR p.id IN (SELECT rowid FROM text WHERE text MATCH ?{text}))"
            ));
        }
        let sql = format!(
            "SELECT p.id, p.at, p.url, p.title, e.id, e.visited FROM pages p JOIN entries e ON e.id = p.entry
             WHERE {} ORDER BY e.visited DESC, e.id DESC, p.id DESC LIMIT {limit}",
            clauses.join(" AND ")
        );
        let Ok(mut statement) = self.db.prepare(&sql) else { return Vec::new() };
        statement
            .query_map(rusqlite::params_from_iter(values), |r| {
                Ok(Visit {
                    page: Page { id: r.get(0)?, at: r.get(1)?, url: r.get(2)?, title: r.get(3)? },
                    entry: r.get(4)?,
                    entry_visited: r.get(5)?,
                })
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    /// Names a bookmark; an empty name gives it its page's title again.
    pub fn set_name(&self, entry: i64, name: &str) -> rusqlite::Result<()> {
        let name = name.trim();
        if name.is_empty() {
            self.db.execute(
                "UPDATE entries SET name = NULL,
                 title = coalesce((SELECT title FROM pages WHERE entry = ?1 ORDER BY id DESC LIMIT 1), title)
                 WHERE id = ?1",
                [entry],
            )?;
        } else {
            self.db.execute("UPDATE entries SET name = ?2, title = ?2 WHERE id = ?1", params![entry, name])?;
        }
        Ok(())
    }

    pub fn add_tag(&self, entry: i64, tag: &str) -> rusqlite::Result<()> {
        let tag = normal_tag(tag);
        if !tag.is_empty() {
            self.db.execute("INSERT OR IGNORE INTO tags (entry, tag) VALUES (?1, ?2)", params![entry, tag])?;
        }
        Ok(())
    }

    pub fn remove_tag(&self, entry: i64, tag: &str) -> rusqlite::Result<()> {
        self.db.execute("DELETE FROM tags WHERE entry = ?1 AND tag = ?2", params![entry, tag])?;
        Ok(())
    }

    /// Every tag, with how many bookmarks have it, most used first.
    pub fn tags(&self) -> Vec<(String, u32)> {
        let Ok(mut query) = self.db.prepare(
            "SELECT tag, count(*) AS n FROM tags JOIN entries ON entries.id = tags.entry
             WHERE entries.kept = 1 GROUP BY tag ORDER BY n DESC, tag",
        ) else {
            return Vec::new();
        };
        query
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn bookmark_count(&self) -> u32 {
        self.db.query_row("SELECT count(*) FROM entries WHERE kept = 1", [], |r| r.get(0)).unwrap_or(0)
    }

    /// The pages read in an entry, oldest first.
    pub fn pages(&self, entry: i64) -> Vec<Page> {
        let Ok(mut query) = self.db.prepare("SELECT id, at, url, title FROM pages WHERE entry = ?1 ORDER BY id") else {
            return Vec::new();
        };
        query
            .query_map([entry], |r| Ok(Page { id: r.get(0)?, at: r.get(1)?, url: r.get(2)?, title: r.get(3)? }))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    /// Entries, newest first, bookmarks first when searching.
    pub fn entries(&self, filter: &Filter) -> Vec<Entry> {
        let limit = if filter.limit == 0 { 500 } else { filter.limit };
        let mut clauses = Vec::new();
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        if filter.kept_only {
            clauses.push("e.kept = 1".to_string());
        }
        if let Some(tag) = &filter.tag {
            values.push(tag.clone().into());
            clauses.push(format!("e.id IN (SELECT entry FROM tags WHERE tag = ?{})", values.len()));
        }
        for word in filter.query.split_whitespace().take(8) {
            let like = format!("%{}%", word.replace(['%', '_'], ""));
            values.push(like.into());
            let like_at = values.len();
            values.push(fts_word(word).into());
            let match_at = values.len();
            clauses.push(format!(
                "(e.title LIKE ?{like_at} OR e.url LIKE ?{like_at}
                  OR e.id IN (SELECT entry FROM pages WHERE title LIKE ?{like_at} OR url LIKE ?{like_at})
                  OR e.id IN (SELECT entry FROM pages WHERE id IN (SELECT rowid FROM text WHERE text MATCH ?{match_at})))"
            ));
        }
        let clause = if clauses.is_empty() { "1".to_string() } else { clauses.join(" AND ") };
        let order = if filter.query.trim().is_empty() { "e.visited DESC" } else { "e.kept DESC, e.visited DESC" };
        self.entries_where_ordered(&clause, rusqlite::params_from_iter(values), order, limit).unwrap_or_default()
    }

    fn entries_where(&self, clause: &str, values: impl rusqlite::Params, limit: usize) -> rusqlite::Result<Vec<Entry>> {
        self.entries_where_ordered(clause, values, "e.visited DESC", limit)
    }

    fn entries_where_ordered(
        &self,
        clause: &str,
        values: impl rusqlite::Params,
        order: &str,
        limit: usize,
    ) -> rusqlite::Result<Vec<Entry>> {
        let sql = format!(
            "SELECT e.id, e.started, e.visited, e.url, e.title, e.site, e.kept, e.settled,
                (SELECT count(*) FROM pages WHERE entry = e.id),
                (SELECT group_concat(tag, char(10)) FROM (SELECT tag FROM tags WHERE entry = e.id ORDER BY tag))
             FROM entries e WHERE {clause} ORDER BY {order} LIMIT {limit}"
        );
        let mut query = self.db.prepare(&sql)?;
        let rows = query.query_map(values, |r| {
            let tags: Option<String> = r.get(9)?;
            Ok(Entry {
                id: r.get(0)?,
                started: r.get(1)?,
                visited: r.get(2)?,
                url: r.get(3)?,
                title: r.get(4)?,
                site: r.get(5)?,
                kept: r.get(6)?,
                settled: r.get(7)?,
                pages: r.get(8)?,
                tags: tags.map(|t| t.split('\n').map(String::from).collect()).unwrap_or_default(),
            })
        })?;
        rows.collect()
    }

    /// Removes entries nobody came back to for [`KEPT_FOR`].
    pub fn fade(&self, now: i64) -> rusqlite::Result<usize> {
        self.db.execute("DELETE FROM entries WHERE kept = 0 AND visited < ?1", [now - KEPT_FOR.as_secs() as i64])
    }

    /// Clears History visited since `since`, or all of it. Bookmarks stay.
    pub fn clear(&self, since: Option<i64>) -> rusqlite::Result<usize> {
        let removed = self.db.execute("DELETE FROM entries WHERE kept = 0 AND visited >= ?1", [since.unwrap_or(0)])?;
        if since.is_none() {
            // Bookmarks keep their page, and lose the trail to it.
            self.db.execute("DELETE FROM pages WHERE id NOT IN (SELECT max(id) FROM pages GROUP BY entry)", [])?;
            self.db.execute("UPDATE entries SET history = NULL", [])?;
        }
        Ok(removed)
    }

    /// Removes the History of `host`'s site, as Delete on close does with
    /// its data. Bookmarks stay.
    pub fn forget_site(&self, host: &str) -> rusqlite::Result<usize> {
        let site = crate::sites::site_key(host);
        self.db.execute("DELETE FROM entries WHERE kept = 0 AND (site = ?1 OR site LIKE '%.' || ?1)", [site])
    }

    /// Adds bookmarks, as an import does. A page bookmarked already gets
    /// the new tags. Gives how many were new.
    pub fn import(&self, bookmarks: &[Bookmark]) -> rusqlite::Result<usize> {
        let mut added = 0;
        self.db.execute_batch("BEGIN")?;
        for bookmark in bookmarks {
            let entry = match self.bookmark_for(&bookmark.url) {
                Some(id) => id,
                None => {
                    let site = michi_engine::url::site_of(&bookmark.url).unwrap_or_default();
                    self.db.execute(
                        "INSERT INTO entries (started, visited, url, title, site, kept) VALUES (?1, ?1, ?2, ?3, ?4, 1)",
                        params![bookmark.added, bookmark.url, bookmark.title, site],
                    )?;
                    let id = self.db.last_insert_rowid();
                    self.db.execute(
                        "INSERT INTO pages (entry, at, url, title) VALUES (?1, ?2, ?3, ?4)",
                        params![id, bookmark.added, bookmark.url, bookmark.title],
                    )?;
                    added += 1;
                    id
                }
            };
            for tag in &bookmark.tags {
                self.add_tag(entry, tag)?;
            }
        }
        self.db.execute_batch("COMMIT")?;
        Ok(added)
    }

    /// Every bookmark, oldest first, for exporting.
    pub fn bookmarks(&self) -> Vec<Bookmark> {
        let mut all: Vec<Bookmark> = self
            .entries(&Filter { kept_only: true, limit: usize::MAX >> 1, ..Default::default() })
            .into_iter()
            .map(|e| Bookmark { url: e.url, title: e.title, added: e.started, tags: e.tags })
            .collect();
        all.reverse();
        all
    }
}

/// Tags are kept in lower case, with single spaces.
pub fn normal_tag(tag: &str) -> String {
    tag.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// A word to look for in page text: as a prefix, quoted so nothing in it
/// counts as search syntax.
fn fts_word(word: &str) -> String {
    format!("\"{}\"*", word.replace('"', ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_tabs_trail_in_one_entry() {
        let h = History::in_memory();
        let (entry, first) = h.visit(None, "https://a.org/", "A", 100).unwrap();
        let (same, again) = h.visit(Some(entry), "https://a.org/", "A, loaded", 101).unwrap();
        assert_eq!((same, again), (entry, first));
        let (same, _) = h.visit(Some(entry), "https://a.org/b", "B", 102).unwrap();
        assert_eq!(same, entry);
        let e = h.entry(entry).unwrap();
        assert_eq!((e.url.as_str(), e.title.as_str(), e.pages, e.visited), ("https://a.org/b", "B", 2, 102));
        assert_eq!(h.pages(entry)[0].title, "A, loaded");
    }

    #[test]
    fn a_bookmark_stays_on_its_page() {
        let h = History::in_memory();
        let (tab, _) = h.visit(None, "https://a.org/", "A", 100).unwrap();
        let entry = h.bookmark("https://a.org/", "A", 100).unwrap();
        assert_eq!(h.bookmark("https://a.org/", "A", 100).unwrap(), entry);
        h.add_tag(entry, "  Reading  List ").unwrap();
        let (next, _) = h.visit(Some(tab), "https://a.org/b", "B", 101).unwrap();
        assert_eq!(next, tab);
        assert_eq!(h.entry(entry).unwrap().url, "https://a.org/");
        assert!(h.bookmarked().contains("https://a.org/"));
        assert_eq!(h.bookmark_for("https://a.org/"), Some(entry));
        assert_eq!(h.tags(), [("reading list".to_string(), 1)]);
        h.set_name(entry, "Mine").unwrap();
        assert_eq!(h.entry(entry).unwrap().title, "Mine");
        h.set_name(entry, "").unwrap();
        assert_eq!(h.entry(entry).unwrap().title, "A");
        h.unbookmark(entry).unwrap();
        assert_eq!(h.bookmark_for("https://a.org/"), None);
        assert!(h.tags().is_empty());
        assert_eq!(h.visits("", 10).len(), 2);
    }

    #[test]
    fn lists_every_page_by_tab() {
        let h = History::in_memory();
        let (a, first) = h.visit(None, "https://a.org/", "A one", 100).unwrap();
        h.set_text(first, "Thirty spokes share one hub.").unwrap();
        h.visit(Some(a), "https://a.org/two", "A two", 101).unwrap();
        let (b, _) = h.visit(None, "https://b.org/", "B one", 102).unwrap();
        h.bookmark("https://c.org/", "C", 103).unwrap();
        let titles = |q: &str| h.visits(q, 10).into_iter().map(|v| v.page.title).collect::<Vec<_>>();
        assert_eq!(titles(""), ["B one", "A two", "A one"]);
        assert_eq!(titles("spokes"), ["A one"]);
        assert_eq!(titles("a.org two"), ["A two"]);
        assert_eq!(h.visits("", 10)[0].entry, b);
    }

    #[test]
    fn moves_marked_tabs_to_bookmarks_of_their_own() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db.execute_batch(
            "INSERT INTO entries (id, started, visited, url, title, site, kept) VALUES (1, 1, 2, 'https://a.org/b', 'B', 'a.org', 1);
             INSERT INTO pages (entry, at, url, title) VALUES (1, 1, 'https://a.org/', 'A'), (1, 2, 'https://a.org/b', 'B');
             INSERT INTO tags VALUES (1, 'rust');",
        )
        .unwrap();
        let h = History::with(db).unwrap();
        assert!(!h.entry(1).unwrap().kept);
        let bookmark = h.bookmark_for("https://a.org/b").unwrap();
        assert_eq!(h.entry(bookmark).unwrap().tags, ["rust"]);
        assert_eq!(h.visits("", 10).len(), 2);
    }

    #[test]
    fn finds_entries_by_title_address_and_text() {
        let h = History::in_memory();
        let (a, page) = h.visit(None, "https://a.org/essay", "The use of what is not there", 100).unwrap();
        h.set_text(page, "Thirty spokes share one hub.").unwrap();
        let b = h.bookmark("https://niri.example/wiki", "Configuration", 101).unwrap();
        let find = |q: &str| -> Vec<i64> {
            h.entries(&Filter { query: q.into(), ..Default::default() }).iter().map(|e| e.id).collect()
        };
        assert_eq!(find("spok"), [a]);
        assert_eq!(find("niri"), [b]);
        assert_eq!(find("what there"), [a]);
        assert_eq!(find("\"*"), Vec::<i64>::new());
        assert_eq!(find(""), [b, a]);
        let kept: Vec<i64> =
            h.entries(&Filter { kept_only: true, ..Default::default() }).iter().map(|e| e.id).collect();
        assert_eq!(kept, [b]);
    }

    #[test]
    fn fades_and_clears_but_keeps_bookmarks() {
        let h = History::in_memory();
        let day = 86_400;
        let (old, _) = h.visit(None, "https://old.org/", "Old", 0).unwrap();
        let kept = h.bookmark("https://kept.org/", "Kept", 0).unwrap();
        let (new, page) = h.visit(None, "https://new.org/", "New", 100 * day).unwrap();
        h.set_text(page, "words").unwrap();
        assert_eq!(h.fade(100 * day).unwrap(), 1);
        assert!(h.entry(old).is_none());
        assert_eq!(h.clear(Some(99 * day)).unwrap(), 1);
        assert!(h.entry(new).is_none());
        assert!(h.entry(kept).is_some());
        assert!(h.entries(&Filter { query: "words".into(), ..Default::default() }).is_empty());
    }

    #[test]
    fn forgets_a_sites_history() {
        let h = History::in_memory();
        let (a, _) = h.visit(None, "https://mail.example.org/", "Mail", 1).unwrap();
        let (b, _) = h.visit(None, "https://www.example.org/", "Home", 1).unwrap();
        let (c, _) = h.visit(None, "https://other.net/", "Other", 1).unwrap();
        h.forget_site("example.org").unwrap();
        assert!(h.entry(a).is_none() && h.entry(b).is_none());
        assert!(h.entry(c).is_some());
    }

    #[test]
    fn imports_and_exports_bookmarks() {
        let h = History::in_memory();
        let bookmark = |url: &str, tags: &[&str]| Bookmark {
            url: url.into(),
            title: "T".into(),
            added: 5,
            tags: tags.iter().map(|t| t.to_string()).collect(),
        };
        assert_eq!(
            h.import(&[bookmark("https://a.org/", &["dev", "rust"]), bookmark("https://b.org/", &[])]).unwrap(),
            2
        );
        assert_eq!(h.import(&[bookmark("https://a.org/", &["reading"])]).unwrap(), 0);
        let out = h.bookmarks();
        assert_eq!(out.len(), 2);
        assert_eq!(out.iter().find(|b| b.url == "https://a.org/").unwrap().tags, ["dev", "reading", "rust"]);
        assert_eq!(h.bookmark_count(), 2);
    }

    #[test]
    fn counts_settled_tabs() {
        let h = History::in_memory();
        let (a, _) = h.visit(None, "https://a.org/", "A", 50).unwrap();
        h.settle(a).unwrap();
        assert_eq!(h.settled_since(10), 1);
        h.visit(Some(a), "https://a.org/b", "B", 60).unwrap();
        assert_eq!(h.settled_since(10), 0);
    }
}
