//! Find in page. The find field takes the address field's place while it's
//! open, so the page never moves.

use gpui::{Context, ParentElement, Styled, Window, div, prelude::*, px, rgb, svg};
use gpui_kit::component::input::{Input, InputEvent, InputState};

use super::{Browser, CloseFind, Find, FindNext, FindPrevious, PageEvent};
use crate::theme::*;

/// What the find bar knows about the current search.
#[derive(Default)]
pub(super) struct FindState {
    pub open: bool,
    /// Matches for the current text, once WebKit has counted them.
    pub matches: Option<u32>,
    /// Which match is shown, from 1. WebKit finds the first from the top,
    /// then steps round, so counting the steps tells where it is.
    pub current: u32,
}

impl Browser {
    pub(super) fn find_input(window: &mut Window, cx: &mut Context<Self>) -> gpui::Entity<InputState> {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in page"));
        cx.subscribe_in(&input, window, |browser, _, event: &InputEvent, _, cx| match event {
            InputEvent::Change => browser.search(cx),
            InputEvent::PressEnter { shift, .. } => browser.step_match(!shift),
            _ => {}
        })
        .detach();
        input
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let text = self.find_input.read(cx).value().to_string();
        self.find.matches = None;
        self.find.current = 1;
        if let Some(page) = self.active_page() {
            page.find(&text);
        }
        cx.notify();
    }

    fn step_match(&mut self, forward: bool) {
        if let Some(n) = self.find.matches.filter(|&n| n > 0) {
            let current = self.find.current.clamp(1, n);
            self.find.current = if forward { current % n + 1 } else { (current + n - 2) % n + 1 };
        }
        if let Some(page) = self.active_page() {
            if forward { page.find_next() } else { page.find_previous() }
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
        if self.find.open { self.step_match(true) } else { self.open_find(&Find, window, cx) }
    }

    pub(super) fn find_previous(&mut self, _: &FindPrevious, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.open { self.step_match(false) } else { self.open_find(&Find, window, cx) }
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
        let status = match self.find.matches {
            _ if !has_text => String::new(),
            None => String::new(),
            Some(0) => "No matches".into(),
            Some(1) => "1 match".into(),
            Some(n) if n >= 1000 => format!("{} of 1000+", self.find.current.min(n)),
            Some(n) => format!("{} of {n}", self.find.current.min(n)),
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
                small("find-previous", "icons/chevron-up.svg").on_click(cx.listener(|b, _, _, _| b.step_match(false))),
            )
            .child(small("find-next", "icons/chevron-down.svg").on_click(cx.listener(|b, _, _, _| b.step_match(true))))
            .child(
                small("find-close", "icons/close.svg")
                    .on_click(cx.listener(|b, _, w, cx| b.close_find(&CloseFind, w, cx))),
            )
            .into_any_element()
    }
}
