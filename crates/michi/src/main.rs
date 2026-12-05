//! Michi, milestone 0: one WPE page drawn inside a GPUI window on Wayland,
//! with a GPUI popup that draws over it.

mod blocklists;
mod keys;
mod presenter;
mod pump;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use anyhow::{Context as _, Result, bail};
use gpui::{
    App, Bounds, Context, DispatchEventResult, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, KeyUpEvent, MouseButton, ParentElement, Pixels, PlatformInput, Render,
    ScrollDelta, SharedString, StatefulInteractiveElement, Styled, Window, WindowBounds,
    WindowCompositionSurface, WindowOptions, anchored, canvas, deferred, div, point, prelude::*,
    px, rgb, size,
};
use michi_engine::{Button, Engine, Modifiers, Page, Profile};
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle, RawWindowHandle};

use presenter::{Presenter, PresenterSink};

const STRIP_HEIGHT: f32 = 44.;

struct Browser {
    _engine: Engine,
    _profile: Rc<Profile>,
    page: Rc<Page>,
    surface: Rc<WindowCompositionSurface>,
    /// Where the page sits in the window, in logical pixels.
    page_bounds: Rc<Cell<Bounds<Pixels>>>,
    page_size: Rc<Cell<(i32, i32)>>,
    focus: FocusHandle,
    menu_open: bool,
    title: SharedString,
}

impl Browser {
    fn new(uri: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<Self> {
        let engine = Engine::new()?;
        let profile = Rc::new(open_profile()?);

        let display = match window
            .display_handle()
            .map_err(|error| anyhow::anyhow!("no display handle: {error:?}"))?
            .as_raw()
        {
            RawDisplayHandle::Wayland(handle) => handle.display.as_ptr(),
            _ => bail!("Michi needs a Wayland session"),
        };
        let presenter = Rc::new(RefCell::new(unsafe { Presenter::new(display)? }));

        let composition = window.enable_window_composition()?;
        let surface = Rc::new(composition.create_native_surface()?);
        let handle = surface.platform_surface()?.platform_handle()?;
        let RawWindowHandle::Wayland(handle) = *handle
            .downcast::<RawWindowHandle>()
            .ok()
            .context("the page surface has no window handle")?
        else {
            bail!("the page surface isn't a Wayland surface");
        };
        unsafe { presenter.borrow_mut().set_surface(handle.surface.as_ptr())? };

        let page = Rc::new(Page::new(&engine, &profile, 1280, 800, Box::new(PresenterSink(presenter.clone())))?);
        page.set_scale(window.scale_factor() as f64);
        page.load_uri(uri);

        // Pointer input over the page goes straight to WebKit.
        let page_bounds = Rc::new(Cell::new(Bounds::default()));
        {
            let page = page.clone();
            let page_bounds = page_bounds.clone();
            composition.on_input(surface.id(), move |input| {
                forward_pointer(&page, page_bounds.get(), input);
                DispatchEventResult { propagate: false, default_prevented: true }
            })?;
        }
        drop(composition);

        let blocklists_dir = glib::user_cache_dir().join("michi").join("blocklists");
        cx.spawn({
            let profile = profile.clone();
            async move |_, _| blocklists::run(profile, blocklists_dir).await
        })
        .detach();

        let focus = cx.focus_handle();
        focus.focus(window, cx);

        // WebKit runs on GLib's main loop; see pump.rs.
        let pump_presenter = presenter.clone();
        cx.spawn(async move |this, cx| {
            pump::run(pump_presenter, cx, |cx| {
                this.update(cx, |browser, cx| {
                    let title: SharedString = browser.page.title().unwrap_or_default().into();
                    if title != browser.title {
                        browser.title = title;
                        cx.notify();
                    }
                })
                .is_ok()
            })
            .await;
        })
        .detach();

        Ok(Self {
            _engine: engine,
            _profile: profile,
            page,
            surface,
            page_bounds,
            page_size: Rc::new(Cell::new((1280, 800))),
            focus,
            menu_open: false,
            title: SharedString::default(),
        })
    }
}

/// The default profile, in the usual XDG places:
/// `~/.local/share/michi/default`, `~/.cache/michi/default`, and the user's
/// downloads folder.
fn open_profile() -> Result<Profile> {
    let data = glib::user_data_dir().join("michi").join("default");
    let cache = glib::user_cache_dir().join("michi").join("default");
    let downloads = glib::user_special_dir(glib::UserDirectory::Downloads)
        .unwrap_or_else(|| glib::home_dir().join("Downloads"));
    log::info!("profile at {}, downloads to {}", data.display(), downloads.display());
    Profile::persistent(&data, &cache, &downloads)
}

fn modifiers(m: &gpui::Modifiers) -> Modifiers {
    Modifiers { control: m.control, shift: m.shift, alt: m.alt, meta: m.platform }
}

fn button(button: MouseButton) -> Option<Button> {
    match button {
        MouseButton::Left => Some(Button::Primary),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::Right => Some(Button::Secondary),
        _ => None,
    }
}

fn forward_pointer(page: &Page, bounds: Bounds<Pixels>, input: &PlatformInput) {
    let local = |p: gpui::Point<Pixels>| {
        (f32::from(p.x - bounds.origin.x) as f64, f32::from(p.y - bounds.origin.y) as f64)
    };
    match input {
        PlatformInput::MouseMove(e) => {
            let (x, y) = local(e.position);
            page.pointer_move(x, y, modifiers(&e.modifiers));
        }
        PlatformInput::MouseDown(e) => {
            if let Some(b) = button(e.button) {
                let (x, y) = local(e.position);
                page.pointer_button(true, b, x, y, e.click_count as u32, modifiers(&e.modifiers));
            }
        }
        PlatformInput::MouseUp(e) => {
            if let Some(b) = button(e.button) {
                let (x, y) = local(e.position);
                page.pointer_button(false, b, x, y, e.click_count as u32, modifiers(&e.modifiers));
            }
        }
        PlatformInput::Scroll(e) => {
            let (x, y) = local(e.position);
            let delta = match e.delta {
                ScrollDelta::Pixels(d) => {
                    michi_engine::ScrollDelta::Pixels(f32::from(d.x) as f64, f32::from(d.y) as f64)
                }
                ScrollDelta::Lines(d) => michi_engine::ScrollDelta::Lines(d.x as f64, d.y as f64),
            };
            page.scroll(delta, x, y, modifiers(&e.modifiers));
        }
        PlatformInput::MouseExited(_) => page.pointer_leave(),
        _ => {}
    }
}

impl Render for Browser {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = if self.title.is_empty() { "Michi".into() } else { self.title.clone() };
        let uri: SharedString = self.page.uri().unwrap_or_default().into();

        let strip = div()
            .id("strip")
            .h(px(STRIP_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_4()
            .px_3()
            .bg(rgb(0x181817))
            .border_b_1()
            .border_color(rgb(0x262624))
            .text_color(rgb(0xe8e4da))
            .text_sm()
            .child(
                div()
                    .id("seal")
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_sm()
                    .bg(rgb(0xc8431f))
                    .text_color(rgb(0xfff6ee))
                    .child("道")
                    .on_click(cx.listener(|browser, _, _, cx| {
                        browser.menu_open = !browser.menu_open;
                        cx.notify();
                    })),
            )
            .child(div().text_color(rgb(0xf3efe6)).child(title))
            .child(div().flex_1().text_color(rgb(0xa29d91)).truncate().child(uri));

        let surface = self.surface.clone();
        let page = self.page.clone();
        let page_bounds = self.page_bounds.clone();
        let page_size = self.page_size.clone();
        let host = canvas(
            move |bounds, window, _| {
                // Native surfaces are placed while their host prepaints.
                let scale = window.scale_factor();
                if let Ok(platform) = surface.platform_surface() {
                    platform.set_bounds(bounds.to_device_pixels(scale)).ok();
                }
                page_bounds.set(bounds);
                let size = (f32::from(bounds.size.width) as i32, f32::from(bounds.size.height) as i32);
                if size != page_size.get() && size.0 > 0 && size.1 > 0 {
                    page_size.set(size);
                    page.resize(size.0, size.1);
                    page.set_scale(scale as f64);
                }
            },
            |_, _, _, _| {},
        )
        .flex_1()
        .size_full();

        let page = self.page.clone();
        let key_page = self.page.clone();
        let page_area = div()
            .id("page")
            .flex_1()
            .min_h_0()
            .track_focus(&self.focus)
            .on_key_down(move |event: &KeyDownEvent, _, _| {
                if let Some((keyval, _)) = keys::keyval(&event.keystroke) {
                    page.key(true, 0, keyval, modifiers(&event.keystroke.modifiers));
                }
            })
            .on_key_up(move |event: &KeyUpEvent, _, _| {
                if let Some((keyval, _)) = keys::keyval(&event.keystroke) {
                    key_page.key(false, 0, keyval, modifiers(&event.keystroke.modifiers));
                }
            })
            .child(host);

        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x121211))
            .font_family("Noto Sans")
            .child(strip)
            .child(page_area);

        if self.menu_open {
            root = root.child(deferred(
                anchored().position(point(px(12.), px(STRIP_HEIGHT + 6.))).child(
                    div()
                        .w(px(320.))
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .rounded_md()
                        .bg(rgb(0x1b1a18))
                        .border_1()
                        .border_color(rgb(0x2e2d2a))
                        .text_color(rgb(0xe8e4da))
                        .text_sm()
                        .child(div().text_color(rgb(0xa29d91)).child("GPUI popup over the page"))
                        .child("If you can read this, overlays draw above WebKit."),
                ),
            ));
        }
        root
    }
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let uri = std::env::args().nth(1).unwrap_or_else(|| "https://example.org".into());

    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1280.), px(844.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some("org.michi.Michi".into()),
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            cx.new(|cx| match Browser::new(&uri, window, cx) {
                Ok(browser) => browser,
                Err(error) => {
                    log::error!("couldn't start: {error:#}");
                    std::process::exit(1);
                }
            })
        });
        if let Err(error) = opened {
            log::error!("couldn't open a window: {error:#}");
            cx.quit();
        }
        cx.activate(true);
    });
    Ok(())
}
