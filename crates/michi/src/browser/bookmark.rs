//! Bookmarking the page shown: the bookmark in the address bar, Ctrl+D,
//! and the popover for naming and tagging a bookmark.

use gpui::{
    AnyElement, Context, Entity, IntoElement, KeyDownEvent, ParentElement, Styled, Window, anchored, deferred, div,
    point, prelude::*, px, rgb, rgba, svg,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};

use super::Browser;
use crate::theme::*;

const WIDTH: f32 = 340.;

/// The popover for the bookmark of the page shown.
pub(super) struct BookmarkEditor {
    entry: i64,
    name: Entity<InputState>,
    tag: Entity<InputState>,
}

impl Browser {
    /// Bookmarks the page shown, or shows its bookmark if it has one.
    pub(super) fn bookmark_page(&mut self, _: &super::BookmarkPage, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tab(self.active).filter(|tab| michi_engine::url::is_web(&tab.uri)) else { return };
        if self.bookmark_editor.is_some() {
            return self.close_bookmark(window, cx);
        }
        let entry = match tab.bookmark {
            Some(entry) => entry,
            None => {
                let (uri, title, entry) = (tab.uri.clone(), tab.title.clone(), tab.entry);
                // A page bookmarked before it's noted in History.
                let noted = if tab.noted.0 == uri { entry } else { None };
                let entry = match noted {
                    Some(entry) => entry,
                    None => match self.history.visit(entry, &uri, &title, crate::history::now()) {
                        Ok((entry, page)) => {
                            if let Some(tab) = self.tab_mut(self.active) {
                                tab.entry = Some(entry);
                                tab.entry_page = Some(page);
                                tab.noted = (uri, title);
                            }
                            entry
                        }
                        Err(error) => return log::warn!("couldn't bookmark the page: {error}"),
                    },
                };
                if let Err(error) = self.history.set_kept(entry, true) {
                    return log::warn!("couldn't bookmark the page: {error}");
                }
                entry
            }
        };
        if let Some(tab) = self.tab_mut(self.active) {
            tab.bookmark = Some(entry);
        }
        let current = self.history.entry(entry).map(|e| e.title).unwrap_or_default();
        let name = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("Name");
            input.set_value(current, window, cx);
            input
        });
        cx.subscribe_in(&name, window, |browser, input, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                if let Some(editor) = &browser.bookmark_editor {
                    browser.history.set_name(editor.entry, &input.read(cx).value()).ok();
                }
            }
            InputEvent::PressEnter { .. } => browser.close_bookmark(window, cx),
            _ => {}
        })
        .detach();
        let tag = cx.new(|cx| InputState::new(window, cx).placeholder("Add a tag"));
        cx.subscribe_in(&tag, window, |browser, input, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                // A comma ends a tag, as Enter does.
                let value = input.read(cx).value().to_string();
                if value.contains(',') {
                    browser.add_tags(&value, window, cx);
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                let value = input.read(cx).value().to_string();
                if value.trim().is_empty() {
                    browser.close_bookmark(window, cx);
                } else {
                    browser.add_tags(&value, window, cx);
                }
            }
            _ => {}
        })
        .detach();
        tag.update(cx, |input, cx| input.focus(window, cx));
        self.bookmark_editor = Some(BookmarkEditor { entry, name, tag });
        cx.notify();
    }

    fn add_tags(&mut self, typed: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.bookmark_editor else { return };
        for tag in typed.split(',') {
            self.history.add_tag(editor.entry, tag).ok();
        }
        editor.tag.update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    pub(super) fn close_bookmark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bookmark_editor.take().is_some() {
            self.page_focus.focus(window, cx);
            self.refresh_history_page(cx);
            cx.notify();
        }
    }

    fn remove_bookmark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.bookmark_editor.take() else { return };
        if let Err(error) = self.history.set_kept(editor.entry, false) {
            log::warn!("couldn't remove the bookmark: {error}");
        }
        for tab in &mut self.tabs {
            if tab.bookmark == Some(editor.entry) {
                tab.bookmark = None;
            }
        }
        self.page_focus.focus(window, cx);
        self.refresh_history_page(cx);
        cx.notify();
    }

    /// The bookmark in the address bar: filled when the page is bookmarked.
    pub(super) fn render_bookmark_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tab = self.tab(self.active).filter(|tab| michi_engine::url::is_web(&tab.uri))?;
        let kept = tab.bookmark.is_some();
        Some(
            div()
                .id("bookmark-page")
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .hover(|s| s.bg(rgb(RAISED)))
                .child(
                    svg()
                        .path(if kept { "icons/bookmark-filled.svg" } else { "icons/bookmark.svg" })
                        .size(px(16.))
                        .text_color(rgb(if kept { WARNING } else { STATUS })),
                )
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|b, _, window, cx| b.bookmark_page(&super::BookmarkPage, window, cx)))
                .into_any_element(),
        )
    }

    pub(super) fn render_bookmark_editor(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editor = self.bookmark_editor.as_ref()?;
        let entry = self.history.entry(editor.entry)?;
        let typed = editor.tag.read(cx).value().trim().to_lowercase();
        let suggestions: Vec<String> = self
            .history
            .tags()
            .into_iter()
            .map(|(tag, _)| tag)
            .filter(|tag| !entry.tags.contains(tag) && (typed.is_empty() || tag.contains(&typed)))
            .take(8)
            .collect();
        let page = self.page_bounds.get();
        let beside = if self.privacy.is_some() { px(super::privacy::WIDTH) } else { px(0.) };
        let (left, top) = (page.origin.x, page.origin.y);
        let (width, height) = (page.size.width + beside, page.size.height);

        let label = |text: &'static str| div().mb(px(6.)).text_size(px(12.)).text_color(rgb(MUTED)).child(text);
        let field = |input: &Entity<InputState>| {
            div()
                .h(px(36.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(7.))
                .bg(rgb(FIELD))
                .border_1()
                .border_color(rgb(FIELD_LINE))
                .text_size(px(14.))
                .child(Input::new(input).appearance(false))
        };
        let tags = entry.tags.iter().map(|tag| {
            let removed = tag.clone();
            div()
                .id(("bookmark-tag", tag_id(tag)))
                .h(px(24.))
                .pl(px(9.))
                .pr(px(5.))
                .flex()
                .items_center()
                .gap(px(4.))
                .rounded(px(12.))
                .bg(rgb(SELECTED))
                .text_size(px(12.))
                .text_color(rgb(TEXT_STRONG))
                .child(tag.clone())
                .child(svg().path("icons/close.svg").size(px(11.)).text_color(rgb(MUTED)))
                .cursor_pointer()
                .on_click(cx.listener(move |b, _, _, cx| {
                    if let Some(editor) = &b.bookmark_editor {
                        b.history.remove_tag(editor.entry, &removed).ok();
                    }
                    cx.notify();
                }))
        });
        let suggested = suggestions.into_iter().map(|tag| {
            let added = tag.clone();
            div()
                .id(("suggested-tag", tag_id(&tag)))
                .h(px(24.))
                .px(px(9.))
                .flex()
                .items_center()
                .rounded(px(12.))
                .border_1()
                .border_color(rgb(EDGE))
                .text_size(px(12.))
                .text_color(rgb(STATUS))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(HOVER)))
                .child(format!("+ {tag}"))
                .on_click(cx.listener(move |b, _, window, cx| b.add_tags(&added, window, cx)))
        });

        let panel = div()
            .id("bookmark-editor")
            .w(px(WIDTH))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .rounded(px(12.))
            .bg(rgb(POPOVER))
            .border_1()
            .border_color(rgb(EDGE))
            .text_color(rgb(TEXT))
            .text_size(px(13.))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().text_size(px(15.)).font_weight(gpui::FontWeight::SEMIBOLD).child("Bookmarked"))
            .child(div().child(label("Name")).child(field(&editor.name)))
            .child(
                div()
                    .child(label("Tags"))
                    .child(field(&editor.tag))
                    .child(div().mt(px(8.)).flex().flex_wrap().gap(px(6.)).children(tags).children(suggested)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id("remove-bookmark")
                            .h(px(32.))
                            .px(px(4.))
                            .flex()
                            .items_center()
                            .text_color(rgb(SOFT))
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(TEXT_STRONG)))
                            .child("Remove bookmark")
                            .on_click(cx.listener(|b, _, window, cx| b.remove_bookmark(window, cx))),
                    )
                    .child(
                        div()
                            .id("bookmark-done")
                            .h(px(32.))
                            .px(px(14.))
                            .flex()
                            .items_center()
                            .rounded(px(7.))
                            .bg(rgb(TEXT))
                            .hover(|s| s.bg(rgb(TEXT_STRONG)))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(BG))
                            .child("Done")
                            .on_click(cx.listener(|b, _, window, cx| b.close_bookmark(window, cx))),
                    ),
            );

        Some(
            deferred(
                anchored().position(point(left, top)).child(
                    div()
                        .id("bookmark-scrim")
                        .w(width)
                        .h(height)
                        .flex()
                        .justify_end()
                        .items_start()
                        .pt(px(8.))
                        .pr(px(12.))
                        .bg(rgba(0x0c0c0b66))
                        .capture_key_down(cx.listener(|b, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                b.close_bookmark(window, cx);
                                cx.stop_propagation();
                            }
                        }))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|b, _, window, cx| b.close_bookmark(window, cx)),
                        )
                        .child(panel),
                ),
            )
            .into_any_element(),
        )
    }
}

/// A stable element id for a tag.
fn tag_id(tag: &str) -> u64 {
    tag.bytes().fold(5381u64, |h, b| h.wrapping_mul(33) ^ b as u64)
}
