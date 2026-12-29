//! History and bookmarks, on one screen with a tab for each, at
//! `michi:history` and `michi:bookmarks`.
//!
//! History lists every page read under the day it was read, keeping a
//! day's pages from one tab together, so the tab can come back as it was. Pages grow dimmer with age, and go after [`HISTORY_LASTS`].
//! A bookmark keeps one page for good.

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

use crate::history::{Entry, Filter, HISTORY_LASTS, History, Visit, now};
use crate::theme::*;

/// How many pages or bookmarks are listed at first, and how many more each
/// Show more adds.
const MOST_SHOWN: usize = 600;

/// How long typing pauses before History is searched.
const SEARCH_PAUSE: std::time::Duration = std::time::Duration::from_millis(150);

/// The most sites whose icons are kept.
const MOST_ICONS: usize = 300;

/// How long before asking again for an icon WebKit didn't have.
const ASK_AGAIN: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// The largest bookmarks file read: far more than any browser writes.
const MOST_IMPORT: u64 = 64 * 1024 * 1024;

pub(super) const HISTORY_URI: &str = "michi:history";
pub(super) const BOOKMARKS_URI: &str = "michi:bookmarks";

const DAY: i64 = 24 * 60 * 60;

/// Which tab of the screen is shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum View {
    History,
    Bookmarks,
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
    /// Open a page in a new tab.
    OpenPage(String),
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
    /// The bookmarks shown, on the Bookmarks tab.
    entries: Vec<Entry>,
    /// The pages shown, on the History tab.
    visits: Vec<Visit>,
    /// Every bookmarked address.
    bookmarked: HashSet<String>,
    tags: Vec<(String, u32)>,
    bookmarks: u32,
    /// Entries whose tabs are open.
    open: Vec<i64>,
    scroll: gpui::ScrollHandle,
    /// Icons by site, and whether they're dark. `None` while WebKit is
    /// asked, or when it had none, until [`ASK_AGAIN`] after it said so.
    icons: HashMap<String, Option<(Arc<RenderImage>, bool)>>,
    /// When WebKit said a site had no icon.
    no_icon: HashMap<String, std::time::Instant>,
    /// What the last import or export did.
    status: Option<String>,
    /// Counts what's typed in the search, to search once typing pauses.
    typed: u64,
    /// The most pages or bookmarks listed now.
    most: usize,
    /// Whether there's more than the list shows.
    more: bool,
    /// A row's right-click menu: its address, the page read when it's one,
    /// and where it opened.
    row_menu: Option<RowMenu>,
}

struct RowMenu {
    url: String,
    page: Option<i64>,
    at: gpui::Point<gpui::Pixels>,
}

impl EventEmitter<HistoryEvent> for HistoryPage {}

impl HistoryPage {
    pub(super) fn new(history: Rc<History>, profile: Rc<Profile>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search titles, addresses and page text"));
        cx.subscribe(&query, |page, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                // Searched once typing pauses, not on every key.
                page.typed += 1;
                let typed = page.typed;
                cx.spawn(async move |page, cx| {
                    cx.background_executor().timer(SEARCH_PAUSE).await;
                    page.update(cx, |page, cx| {
                        if page.typed == typed {
                            page.most = MOST_SHOWN;
                            page.refresh(cx);
                        }
                    })
                    .ok();
                })
                .detach();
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
            visits: Vec::new(),
            bookmarked: HashSet::new(),
            tags: Vec::new(),
            bookmarks: 0,
            open: Vec::new(),
            scroll: gpui::ScrollHandle::new(),
            icons: HashMap::new(),
            no_icon: HashMap::new(),
            status: None,
            typed: 0,
            most: MOST_SHOWN,
            more: false,
            row_menu: None,
        }
    }

    /// Puts the cursor in the search, ready to type.
    pub(super) fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    /// Shows the screen's `view`, with what's in History now.
    pub(super) fn show(&mut self, view: View, open: Vec<i64>, window: &mut Window, cx: &mut Context<Self>) {
        self.row_menu = None;
        self.most = MOST_SHOWN;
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
        self.most = MOST_SHOWN;
        self.status = None;
        self.set_placeholder(window, cx);
        self.refresh(cx);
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
        self.bookmarked = self.history.bookmarked();
        if bookmarks {
            self.visits.clear();
            self.entries =
                self.history.entries(&Filter { query, kept_only: true, tag: self.tag.clone(), limit: self.most + 1 });
            self.more = self.entries.len() > self.most;
            self.entries.truncate(self.most);
        } else {
            self.entries.clear();
            self.visits = self.history.visits(&query, self.most + 1);
            self.more = self.visits.len() > self.most;
            self.visits.truncate(self.most);
        }
        self.find_icons(cx);
        cx.notify();
    }

    /// Asks WebKit for the icons it kept for the sites shown.
    fn find_icons(&mut self, cx: &mut Context<Self>) {
        let urls: Vec<String> = self
            .entries
            .iter()
            .map(|entry| entry.url.clone())
            .chain(self.visits.iter().map(|visit| visit.page.url.clone()))
            .collect();
        for url in urls {
            self.find_icon(&url, cx);
        }
    }

    /// Looks up the icon of `url`'s site, once.
    fn find_icon(&mut self, url: &str, cx: &mut Context<Self>) {
        let site = site_of(url);
        if self.icons.contains_key(&site) {
            match self.no_icon.get(&site) {
                Some(said) if said.elapsed() >= ASK_AGAIN => {
                    self.no_icon.remove(&site);
                }
                _ => return,
            }
        }
        // Icons are kept for the sites shown lately, not every site ever.
        if self.icons.len() >= MOST_ICONS {
            self.icons.clear();
            self.no_icon.clear();
        }
        self.icons.insert(site.clone(), None);
        let (tx, rx) = async_channel::bounded(1);
        self.profile.page_icon(url, move |icon| {
            tx.try_send(icon).ok();
        });
        cx.spawn(async move |page, cx| {
            let found = rx.recv().await.ok().flatten().and_then(|icon| {
                let dark = crate::tabs::too_dark(&icon.bgra);
                crate::tabs::render_image(icon).map(|image| (image, dark))
            });
            page.update(cx, |page, cx| match found {
                Some(found) => {
                    page.icons.insert(site, Some(found));
                    cx.notify();
                }
                None => {
                    page.no_icon.insert(site, std::time::Instant::now());
                }
            })
            .ok();
        })
        .detach();
    }

    /// A site's icon for elsewhere in Michi, such as the address panel,
    /// looked up the first time it's asked for.
    pub(super) fn site_icon(&mut self, url: &str, title: &str, size: f32, cx: &mut Context<Self>) -> AnyElement {
        self.find_icon(url, cx);
        self.icon_sized(url, title, size)
    }

    /// Sets the search to `text`.
    pub(super) fn search_for(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |input, cx| input.set_value(text.to_string(), window, cx));
    }

    /// Bookmarks a page, or removes its bookmark.
    fn toggle_bookmark(&mut self, url: &str, title: &str, cx: &mut Context<Self>) {
        let done = match self.history.bookmark_for(url) {
            Some(bookmark) => self.history.unbookmark(bookmark),
            None => self.history.bookmark(url, title, now()).map(|_| ()),
        };
        if let Err(error) = done {
            self.status = Some(format!("Couldn't change the bookmark: {error}."));
        }
        self.refresh(cx);
        cx.emit(HistoryEvent::BookmarksChanged);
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
            // Read and parsed away from the window, which keeps drawing.
            let read = cx
                .background_executor()
                .spawn(async move {
                    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    if size > MOST_IMPORT {
                        return Err(format!("{} is too large to be a bookmarks file.", path.display()));
                    }
                    match std::fs::read(&path) {
                        Ok(bytes) => Ok(crate::bookmarks_file::read(&String::from_utf8_lossy(&bytes))),
                        Err(error) => Err(format!("Couldn't read {}: {error}.", path.display())),
                    }
                })
                .await;
            page.update(cx, |page, cx| {
                page.status = Some(match read {
                    Ok(bookmarks) => match page.history.import(&bookmarks) {
                        Ok(0) if bookmarks.is_empty() => "That file has no bookmarks in it.".into(),
                        Ok(added) => format!("Imported {}.", count(added, "new bookmark", "new bookmarks")),
                        Err(error) => format!("Couldn't import the bookmarks: {error}."),
                    },
                    Err(problem) => problem,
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

    /// A bookmark, on the Bookmarks tab.
    fn render_bookmark(&self, entry: &Entry, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let mut meta = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .child(div().font_family(MONO).child(entry.site.clone()));
        for tag in &entry.tags {
            meta = meta.child(tag_chip(tag));
        }
        let url = entry.url.clone();
        let (bookmark_url, title) = (entry.url.clone(), entry.title.clone());
        row(("bookmark-row", entry.id as u64))
            .child(self.icon_for(&entry.url, &entry.title))
            .child(row_text(&entry.title, TEXT, meta))
            .child(hover_button("Open"))
            .child(time_column(time_label(entry.started, now)))
            .child(bookmark_button(("bookmark", entry.id as u64), true).on_click(cx.listener(move |page, _, _, cx| {
                cx.stop_propagation();
                page.toggle_bookmark(&bookmark_url, &title, cx);
            })))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(HistoryEvent::OpenPage(url.clone()))))
            .on_mouse_down(gpui::MouseButton::Right, self.open_row_menu(entry.url.clone(), None, cx))
            .into_any_element()
    }

    /// Opens a row's menu where it was right-clicked.
    fn open_row_menu(
        &self,
        url: String,
        page: Option<i64>,
        cx: &mut Context<Self>,
    ) -> impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static {
        cx.listener(move |history, event: &gpui::MouseDownEvent, _, cx| {
            history.row_menu = Some(RowMenu { url: url.clone(), page, at: event.position });
            cx.stop_propagation();
            cx.notify();
        })
    }

    fn render_row_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.row_menu.as_ref()?;
        let item = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .h(px(30.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .hover(|s| s.bg(rgb(SELECTED)))
                .child(label)
        };
        let (open_url, copy_url) = (menu.url.clone(), menu.url.clone());
        let list = div()
            .id("history-row-menu")
            .w(px(220.))
            .p(px(4.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(rgb(POPOVER))
            .border_1()
            .border_color(rgb(EDGE))
            .text_color(rgb(TEXT))
            .text_size(px(13.))
            .on_mouse_down_out(cx.listener(|history, _, _, cx| {
                history.row_menu = None;
                cx.notify();
            }))
            .child(item("row-open", "Open in new tab").on_click(cx.listener(move |history, _, _, cx| {
                history.row_menu = None;
                cx.emit(HistoryEvent::OpenPage(open_url.clone()));
            })))
            .child(item("row-copy", "Copy address").on_click(cx.listener(move |history, _, _, cx| {
                history.row_menu = None;
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(michi_engine::url::clean_link(&copy_url)));
                cx.notify();
            })))
            .when_some(menu.page, |list, page| {
                list.child(item("row-delete", "Delete from History").on_click(cx.listener(move |history, _, _, cx| {
                    history.row_menu = None;
                    if let Err(error) = history.history.delete_page(page) {
                        crate::store::tell(format!("Michi couldn't delete the page from History: {error}"));
                    }
                    history.refresh(cx);
                })))
            });
        Some(
            gpui::deferred(gpui::anchored().position(menu.at).snap_to_window_with_margin(px(8.)).child(list))
                .into_any_element(),
        )
    }

    /// A page read, on the History tab. The newest page of each tab can
    /// bring the tab back.
    fn render_visit(&self, visit: &Visit, newest: bool, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let page = &visit.page;
        let entry = visit.entry;
        let open = self.open.contains(&entry);
        let kept = self.bookmarked.contains(&page.url);
        let age_days = ((now - page.at).max(0) / DAY) as f32;
        let color = if kept || open { TEXT } else { faded(age_days) };
        let left = HISTORY_LASTS.as_secs() as i64 / DAY - age_days as i64;
        let title = if page.title.is_empty() { page.url.clone() } else { page.title.clone() };
        let meta = div()
            .flex()
            .items_center()
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .child(div().min_w_0().truncate().font_family(MONO).child(michi_engine::url::display(&page.url)));
        let url = page.url.clone();
        let (bookmark_url, bookmark_title) = (page.url.clone(), title.clone());
        row(("visit", page.id as u64))
            .child(self.icon_for(&page.url, &title))
            .child(row_text(&title, color, meta))
            .when(newest && !open && left <= 7, |row| {
                let text = match left {
                    ..=0 => "goes today".to_string(),
                    1 => "goes tomorrow".to_string(),
                    n => format!("goes in {n} days"),
                };
                row.child(div().font_family(MONO).text_size(px(11.)).text_color(rgb(MUTED)).child(text))
            })
            .when(newest, |row| {
                row.child(
                    hover_button(if open { "Switch to tab" } else { "Reopen tab" })
                        .id(("reopen", page.id as u64))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(HistoryEvent::Reopen(entry));
                        })),
                )
            })
            .child(time_column(time_label(page.at, now)))
            .child(bookmark_button(("bookmark", page.id as u64), kept).on_click(cx.listener(move |page, _, _, cx| {
                cx.stop_propagation();
                page.toggle_bookmark(&bookmark_url, &bookmark_title, cx);
            })))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(HistoryEvent::OpenPage(url.clone()))))
            .on_mouse_down(gpui::MouseButton::Right, self.open_row_menu(page.url.clone(), Some(page.id), cx))
            .into_any_element()
    }

    /// Pages read, with those from one tab kept together by a line.
    /// `seen` holds the tabs listed already, whose newest page is above.
    fn render_visits(
        &self,
        visits: &[&Visit],
        seen: &mut HashSet<i64>,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let mut start = 0;
        while start < visits.len() {
            let entry = visits[start].entry;
            let end = visits[start..].iter().position(|v| v.entry != entry).map_or(visits.len(), |n| start + n);
            let newest = seen.insert(entry);
            let rows: Vec<AnyElement> = visits[start..end]
                .iter()
                .enumerate()
                .map(|(i, v)| self.render_visit(v, newest && i == 0, now, cx))
                .collect();
            out.push(
                div()
                    .flex()
                    .flex_col()
                    .my(px(2.))
                    .border_l_2()
                    .border_color(if rows.len() > 1 { rgb(EDGE).into() } else { gpui::transparent_black() })
                    .children(rows)
                    .into_any_element(),
            );
            start = end;
        }
        out
    }

    fn icon_for(&self, url: &str, title: &str) -> AnyElement {
        self.icon_sized(url, title, 22.)
    }

    fn icon_sized(&self, url: &str, title: &str, size: f32) -> AnyElement {
        super::site_icon(self.icons.get(&site_of(url)).cloned().flatten(), url, title, size)
    }

    fn render_entries(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let now = now();
        let searching = !self.query.read(cx).value().trim().is_empty();
        if self.entries.is_empty() && self.visits.is_empty() {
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
        if self.view == View::Bookmarks {
            return self.entries.iter().map(|entry| self.render_bookmark(entry, now, cx)).collect();
        }
        let visits: Vec<&Visit> = self.visits.iter().collect();
        let mut seen = HashSet::new();
        if searching {
            return self.render_visits(&visits, &mut seen, now, cx);
        }
        let mut groups: Vec<(String, Vec<&Visit>)> = Vec::new();
        match self.grouping {
            Grouping::Day => {
                for visit in visits {
                    let label = day_label(visit.page.at, now);
                    match groups.last_mut() {
                        Some((last, visits)) if *last == label => visits.push(visit),
                        _ => groups.push((label, vec![visit])),
                    }
                }
            }
            Grouping::Site => {
                let mut by_site: BTreeMap<String, Vec<&Visit>> = BTreeMap::new();
                for visit in visits {
                    by_site.entry(site_of(&visit.page.url)).or_default().push(visit);
                }
                groups = by_site.into_iter().collect();
                // The sites read last first.
                groups.sort_by_key(|(_, visits)| std::cmp::Reverse(visits.iter().map(|v| v.page.at).max()));
            }
        }
        let mut out = Vec::new();
        for (label, visits) in groups {
            out.push(group_heading(&label, visits.len(), self.grouping == Grouping::Site));
            out.extend(self.render_visits(&visits, &mut seen, now, cx));
        }
        out
    }
}

impl Render for HistoryPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let about = match self.view {
            View::History => "Every page you read, by day, with each day's pages from one tab kept together.",
            View::Bookmarks => {
                "Pages you chose to keep. Ctrl+D, or the bookmark in the address bar, keeps the page you're on."
            }
        };
        let footnote = match self.view {
            View::History => {
                "Pages grow dimmer as nobody comes back to them, and go after 90 days; bookmarked pages stay bright. Reopen tab brings a tab back with its back and forward history. Sites set to Delete on close leave no history, and page text isn't kept for them or for pinned tabs. Clear History in Settings, Privacy and security."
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
        let mut entries = self.render_entries(cx);
        if self.more {
            entries.push(
                div()
                    .py(px(16.))
                    .flex()
                    .justify_center()
                    .child(small_button("show-more", "Show more").on_click(cx.listener(|page, _, _, cx| {
                        page.most += MOST_SHOWN;
                        page.refresh(cx);
                    })))
                    .into_any_element(),
            );
        }
        let row_menu = self.render_row_menu(cx);
        div()
            .id("history-screen")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .bg(rgb(BG))
            .children(row_menu)
            .text_color(rgb(TEXT))
            .child(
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
                        self.status
                            .clone()
                            .map(|status| div().text_size(px(13.)).text_color(rgb(STATUS)).child(status)),
                    )
                    .child(self.render_search())
                    .when(self.view == View::History, |col| col.child(self.render_grouping(cx)))
                    .when(self.view == View::Bookmarks && !self.tags.is_empty(), |col| {
                        col.child(self.render_tag_chips(cx))
                    })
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
        .child(div().font_family(MONO).text_size(px(11.)).text_color(rgb(MUTED)).child(count(n, "page", "pages")))
        .into_any_element()
}

fn site_of(url: &str) -> String {
    michi_engine::url::site_of(url).unwrap_or_default()
}

/// A row of the list: icon, words, and what's on the right.
fn row(id: impl Into<gpui::ElementId>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .group("row")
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
}

fn row_text(title: &str, color: u32, meta: gpui::Div) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(div().truncate().text_size(px(14.)).text_color(rgb(color)).child(title.to_string()))
        .child(meta)
}

/// A button that shows while the pointer is over its row.
fn hover_button(label: &'static str) -> gpui::Div {
    div()
        .invisible()
        .group_hover("row", |s| s.visible())
        .flex_shrink_0()
        .h(px(28.))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(POPOVER_LINE))
        .text_size(px(12.))
        .text_color(rgb(TEXT_STRONG))
        .hover(|s| s.bg(rgb(SELECTED)))
        .child(label)
}

fn time_column(text: String) -> gpui::Div {
    div()
        .flex_shrink_0()
        .min_w(px(58.))
        .flex()
        .justify_end()
        .font_family(MONO)
        .text_size(px(11.))
        .text_color(rgb(MUTED))
        .child(text)
}

fn bookmark_button(id: impl Into<gpui::ElementId>, kept: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .hover(|s| s.bg(rgb(SELECTED)))
        .child(
            svg()
                .path(if kept { "icons/bookmark-filled.svg" } else { "icons/bookmark.svg" })
                .size(px(14.))
                .text_color(rgb(if kept { WARNING } else { MARK })),
        )
}

fn tag_chip(tag: &str) -> gpui::Div {
    div()
        .h(px(20.))
        .px(px(7.))
        .flex()
        .items_center()
        .rounded(px(10.))
        .bg(rgb(RAISED))
        .text_color(rgb(STATUS))
        .text_size(px(11.))
        .child(tag.to_string())
}

/// Text dims as an entry ages, from [`TEXT`] to [`MUTED`] at the end.
fn faded(age_days: f32) -> u32 {
    let t = (age_days / (HISTORY_LASTS.as_secs() as f32 / DAY as f32)).clamp(0., 1.);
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

/// A time as a row shows it: the hour for today and yesterday, the day
/// for this year, and the month before that.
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
