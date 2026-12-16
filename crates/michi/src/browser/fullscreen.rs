//! Fullscreen: a page's own (a video's button), and the whole window with
//! F11. Either hides the tab list and the address strip. A page's
//! fullscreen also makes the window fullscreen, and undoes it after.

use std::rc::Rc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use gpui::{Bounds, Context, DevicePixels, Window, WindowCompositionSurface, point, size};
use raw_window_handle::RawWindowHandle;

use super::{Browser, ToggleFullscreen};
use crate::notice::{self, NoticeSurface};

/// How long the full screen notice stays.
const NOTICE_FOR: Duration = Duration::from_secs(4);

pub(super) struct Notice {
    surface: Rc<WindowCompositionSurface>,
    pixels: NoticeSurface,
    /// Counts notices, so a late drawing or timer for an old one does nothing.
    serial: u64,
}

impl Notice {
    pub(super) fn surface_id(&self) -> gpui::CompositionSurfaceId {
        self.surface.id()
    }
}

/// Makes the surface the full screen notice shows on, above `below`.
pub(super) fn notice_surface(
    composition: &gpui::WindowComposition,
    display: *mut std::ffi::c_void,
    below: gpui::CompositionSurfaceId,
) -> Result<Notice> {
    let surface = Rc::new(composition.create_native_surface()?);
    composition.place_above(surface.id(), below).ok();
    let platform = surface.platform_surface()?;
    platform.set_visible(false).ok();
    let handle = platform.platform_handle()?;
    let Ok(handle) = handle.downcast::<RawWindowHandle>() else { bail!("the notice's surface has no window handle") };
    let RawWindowHandle::Wayland(handle) = *handle else { bail!("the notice's surface isn't a Wayland surface") };
    // Safety: `display` is GPUI's own Wayland display, and the surface is
    // GPUI's, on it.
    let pixels =
        unsafe { NoticeSurface::new(display, handle.surface.as_ptr()) }.context("couldn't set up the notice")?;
    Ok(Notice { surface, pixels, serial: 0 })
}

pub(super) struct FullscreenState {
    /// Where "Press Esc to exit full screen" shows.
    notice: Option<Notice>,
    /// The tab whose page is fullscreen.
    page: Option<u64>,
    /// F11 is on.
    window: bool,
    /// The window went fullscreen for the page, so leaving undoes it.
    made_window: bool,
    /// Where the page was before its controls were hidden.
    bounds_before: Option<gpui::Bounds<gpui::Pixels>>,
}

impl FullscreenState {
    pub(super) fn new(notice: Option<Notice>) -> Self {
        Self { notice, page: None, window: false, made_window: false, bounds_before: None }
    }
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
            self.show_notice("Press Esc to exit full screen", window, cx);
        } else if self.fullscreen.page == Some(tab) {
            self.fullscreen.page = None;
            self.hide_notice();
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
            if self.fullscreen.page.is_none() {
                self.show_notice("Press F11 to exit full screen", window, cx);
            }
        } else {
            self.hide_notice();
            self.restore_bounds(window);
        }
        if self.fullscreen.window != window.is_fullscreen() && self.fullscreen.page.is_none() {
            window.toggle_fullscreen();
        }
        Self::redraw_after_toggle(window, cx);
    }

    /// Shows the notice for a few seconds. Its surface is placed now, so the
    /// frame that hides Michi's controls maps it; the drawing comes after.
    fn show_notice(&mut self, text: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(notice) = &mut self.fullscreen.notice else { return };
        notice.serial += 1;
        let serial = notice.serial;
        let scale = window.scale_factor();
        // Shown on the way into full screen, before Wayland resizes the
        // window, which will then fill its display.
        let width = window
            .display(cx)
            .map(|display| f32::from(display.bounds().size.width))
            .filter(|width| *width > 0.)
            .unwrap_or_else(|| f32::from(window.viewport_size().width));
        if let Ok(platform) = notice.surface.platform_surface() {
            let device = |logical: f32| DevicePixels((logical * scale).round() as i32);
            platform
                .set_bounds(Bounds {
                    origin: point(device(0.), device(0.)),
                    size: size(device(width), device(notice::STRIP_HEIGHT)),
                })
                .ok();
            platform.set_visible(true).ok();
        }
        let drawing = cx.background_executor().spawn(async move { notice::draw(text, width, scale) });
        let timer = cx.background_executor().timer(NOTICE_FOR);
        cx.spawn(async move |browser, cx| {
            let pixels = drawing.await;
            let shown = browser.update(cx, |browser, _| {
                let notice = browser.fullscreen.notice.as_mut().filter(|n| n.serial == serial)?;
                if let Err(error) = notice.pixels.show(&pixels) {
                    log::warn!("couldn't show the full screen notice: {error:#}");
                }
                Some(())
            });
            if !matches!(shown, Ok(Some(()))) {
                return;
            }
            timer.await;
            browser
                .update(cx, |browser, _| {
                    if browser.fullscreen.notice.as_ref().is_some_and(|n| n.serial == serial) {
                        browser.hide_notice();
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Takes the notice away. It needs no frame from Michi to go.
    fn hide_notice(&mut self) {
        let Some(notice) = &mut self.fullscreen.notice else { return };
        notice.serial += 1;
        if let Ok(platform) = notice.surface.platform_surface() {
            platform.set_visible(false).ok();
        }
        notice.pixels.clear();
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
            // The page draws at its new size only once Michi has drawn a
            // frame, and until then it covers the window, so the compositor
            // asks Michi for no frames: each would wait for the other until
            // the next click, which would then land where the page was. So
            // the new size is applied to the frame already shown, and Michi's
            // own surface shows again. A page waiting in a dialog, which
            // can't draw at all, shows its dialog this way too.
            self.page_bounds.set(bounds);
            self.presenter.borrow_mut().apply_size();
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
