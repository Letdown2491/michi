//! Extensions' side panels, Firefox's `sidebarAction`: one of an
//! extension's pages beside the page you're on, which stays as you change
//! tabs. One shows at a time, on a surface of its own, and nothing runs
//! for it while it's closed.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent, ParentElement,
    Pixels, StatefulInteractiveElement, Styled, Window, WindowCompositionSurface, canvas, div, px, rgb,
};
use michi_engine::Page;
use serde_json::{Value, json};

use super::extensions::resolve;
use super::{Browser, PageEvent, icon_button, modifiers, share_clipboard};
use crate::keys;
use crate::presenter::Presenter;
use crate::tabs::TabSink;
use crate::theme::*;

const WIDTH: f32 = 360.;

pub(super) struct Panel {
    surface: Rc<WindowCompositionSurface>,
    pub presenter: Rc<RefCell<Presenter>>,
    /// The page it shows, for pointer input.
    page: Rc<RefCell<Option<Rc<Page>>>>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    pub clicked: Rc<Cell<bool>>,
    focus: FocusHandle,
    /// Whose panel is open.
    open: Option<String>,
    /// The pages and titles extensions gave their panels, by host, in place
    /// of the manifest's.
    pages: HashMap<String, String>,
    titles: HashMap<String, String>,
}

impl Panel {
    pub fn new(
        surface: Rc<WindowCompositionSurface>,
        presenter: Rc<RefCell<Presenter>>,
        page: Rc<RefCell<Option<Rc<Page>>>>,
        bounds: Rc<Cell<Bounds<Pixels>>>,
        clicked: Rc<Cell<bool>>,
        focus: FocusHandle,
    ) -> Self {
        Self {
            surface,
            presenter,
            page,
            bounds,
            clicked,
            focus,
            open: None,
            pages: HashMap::new(),
            titles: HashMap::new(),
        }
    }

    pub fn is_open_for(&self, host: &str) -> bool {
        self.open.as_deref() == Some(host)
    }

    pub fn page(&self) -> Option<Rc<Page>> {
        self.page.borrow().clone()
    }

    pub fn shows(&self, content_id: u64) -> bool {
        self.page.borrow().as_ref().is_some_and(|p| p.content_id() == content_id)
    }
}

impl Browser {
    /// The address of an extension's panel, if it has one.
    pub(super) fn panel_url(&self, host: &str) -> Option<String> {
        let extension = &self.ext.host.running.get(host)?.extension;
        let manifest = extension.manifest["sidebar_action"]["default_panel"].as_str()?;
        Some(match self.ext.panel.pages.get(host) {
            Some(url) => url.clone(),
            None => resolve(manifest, extension),
        })
    }

    pub(super) fn open_panel(&mut self, host: &str, cx: &mut Context<Self>) {
        let Some(url) = self.panel_url(host) else { return };
        if self.ext.panel.is_open_for(host) {
            return;
        }
        self.close_panel(cx);
        // The panel opens in the background's process, so wake it first.
        self.wake_background(host);
        let Some(running) = self.ext.host.running.get(host) else { return };
        let extension = running.extension.clone();
        let sink = TabSink { presenter: self.ext.panel.presenter.clone(), shown: Rc::new(Cell::new(true)) };
        let height = self.page_size.get().1;
        let created = match &running.background {
            Some(background) => background.new_related(&self.engine, WIDTH as i32, height, Box::new(sink)),
            None => Page::new(&self.engine, &self.profile, WIDTH as i32, height, Box::new(sink)),
        };
        let page = match created {
            Ok(page) => Rc::new(page),
            Err(error) => {
                log::warn!("couldn't open {}'s panel: {error:#}", extension.name);
                return;
            }
        };
        page.set_scale(self.scale.get());
        page.without_page_cache();
        self.connect_extension_page(&page, &extension);
        let events = self.events.clone();
        let closing = page.content_id();
        page.on_close(move || events.borrow_mut().push(PageEvent::PopupClosed { page: closing }));
        page.load_uri(&url);
        page.set_visible(true);
        *self.ext.panel.page.borrow_mut() = Some(page);
        self.ext.panel.open = Some(host.to_string());
        cx.notify();
    }

    pub(super) fn close_panel(&mut self, cx: &mut Context<Self>) {
        if self.ext.panel.open.take().is_none() {
            return;
        }
        let Some(page) = self.ext.panel.page.borrow_mut().take() else { return };
        self.ext.host.drop_page(page.content_id());
        // Before the page goes, as hiding answers its frames.
        self.ext.panel.presenter.borrow_mut().set_hidden(true);
        page.set_visible(false);
        drop(page);
        self.ext.panel.presenter.borrow_mut().forget_waiting();
        if let Ok(platform) = self.ext.panel.surface.platform_surface() {
            platform.set_visible(false).ok();
        }
        if let Some(current) = self.current.borrow().as_ref() {
            current.focus(true);
        }
        cx.notify();
    }

    pub(super) fn toggle_panel(&mut self, host: &str, cx: &mut Context<Self>) {
        if self.ext.panel.is_open_for(host) {
            self.close_panel(cx);
        } else {
            self.open_panel(host, cx);
        }
    }

    /// The panel was clicked: the keyboard is its.
    pub(super) fn focus_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.ext.panel.page() else { return };
        if let Some(current) = self.current.borrow().as_ref() {
            current.focus(false);
        }
        page.focus(true);
        window.focus(&self.ext.panel.focus, cx);
    }

    /// The page was clicked, so the panel no longer has the keyboard.
    pub(super) fn blur_panel(&mut self) {
        if let Some(panel) = self.ext.panel.page() {
            panel.focus(false);
            if let Some(current) = self.current.borrow().as_ref() {
                current.focus(true);
            }
        }
    }

    /// Forgets what a stopped extension set.
    pub(super) fn forget_panel(&mut self, host: &str, cx: &mut Context<Self>) {
        if self.ext.panel.is_open_for(host) {
            self.close_panel(cx);
        }
        self.ext.panel.pages.remove(host);
        self.ext.panel.titles.remove(host);
    }

    /// A `sidebarAction` call from one of the extension's pages.
    pub(super) fn panel_call(&mut self, host: &str, call: &str, details: &Value, cx: &mut Context<Self>) -> Value {
        match call {
            "sidebarAction.open" => self.open_panel(host, cx),
            "sidebarAction.close" => {
                if self.ext.panel.is_open_for(host) {
                    self.close_panel(cx);
                }
            }
            "sidebarAction.toggle" => self.toggle_panel(host, cx),
            "sidebarAction.isOpen" => return json!(self.ext.panel.is_open_for(host)),
            "sidebarAction.setPanel" => {
                let Some(extension) = self.ext.host.running.get(host).map(|r| r.extension.clone()) else {
                    return Value::Null;
                };
                // Only the extension's own pages show here.
                let url = details["panel"]
                    .as_str()
                    .filter(|p| !p.is_empty())
                    .map(|p| resolve(p, &extension))
                    .filter(|u| u.starts_with(&format!("{}/", extension.origin())));
                match url {
                    Some(url) => self.ext.panel.pages.insert(host.to_string(), url),
                    None => self.ext.panel.pages.remove(host),
                };
                if self.ext.panel.is_open_for(host)
                    && let Some((page, url)) = self.ext.panel.page().zip(self.panel_url(host))
                {
                    page.load_uri(&url);
                }
            }
            "sidebarAction.getPanel" => return json!(self.panel_url(host)),
            "sidebarAction.setTitle" => {
                match details["title"].as_str() {
                    Some(title) => self.ext.panel.titles.insert(host.to_string(), title.to_string()),
                    None => self.ext.panel.titles.remove(host),
                };
                cx.notify();
            }
            "sidebarAction.getTitle" => return json!(self.panel_title(host)),
            _ => {}
        }
        Value::Null
    }

    fn panel_title(&self, host: &str) -> String {
        if let Some(title) = self.ext.panel.titles.get(host) {
            return title.clone();
        }
        let Some(running) = self.ext.host.running.get(host) else { return String::new() };
        let manifest = &running.extension.manifest["sidebar_action"]["default_title"];
        manifest.as_str().unwrap_or(&running.extension.name).to_string()
    }

    /// The open panel, right of the page. `hidden` while the page has the
    /// whole window.
    pub(super) fn render_panel(
        &mut self,
        hidden: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let visible = !hidden && self.ext.panel.open.is_some();
        self.ext.panel.presenter.borrow_mut().set_hidden(!visible);
        if let Ok(platform) = self.ext.panel.surface.platform_surface() {
            platform.set_visible(visible).ok();
        }
        if !visible {
            return None;
        }
        let host = self.ext.panel.open.clone()?;
        let page = self.ext.panel.page()?;
        let extension = self.ext.host.running.get(&host)?.extension.clone();
        let surface = self.ext.panel.surface.clone();
        let bounds_cell = self.ext.panel.bounds.clone();
        let resized = page.clone();
        let scale = window.scale_factor();
        let area = canvas(
            move |bounds, _, _| {
                if let Ok(platform) = surface.platform_surface() {
                    platform.set_bounds(bounds.to_device_pixels(scale)).ok();
                }
                if bounds_cell.replace(bounds) != bounds {
                    resized.resize(f32::from(bounds.size.width) as i32, f32::from(bounds.size.height) as i32);
                    resized.set_scale(scale as f64);
                }
            },
            |_, _, _, _| {},
        )
        .flex_1()
        .size_full();
        let header = div()
            .h(px(36.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(12.))
            .pr(px(4.))
            .border_b_1()
            .border_color(rgb(LINE))
            .children(extension.icon.clone().map(|icon| gpui::img(icon).size(px(16.))))
            .child(div().flex_1().min_w_0().truncate().child(self.panel_title(&host)))
            .child(icon_button("close-panel", "icons/close.svg", "Close panel").on_click(cx.listener(
                |b, _, window, cx| {
                    b.close_panel(cx);
                    b.page_focus.focus(window, cx);
                },
            )));
        let bar = self.access_bar(&host, WIDTH - 1., cx);
        let engine = self.engine.clone();
        let (key_page, key_up_page) = (page.clone(), page);
        Some(
            div()
                .id("extension-panel")
                .track_focus(&self.ext.panel.focus)
                .w(px(WIDTH))
                .h_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .bg(rgb(PANEL))
                .border_l_1()
                .border_color(rgb(LINE))
                .on_key_down(move |event: &KeyDownEvent, _, cx| {
                    if keys::is_paste(&event.keystroke) {
                        share_clipboard(&engine, cx);
                    }
                    if let Some((keyval, _)) = keys::keyval(&event.keystroke) {
                        key_page.key(true, 0, keyval, modifiers(&event.keystroke.modifiers));
                    }
                })
                .on_key_up(move |event: &KeyUpEvent, _, _| {
                    if let Some((keyval, _)) = keys::keyval(&event.keystroke) {
                        key_up_page.key(false, 0, keyval, modifiers(&event.keystroke.modifiers));
                    }
                })
                .child(header)
                .children(bar)
                .child(area)
                .into_any_element(),
        )
    }
}
