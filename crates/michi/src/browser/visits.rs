//! Noting where tabs go, in History: each page a tab shows, its title, and
//! the page's text for search.

use std::time::{Duration, Instant};

use gpui::Context;

use super::Browser;
use crate::history;
use crate::sites;

/// Reads a page's address and text for search, in a world of Michi's own.
const TEXT_SCRIPT: &str = "[location.href, (document.body ? document.body.innerText : '').slice(0, 20000)]";

/// How often a title that keeps changing, as a mail tab's count does, is
/// written to History. The last one is written when the tab moves on.
const TITLE_EVERY: Duration = Duration::from_secs(60);

/// How soon after a page loads its title may still be settling.
const TITLE_SETTLES: Duration = Duration::from_secs(10);

/// How long a page still loading is shown before it counts as read. One
/// that moves on sooner is mostly a redirect, as sign-ins and links that
/// count clicks use.
const SHOWN_FOR: Duration = Duration::from_secs(1);

impl Browser {
    /// Notes each tab's page in History once it has loaded, or has been
    /// shown a moment while loading, and its title when that changes.
    pub(super) fn note_visits(&mut self, cx: &mut Context<Self>) {
        let now = history::now();
        let history = self.history.clone();
        let mut failed = None;
        let mut wait: Option<Duration> = None;
        for tab in &mut self.tabs {
            let Some(page) = &tab.page else { continue };
            if !michi_engine::url::is_web(&tab.uri) || (tab.noted.0 == tab.uri && tab.noted.1 == tab.title) {
                continue;
            }
            // Until it arrives, there's only the address it's going to.
            let Some(shown) = page.arrived() else { continue };
            if tab.loading && shown < SHOWN_FOR {
                wait = Some(wait.unwrap_or_default().max(SHOWN_FOR - shown));
                continue;
            }
            // Nothing of a private tab goes in History, only what its
            // bookmark button needs.
            if tab.is_private() {
                tab.bookmark = history.bookmark_for(&tab.uri);
                tab.noted = (tab.uri.clone(), tab.title.clone());
                continue;
            }
            let step = page.step();
            if tab.noted.0 != tab.uri {
                // On the same step, the page changed its own address.
                let noted = if tab.noted_step == step {
                    history.moved(tab.entry, &tab.uri, &tab.title, now)
                } else {
                    history.visit(tab.entry, &tab.uri, &tab.title, now)
                };
                match noted {
                    Ok((entry, page)) => {
                        tab.entry = Some(entry);
                        tab.entry_page = Some(page);
                        tab.titled = Some(Instant::now());
                    }
                    Err(error) => {
                        // The page isn't noted, so its text isn't read
                        // into the page before it.
                        tab.entry_page = None;
                        failed = Some(format!("Michi couldn't keep History: {error}"));
                    }
                }
                tab.bookmark = history.bookmark_for(&tab.uri);
            } else {
                // A title soon after loading is the page settling; after
                // that, a title that keeps changing is written now and then.
                let due = tab.titled.is_none_or(|at| at.elapsed() < TITLE_SETTLES || at.elapsed() >= TITLE_EVERY);
                if !due {
                    continue;
                }
                if let (Some(entry), Some(page)) = (tab.entry, tab.entry_page)
                    && let Err(error) = history.retitle(entry, page, &tab.title)
                {
                    failed = Some(format!("Michi couldn't keep History: {error}"));
                }
                if tab.titled.is_some_and(|at| at.elapsed() >= TITLE_SETTLES) {
                    tab.titled = Some(Instant::now());
                }
            }
            tab.noted = (tab.uri.clone(), tab.title.clone());
            tab.noted_step = step;
        }
        if let Some(wait) = wait {
            self.note_visits_in(wait, cx);
        }
        if let Some(problem) = failed {
            self.tell_history_problem(problem, cx);
        }
        self.read_page_text(cx);
    }

    /// Notes visits again once `wait` is over: a page that stalls while
    /// loading may give no other reason to look.
    fn note_visits_in(&mut self, wait: Duration, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.visit_waiting, true) {
            return;
        }
        cx.spawn(async move |browser, cx| {
            cx.background_executor().timer(wait).await;
            browser
                .update(cx, |browser, cx| {
                    browser.visit_waiting = false;
                    let mut changed = false;
                    for tab in &mut browser.tabs {
                        changed |= tab.refresh();
                    }
                    browser.note_visits(cx);
                    if changed {
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Writes a tab's last title, if a changing title wasn't written yet.
    pub(super) fn note_last_title(&self, tab: &crate::tabs::Tab) {
        if let (Some(entry), Some(page)) = (tab.entry, tab.entry_page)
            && tab.noted.0 == tab.uri
            && tab.noted.1 != tab.title
        {
            self.history.retitle(entry, page, &tab.title).ok();
        }
    }

    /// Says in the window that History isn't being kept, once.
    pub(super) fn tell_history_problem(&mut self, problem: String, cx: &mut Context<Self>) {
        log::warn!("{problem}");
        if !self.history_problem {
            self.history_problem = true;
            crate::store::tell(problem);
            cx.notify();
        }
    }

    /// Moves tabs nobody has looked at for a while into History, under
    /// Earlier, as the settings ask. Pinned and private tabs, the tab shown, and tabs
    /// loading or playing sound stay. A tab on a site whose data goes when
    /// its tab closes is closed, as if by hand.
    pub(super) fn settle_idle_tabs(&mut self, cx: &mut Context<Self>) {
        let Some(after) = crate::settings::get(cx).settle_after.after() else { return };
        let now = std::time::SystemTime::now();
        let idle: Vec<u64> = self
            .tabs
            .iter()
            .filter(|tab| tab.id != self.active && tab.pinned.is_none() && !tab.loading && !tab.is_private())
            .filter(|tab| michi_engine::url::is_web(&tab.uri))
            .filter(|tab| !tab.page.as_ref().is_some_and(|page| page.is_playing_audio()))
            .filter(|tab| now.duration_since(tab.seen).is_ok_and(|unseen| unseen >= after))
            .map(|tab| tab.id)
            .collect();
        // History may have been cleared since, which the count follows.
        let earlier = self.earlier;
        self.count_earlier();
        if idle.is_empty() {
            if self.earlier != earlier {
                cx.notify();
            }
            return;
        }
        let store = sites::get(cx);
        for id in idle {
            let Some(index) = self.index_of(id) else { continue };
            let tab = &self.tabs[index];
            if let Some(host) = michi_engine::url::host(&tab.uri).filter(|host| store.deletes_on_close(host)) {
                self.tabs.remove(index);
                self.delete_site_data(&host);
                continue;
            }
            self.note_last_title(tab);
            let seen = tab.seen.duration_since(std::time::SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
            // Its entry may have gone, cleared with History, and its page
            // may not have been noted yet.
            let entry = match tab.entry.filter(|&entry| tab.noted.0 == tab.uri && self.history.has_entry(entry)) {
                Some(entry) => Ok(entry),
                None => self.history.visit(tab.entry, &tab.uri, &tab.title, seen).map(|(entry, _)| entry),
            };
            let saved = match &tab.page {
                Some(page) => page.history(),
                None => tab.history.clone(),
            };
            // Only once it's kept does the tab go.
            match entry.and_then(|entry| self.history.settle(entry, saved.as_deref())) {
                Ok(()) => {
                    self.tabs.remove(index);
                    log::debug!("moved a tab nobody looked at to History");
                }
                Err(error) => {
                    self.tell_history_problem(format!("Michi couldn't move a tab to History: {error}"), cx);
                    break;
                }
            }
        }
        self.profile.end_idle_processes();
        self.count_earlier();
        cx.notify();
    }

    /// Counts the tabs waiting under Earlier.
    pub(super) fn count_earlier(&mut self) {
        let open: Vec<i64> = self.tabs.iter().filter_map(|tab| tab.entry).collect();
        let settled = self.history.settled_since(0);
        // A settled tab that's been reopened is open, not waiting.
        let reopened = open.iter().filter(|&&entry| self.history.entry(entry).is_some_and(|e| e.settled)).count();
        self.earlier = settled.saturating_sub(reopened as u32);
    }

    /// Indexes the text of pages that have loaded, for search. Not for
    /// pinned tabs, which are mostly mail and the like, nor for sites whose
    /// data goes when their tab closes.
    fn read_page_text(&mut self, cx: &mut Context<Self>) {
        let store = sites::get(cx);
        let mut wanted = Vec::new();
        for tab in &mut self.tabs {
            let (Some(page), Some(page_id)) = (tab.page.clone(), tab.entry_page) else { continue };
            if tab.loading || tab.text_for == Some(page_id) || tab.noted.0 != tab.uri {
                continue;
            }
            tab.text_for = Some(page_id);
            if reads_text(tab.pinned.is_some(), &tab.uri, |host| store.deletes_on_close(host)) {
                wanted.push((page, page_id));
            }
        }
        for (page, page_id) in wanted {
            let (tx, rx) = async_channel::bounded(1);
            page.evaluate(TEXT_SCRIPT, Some("michi-text"), false, move |result| {
                tx.try_send(result).ok();
            });
            let history = self.history.clone();
            cx.spawn(async move |_, _| {
                let Ok(Ok(json)) = rx.recv().await else { return };
                let Ok((url, text)) = serde_json::from_str::<(String, String)>(&json) else { return };
                if let Err(error) = history.set_text(page_id, &url, &text) {
                    log::warn!("couldn't index a page for search: {error}");
                }
            })
            .detach();
        }
    }
}

/// Whether a tab's page text is read for search: not for pinned tabs, nor
/// for sites whose data goes when their tab closes, nor for addresses
/// with no host.
fn reads_text(pinned: bool, uri: &str, deletes_on_close: impl Fn(&str) -> bool) -> bool {
    !pinned && michi_engine::url::host(uri).is_some_and(|host| !deletes_on_close(&host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_text_only_where_it_may() {
        let deletes = |host: &str| host == "bank.example";
        assert!(reads_text(false, "https://news.example/a", deletes));
        assert!(!reads_text(true, "https://news.example/a", deletes));
        assert!(!reads_text(false, "https://bank.example/", deletes));
        assert!(!reads_text(false, "about:blank", deletes));
    }

    #[test]
    fn reads_as_much_text_as_history_keeps() {
        assert!(TEXT_SCRIPT.contains(&format!("slice(0, {})", history::MOST_TEXT)));
    }
}
