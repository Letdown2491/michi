//! Noting where tabs go, in History: each page a tab shows, its title, and
//! the page's text for search.

use gpui::Context;

use super::Browser;
use crate::history;
use crate::sites;

/// Reads a page's text for search, in a world of Michi's own.
const TEXT_SCRIPT: &str = "(document.body ? document.body.innerText : '').slice(0, 20000)";

impl Browser {
    /// Notes each tab's page in History once it has loaded, and its title
    /// when that changes.
    pub(super) fn note_visits(&mut self, cx: &mut Context<Self>) {
        let now = history::now();
        let history = self.history.clone();
        for tab in &mut self.tabs {
            if tab.page.is_none() || tab.loading || !michi_engine::url::is_web(&tab.uri) {
                continue;
            }
            if tab.noted.0 == tab.uri && tab.noted.1 == tab.title {
                continue;
            }
            if tab.noted.0 != tab.uri {
                match history.visit(tab.entry, &tab.uri, &tab.title, now) {
                    Ok((entry, page)) => {
                        tab.entry = Some(entry);
                        tab.entry_page = Some(page);
                    }
                    Err(error) => log::warn!("couldn't note a visit in History: {error}"),
                }
                tab.bookmark = history.bookmark_for(&tab.uri);
            } else if let (Some(entry), Some(page)) = (tab.entry, tab.entry_page)
                && let Err(error) = history.retitle(entry, page, &tab.title)
            {
                log::warn!("couldn't note a title in History: {error}");
            }
            tab.noted = (tab.uri.clone(), tab.title.clone());
        }
        self.read_page_text(cx);
    }

    /// Moves tabs nobody has looked at for a while into History, under
    /// Earlier, as the settings ask. Pinned tabs, the tab shown, and tabs
    /// loading or playing sound stay.
    pub(super) fn settle_idle_tabs(&mut self, cx: &mut Context<Self>) {
        let Some(after) = crate::settings::get(cx).settle_after.after() else { return };
        let now = std::time::SystemTime::now();
        let idle: Vec<u64> = self
            .tabs
            .iter()
            .filter(|tab| tab.id != self.active && tab.pinned.is_none() && !tab.loading)
            .filter(|tab| michi_engine::url::is_web(&tab.uri))
            .filter(|tab| !tab.page.as_ref().is_some_and(|page| page.is_playing_audio()))
            .filter(|tab| now.duration_since(tab.seen).is_ok_and(|unseen| unseen >= after))
            .map(|tab| tab.id)
            .collect();
        if idle.is_empty() {
            return;
        }
        for id in idle {
            let Some(index) = self.index_of(id) else { continue };
            let mut tab = self.tabs.remove(index);
            let seen = tab.seen.duration_since(std::time::SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
            let entry = match tab.entry.filter(|_| tab.noted.0 == tab.uri || tab.page.is_none()) {
                Some(entry) => Some(entry),
                None => self.history.visit(tab.entry, &tab.uri, &tab.title, seen).ok().map(|(entry, _)| entry),
            };
            let Some(entry) = entry else { continue };
            let saved = match &tab.page {
                Some(page) => page.history(),
                None => tab.history.take(),
            };
            self.history.set_tab_history(entry, saved.as_deref()).ok();
            self.history.settle(entry).ok();
            log::debug!("moved a tab nobody looked at to History");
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
            if tab.loading || tab.text_for == tab.uri || tab.noted.0 != tab.uri {
                continue;
            }
            tab.text_for = tab.uri.clone();
            let private = tab.pinned.is_some()
                || michi_engine::url::host(&tab.uri).is_none_or(|host| store.deletes_on_close(&host));
            if !private {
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
                let Ok(text) = serde_json::from_str::<String>(&json) else { return };
                if let Err(error) = history.set_text(page_id, &text) {
                    log::warn!("couldn't index a page for search: {error}");
                }
            })
            .detach();
        }
    }
}
