//! Michi's own screens, Settings and History, shown over the page rather
//! than in tabs. Each opens as a sheet from the tab list's side, leaving
//! some of the page in view: Settings changes it as you go. Escape, or a
//! click on the page, puts the screen away, and it keeps where it was.

use gpui::{
    AnyElement, Context, KeyDownEvent, ParentElement, Styled, Window, anchored, deferred, div, point, prelude::*, px,
    rgb, rgba,
};

use super::Browser;
use super::history_page::View;
use crate::theme::*;

/// A screen shown over the page.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Screen {
    Settings,
    History,
}

impl Screen {
    /// The sheet's widest, and how much of the page it leaves in view.
    fn width(self) -> (f32, f32) {
        match self {
            Screen::Settings => (1040., 320.),
            Screen::History => (980., 240.),
        }
    }
}

impl Browser {
    pub(super) fn show_screen(&mut self, screen: Screen, window: &mut Window, cx: &mut Context<Self>) {
        self.close_find(&super::CloseFind, window, cx);
        self.address_open = false;
        self.bookmark_editor = None;
        self.menu = None;
        self.page_menu = None;
        self.screen = Some(screen);
        cx.notify();
    }

    pub(super) fn open_history_view(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        let open: Vec<i64> = self.tabs.iter().filter_map(|tab| tab.entry).collect();
        self.history_page.update(cx, |page, cx| page.show(view, open, window, cx));
        self.show_screen(Screen::History, window, cx);
    }

    pub(super) fn close_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen.take().is_some() {
            self.page_focus.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn render_screen(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let screen = self.screen?;
        let page = self.page_bounds.get();
        let beside = if self.privacy.is_some() { px(super::privacy::WIDTH) } else { px(0.) };
        let (left, top) = (page.origin.x, page.origin.y);
        let (width, height) = (page.size.width + beside, page.size.height);
        let (widest, leave) = screen.width();
        let total = f32::from(width);
        // A narrow window gives the screen all of it.
        let sheet_width = if total - leave < 640. { total } else { (total - leave).min(widest) };
        let content: AnyElement = match screen {
            Screen::Settings => self.settings_page.clone().into_any_element(),
            Screen::History => self.history_page.clone().into_any_element(),
        };
        let sheet = div()
            .id("screen-sheet")
            .w(px(sheet_width))
            .h_full()
            .flex_shrink_0()
            .bg(rgb(BG))
            .border_r_1()
            .border_color(rgb(EDGE))
            .shadow_lg()
            // Clicks inside stay inside.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(content);
        Some(
            deferred(
                anchored().position(point(left, top)).child(
                    div()
                        .id("screen-scrim")
                        .w(width)
                        .h(height)
                        .flex()
                        .bg(rgba(0x0c0c0b59))
                        .capture_key_down(cx.listener(|b, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key != "escape" {
                                return;
                            }
                            // An open dropdown closes first.
                            if b.settings_page.update(cx, |page, cx| page.close_menu(cx)) {
                                return;
                            }
                            b.close_screen(window, cx);
                            cx.stop_propagation();
                        }))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|b, _, window, cx| b.close_screen(window, cx)),
                        )
                        .child(sheet),
                ),
            )
            .into_any_element(),
        )
    }
}
