//! Find in page. The find field takes the address field's place while it's
//! open, so the page never moves.

use gpui::{Context, ParentElement, Styled, Window, div, prelude::*, px, rgb, svg};
use gpui_kit::component::input::{Input, InputEvent, InputState};

use super::{Browser, CloseFind, Find, FindNext, FindPrevious, PageEvent};
use crate::theme::*;

/// Says which match WebKit shows, from 1, or `null` if it can't tell.
/// WebKit selects the match it shows but doesn't say its place, so this
/// counts the matches in the visible text before the selection, the way
/// WebKit matches: ignoring case, with runs of spaces as one. A match in a
/// frame, or in a form field, isn't in the page's own selection.
const POSITION_SCRIPT: &str = r#"
const squash = (text) => text.toLowerCase().replace(/\s+/g, " ");
const query = squash(QUERY);
const selection = getSelection();
if (!query || !selection || selection.rangeCount === 0) return null;
const range = selection.getRangeAt(0);
if (squash(range.toString()) !== query) return null;
const root = document.body || document.documentElement;
const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
let before = "";
for (let node = walker.nextNode(); node; node = walker.nextNode()) {
  const here = node === range.startContainer;
  if (!here && range.comparePoint(node, 0) !== -1) break;
  const parent = node.parentElement;
  if (!parent || !parent.checkVisibility({ visibilityProperty: true })) continue;
  before += here ? node.data.slice(0, range.startOffset) : node.data;
  if (here) break;
}
const text = squash(before);
let count = 0;
for (let at = text.indexOf(query); at !== -1; at = text.indexOf(query, at + query.length)) count++;
return count + 1;
"#;

/// What the find bar knows about the current search.
#[derive(Default)]
pub(super) struct FindState {
    pub open: bool,
    /// Matches for the current text, once WebKit has counted them.
    pub matches: Option<u32>,
    /// Which match is shown, from 1, when Michi can tell.
    pub current: Option<u32>,
    /// The address searched, and which load of it, to search again on the
    /// next page.
    pub searched: String,
    searched_load: u64,
    /// Counts searches and steps, so a late answer about the shown match
    /// is dropped.
    serial: u64,
}

impl Browser {
    pub(super) fn find_input(window: &mut Window, cx: &mut Context<Self>) -> gpui::Entity<InputState> {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in page"));
        cx.subscribe_in(&input, window, |browser, _, event: &InputEvent, _, cx| match event {
            InputEvent::Change => browser.search(cx),
            InputEvent::PressEnter { shift, .. } => browser.step_match(!shift, cx),
            _ => {}
        })
        .detach();
        input
    }

    pub(super) fn search(&mut self, cx: &mut Context<Self>) {
        let text = self.find_input.read(cx).value().to_string();
        self.find.matches = None;
        self.find.current = None;
        self.find.serial += 1;
        let (uri, load) = self.tab(self.active).map_or((String::new(), 0), |tab| (tab.uri.clone(), tab.loads));
        self.find.searched = uri;
        self.find.searched_load = load;
        if let Some(page) = self.active_page() {
            page.find(&text);
        }
        cx.notify();
    }

    fn step_match(&mut self, forward: bool, cx: &mut Context<Self>) {
        // On a page not yet searched, Enter searches it.
        if self.tab(self.active).is_some_and(|tab| !self.searched(tab)) {
            return self.search(cx);
        }
        // WebKit answers each step with a new count, and the place is
        // found again then.
        self.find.serial += 1;
        if let Some(page) = self.active_page() {
            if forward { page.find_next() } else { page.find_previous() }
        }
    }

    /// WebKit found the text again: shows how many, and asks the page which
    /// one is shown.
    pub(super) fn found(&mut self, count: u32, cx: &mut Context<Self>) {
        self.find.matches = Some(count);
        self.find.current = None;
        cx.notify();
        let Some(page) = self.active_page().filter(|_| count > 0) else { return };
        let query = serde_json::Value::String(self.find_input.read(cx).value().to_string()).to_string();
        let script = POSITION_SCRIPT.replace("QUERY", &query);
        let serial = self.find.serial;
        let (tx, rx) = async_channel::bounded(1);
        page.evaluate(&script, Some("michi-find"), true, move |result| {
            tx.try_send(result).ok();
        });
        cx.spawn(async move |browser, cx| {
            let Ok(Ok(json)) = rx.recv().await else { return };
            let current = serde_json::from_str::<Option<u32>>(&json).ok().flatten();
            browser
                .update(cx, |browser, cx| {
                    let find = &mut browser.find;
                    if find.open && find.serial == serial {
                        // Never a place past the count, which WebKit stops at 1000.
                        find.current = current.filter(|&at| at >= 1 && find.matches.is_some_and(|n| at <= n));
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Whether the page shown is the one last searched.
    fn searched(&self, tab: &crate::tabs::Tab) -> bool {
        tab.uri == self.find.searched && tab.loads == self.find.searched_load
    }

    /// Searches again on a new page of the same site, whose highlights and
    /// count start over. Another site isn't searched until asked: WebKit
    /// selects what it finds, so the site could read the words.
    pub(super) fn search_new_page(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tab(self.active) else { return };
        if !self.find.open || tab.loading || self.searched(tab) {
            return;
        }
        let site = michi_engine::url::site_of;
        if site(&tab.uri).is_some() && site(&tab.uri) == site(&self.find.searched) {
            self.search(cx);
        } else if self.find.matches.is_some() {
            self.find.matches = None;
            self.find.current = None;
            cx.notify();
        }
    }

    pub(super) fn open_find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        // Over Settings, Ctrl+F searches the settings.
        if self.screen == Some(super::screens::Screen::Settings) {
            return self.settings_page.update(cx, |page, cx| page.focus_search(window, cx));
        }
        self.show_chrome(window, cx);
        self.find.open = true;
        self.find_input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.search(cx);
    }

    pub(super) fn find_next(&mut self, _: &FindNext, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.open { self.step_match(true, cx) } else { self.open_find(&Find, window, cx) }
    }

    pub(super) fn find_previous(&mut self, _: &FindPrevious, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.open { self.step_match(false, cx) } else { self.open_find(&Find, window, cx) }
    }

    pub(super) fn close_find(&mut self, _: &CloseFind, window: &mut Window, cx: &mut Context<Self>) {
        if !self.find.open {
            return;
        }
        self.find = FindState::default();
        if let Some(page) = self.active_page() {
            page.stop_finding();
        }
        self.page_focus.focus(window, cx);
        cx.notify();
    }

    /// Passes a page's search results to the bar, if it's the page on screen.
    pub(super) fn connect_find(&self, id: u64, page: &michi_engine::Page) {
        let events = self.events.clone();
        page.on_find_result(move |count| events.borrow_mut().push(PageEvent::FindResult { tab: id, count }));
    }

    /// The find field, shown in place of the address while finding.
    pub(super) fn render_find_field(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let has_text = !self.find_input.read(cx).value().is_empty();
        let status = match (self.find.matches, self.find.current) {
            _ if !has_text => String::new(),
            (None, _) => String::new(),
            (Some(0), _) => "No matches".into(),
            (Some(n), Some(at)) if n >= 1000 => format!("{at} of 1000+"),
            (Some(n), Some(at)) => format!("{at} of {n}"),
            (Some(1), None) => "1 match".into(),
            (Some(n), None) if n >= 1000 => "1000+ matches".into(),
            (Some(n), None) => format!("{n} matches"),
        };
        let small = |id: &'static str, path: &'static str| {
            div()
                .id(id)
                .size(px(24.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .hover(|s| s.bg(rgb(RAISED)))
                .child(svg().path(path).size(px(14.)).text_color(rgb(STATUS)))
        };
        div()
            .key_context("FindBar")
            .on_action(cx.listener(Self::close_find))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(
                div()
                    .pl(px(6.))
                    .flex_shrink_0()
                    .child(svg().path("icons/search.svg").size(px(13.)).text_color(rgb(MUTED))),
            )
            .child(div().flex_1().min_w_0().child(Input::new(&self.find_input).appearance(false)))
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(6.))
                    .text_size(px(12.))
                    .text_color(rgb(if self.find.matches == Some(0) && has_text { WARNING } else { MUTED }))
                    .child(status),
            )
            .child(
                small("find-previous", "icons/chevron-up.svg")
                    .on_click(cx.listener(|b, _, _, cx| b.step_match(false, cx))),
            )
            .child(
                small("find-next", "icons/chevron-down.svg")
                    .on_click(cx.listener(|b, _, _, cx| b.step_match(true, cx))),
            )
            .child(
                small("find-close", "icons/close.svg")
                    .on_click(cx.listener(|b, _, w, cx| b.close_find(&CloseFind, w, cx))),
            )
            .into_any_element()
    }
}
