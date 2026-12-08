//! Fullscreen: a page's own (a video's button), and the whole window with
//! F11. Either hides the tab list and the address strip. A page's
//! fullscreen also makes the window fullscreen, and undoes it after.

use gpui::{Context, Window};

use super::{Browser, ToggleFullscreen};

#[derive(Default)]
pub(super) struct FullscreenState {
    /// The tab whose page is fullscreen.
    page: Option<u64>,
    /// F11 is on.
    window: bool,
    /// The window went fullscreen for the page, so leaving undoes it.
    made_window: bool,
    /// Where the page was before its controls were hidden.
    bounds_before: Option<gpui::Bounds<gpui::Pixels>>,
}

impl Browser {
    pub(super) fn connect_fullscreen(&self, id: u64, page: &michi_engine::Page) {
        let events = self.events.clone();
        page.on_fullscreen(move |on| events.borrow_mut().push(super::PageEvent::Fullscreen { tab: id, on }));
    }

    pub(super) fn page_fullscreen(&mut self, tab: u64, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if on {
            self.remember_bounds();
            self.fullscreen.page = Some(tab);
            if !window.is_fullscreen() {
                window.toggle_fullscreen();
                self.fullscreen.made_window = true;
            }
        } else if self.fullscreen.page == Some(tab) {
            self.fullscreen.page = None;
            if self.fullscreen.made_window && !self.fullscreen.window {
                // Not while WebKit is still leaving: the window is changed
                // once this event has been handled.
                cx.defer_in(window, |browser, window, cx| {
                    if browser.fullscreen.page.is_none() && !browser.fullscreen.window && window.is_fullscreen() {
                        window.toggle_fullscreen();
                    }
                    Self::redraw_after_toggle(window, cx);
                });
            }
            self.fullscreen.made_window = false;
            self.restore_bounds(window);
        }
        Self::redraw_after_toggle(window, cx);
    }

    /// The window's state changes while a frame may be under way, and the
    /// compositor may not send a new size when it stays the same, so the
    /// layout is drawn again once the change has gone through.
    fn redraw_after_toggle(window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        window.refresh();
        cx.defer_in(window, |_, window, cx| {
            window.refresh();
            cx.notify();
        });
    }

    pub(super) fn toggle_fullscreen(&mut self, _: &ToggleFullscreen, window: &mut Window, cx: &mut Context<Self>) {
        self.fullscreen.window = !self.fullscreen.window;
        if self.fullscreen.window {
            self.remember_bounds();
        } else {
            self.restore_bounds(window);
        }
        if self.fullscreen.window != window.is_fullscreen() && self.fullscreen.page.is_none() {
            window.toggle_fullscreen();
        }
        Self::redraw_after_toggle(window, cx);
    }

    fn remember_bounds(&mut self) {
        if !self.chrome_hidden() {
            self.fullscreen.bounds_before = Some(self.page_bounds.get());
        }
    }

    /// Puts the page back where it was as soon as its controls return. While
    /// the page covers the whole window, the compositor doesn't ask Michi's
    /// own surface for frames, so the layout that would move the page never
    /// gets drawn.
    fn restore_bounds(&mut self, window: &Window) {
        if self.chrome_hidden() {
            return;
        }
        if let Some(bounds) = self.fullscreen.bounds_before.take()
            && let Ok(platform) = self.surface.platform_surface()
        {
            platform.set_bounds(bounds.to_device_pixels(window.scale_factor())).ok();
        }
    }

    /// A page stays fullscreen only while its tab is shown.
    /// Escape leaves a page's fullscreen: WPE leaves it to the browser.
    /// Gives whether it did.
    pub(super) fn escape_fullscreen(&mut self) -> bool {
        let Some(page) =
            self.fullscreen.page.filter(|&tab| tab == self.active).and_then(|tab| self.tab(tab)?.page.clone())
        else {
            return false;
        };
        page.leave_fullscreen();
        true
    }

    /// Brings the tab list and the address strip back, for something only
    /// they can show: a page's dialog, a permission prompt, find.
    pub(super) fn show_chrome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.fullscreen.window {
            self.toggle_fullscreen(&ToggleFullscreen, window, cx);
        }
        if let Some(tab) = self.fullscreen.page {
            if let Some(page) = self.tab(tab).and_then(|t| t.page.clone()) {
                page.leave_fullscreen();
            }
            self.page_fullscreen(tab, false, window, cx);
        }
    }

    /// Forgets a fullscreen whose page has gone, so the window comes back.
    pub(super) fn drop_stale_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.fullscreen.page
            && self.tab(tab).and_then(|t| t.page.as_ref()).is_none()
        {
            self.page_fullscreen(tab, false, window, cx);
        }
    }

    pub(super) fn leave_hidden_fullscreen(&mut self) {
        if let Some(tab) = self.fullscreen.page
            && tab != self.active
            && let Some(page) = self.tab(tab).and_then(|t| t.page.as_ref())
        {
            page.leave_fullscreen();
        }
    }

    /// Whether the tab list and the address strip are hidden.
    pub(super) fn chrome_hidden(&self) -> bool {
        self.fullscreen.window || self.fullscreen.page == Some(self.active)
    }
}
