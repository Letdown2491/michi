//! History and bookmarks, kept in the profile as `history.sqlite`.
//!
//! An entry is one tab's pages, newest last, with the tab's back and
//! forward history so it can come back as it was. Pages go once they're
//! [`HISTORY_LASTS`] old, and an entry goes with its last page. A bookmark
//! is an entry of its own that stays, for one page.
//!
//! Page text is indexed for search, on this device only. The index keeps
//! the words, not the text as written, and deleting a page deletes its
//! words. Deleted rows are overwritten rather than left in the file.

use std::path::Path;
use std::time::{Duration, SystemTime};

use rusqlite::{Connection, OptionalExtension, params};

/// How long a page stays in History. Bookmarks stay until removed.
pub const HISTORY_LASTS: Duration = Duration::from_secs(90 * DAY);

const DAY: u64 = 24 * 60 * 60;

/// The most pages an entry remembers; older ones go first. Far more than
/// anyone reads in a tab, to stop a page that keeps changing its address
/// from filling the disk.
const MOST_PAGES: i64 = 5000;

/// The most page text indexed for one page, in characters.
pub const MOST_TEXT: usize = 20_000;

/// The tables entries and pages, under a name, so a migration can build
/// them anew. Ids are never reused, so a tab holding the id of an entry
/// that's gone can't land in another's.
fn entries_table(name: &str) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {name} (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    started INTEGER NOT NULL,
    visited INTEGER NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    site TEXT NOT NULL,
    kept INTEGER NOT NULL DEFAULT 0,
    name TEXT,
    settled INTEGER NOT NULL DEFAULT 0,
    history BLOB
);"
    )
}

fn pages_table(name: &str) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {name} (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    entry INTEGER NOT NULL REFERENCES entries (id) ON DELETE CASCADE,
    at INTEGER NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL
);"
    )
}

/// Everything but the two tables.
const SCHEMA: &str = "
CREATE INDEX IF NOT EXISTS entries_visited ON entries (visited);
CREATE INDEX IF NOT EXISTS entries_url ON entries (url);
CREATE INDEX IF NOT EXISTS pages_entry ON pages (entry);
CREATE INDEX IF NOT EXISTS pages_at ON pages (at);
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

/// The schema as an earlier Michi made it, for testing migrations.
#[cfg(test)]
const OLD_TABLES: &str = "
CREATE TABLE entries (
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
CREATE TABLE pages (
    id INTEGER PRIMARY KEY,
    entry INTEGER NOT NULL REFERENCES entries (id) ON DELETE CASCADE,
    at INTEGER NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL
);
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
    /// The tab's entry.
    pub entry: i64,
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
    /// Opens the profile's History, making the profile's folder if it's
    /// new.
    pub fn open(profile_dir: &Path) -> rusqlite::Result<Self> {
        if let Err(error) = std::fs::create_dir_all(profile_dir) {
            log::warn!("couldn't make {}: {error}", profile_dir.display());
        }
        let db = Connection::open(profile_dir.join(FILE))?;
        // A little less safe on power loss, a lot less writing to disk.
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        // The write-ahead log shrinks back after a large write.
        db.pragma_update(None, "journal_size_limit", 4 * 1024 * 1024)?;
        Self::with(db)
    }

    /// Opens the profile's History. A file too broken to read is moved
    /// aside and History starts afresh. Failing that, History is kept in
    /// memory, and the second value says why, for the window.
    pub fn open_or_start_afresh(profile_dir: &Path) -> (Self, Option<String>) {
        let error = match Self::open(profile_dir) {
            Ok(history) => return (history, None),
            Err(error) => error,
        };
        let broken = matches!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
        );
        if broken {
            let file = profile_dir.join(FILE);
            crate::store::set_aside(&file);
            for extra in ["-wal", "-shm"] {
                let mut name = file.clone().into_os_string();
                name.push(extra);
                std::fs::remove_file(name).ok();
            }
            if let Ok(history) = Self::open(profile_dir) {
                let kept = "History couldn't be read, so Michi kept the file aside and started History afresh";
                return (history, Some(kept.into()));
            }
        }
        let problem = format!("Michi couldn't open History, so this session's won't be kept: {error}");
        (Self::in_memory(), Some(problem))
    }

    /// A History kept in memory only, for when the file can't be opened.
    /// It has no search if SQLite lacks what search needs.
    pub fn in_memory() -> Self {
        let db = Connection::open_in_memory().expect("SQLite can always open memory");
        match Self::with(db) {
            Ok(history) => history,
            Err(error) => {
                log::warn!("History can't even be kept in memory: {error}");
                Self { db: Connection::open_in_memory().expect("SQLite can always open memory") }
            }
        }
    }

    fn with(db: Connection) -> rusqlite::Result<Self> {
        // Deleted History is overwritten, not left in the file, and the
        // file gives the room back.
        db.pragma_update(None, "secure_delete", "ON")?;
        db.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        db.pragma_update(None, "foreign_keys", "ON")?;
        db.execute_batch(&entries_table("entries"))?;
        db.execute_batch(&pages_table("pages"))?;
        db.execute_batch(SCHEMA)?;
        // The index's own secure-delete option does nothing on a
        // contentless-delete table, and SQLite 3.55 refuses it. Deleted
        // words leave the index when `tidy` merges it instead.
        let history = Self { db };
        history.migrate()?;
        Ok(history)
    }

    /// Runs `write` as one transaction: all of it is written, or none.
    fn transaction<T>(&self, write: impl FnOnce() -> rusqlite::Result<T>) -> rusqlite::Result<T> {
        let transaction = self.db.unchecked_transaction()?;
        let value = write()?;
        transaction.commit()?;
        Ok(value)
    }

    /// Brings a History file from an earlier version up to date.
    fn migrate(&self) -> rusqlite::Result<()> {
        let version: i64 = self.db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version < 1 {
            // Bookmarks were tabs' entries, marked to stay. Each becomes a
            // bookmark of its own for its page, and the tab's entry fades
            // like any other.
            self.transaction(|| {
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
                self.db.execute_batch("PRAGMA user_version = 1")
            })?;
        }
        if version < 2 {
            // Ids were reused after deletes. The tables are built anew so
            // they never are.
            let reused: bool = self.db.query_row(
                "SELECT sql NOT LIKE '%AUTOINCREMENT%' FROM sqlite_master WHERE name = 'entries'",
                [],
                |r| r.get(0),
            )?;
            if reused {
                self.db.pragma_update(None, "foreign_keys", "OFF")?;
                let rebuilt = self.transaction(|| {
                    self.db.execute_batch(&format!(
                        "{}{}
                         INSERT INTO entries_new SELECT id, started, visited, url, title, site, kept, name, settled, history FROM entries;
                         INSERT INTO pages_new SELECT id, entry, at, url, title FROM pages;
                         DROP TABLE pages;
                         DROP TABLE entries;
                         ALTER TABLE entries_new RENAME TO entries;
                         ALTER TABLE pages_new RENAME TO pages;
                         {SCHEMA}",
                        entries_table("entries_new"),
                        pages_table("pages_new"),
                    ))
                });
                self.db.pragma_update(None, "foreign_keys", "ON")?;
                rebuilt?;
            }
            self.db.execute_batch("PRAGMA user_version = 2")?;
            // A file made before gives back its room only once vacuumed.
            let vacuum: i64 = self.db.query_row("PRAGMA auto_vacuum", [], |r| r.get(0))?;
            if vacuum != 2 {
                self.db.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM")?;
            }
        }
        Ok(())
    }

    /// Notes a visit to `url` in the tab whose entry is `entry`, if it has
    /// one. Gives the entry and the page: a new entry when the tab has
    /// none, or its entry has gone.
    pub fn visit(&self, entry: Option<i64>, url: &str, title: &str, at: i64) -> rusqlite::Result<(i64, i64)> {
        self.transaction(|| self.note_visit(entry, url, title, at, false))
    }

    /// Notes that the page last visited changed its own address to `url`,
    /// without going anywhere, as a map does while it's panned. A moment
    /// after the last, in the same place, it's still the same page.
    pub fn moved(&self, entry: Option<i64>, url: &str, title: &str, at: i64) -> rusqlite::Result<(i64, i64)> {
        self.transaction(|| self.note_visit(entry, url, title, at, true))
    }

    fn note_visit(
        &self,
        entry: Option<i64>,
        url: &str,
        title: &str,
        at: i64,
        moved: bool,
    ) -> rusqlite::Result<(i64, i64)> {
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
        let last: Option<(i64, String, i64)> = self
            .db
            .query_row("SELECT id, url, at FROM pages WHERE entry = ?1 ORDER BY id DESC LIMIT 1", [entry], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        let page = match last {
            Some((id, last_url, last_at))
                if same_page(&last_url, url) || (moved && same_place(&last_url, url) && at - last_at < MOMENT) =>
            {
                self.db.execute(
                    "UPDATE pages SET at = ?2, title = ?3, url = ?4 WHERE id = ?1",
                    params![id, at, title, url],
                )?;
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

    /// Indexes a page's text for search, if `url` is still the page's
    /// address: the text may have been read after the tab moved on, or
    /// after the page was cleared from History.
    pub fn set_text(&self, page: i64, url: &str, text: &str) -> rusqlite::Result<()> {
        let text: String = text.chars().take(MOST_TEXT).collect();
        self.transaction(|| {
            let current: Option<String> =
                self.db.query_row("SELECT url FROM pages WHERE id = ?1", [page], |r| r.get(0)).optional()?;
            if !current.is_some_and(|current| same_page(&current, url)) {
                return Ok(());
            }
            self.db.execute("DELETE FROM text WHERE rowid = ?1", [page])?;
            self.db.execute("INSERT INTO text (rowid, body) VALUES (?1, ?2)", params![page, text])?;
            Ok(())
        })
    }

    /// Keeps a tab's back and forward history with its entry, for when it
    /// comes back. Not for bookmarks, which are a page, not a tab.
    pub fn set_tab_history(&self, entry: i64, history: Option<&[u8]>) -> rusqlite::Result<()> {
        self.db.execute("UPDATE entries SET history = ?2 WHERE id = ?1 AND kept = 0", params![entry, history])?;
        Ok(())
    }

    pub fn tab_history(&self, entry: i64) -> Option<Vec<u8>> {
        self.db.query_row("SELECT history FROM entries WHERE id = ?1", [entry], |r| r.get(0)).ok().flatten()
    }

    /// Keeps a tab that settled into History by itself, with its back
    /// and forward history. Fails if the entry has gone, so the tab isn't
    /// let go into nothing.
    pub fn settle(&self, entry: i64, history: Option<&[u8]>) -> rusqlite::Result<()> {
        let changed = self.db.execute(
            "UPDATE entries SET settled = 1, history = ?2 WHERE id = ?1 AND kept = 0",
            params![entry, history],
        )?;
        if changed == 0 { Err(rusqlite::Error::QueryReturnedNoRows) } else { Ok(()) }
    }

    /// Whether an entry is there for a tab's visits to join.
    pub fn has_entry(&self, id: i64) -> bool {
        self.is_open_entry(id)
    }

    /// How many tabs settled into History since `since`.
    pub fn settled_since(&self, since: i64) -> u32 {
        logged(
            self.db
                .query_row("SELECT count(*) FROM entries WHERE settled = 1 AND visited >= ?1", [since], |r| r.get(0)),
            "the tabs under Earlier",
        )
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
        self.transaction(|| self.add_bookmark(url, title, at))
    }

    fn add_bookmark(&self, url: &str, title: &str, at: i64) -> rusqlite::Result<i64> {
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
        let read = || -> rusqlite::Result<_> {
            let mut query = self.db.prepare("SELECT url FROM entries WHERE kept = 1")?;
            query.query_map([], |r| r.get(0))?.collect()
        };
        logged(read(), "bookmarks")
    }

    /// Pages read, for History: the newest day first, each day's pages kept
    /// together by tab, and the tabs and their pages newest first. With words, only the pages whose title, address or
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
            "SELECT id, at, url, title, entry FROM (
                SELECT p.id, p.at, p.url, p.title, p.entry, date(p.at, 'unixepoch', 'localtime') AS day
                FROM pages p JOIN entries e ON e.id = p.entry WHERE {})
             ORDER BY day DESC, max(at) OVER (PARTITION BY day, entry) DESC, entry DESC, id DESC LIMIT {limit}",
            clauses.join(" AND ")
        );
        let read = || -> rusqlite::Result<_> {
            let mut statement = self.db.prepare(&sql)?;
            statement
                .query_map(rusqlite::params_from_iter(values), |r| {
                    Ok(Visit {
                        page: Page { id: r.get(0)?, at: r.get(1)?, url: r.get(2)?, title: r.get(3)? },
                        entry: r.get(4)?,
                    })
                })?
                .collect()
        };
        logged(read(), "History")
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
        let read = || -> rusqlite::Result<_> {
            let mut query = self.db.prepare(
                "SELECT tag, count(*) AS n FROM tags JOIN entries ON entries.id = tags.entry
                 WHERE entries.kept = 1 GROUP BY tag ORDER BY n DESC, tag",
            )?;
            query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
        };
        logged(read(), "tags")
    }

    pub fn bookmark_count(&self) -> u32 {
        logged(self.db.query_row("SELECT count(*) FROM entries WHERE kept = 1", [], |r| r.get(0)), "bookmarks")
    }

    /// The pages read in an entry, oldest first.
    pub fn pages(&self, entry: i64) -> Vec<Page> {
        let read = || -> rusqlite::Result<_> {
            let mut query = self.db.prepare("SELECT id, at, url, title FROM pages WHERE entry = ?1 ORDER BY id")?;
            query
                .query_map([entry], |r| Ok(Page { id: r.get(0)?, at: r.get(1)?, url: r.get(2)?, title: r.get(3)? }))?
                .collect()
        };
        logged(read(), "a tab's pages")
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
        logged(self.entries_where_ordered(&clause, rusqlite::params_from_iter(values), order, limit), "History")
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

    /// Removes the pages older than [`HISTORY_LASTS`], and the entries
    /// left with none. Gives how many pages went.
    pub fn fade(&self, now: i64) -> rusqlite::Result<usize> {
        self.remove_pages("at < ?1", now - HISTORY_LASTS.as_secs() as i64)
    }

    /// Clears the pages read since `since`, or all History. Bookmarks stay.
    /// Gives how many pages went.
    pub fn clear(&self, since: Option<i64>) -> rusqlite::Result<usize> {
        let removed = match since {
            Some(since) => self.remove_pages("at >= ?1", since)?,
            None => {
                let removed = self.transaction(|| {
                    let removed: i64 = self.db.query_row(
                        "SELECT count(*) FROM pages WHERE entry IN (SELECT id FROM entries WHERE kept = 0)",
                        [],
                        |r| r.get(0),
                    )?;
                    self.db.execute("DELETE FROM entries WHERE kept = 0", [])?;
                    Ok(removed as usize)
                })?;
                self.tidy();
                removed
            }
        };
        Ok(removed)
    }

    /// Removes one page read, as History lists it. A bookmark of the same
    /// address stays.
    pub fn delete_page(&self, page: i64) -> rusqlite::Result<usize> {
        self.remove_pages("id = ?1", page)
    }

    /// Removes every page from `host`'s site, whichever tab read it, as
    /// Delete on close does with the site's data. Bookmarks stay.
    pub fn forget_site(&self, host: &str) -> rusqlite::Result<usize> {
        let site = michi_engine::url::site(host).to_string();
        let on_site = |url: &str| {
            michi_engine::url::host(url).is_some_and(|host| {
                let key = michi_engine::url::site(&host);
                key == site || key.ends_with(&format!(".{site}"))
            })
        };
        let pages: Vec<(i64, String)> = {
            let mut query =
                self.db.prepare("SELECT p.id, p.url FROM pages p JOIN entries e ON e.id = p.entry WHERE e.kept = 0")?;
            query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
        };
        let ids: Vec<i64> = pages.into_iter().filter(|(_, url)| on_site(url)).map(|(id, _)| id).collect();
        if ids.is_empty() {
            return Ok(0);
        }
        let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        self.remove_pages(&format!("id IN ({list}) AND ?1 = ?1"), 0)
    }

    /// Removes the pages of tabs' entries that match `clause`, which may
    /// use `?1` for `value`. An entry left with no pages goes; one that
    /// lost some forgets its back and forward history, which had them,
    /// and shows its newest page left.
    fn remove_pages(&self, clause: &str, value: i64) -> rusqlite::Result<usize> {
        let removed = self.transaction(|| {
            let within = format!("{clause} AND entry IN (SELECT id FROM entries WHERE kept = 0)");
            let touched: Vec<i64> = {
                let mut query = self.db.prepare(&format!("SELECT DISTINCT entry FROM pages WHERE {within}"))?;
                query.query_map([value], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
            };
            let removed = self.db.execute(&format!("DELETE FROM pages WHERE {within}"), [value])?;
            for entry in touched {
                let newest: Option<(String, String, i64)> = self
                    .db
                    .query_row(
                        "SELECT url, title, at FROM pages WHERE entry = ?1 ORDER BY id DESC LIMIT 1",
                        [entry],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()?;
                match newest {
                    None => self.db.execute("DELETE FROM entries WHERE id = ?1", [entry])?,
                    Some((url, title, at)) => {
                        let site = michi_engine::url::site_of(&url).unwrap_or_default();
                        self.db.execute(
                            "UPDATE entries SET url = ?2, title = ?3, site = ?4, visited = ?5, history = NULL
                             WHERE id = ?1",
                            params![entry, url, title, site, at],
                        )?
                    }
                };
            }
            Ok(removed)
        })?;
        if removed > 0 {
            self.tidy();
        }
        Ok(removed)
    }

    /// After deleting: merges the search index, so deleted words leave
    /// it, gives the freed room back, and empties the write-ahead log,
    /// which held copies of what was deleted.
    fn tidy(&self) {
        let steps = [
            self.db.execute("INSERT INTO text (text) VALUES ('optimize')", []).map(drop),
            self.db.execute_batch("PRAGMA incremental_vacuum"),
            self.db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())),
        ];
        for error in steps.into_iter().filter_map(Result::err) {
            log::warn!("couldn't tidy History after deleting from it: {error}");
        }
    }

    /// Adds bookmarks, as an import does. A page bookmarked already gets
    /// the new tags. Gives how many were new.
    pub fn import(&self, bookmarks: &[Bookmark]) -> rusqlite::Result<usize> {
        self.transaction(|| {
            let mut added = 0;
            for bookmark in bookmarks {
                let entry = match self.bookmark_for(&bookmark.url) {
                    Some(id) => id,
                    None => {
                        added += 1;
                        self.add_bookmark(&bookmark.url, &bookmark.title, bookmark.added)?
                    }
                };
                for tag in &bookmark.tags {
                    self.add_tag(entry, tag)?;
                }
            }
            Ok(added)
        })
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

/// What a read gave, or nothing, with what went wrong in the log: a
/// History that can't be read shows as empty, but leaves a trace.
fn logged<T: Default>(result: rusqlite::Result<T>, what: &str) -> T {
    result.unwrap_or_else(|error| {
        log::warn!("couldn't read {what} from History: {error}");
        T::default()
    })
}

/// The name of History's file in the profile.
pub const FILE: &str = "history.sqlite";

/// How soon a change of address within one place counts as the same page.
const MOMENT: i64 = 5;

/// Whether two addresses are one page: the same but for the part after
/// `#`, which only moves within it.
fn same_page(a: &str, b: &str) -> bool {
    let page = |url: &str| url.split('#').next().unwrap_or(url).to_string();
    page(a) == page(b)
}

/// Whether two addresses are the same place: the same but for the query
/// and the part after `#`.
fn same_place(a: &str, b: &str) -> bool {
    let place = |url: &str| url.split(['?', '#']).next().unwrap_or(url).to_string();
    place(a) == place(b)
}

/// Tags are kept in lower case, with single spaces. A comma ends a tag, so
/// none has one.
pub fn normal_tag(tag: &str) -> String {
    tag.replace(',', " ").split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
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
    fn deletes_one_page() {
        let h = History::in_memory();
        let (entry, first) = h.visit(None, "https://a.org/", "A", 100).unwrap();
        let (_, second) = h.visit(Some(entry), "https://a.org/b", "B", 101).unwrap();
        assert_eq!(h.delete_page(second).unwrap(), 1);
        let e = h.entry(entry).unwrap();
        assert_eq!((e.url.as_str(), e.pages), ("https://a.org/", 1));
        assert_eq!(h.delete_page(first).unwrap(), 1);
        assert!(h.entry(entry).is_none());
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
        h.set_text(first, "https://a.org/", "Thirty spokes share one hub.").unwrap();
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
        db.execute_batch(OLD_TABLES).unwrap();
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
        let version: i64 = h.db.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, 2);
        // Rebuilt so ids aren't reused, with nothing lost.
        let sql: String =
            h.db.query_row("SELECT sql FROM sqlite_master WHERE name = 'pages'", [], |r| r.get(0)).unwrap();
        assert!(sql.contains("AUTOINCREMENT"));
        h.unbookmark(bookmark).unwrap();
        assert!(h.bookmark("https://z.org/", "Z", 3).unwrap() > bookmark);
        // A second start changes nothing.
        let again = History::with(h.db).unwrap();
        assert_eq!(again.visits("", 10).len(), 2);
        assert_eq!(again.entry(1).unwrap().pages, 2);
    }

    #[test]
    fn opens_the_profiles_history_and_sets_a_broken_one_aside() {
        let dir = std::env::temp_dir().join(format!("michi-history-{}", std::process::id()));
        let profile = dir.join("new-profile");
        let (h, problem) = History::open_or_start_afresh(&profile);
        assert!(problem.is_none());
        h.visit(None, "https://a.org/", "A", 1).unwrap();
        drop(h);
        assert_eq!(History::open(&profile).unwrap().visits("", 10).len(), 1);
        std::fs::write(profile.join(FILE), b"not a database at all, not at all").unwrap();
        for extra in ["-wal", "-shm"] {
            std::fs::remove_file(profile.join(format!("{FILE}{extra}"))).ok();
        }
        let (h, problem) = History::open_or_start_afresh(&profile);
        assert!(problem.is_some_and(|p| p.contains("afresh")));
        assert!(h.visits("", 10).is_empty());
        let aside =
            std::fs::read_dir(&profile).unwrap().flatten().any(|f| f.file_name().to_string_lossy().contains("broken"));
        assert!(aside);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn finds_entries_by_title_address_and_text() {
        let h = History::in_memory();
        let (a, page) = h.visit(None, "https://a.org/essay", "The use of what is not there", 100).unwrap();
        h.set_text(page, "https://a.org/essay", "Thirty spokes share one hub.").unwrap();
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

    /// The page ids still in the search index.
    fn indexed(h: &History) -> Vec<i64> {
        let mut query = h.db.prepare("SELECT rowid FROM text WHERE text MATCH 'words' ORDER BY rowid").unwrap();
        query.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    }

    #[test]
    fn fades_page_by_page() {
        let h = History::in_memory();
        let day = DAY as i64;
        let (tab, old) = h.visit(None, "https://a.org/old", "Old", 0).unwrap();
        h.set_text(old, "https://a.org/old", "words").unwrap();
        let (_, new) = h.visit(Some(tab), "https://a.org/new", "New", 80 * day).unwrap();
        let kept = h.bookmark("https://kept.org/", "Kept", 0).unwrap();
        let (gone, _) = h.visit(None, "https://gone.org/", "Gone", day).unwrap();
        assert_eq!(h.fade(95 * day).unwrap(), 2);
        assert_eq!(h.pages(tab).iter().map(|p| p.id).collect::<Vec<_>>(), [new]);
        assert!(h.entry(gone).is_none());
        assert!(h.entry(kept).is_some());
        assert!(indexed(&h).is_empty());
    }

    #[test]
    fn clears_only_the_pages_read_since() {
        let h = History::in_memory();
        let day = DAY as i64;
        let (tab, old) = h.visit(None, "https://a.org/old", "Old", day).unwrap();
        h.visit(Some(tab), "https://a.org/new", "New", 10 * day).unwrap();
        h.set_tab_history(tab, Some(b"back and forward")).unwrap();
        assert_eq!(h.clear(Some(5 * day)).unwrap(), 1);
        assert_eq!(h.pages(tab).iter().map(|p| p.id).collect::<Vec<_>>(), [old]);
        let entry = h.entry(tab).unwrap();
        assert_eq!((entry.url.as_str(), entry.visited), ("https://a.org/old", day));
        // It held the cleared page.
        assert_eq!(h.tab_history(tab), None);
    }

    #[test]
    fn clears_all_history_and_its_words_but_keeps_bookmarks() {
        let h = History::in_memory();
        let (tab, page) = h.visit(None, "https://a.org/", "A", 1).unwrap();
        h.set_text(page, "https://a.org/", "words").unwrap();
        let kept = h.bookmark("https://a.org/", "A", 1).unwrap();
        assert_eq!(indexed(&h), [page]);
        assert_eq!(h.clear(None).unwrap(), 1);
        assert!(h.entry(tab).is_none());
        assert!(indexed(&h).is_empty());
        assert_eq!(h.pages(kept).len(), 1);
    }

    #[test]
    fn forgets_a_sites_pages_in_every_tab() {
        let h = History::in_memory();
        let (a, _) = h.visit(None, "https://mail.example.org/", "Mail", 1).unwrap();
        let (b, _) = h.visit(None, "https://www.example.org/", "Home", 1).unwrap();
        // Read on the site, then moved on.
        let (c, bank) = h.visit(None, "https://example.org/account", "Account", 1).unwrap();
        h.set_text(bank, "https://example.org/account", "words").unwrap();
        let (_, news) = h.visit(Some(c), "https://news.net/", "News", 2).unwrap();
        // Underscores are letters, not wildcards.
        let (d, _) = h.visit(None, "https://axb.com/", "Not a_b", 1).unwrap();
        let kept = h.bookmark("https://example.org/", "Kept", 1).unwrap();
        h.forget_site("example.org").unwrap();
        h.forget_site("a_b.com").unwrap();
        assert!(h.entry(a).is_none() && h.entry(b).is_none());
        assert_eq!(h.pages(c).iter().map(|p| p.id).collect::<Vec<_>>(), [news]);
        assert!(indexed(&h).is_empty());
        assert!(h.entry(d).is_some());
        assert!(h.entry(kept).is_some());
    }

    #[test]
    fn never_gives_an_id_twice() {
        let h = History::in_memory();
        let (old, old_page) = h.visit(None, "https://a.org/", "A", 1).unwrap();
        h.clear(None).unwrap();
        let (new, new_page) = h.visit(None, "https://b.org/", "B", 2).unwrap();
        assert!(new > old && new_page > old_page);
        // A tab still holding the old id gets an entry of its own.
        let (other, _) = h.visit(Some(old), "https://c.org/", "C", 3).unwrap();
        assert!(other != new && other != old);
        assert!(h.settle(old, None).is_err());
    }

    #[test]
    fn keeps_text_only_for_its_own_page() {
        let h = History::in_memory();
        let (tab, page) = h.visit(None, "https://a.org/", "A", 1).unwrap();
        // Read after the tab moved on.
        h.set_text(page, "https://b.org/", "words").unwrap();
        assert!(indexed(&h).is_empty());
        h.set_text(page, "https://a.org/#part", "words").unwrap();
        assert_eq!(indexed(&h), [page]);
        // Read after the page was cleared.
        h.clear(None).unwrap();
        h.set_text(page, "https://a.org/", "words").unwrap();
        assert!(indexed(&h).is_empty());
        assert!(h.entry(tab).is_none());
    }

    #[test]
    fn notes_moves_within_a_page_as_the_page() {
        let h = History::in_memory();
        let (tab, page) = h.visit(None, "https://a.org/doc", "Doc", 100).unwrap();
        assert_eq!(h.visit(Some(tab), "https://a.org/doc#part", "Doc", 200).unwrap().1, page);
        // A map changing its address as it's panned.
        let (_, map) = h.visit(Some(tab), "https://maps.org/?at=1", "Map", 300).unwrap();
        assert_eq!(h.moved(Some(tab), "https://maps.org/?at=2", "Map", 302).unwrap().1, map);
        // A search a while later is a page of its own.
        assert_ne!(h.moved(Some(tab), "https://maps.org/?at=3", "Map", 400).unwrap().1, map);
        assert_eq!(h.pages(tab).len(), 3);
    }

    #[test]
    fn keeps_pages_opened_in_quick_succession() {
        let h = History::in_memory();
        let (tab, first) = h.visit(None, "https://videos.org/watch?v=1", "One", 100).unwrap();
        assert_ne!(h.visit(Some(tab), "https://videos.org/watch?v=2", "Two", 101).unwrap().1, first);
        assert_eq!(h.visits("", 10).len(), 2);
    }

    #[test]
    fn keeps_every_page_of_a_long_lived_tab() {
        let h = History::in_memory();
        let (tab, _) = h.visit(None, "https://a.org/0", "0", 0).unwrap();
        for n in 1..200 {
            h.visit(Some(tab), &format!("https://a.org/{n}"), "Page", n).unwrap();
        }
        assert_eq!(h.pages(tab).len(), 200);
    }

    #[test]
    fn lists_a_tabs_pages_under_the_day_each_was_read() {
        let h = History::in_memory();
        let day = DAY as i64;
        let (a, _) = h.visit(None, "https://a.org/", "A, day one", 10 * day).unwrap();
        h.visit(None, "https://b.org/", "B, day one", 10 * day + 1).unwrap();
        h.visit(Some(a), "https://a.org/two", "A, day two", 11 * day + 2).unwrap();
        let titles: Vec<String> = h.visits("", 10).into_iter().map(|v| v.page.title).collect();
        assert_eq!(titles, ["A, day two", "B, day one", "A, day one"]);
    }

    #[test]
    fn tags_hold_no_commas() {
        assert_eq!(normal_tag(" Rust, Dev "), "rust dev");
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
        h.settle(a, None).unwrap();
        assert_eq!(h.settled_since(10), 1);
        h.visit(Some(a), "https://a.org/b", "B", 60).unwrap();
        assert_eq!(h.settled_since(10), 0);
    }
}
