//! Michi's own screens, Settings and History, shown over the page rather
//! than in tabs. History opens as a panel in the middle, as the address
//! panel does. Settings opens from the tab list's side and leaves some of
//! the page in view, since it changes the page as you go. Escape, the close
//! button, or a click on the page puts a screen away, and it keeps where
//! it was.

use gpui::{
    AnyElement, Context, ParentElement, Styled, Window, anchored, deferred, div, point, prelude::*, px, rgb, rgba, svg,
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

/// The History panel's widest.
const PANEL_WIDTH: f32 = 960.;

impl Screen {
    /// The Settings sheet's widest, and how much of the page it leaves in
    /// view.
    fn width(self) -> (f32, f32) {
        (1040., 320.)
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
        // Ready to type, and so Escape reaches it.
        match screen {
            Screen::Settings => self.settings_page.update(cx, |page, cx| page.focus_search(window, cx)),
            Screen::History => self.history_page.update(cx, |page, cx| page.focus_search(window, cx)),
        }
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
        let close = div()
            .id("close-screen")
            .absolute()
            .top(px(14.))
            .right(px(14.))
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .hover(|s| s.bg(rgb(RAISED)))
            .child(svg().path("icons/close.svg").size(px(16.)).text_color(rgb(STATUS)))
            .on_click(cx.listener(|b, _, window, cx| b.close_screen(window, cx)));
        let content: AnyElement = match screen {
            Screen::Settings => self.settings_page.clone().into_any_element(),
            Screen::History => self.history_page.clone().into_any_element(),
        };
        let total = f32::from(width);
        let (panel, scrim) = match screen {
            Screen::Settings => {
                let (widest, leave) = screen.width();
                // A narrow window gives Settings all of it.
                let sheet = if total - leave < 640. { total } else { (total - leave).min(widest) };
                let panel = div().w(px(sheet)).h_full().border_r_1().shadow_lg();
                (panel, div().bg(rgba(0x0c0c0b59)))
            }
            Screen::History => {
                let panel = div()
                    .w(px((total - 48.).min(PANEL_WIDTH)))
                    .h(height - px(48.))
                    .mt(px(24.))
                    .rounded(px(12.))
                    .border_1()
                    .overflow_hidden();
                (panel, div().justify_center().bg(rgba(0x0c0c0bb8)))
            }
        };
        let panel = panel
            .id("screen-panel")
            .relative()
            .flex_shrink_0()
            .bg(rgb(BG))
            .border_color(rgb(EDGE))
            // Clicks inside stay inside.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(content)
            .child(close);
        Some(
            deferred(
                anchored().position(point(left, top)).child(
                    scrim
                        .id("screen-scrim")
                        .w(width)
                        .h(height)
                        .flex()
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|b, _, window, cx| b.close_screen(window, cx)),
                        )
                        .child(panel),
                ),
            )
            .into_any_element(),
        )
    }
}
