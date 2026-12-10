//! A page's own dialogs (`alert`, `confirm`, `prompt`, and "Leave this
//! page?"), shown under the address bar like a permission prompt. The page
//! waits until you answer. A tab's dialogs wait for it to be shown, and a
//! site that keeps opening them can be told to stop.

use std::collections::HashMap;

use gpui::{
    AnyElement, Context, Entity, KeyDownEvent, ParentElement, Styled, Window, anchored, deferred, div, prelude::*, px,
    rgb,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use michi_engine::{DialogKind, ScriptDialog};

use super::Browser;
use crate::theme::*;

/// From this many dialogs, a site's dialog offers to stop the rest.
const OFFER_TO_STOP: u32 = 3;

/// A dialog waiting for an answer.
pub(super) struct Pending {
    tab: u64,
    /// Tells dialogs apart, so each one takes focus once when it's shown.
    serial: u64,
    dialog: ScriptDialog,
    /// The text field of a prompt.
    input: Option<Entity<InputState>>,
    /// Whether this one offers to stop the site's dialogs.
    offer_stop: bool,
}

/// Per tab: dialogs shown from each site, and the sites told to stop.
#[derive(Default)]
pub(super) struct DialogState {
    pub(super) pending: Vec<Pending>,
    counts: HashMap<(u64, String), u32>,
    stopped: std::collections::HashSet<(u64, String)>,
    next_serial: u64,
    /// The dialog that last took focus.
    focused: Option<u64>,
}

impl DialogState {
    /// The next dialog shown takes focus again, as after a tab switch.
    pub(super) fn forget_focus(&mut self) {
        self.focused = None;
    }
}

impl Browser {
    pub(super) fn connect_dialogs(&self, id: u64, page: &michi_engine::Page) {
        let events = self.events.clone();
        page.on_script_dialog(move |dialog| events.borrow_mut().push(super::PageEvent::Dialog { tab: id, dialog }));
    }

    pub(super) fn dialog_opened(
        &mut self,
        tab: u64,
        dialog: ScriptDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = (tab, dialog.site.clone());
        if self.dialogs.stopped.contains(&key) {
            // Leaving is never blocked by a site that was told to stop.
            return match dialog.kind {
                DialogKind::LeavePage => dialog.accept(None),
                _ => dialog.dismiss(),
            };
        }
        let count = self.dialogs.counts.entry(key).or_default();
        *count += 1;
        let offer_stop = *count >= OFFER_TO_STOP && dialog.kind != DialogKind::LeavePage;
        let input = match &dialog.kind {
            DialogKind::Prompt { default } => {
                let default = default.clone();
                let input = cx.new(|cx| InputState::new(window, cx).default_value(default));
                cx.subscribe_in(&input, window, move |browser, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        browser.answer_dialog(tab, true, window, cx);
                    }
                })
                .detach();
                Some(input)
            }
            _ => None,
        };
        let serial = self.dialogs.next_serial;
        self.dialogs.next_serial += 1;
        self.dialogs.pending.push(Pending { tab, serial, dialog, input, offer_stop });
        cx.notify();
    }

    /// Answers the tab's first dialog: OK or Leave when `accept`, otherwise
    /// Cancel or Stay.
    fn answer_dialog(&mut self, tab: u64, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.dialogs.pending.iter().position(|p| p.tab == tab) else { return };
        let pending = self.dialogs.pending.remove(index);
        if accept {
            let text = pending.input.as_ref().map(|input| input.read(cx).value().to_string());
            pending.dialog.accept(text.as_deref());
        } else {
            pending.dialog.dismiss();
        }
        // A page that was fullscreen when its dialog came couldn't finish
        // leaving while it waited, so it's asked again now it can.
        if let Some(page) = self.tab(tab).and_then(|t| t.page.as_ref()) {
            page.leave_fullscreen();
        }
        if !self.dialogs.pending.iter().any(|p| p.tab == self.active) {
            self.page_focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Closes this dialog and lets every later one from the site close at
    /// once, for as long as the tab stays open.
    fn stop_dialogs(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.dialogs.pending.iter().find(|p| p.tab == tab) else { return };
        let site = pending.dialog.site.clone();
        self.dialogs.stopped.insert((tab, site.clone()));
        self.answer_dialog(tab, false, window, cx);
        // Others already waiting from the same site go too.
        let (gone, kept): (Vec<_>, Vec<_>) =
            self.dialogs.pending.drain(..).partition(|p| p.tab == tab && p.dialog.site == site);
        self.dialogs.pending = kept;
        for pending in gone {
            pending.dialog.dismiss();
        }
    }

    /// Forgets dialogs and counts of closed tabs. A dialog dropped with its
    /// tab is cancelled.
    pub(super) fn drop_stale_dialogs(&mut self) {
        let tabs = &self.tabs;
        let open = |id: &u64| tabs.iter().any(|tab| tab.id == *id && tab.page.is_some());
        self.dialogs.pending.retain(|p| open(&p.tab));
        self.dialogs.counts.retain(|(tab, _), _| open(tab));
        self.dialogs.stopped.retain(|(tab, _)| open(tab));
    }

    /// The frame watcher's word on whether a tab's page holds a frame from
    /// another site.
    pub(super) fn frames_seen(&mut self, page: u64, message: &str, reply: michi_engine::Reply) {
        reply.send("null");
        let tab = self.tabs.iter_mut().find(|t| t.page.as_ref().is_some_and(|p| p.content_id() == page));
        if let Some(tab) = tab {
            tab.embeds = message == "true";
        }
    }

    /// Whether the tab has a dialog waiting, for keeping its page loaded.
    pub(super) fn has_dialog(&self, tab: u64) -> bool {
        self.dialogs.pending.iter().any(|p| p.tab == tab)
    }

    /// The active tab's first dialog, if it has one.
    pub(super) fn render_page_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        // It waits while the address panel is open, rather than cover it.
        if self.address_open {
            return None;
        }
        let pending = self.dialogs.pending.iter().find(|p| p.tab == self.active)?;
        let tab = pending.tab;
        let embeds = self.tab(tab).is_some_and(|t| t.embeds);
        // Never while you're typing somewhere else: a page could catch the
        // rest of what you type in its prompt, or take Enter as OK.
        let typing_elsewhere = self.screen.is_some() || self.find.open;
        if self.dialogs.focused != Some(pending.serial) && !typing_elsewhere {
            self.dialogs.focused = Some(pending.serial);
            match &pending.input {
                Some(input) => input.update(cx, |input, cx| input.focus(window, cx)),
                None => self.dialog_focus.focus(window, cx),
            }
        }
        let dialog = &pending.dialog;
        let button = crate::theme::popover_button;
        let (title, body) = match dialog.kind {
            DialogKind::LeavePage => ("Leave this page?".to_string(), "Changes you made may not be saved.".to_string()),
            _ if dialog.site.is_empty() => ("This page says".to_string(), dialog.message.clone()),
            _ => (format!("{} says", dialog.site), dialog.message.clone()),
        };
        let (cancel, ok) = match dialog.kind {
            DialogKind::Alert => (None, "OK"),
            DialogKind::LeavePage => (Some("Stay"), "Leave"),
            _ => (Some("Cancel"), "OK"),
        };
        let prompt = matches!(dialog.kind, DialogKind::Prompt { .. });
        let card = div()
            .id("page-dialog")
            .track_focus(&self.dialog_focus)
            .w(px(400.))
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .rounded(px(10.))
            .bg(rgb(POPOVER))
            .border_1()
            .border_color(rgb(POPOVER_LINE))
            .shadow_lg()
            .text_color(rgb(TEXT_STRONG))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(move |b, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    // A prompt's field answers Enter itself.
                    "enter" if !prompt => b.answer_dialog(tab, true, window, cx),
                    "escape" => b.answer_dialog(tab, false, window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(div().text_size(px(14.)).font_weight(gpui::FontWeight::SEMIBOLD).child(title))
            .when(!body.is_empty(), |card| {
                card.child(
                    div()
                        .id("page-dialog-message")
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .text_size(px(14.))
                        .text_color(rgb(TEXT))
                        .whitespace_normal()
                        .child(body),
                )
            })
            .when(embeds && dialog.kind != DialogKind::LeavePage, |card| {
                card.child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(MUTED))
                        .whitespace_normal()
                        .child("It may come from something embedded in the page, such as an ad."),
                )
            })
            .children(pending.input.as_ref().map(Input::new))
            .child(div().h(px(1.)).bg(rgb(LINE)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(pending.offer_stop, |row| {
                        row.child(
                            div()
                                .id("page-dialog-stop")
                                .text_size(px(13.))
                                .text_color(rgb(MUTED))
                                .cursor_pointer()
                                .hover(|s| s.text_color(rgb(TEXT_STRONG)))
                                .child("Stop dialogs from this site")
                                .on_click(cx.listener(move |b, _, window, cx| b.stop_dialogs(tab, window, cx))),
                        )
                    })
                    .child(div().flex_1())
                    .children(cancel.map(|label| {
                        button("page-dialog-cancel", label, false)
                            .on_click(cx.listener(move |b, _, window, cx| b.answer_dialog(tab, false, window, cx)))
                    }))
                    .child(
                        button("page-dialog-ok", ok, true)
                            .on_click(cx.listener(move |b, _, window, cx| b.answer_dialog(tab, true, window, cx))),
                    ),
            );
        Some(
            div()
                .absolute()
                .top(px(36.))
                .left_0()
                .child(deferred(anchored().snap_to_window_with_margin(px(8.)).child(card)).with_priority(2))
                .into_any_element(),
        )
    }
}
