//! What the address panel offers besides the address: with nothing new
//! typed, the pages read in this tab; as you type, open tabs, then
//! bookmarks, then History.

use gpui::{AnyElement, Context, ParentElement, Styled, Window, div, prelude::*, px, rgb, svg};

use super::Browser;
use crate::history::Filter;
use crate::theme::*;

/// The most results shown in each group.
const MOST: usize = 5;

/// Where a result goes.
#[derive(Clone, PartialEq, Debug)]
pub(super) enum Target {
    /// Switch to this open tab.
    Tab(u64),
    /// Bring back this History entry's tab.
    Entry(i64),
    /// Go to this page in the tab shown.
    Page(String),
    /// Open History searched for this.
    AllHistory(String),
}

#[derive(Clone, Debug)]
pub(super) struct Found {
    pub title: String,
    /// Its page's address, for its site's icon.
    pub url: String,
    pub address: String,
    pub when: Option<String>,
    /// Whether it's bookmarked.
    pub kept: bool,
    pub target: Target,
}

/// The results for what's typed, in groups.
#[derive(Default)]
pub(super) struct Recall {
    /// What they're for: the typed text, or empty for the tab's trail.
    pub typed: Option<String>,
    pub groups: Vec<(&'static str, Vec<Found>)>,
    /// The result chosen with the arrow keys, counting through the groups.
    pub chosen: Option<usize>,
}

impl Recall {
    fn all(&self) -> impl Iterator<Item = &Found> {
        self.groups.iter().flat_map(|(_, found)| found)
    }

    fn len(&self) -> usize {
        self.all().count()
    }
}

impl Browser {
    /// What's typed, unless it's still the address shown.
    fn typed_search(&self, cx: &Context<Self>) -> String {
        let typed = self.address.read(cx).value().trim().to_string();
        if typed == michi_engine::url::display(&self.address_shown) { String::new() } else { typed }
    }

    /// Brings the results up to date with what's typed.
    pub(super) fn update_recall(&mut self, cx: &mut Context<Self>) {
        let typed = self.typed_search(cx);
        if self.recall.typed.as_deref() == Some(typed.as_str()) {
            return;
        }
        // A new tab has no trail of its own yet.
        let mut groups = match typed.is_empty() {
            true if self.address_for_new_tab => Vec::new(),
            true => self.trail(),
            false => self.search_everywhere(&typed),
        };
        if let Some(found) = self.search_this_site(&typed, cx) {
            groups.insert(0, ("THIS SITE", vec![found]));
        }
        self.recall = Recall { typed: Some(typed), groups, chosen: None };
    }

    /// Searching the site shown for the words typed, with the site's own
    /// search. Reads the site's OpenSearch description the first time it's
    /// needed, and offers it once that's done.
    fn search_this_site(&mut self, typed: &str, cx: &mut Context<Self>) -> Option<Found> {
        if self.address_for_new_tab || typed.is_empty() || crate::tabs::typed_address(typed).is_some() {
            return None;
        }
        let tab = self.tab(self.active)?;
        if let Some((name, url)) = tab.links.site_search(&tab.uri, typed) {
            return Some(Found {
                title: format!("Search {name} for “{typed}”"),
                address: michi_engine::url::host(&url).unwrap_or_default(),
                url: url.clone(),
                when: None,
                kept: false,
                target: Target::Page(url),
            });
        }
        let description = tab.links.search.clone().filter(|search| search.kind == "opensearch")?;
        // Only from the page's own site: reading it says someone is typing.
        let site = michi_engine::url::site_of(&tab.uri)?;
        let from = michi_engine::url::host(&description.url)?;
        if !michi_engine::url::within(&from, &site) && !michi_engine::url::within(&site, &from) {
            return None;
        }
        self.read_opensearch(description.url, cx);
        None
    }

    /// Reads the active page's OpenSearch description into its search.
    fn read_opensearch(&mut self, href: String, cx: &mut Context<Self>) {
        let id = self.active;
        let Some(tab) = self.tab_mut(id) else { return };
        let Some(page) = tab.page.clone() else { return };
        // Read once: until it's done, and after it failed, there's none.
        let search = tab.links.search.take();
        let uri = tab.uri.clone();
        let script = crate::tabs::OPENSEARCH_SCRIPT.replace("HREF", &serde_json::Value::String(href).to_string());
        let (tx, rx) = async_channel::bounded(1);
        page.evaluate(&script, Some("michi-links"), true, move |result| {
            tx.try_send(result).ok();
        });
        cx.spawn(async move |browser, cx| {
            let Ok(Ok(json)) = rx.recv().await else { return };
            let Ok(Some(mut found)) = serde_json::from_str::<Option<crate::tabs::Link>>(&json) else { return };
            if found.title.is_empty() {
                found.title = search.map(|search| search.title).unwrap_or_default();
            }
            browser
                .update(cx, |browser, cx| {
                    if let Some(tab) = browser.tab_mut(id).filter(|tab| tab.uri == uri) {
                        tab.links.search = Some(found);
                        // Offer it for what's typed now.
                        browser.recall.typed = None;
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
    }

    /// The pages read in the tab shown, newest first, but the page itself.
    fn trail(&self) -> Vec<(&'static str, Vec<Found>)> {
        let Some(tab) = self.tab(self.active) else { return Vec::new() };
        let Some(entry) = tab.entry else { return Vec::new() };
        let now = crate::history::now();
        let bookmarked = self.history.bookmarked();
        let pages: Vec<Found> = self
            .history
            .pages(entry)
            .into_iter()
            .rev()
            .filter(|page| page.url != tab.uri)
            .take(8)
            .map(|page| Found {
                title: if page.title.is_empty() { page.url.clone() } else { page.title },
                url: page.url.clone(),
                address: michi_engine::url::display(&page.url),
                when: Some(when(page.at, now)),
                kept: bookmarked.contains(&page.url),
                target: Target::Page(page.url),
            })
            .collect();
        if pages.is_empty() { Vec::new() } else { vec![("EARLIER IN THIS TAB", pages)] }
    }

    fn search_everywhere(&self, typed: &str) -> Vec<(&'static str, Vec<Found>)> {
        let words: Vec<String> = typed.to_lowercase().split_whitespace().map(String::from).collect();
        let matches = |text: &str| {
            let text = text.to_lowercase();
            words.iter().all(|word| text.contains(word.as_str()))
        };
        // Open tabs, the one looked at last first.
        let mut tabs: Vec<&crate::tabs::Tab> = self
            .tabs
            .iter()
            .filter(|tab| tab.id != self.active && !tab.uri.is_empty())
            .filter(|tab| matches(&format!("{} {}", tab.title, tab.uri)))
            .collect();
        tabs.sort_by_key(|tab| std::cmp::Reverse(tab.seen));
        let open_entries: Vec<i64> = self.tabs.iter().filter_map(|tab| tab.entry).collect();
        let tabs: Vec<Found> = tabs
            .into_iter()
            .take(MOST)
            .map(|tab| Found {
                title: tab.label().to_string(),
                url: tab.uri.clone(),
                address: michi_engine::url::display(&tab.uri),
                when: Some(if tab.pinned.is_some() { "pinned".into() } else { "switch to".into() }),
                kept: tab.bookmark.is_some(),
                target: Target::Tab(tab.id),
            })
            .collect();
        let now = crate::history::now();
        let found = self.history.entries(&Filter { query: typed.to_string(), limit: 60, ..Default::default() });
        let bookmarked = self.history.bookmarked();
        let as_found = |entry: &crate::history::Entry| Found {
            title: if entry.pages > 1 {
                format!("{} · {} pages", entry.title, entry.pages)
            } else {
                entry.title.clone()
            },
            url: entry.url.clone(),
            address: michi_engine::url::display(&entry.url),
            when: Some(when(entry.visited, now)),
            kept: entry.kept || bookmarked.contains(&entry.url),
            target: Target::Entry(entry.id),
        };
        let bookmarks: Vec<Found> = found.iter().filter(|e| e.kept).take(MOST).map(as_found).collect();
        let mut history: Vec<Found> =
            found.iter().filter(|e| !e.kept && !open_entries.contains(&e.id)).take(MOST).map(as_found).collect();
        if !history.is_empty() {
            history.push(Found {
                title: format!("All history for “{typed}”"),
                url: String::new(),
                address: String::new(),
                when: Some(super::history_page::HISTORY_URI.into()),
                kept: false,
                target: Target::AllHistory(typed.to_string()),
            });
        }
        [("OPEN TABS", tabs), ("BOOKMARKS", bookmarks), ("HISTORY", history)]
            .into_iter()
            .filter(|(_, found)| !found.is_empty())
            .collect()
    }

    /// Moves the choice through the results with the arrow keys. Gives
    /// whether the key was for that.
    pub(super) fn choose_with_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let len = self.recall.len();
        if len == 0 {
            return false;
        }
        self.recall.chosen = match (key, self.recall.chosen) {
            ("down", None) => Some(0),
            ("down", Some(i)) => Some((i + 1).min(len - 1)),
            ("up", Some(0)) => None,
            ("up", Some(i)) => Some(i - 1),
            _ => return false,
        };
        cx.notify();
        true
    }

    /// Goes where the chosen result goes. Gives whether one was chosen.
    pub(super) fn go_to_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(found) = self.recall.chosen.and_then(|i| self.recall.all().nth(i)).cloned() else { return false };
        self.go_to_found(found.target, window, cx);
        true
    }

    fn go_to_found(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.close_address(window, cx);
        match target {
            Target::Tab(id) => self.activate(id, window, cx),
            Target::Entry(entry) => self.reopen_entry(entry, window, cx),
            Target::Page(url) => self.follow(url, window, cx),
            Target::AllHistory(text) => {
                self.open_history_view(super::history_page::View::History, window, cx);
                self.history_page.update(cx, |page, cx| page.search_for(&text, window, cx));
            }
        }
    }

    /// What Enter will do with what's typed, as the first row: search, or
    /// go to the address. Shown chosen until another row is.
    fn render_enter_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let typed = self.recall.typed.clone().filter(|typed| !typed.is_empty())?;
        let (icon, text) = match crate::tabs::typed_address(&typed) {
            Some(uri) => (
                "icons/globe.svg",
                format!("Go to {}", michi_engine::url::display(&uri).trim_start_matches("https://")),
            ),
            None => ("icons/search.svg", format!("Search {} for “{typed}”", crate::settings::get(cx).search_name())),
        };
        let chosen = self.recall.chosen.is_none();
        Some(
            div()
                .id("recall-enter")
                .flex()
                .items_center()
                .gap(px(12.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(6.))
                .when(chosen, |row| row.bg(rgb(POPOVER_ROW)))
                .hover(|s| s.bg(rgb(POPOVER_ROW)))
                .child(svg().path(icon).size(px(16.)).flex_shrink_0().text_color(rgb(STATUS)))
                .child(div().flex_1().min_w_0().truncate().text_color(rgb(TEXT_STRONG)).child(text))
                .when(chosen, |row| {
                    row.child(
                        div()
                            .flex_shrink_0()
                            .font_family(MONO)
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .child("Enter"),
                    )
                })
                .on_click(cx.listener(|b, _, window, cx| b.go_to_typed_address(window, cx)))
                .into_any_element(),
        )
    }

    pub(super) fn render_recall(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let enter = self.render_enter_row(cx);
        if self.recall.groups.is_empty() && enter.is_none() {
            return None;
        }
        let mut index = 0;
        let mut column = div().px(px(20.)).py(px(14.)).flex().flex_col().gap(px(14.)).children(enter);
        for (heading, found) in &self.recall.groups {
            let mut list = div().flex().flex_col().gap(px(2.));
            for result in found {
                let chosen = self.recall.chosen == Some(index);
                let target = result.target.clone();
                let icon = match &result.target {
                    Target::AllHistory(_) => div()
                        .size(px(16.))
                        .flex_shrink_0()
                        .child(svg().path("icons/history.svg").size(px(16.)).text_color(rgb(STATUS)))
                        .into_any_element(),
                    _ => self.history_page.update(cx, |page, cx| page.site_icon(&result.url, &result.title, 16., cx)),
                };
                list = list.child(
                    div()
                        .id(("recall", index))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .when(chosen, |row| row.bg(rgb(POPOVER_ROW)))
                        .hover(|s| s.bg(rgb(POPOVER_ROW)))
                        .child(icon)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(div().truncate().text_color(rgb(TEXT_STRONG)).child(result.title.clone()))
                                .when(!result.address.is_empty(), |text| {
                                    text.child(
                                        div()
                                            .truncate()
                                            .font_family(MONO)
                                            .text_size(px(11.))
                                            .text_color(rgb(MUTED))
                                            .child(result.address.clone()),
                                    )
                                }),
                        )
                        .when(result.kept, |row| {
                            row.child(svg().path("icons/bookmark-filled.svg").size(px(13.)).text_color(rgb(WARNING)))
                        })
                        .children(result.when.clone().map(|when| {
                            div()
                                .flex_shrink_0()
                                .font_family(MONO)
                                .text_size(px(11.))
                                .text_color(rgb(MUTED))
                                .child(when)
                        }))
                        .on_click(cx.listener(move |b, _, window, cx| b.go_to_found(target.clone(), window, cx))),
                );
                index += 1;
            }
            column = column.child(
                div()
                    .child(
                        div()
                            .mb(px(8.))
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(MUTED))
                            .child(*heading),
                    )
                    .child(list),
            );
        }
        Some(column.border_b_1().border_color(rgb(EDGE)).into_any_element())
    }
}

/// When something was, recently in words and before that as a date.
fn when(secs: i64, now: i64) -> String {
    let ago = (now - secs).max(0);
    if ago < 12 * 60 * 60 { super::privacy::ago(ago as u64) } else { super::history_page::time_label(secs, now) }
}
