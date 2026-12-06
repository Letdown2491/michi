//! History and bookmarks, on one screen with a tab for each, at
//! `michi:history` and `michi:bookmarks`.
//!
//! History is where tabs go: an entry is one tab and the pages read in it,
//! and reopening it brings the tab back as it was. A bookmark is an entry
//! that stays. Entries grow dimmer as nobody comes back to them, and go
//! after [`KEPT_FOR`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, ParentElement, PathPromptOptions, Render, RenderImage,
    SharedString, Styled, Window, div, prelude::*, px, rgb, svg,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use michi_engine::Profile;

use crate::history::{Entry, Filter, History, KEPT_FOR, Page, now};
use crate::theme::*;

pub(super) const HISTORY_URI: &str = "michi:history";
pub(super) const BOOKMARKS_URI: &str = "michi:bookmarks";

const DAY: i64 = 24 * 60 * 60;

/// Which tab of the screen is shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum View {
    History,
    Bookmarks,
}

impl View {
    pub(super) fn uri(self) -> &'static str {
        match self {
            View::History => HISTORY_URI,
            View::Bookmarks => BOOKMARKS_URI,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Grouping {
    Day,
    Site,
}

/// What the screen asks of the browser.
pub(super) enum HistoryEvent {
    /// Bring back an entry's tab, or switch to it if it's open.
    Reopen(i64),
    /// Open one page from an entry's trail in a new tab.
    OpenPage(String),
    /// Show the other tab of the screen, so the address follows.
    Switched(View),
    /// Bookmarks changed, so the address bar's bookmark may need to.
    BookmarksChanged,
}

pub(super) struct HistoryPage {
    history: Rc<History>,
    profile: Rc<Profile>,
    view: View,
    grouping: Grouping,
    tag: Option<String>,
    query: Entity<InputState>,
    entries: Vec<Entry>,
    tags: Vec<(String, u32)>,
    bookmarks: u32,
    /// Entries whose tabs are open.
    open: Vec<i64>,
    /// The entry whose trail is shown, with its pages.
    expanded: HashSet<i64>,
    /// The pages read in each entry shown, oldest first.
    trails: HashMap<i64, Vec<Page>>,
    /// Icons by site, once WebKit has said; `None` for none kept.
    icons: HashMap<String, Option<(Arc<RenderImage>, bool)>>,
    /// What the last import or export did.
    status: Option<String>,
}

impl EventEmitter<HistoryEvent> for HistoryPage {}

impl HistoryPage {
    pub(super) fn new(history: Rc<History>, profile: Rc<Profile>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search titles, addresses and page text"));
        cx.subscribe(&query, |page, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                page.refresh(cx);
            }
        })
        .detach();
        Self {
            history,
            profile,
            view: View::History,
            grouping: Grouping::Day,
            tag: None,
            query,
            entries: Vec::new(),
            tags: Vec::new(),
            bookmarks: 0,
            open: Vec::new(),
            expanded: HashSet::new(),
            trails: HashMap::new(),
            icons: HashMap::new(),
            status: None,
        }
    }

    /// Shows the screen's `view`, with what's in History now.
    pub(super) fn show(&mut self, view: View, open: Vec<i64>, window: &mut Window, cx: &mut Context<Self>) {
        if self.view != view {
            self.view = view;
            self.status = None;
            self.set_placeholder(window, cx);
        }
        self.open = open;
        self.refresh(cx);
    }

    fn set_placeholder(&self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = match self.view {
            View::History => "Search titles, addresses and page text",
            View::Bookmarks => "Search bookmarks",
        };
        self.query.update(cx, |input, cx| input.set_placeholder(placeholder, window, cx));
    }

    fn switch(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        if self.view == view {
            return;
        }
        self.view = view;
        self.status = None;
        self.set_placeholder(window, cx);
        self.refresh(cx);
        cx.emit(HistoryEvent::Switched(view));
    }

    /// Reads the entries again.
    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value().trim().to_string();
        let bookmarks = self.view == View::Bookmarks;
        self.tags = self.history.tags();
        if self.tag.as_ref().is_some_and(|tag| !self.tags.iter().any(|(t, _)| t == tag)) {
            self.tag = None;
        }
        self.bookmarks = self.history.bookmark_count();
        self.entries = self.history.entries(&Filter {
            query,
            kept_only: bookmarks,
            tag: if bookmarks { self.tag.clone() } else { None },
            limit: 500,
        });
        let ids: Vec<i64> = self.entries.iter().filter(|e| e.pages > 1).map(|e| e.id).collect();
        self.trails = self.history.trails(&ids);
        self.find_icons(cx);
        cx.notify();
    }

    /// Asks WebKit for the icons it kept for the sites shown.
    fn find_icons(&mut self, cx: &mut Context<Self>) {
        for entry in &self.entries {
            if self.icons.contains_key(&entry.site) {
                continue;
            }
            self.icons.insert(entry.site.clone(), None);
            let site = entry.site.clone();
            let (tx, rx) = async_channel::bounded(1);
            self.profile.page_icon(&entry.url, move |icon| {
                tx.try_send(icon).ok();
            });
            cx.spawn(async move |page, cx| {
                let Ok(Some(icon)) = rx.recv().await else { return };
                let dark = crate::tabs::too_dark(&icon.bgra);
                let Some(image) = crate::tabs::render_image(icon) else { return };
                page.update(cx, |page, cx| {
                    page.icons.insert(site, Some((image, dark)));
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn toggle_bookmark(&mut self, id: i64, cx: &mut Context<Self>) {
        let kept = self.entries.iter().find(|e| e.id == id).is_some_and(|e| e.kept);
        if let Err(error) = self.history.set_kept(id, !kept) {
            log::warn!("couldn't change a bookmark: {error}");
        }
        self.refresh(cx);
        cx.emit(HistoryEvent::BookmarksChanged);
    }

    fn toggle_trail(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        cx.notify();
    }

    fn import(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn(async move |page, cx| {
            let Ok(Ok(Some(paths))) = answer.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            page.update(cx, |page, cx| {
                page.status = Some(match std::fs::read(&path) {
                    Ok(bytes) => {
                        let bookmarks = crate::bookmarks_file::read(&String::from_utf8_lossy(&bytes));
                        match page.history.import(&bookmarks) {
                            Ok(0) if bookmarks.is_empty() => "That file has no bookmarks in it.".into(),
                            Ok(added) => format!("Imported {}.", count(added, "new bookmark", "new bookmarks")),
                            Err(error) => format!("Couldn't import the bookmarks: {error}."),
                        }
                    }
                    Err(error) => format!("Couldn't read {}: {error}.", path.display()),
                });
                page.refresh(cx);
                cx.emit(HistoryEvent::BookmarksChanged);
            })
            .ok();
        })
        .detach();
    }

    fn export(&mut self, cx: &mut Context<Self>) {
        let dir = glib::user_special_dir(glib::UserDirectory::Documents).unwrap_or_else(glib::home_dir);
        let answer = cx.prompt_for_new_path(&dir, Some("bookmarks.html"));
        let html = crate::bookmarks_file::write(&self.history.bookmarks());
        cx.spawn(async move |page, cx| {
            let Ok(Ok(Some(path))) = answer.await else { return };
            let status = match std::fs::write(&path, html) {
                Ok(()) => format!("Saved to {}.", short_path(&path)),
                Err(error) => format!("Couldn't save the bookmarks: {error}."),
            };
            page.update(cx, |page, cx| {
                page.status = Some(status);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = |view: View, label: &'static str| {
            let on = self.view == view;
            div()
                .id(label)
                .h(px(44.))
                .mb(px(-1.))
                .flex()
                .items_center()
                .border_b_2()
                .border_color(if on { rgb(SEAL) } else { gpui::transparent_black().into() })
                .text_size(px(22.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(if on { TEXT_STRONG } else { MUTED }))
                .when(!on, |tab| tab.cursor_pointer().hover(|s| s.text_color(rgb(TEXT))))
                .child(label)
                .on_click(cx.listener(move |page, _, window, cx| page.switch(view, window, cx)))
        };
        div()
            .flex()
            .gap(px(28.))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(tab(View::History, "History"))
            .child(tab(View::Bookmarks, "Bookmarks"))
    }

    fn render_search(&self) -> impl IntoElement {
        div()
            .h(px(40.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(8.))
            .bg(rgb(FIELD))
            .border_1()
            .border_color(rgb(EDGE))
            .text_size(px(14.))
            .child(svg().path("icons/search.svg").size(px(15.)).text_color(rgb(MUTED)))
            .child(div().flex_1().min_w_0().child(Input::new(&self.query).appearance(false)))
    }

    fn render_grouping(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let option = |grouping: Grouping, label: &'static str| {
            let on = self.grouping == grouping;
            div()
                .id(label)
                .h(px(30.))
                .px(px(14.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .text_size(px(13.))
                .when(on, |o| o.bg(rgb(SELECTED)).text_color(rgb(TEXT_STRONG)))
                .when(!on, |o| o.text_color(rgb(SOFT)).cursor_pointer().hover(|s| s.text_color(rgb(TEXT))))
                .child(label)
                .on_click(cx.listener(move |page, _, _, cx| {
                    page.grouping = grouping;
                    cx.notify();
                }))
        };
        div().flex().child(
            div()
                .flex()
                .gap(px(2.))
                .p(px(3.))
                .rounded(px(8.))
                .bg(rgb(POPOVER))
                .border_1()
                .border_color(rgb(EDGE))
                .child(option(Grouping::Day, "By day"))
                .child(option(Grouping::Site, "By site")),
        )
    }

    fn render_tag_chips(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let chip = |id: SharedString, label: SharedString, n: u32, tag: Option<String>, on: bool| {
            div()
                .id(id)
                .h(px(28.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(14.))
                .border_1()
                .text_size(px(12.))
                .when(on, |c| c.bg(rgb(SELECTED)).border_color(rgb(FIELD_HOVER_LINE)).text_color(rgb(TEXT_STRONG)))
                .when(!on, |c| {
                    c.border_color(rgb(EDGE)).text_color(rgb(STATUS)).cursor_pointer().hover(|s| s.bg(rgb(HOVER)))
                })
                .child(label)
                .child(div().font_family(MONO).text_size(px(11.)).text_color(rgb(MUTED)).child(n.to_string()))
                .on_click(cx.listener(move |page, _, _, cx| {
                    page.tag = tag.clone();
                    page.refresh(cx);
                }))
        };
        let mut chips = vec![chip("tag-all".into(), "All".into(), self.bookmarks, None, self.tag.is_none())];
        for (tag, n) in &self.tags {
            let on = self.tag.as_ref() == Some(tag);
            chips.push(chip(format!("tag-{tag}").into(), tag.clone().into(), *n, Some(tag.clone()), on));
        }
        div().flex().flex_wrap().items_center().gap(px(8.)).children(chips)
    }

    fn render_entry(&self, entry: &Entry, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let id = entry.id;
        let open = self.open.contains(&id);
        let age_days = ((now - entry.visited).max(0) / DAY) as f32;
        let color = if entry.kept || open { TEXT } else { faded(age_days) };
        let left = KEPT_FOR.as_secs() as i64 / DAY - age_days as i64;
        let expanded = self.expanded.contains(&id);

        let mut meta = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .child(div().font_family(MONO).child(entry.site.clone()));
        if entry.pages > 1 {
            meta = meta.child(format!("· {} pages", entry.pages));
        }
        for tag in &entry.tags {
            meta = meta.child(
                div()
                    .h(px(20.))
                    .px(px(7.))
                    .flex()
                    .items_center()
                    .rounded(px(10.))
                    .bg(rgb(RAISED))
                    .text_color(rgb(STATUS))
                    .text_size(px(11.))
                    .child(tag.clone()),
            );
        }

        let when = if open { "open".to_string() } else { time_label(entry.visited, now) };
        let row = div()
            .id(("entry", id as u64))
            .group("entry")
            .min_h(px(52.))
            .py(px(6.))
            .pl(px(10.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap(px(12.))
            .rounded(px(8.))
            .hover(|s| s.bg(rgb(HOVER)))
            .cursor_pointer()
            .child(self.icon_for(entry))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(div().truncate().text_size(px(14.)).text_color(rgb(color)).child(entry.title.clone()))
                    .child(meta),
            )
            .when(!entry.kept && !open && left <= 7, |row| {
                let text = match left {
                    ..=0 => "goes today".to_string(),
                    1 => "goes tomorrow".to_string(),
                    n => format!("goes in {n} days"),
                };
                row.child(div().font_family(MONO).text_size(px(11.)).text_color(rgb(MUTED)).child(text))
            })
            .child(
                div()
                    .invisible()
                    .group_hover("entry", |s| s.visible())
                    .h(px(28.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(POPOVER_LINE))
                    .text_size(px(12.))
                    .text_color(rgb(TEXT_STRONG))
                    .child(if open { "Switch to" } else { "Reopen" }),
            )
            .child(
                div()
                    .min_w(px(58.))
                    .flex()
                    .justify_end()
                    .font_family(MONO)
                    .text_size(px(11.))
                    .text_color(rgb(MUTED))
                    .child(when),
            )
            .child(
                div()
                    .id(("bookmark", id as u64))
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .hover(|s| s.bg(rgb(SELECTED)))
                    .child(
                        svg()
                            .path(if entry.kept { "icons/bookmark-filled.svg" } else { "icons/bookmark.svg" })
                            .size(px(14.))
                            .text_color(rgb(if entry.kept { WARNING } else { MARK })),
                    )
                    .on_click(cx.listener(move |page, _, _, cx| {
                        cx.stop_propagation();
                        page.toggle_bookmark(id, cx);
                    })),
            )
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(HistoryEvent::Reopen(id))));

        // The pages read before, newest first, as the tab went.
        let Some(pages) = self.trails.get(&id).filter(|pages| pages.len() > 1) else {
            return row.into_any_element();
        };
        const SHOWN: usize = 4;
        let earlier = &pages[..pages.len() - 1];
        let hidden = if expanded { 0 } else { earlier.len().saturating_sub(SHOWN) };
        let trail = earlier.iter().rev().take(earlier.len() - hidden).map(|page| {
            let url = page.url.clone();
            let title = if page.title.is_empty() { page.url.clone() } else { page.title.clone() };
            div()
                .id(("trail", page.id as u64))
                .relative()
                .flex()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .absolute()
                        .left(px(-19.))
                        .top(px(5.))
                        .size(px(9.))
                        .rounded(px(4.5))
                        .border_1()
                        .border_color(rgb(MUTED))
                        .bg(rgb(BG)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .text_color(rgb(STATUS))
                        .cursor_pointer()
                        .hover(|s| s.text_color(rgb(TEXT_STRONG)))
                        .child(title),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(MONO)
                        .text_size(px(11.))
                        .text_color(rgb(MUTED))
                        .child(time_label(page.at, now)),
                )
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(HistoryEvent::OpenPage(url.clone()))))
        });
        let more = (expanded || hidden > 0).then(|| {
            div()
                .id(("more", id as u64))
                .text_size(px(12.))
                .text_color(rgb(MUTED))
                .cursor_pointer()
                .hover(|s| s.text_color(rgb(TEXT)))
                .child(if expanded { "Show fewer".to_string() } else { format!("Show {hidden} more") })
                .on_click(cx.listener(move |page, _, _, cx| page.toggle_trail(id, cx)))
        });
        div()
            .flex()
            .flex_col()
            .child(row)
            .child(
                div()
                    .ml(px(46.))
                    .mt(px(2.))
                    .mb(px(8.))
                    .py(px(2.))
                    .pl(px(14.))
                    .max_w(px(560.))
                    .border_l_1()
                    .border_color(rgb(POPOVER_LINE))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .children(trail)
                    .children(more),
            )
            .into_any_element()
    }

    fn icon_for(&self, entry: &Entry) -> AnyElement {
        const SIZE: f32 = 22.;
        match self.icons.get(&entry.site).cloned().flatten() {
            Some((image, true)) => div()
                .size(px(SIZE))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .bg(rgb(ICON_TILE))
                .child(gpui::img(image).size(px(SIZE * 0.8)))
                .into_any_element(),
            Some((image, false)) => gpui::img(image).size(px(SIZE)).flex_shrink_0().into_any_element(),
            None => super::site_tile(&entry.url, &entry.title, SIZE).into_any_element(),
        }
    }

    fn render_entries(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let now = now();
        let searching = !self.query.read(cx).value().trim().is_empty();
        if self.entries.is_empty() {
            let text = match (self.view, searching) {
                (_, true) => "Nothing found.",
                (View::History, false) => "Nothing yet. Pages you read will show here.",
                (View::Bookmarks, false) if self.tag.is_some() => "No bookmarks with this tag.",
                (View::Bookmarks, false) => {
                    "No bookmarks yet. Ctrl+D, or the bookmark in the address bar, keeps the page you're on."
                }
            };
            return vec![div().py(px(24.)).px(px(10.)).text_color(rgb(MUTED)).child(text).into_any_element()];
        }
        if self.view == View::Bookmarks || searching {
            return self.entries.iter().map(|entry| self.render_entry(entry, now, cx)).collect();
        }
        let mut groups: Vec<(String, Vec<&Entry>)> = Vec::new();
        match self.grouping {
            Grouping::Day => {
                for entry in &self.entries {
                    let label = day_label(entry.visited, now);
                    match groups.last_mut() {
                        Some((last, entries)) if *last == label => entries.push(entry),
                        _ => groups.push((label, vec![entry])),
                    }
                }
            }
            Grouping::Site => {
                let mut by_site: BTreeMap<&str, Vec<&Entry>> = BTreeMap::new();
                for entry in &self.entries {
                    by_site.entry(entry.site.as_str()).or_default().push(entry);
                }
                groups = by_site.into_iter().map(|(site, entries)| (site.to_string(), entries)).collect();
                // The sites visited last first.
                groups.sort_by_key(|(_, entries)| std::cmp::Reverse(entries[0].visited));
            }
        }
        let mut out = Vec::new();
        for (label, entries) in groups {
            out.push(group_heading(&label, entries.len(), self.grouping == Grouping::Site));
            out.extend(entries.into_iter().map(|entry| self.render_entry(entry, now, cx)));
        }
        out
    }
}

impl Render for HistoryPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let about = match self.view {
            View::History => "Your tabs, where they went. Bookmark an entry and it stays.",
            View::Bookmarks => {
                "Pages you chose to keep. Ctrl+D, or the bookmark in the address bar, keeps the page you're on."
            }
        };
        let footnote = match self.view {
            View::History => {
                "Bookmarked entries stay bright and never go; the rest grow dimmer and go after 90 days. Sites set to Delete on close leave no history, and page text isn't kept for them or for pinned tabs. Clear History in Settings, Privacy and security."
            }
            View::Bookmarks => {
                "Bookmarks never fade. Export saves them as a bookmarks file any browser can import. Folders in an imported file come in as tags: a Rust folder inside Dev gives the tags dev and rust."
            }
        };
        let mut intro =
            div().flex().items_end().gap(px(8.)).child(div().flex_1().min_w_0().text_color(rgb(MUTED)).child(about));
        if self.view == View::Bookmarks {
            intro = intro
                .child(small_button("export", "Export…").on_click(cx.listener(|page, _, _, cx| page.export(cx))))
                .child(small_button("import", "Import…").on_click(cx.listener(|page, _, _, cx| page.import(cx))));
        }
        let entries = self.render_entries(cx);
        div().id("history-screen").size_full().overflow_y_scroll().bg(rgb(BG)).text_color(rgb(TEXT)).child(
            div()
                .w_full()
                .max_w(px(880.))
                .mx_auto()
                .px(px(40.))
                .py(px(36.))
                .flex()
                .flex_col()
                .gap(px(14.))
                .text_size(px(13.))
                .child(self.render_tabs(cx))
                .child(intro)
                .children(
                    self.status.clone().map(|status| div().text_size(px(13.)).text_color(rgb(STATUS)).child(status)),
                )
                .child(self.render_search())
                .when(self.view == View::History, |col| col.child(self.render_grouping(cx)))
                .when(self.view == View::Bookmarks && !self.tags.is_empty(), |col| col.child(self.render_tag_chips(cx)))
                .child(div().flex().flex_col().children(entries))
                .child(
                    div()
                        .mt(px(8.))
                        .pt(px(14.))
                        .border_t_1()
                        .border_color(rgb(LINE))
                        .font_family(MONO)
                        .text_size(px(11.))
                        .line_height(px(18.))
                        .text_color(rgb(MUTED))
                        .child(footnote),
                ),
        )
    }
}

fn small_button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(32.))
        .px(px(12.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(POPOVER_LINE))
        .text_size(px(12.))
        .text_color(rgb(TEXT_STRONG))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(HOVER)))
        .child(label)
}

fn group_heading(label: &str, n: usize, site: bool) -> AnyElement {
    div()
        .pt(px(18.))
        .pb(px(6.))
        .px(px(10.))
        .flex()
        .items_end()
        .justify_between()
        .border_b_1()
        .border_color(rgb(LINE))
        .child(
            div()
                .text_size(px(12.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb(MUTED))
                .when(site, |d| d.font_family(MONO))
                .child(if site { label.to_string() } else { label.to_uppercase() }),
        )
        .child(div().font_family(MONO).text_size(px(11.)).text_color(rgb(MUTED)).child(count(n, "tab", "tabs")))
        .into_any_element()
}

/// Text dims as an entry ages, from [`TEXT`] to [`MUTED`] at the end.
fn faded(age_days: f32) -> u32 {
    let t = (age_days / (KEPT_FOR.as_secs() as f32 / DAY as f32)).clamp(0., 1.);
    let mix = |shift: u32| {
        let from = ((TEXT >> shift) & 0xff) as f32;
        let to = ((MUTED >> shift) & 0xff) as f32;
        ((from + (to - from) * t).round() as u32) << shift
    };
    mix(16) | mix(8) | mix(0)
}

fn local(secs: i64) -> Option<glib::DateTime> {
    glib::DateTime::from_unix_local(secs).ok()
}

fn format(secs: i64, pattern: &str) -> String {
    local(secs).and_then(|d| d.format(pattern).ok()).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// How many days before today `secs` was, by the calendar.
fn days_ago(secs: i64, now: i64) -> i64 {
    let (Some(then), Some(today)) = (local(secs), local(now)) else { return 0 };
    let midnight = |d: &glib::DateTime| {
        glib::DateTime::from_local(d.year(), d.month(), d.day_of_month(), 0, 0, 0.).map(|d| d.to_unix()).unwrap_or(0)
    };
    ((midnight(&today) - midnight(&then)) as f64 / DAY as f64).round() as i64
}

fn day_label(secs: i64, now: i64) -> String {
    let same_year = local(secs).map(|d| d.year()) == local(now).map(|d| d.year());
    match days_ago(secs, now) {
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => format(secs, "%A"),
        7..=27 => format(secs, "%A %e %B"),
        _ if same_year => format(secs, "%B"),
        _ => format(secs, "%B %Y"),
    }
}

/// When an entry was visited, as its row shows it.
pub(super) fn time_label(secs: i64, now: i64) -> String {
    let same_year = local(secs).map(|d| d.year()) == local(now).map(|d| d.year());
    match days_ago(secs, now) {
        ..=1 => format(secs, "%H:%M"),
        _ if same_year => format(secs, "%e %b"),
        _ => format(secs, "%b %Y"),
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn short_path(path: &std::path::Path) -> String {
    let home = glib::home_dir();
    match path.strip_prefix(&home) {
        Ok(rest) => PathBuf::from("~").join(rest).display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fades_from_text_to_muted() {
        assert_eq!(faded(0.), TEXT);
        assert_eq!(faded(90.), MUTED);
        assert_eq!(faded(400.), MUTED);
        let half = faded(45.);
        assert!(half != TEXT && half != MUTED);
    }
}
