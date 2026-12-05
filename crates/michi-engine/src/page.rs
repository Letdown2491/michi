//! A web page: one WebKit web view shown through one Michi view.

use std::ffi::{CString, c_char};
use std::ptr;

use anyhow::{Context, Result};
use gobject_sys::{g_object_new, g_object_unref};
use wpe_platform_sys as ffi;
use wpe_webkit_sys as wk;

use crate::platform::{view_state, Engine};
use crate::FrameSink;

pub struct Page {
    web_view: *mut wk::WebKitWebView,
    view: *mut ffi::WPEView,
    toplevel: *mut ffi::WPEToplevel,
}

impl Page {
    /// Creates a page of `width` × `height` logical pixels whose frames go to
    /// `sink`.
    pub fn new(engine: &Engine, width: i32, height: i32, sink: Box<dyn FrameSink>) -> Result<Self> {
        unsafe {
            let web_view = g_object_new(
                wk::webkit_web_view_get_type(),
                c"display".as_ptr(),
                engine.display,
                ptr::null::<c_char>(),
            ) as *mut wk::WebKitWebView;
            let view = wk::webkit_web_view_get_wpe_view(web_view) as *mut ffi::WPEView;
            anyhow::ensure!(!view.is_null(), "WebKit created no WPE view");
            view_state(view).sink = Some(sink);

            let toplevel = ffi::wpe_display_create_toplevel(engine.display, 1);
            let toplevel = ptr::NonNull::new(toplevel).context("couldn't create a WPE toplevel")?.as_ptr();
            ffi::wpe_view_set_toplevel(view, toplevel);
            ffi::wpe_toplevel_resize(toplevel, width, height);
            ffi::wpe_view_map(view);
            ffi::wpe_view_focus_in(view);

            Ok(Self { web_view, view, toplevel })
        }
    }

    pub fn load_uri(&self, uri: &str) {
        let uri = CString::new(uri).unwrap_or_default();
        unsafe { wk::webkit_web_view_load_uri(self.web_view, uri.as_ptr()) }
    }

    /// Resizes the page, in logical pixels.
    pub fn resize(&self, width: i32, height: i32) {
        unsafe {
            ffi::wpe_toplevel_resize(self.toplevel, width, height);
        }
    }

    /// Sets the scale factor between logical and device pixels.
    pub fn set_scale(&self, scale: f64) {
        unsafe { ffi::wpe_toplevel_scale_changed(self.toplevel, scale) }
    }

    pub fn title(&self) -> Option<String> {
        unsafe {
            let title = wk::webkit_web_view_get_title(self.web_view);
            (!title.is_null()).then(|| std::ffi::CStr::from_ptr(title).to_string_lossy().into_owned())
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        unsafe {
            ffi::wpe_view_unmap(self.view);
            ffi::wpe_view_set_toplevel(self.view, ptr::null_mut());
            g_object_unref(self.toplevel.cast());
            g_object_unref(self.web_view.cast());
        }
    }
}

/// Keyboard modifiers held during an input event.
#[derive(Clone, Copy, Debug, Default)]
pub struct Modifiers {
    pub control: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

impl Modifiers {
    fn to_wpe(self) -> ffi::WPEModifiers {
        let mut m = 0;
        if self.control {
            m |= ffi::WPE_MODIFIER_KEYBOARD_CONTROL;
        }
        if self.shift {
            m |= ffi::WPE_MODIFIER_KEYBOARD_SHIFT;
        }
        if self.alt {
            m |= ffi::WPE_MODIFIER_KEYBOARD_ALT;
        }
        if self.meta {
            m |= ffi::WPE_MODIFIER_KEYBOARD_META;
        }
        m
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Primary,
    Middle,
    Secondary,
}

/// A scroll amount, in WebKit's direction: positive values scroll toward the
/// top or left of the page.
#[derive(Clone, Copy, Debug)]
pub enum ScrollDelta {
    /// Exact pixels, as from a touchpad.
    Pixels(f64, f64),
    /// Wheel notches.
    Lines(f64, f64),
}

fn now_ms() -> u32 {
    (unsafe { glib_sys::g_get_monotonic_time() } / 1000) as u32
}

/// Input. Positions are in the page's logical pixels.
impl Page {
    fn send(&self, event: *mut ffi::WPEEvent) {
        unsafe {
            ffi::wpe_view_event(self.view, event);
            ffi::wpe_event_unref(event);
        }
    }

    pub fn pointer_button(&self, pressed: bool, button: Button, x: f64, y: f64, clicks: u32, modifiers: Modifiers) {
        let kind = if pressed { ffi::WPE_EVENT_POINTER_DOWN } else { ffi::WPE_EVENT_POINTER_UP };
        let button = match button {
            Button::Primary => ffi::WPE_BUTTON_PRIMARY,
            Button::Middle => ffi::WPE_BUTTON_MIDDLE,
            Button::Secondary => ffi::WPE_BUTTON_SECONDARY,
        } as u32;
        self.send(unsafe {
            ffi::wpe_event_pointer_button_new(
                kind,
                self.view,
                ffi::WPE_INPUT_SOURCE_MOUSE,
                now_ms(),
                modifiers.to_wpe(),
                button,
                x,
                y,
                // WPE only takes a click count on press.
                if pressed { clicks.max(1) } else { 0 },
            )
        });
    }

    pub fn pointer_move(&self, x: f64, y: f64, modifiers: Modifiers) {
        self.send(unsafe {
            ffi::wpe_event_pointer_move_new(
                ffi::WPE_EVENT_POINTER_MOVE,
                self.view,
                ffi::WPE_INPUT_SOURCE_MOUSE,
                now_ms(),
                modifiers.to_wpe(),
                x,
                y,
                0.,
                0.,
            )
        });
    }

    pub fn pointer_leave(&self) {
        self.send(unsafe {
            ffi::wpe_event_pointer_move_new(
                ffi::WPE_EVENT_POINTER_LEAVE,
                self.view,
                ffi::WPE_INPUT_SOURCE_MOUSE,
                now_ms(),
                0,
                -1.,
                -1.,
                0.,
                0.,
            )
        });
    }

    pub fn scroll(&self, delta: ScrollDelta, x: f64, y: f64, modifiers: Modifiers) {
        let (dx, dy, precise, source) = match delta {
            ScrollDelta::Pixels(dx, dy) => (dx, dy, true, ffi::WPE_INPUT_SOURCE_TOUCHPAD),
            ScrollDelta::Lines(dx, dy) => (dx, dy, false, ffi::WPE_INPUT_SOURCE_MOUSE),
        };
        self.send(unsafe {
            ffi::wpe_event_scroll_new(
                self.view,
                source,
                now_ms(),
                modifiers.to_wpe(),
                dx,
                dy,
                precise as i32,
                0,
                x,
                y,
            )
        });
    }

    /// Sends a key press or release. `keyval` is an XKB keysym; `keycode` is
    /// the XKB keycode, or 0 if unknown.
    pub fn key(&self, pressed: bool, keycode: u32, keyval: u32, modifiers: Modifiers) {
        let kind = if pressed { ffi::WPE_EVENT_KEYBOARD_KEY_DOWN } else { ffi::WPE_EVENT_KEYBOARD_KEY_UP };
        self.send(unsafe {
            ffi::wpe_event_keyboard_new(
                kind,
                self.view,
                ffi::WPE_INPUT_SOURCE_KEYBOARD,
                now_ms(),
                modifiers.to_wpe(),
                keycode,
                keyval,
            )
        });
    }

    pub fn focus(&self, focused: bool) {
        unsafe {
            if focused {
                ffi::wpe_view_focus_in(self.view);
            } else {
                ffi::wpe_view_focus_out(self.view);
            }
        }
    }

    pub fn go_back(&self) {
        unsafe { wk::webkit_web_view_go_back(self.web_view) }
    }

    pub fn go_forward(&self) {
        unsafe { wk::webkit_web_view_go_forward(self.web_view) }
    }

    pub fn reload(&self) {
        unsafe { wk::webkit_web_view_reload(self.web_view) }
    }

    pub fn uri(&self) -> Option<String> {
        unsafe {
            let uri = wk::webkit_web_view_get_uri(self.web_view);
            (!uri.is_null()).then(|| std::ffi::CStr::from_ptr(uri).to_string_lossy().into_owned())
        }
    }
}
