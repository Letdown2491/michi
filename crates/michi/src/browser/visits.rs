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
