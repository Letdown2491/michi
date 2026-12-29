//! A web page: one WebKit web view shown through one Michi view.

use std::cell::Cell;
use std::ffi::{CString, c_char};
use std::ptr;

use anyhow::Result;
use glib_sys::{GFALSE, gpointer};
use gobject_sys::{GObject, g_object_new, g_object_unref};
use wpe_platform_sys as ffi;
use wpe_webkit_sys as wk;

use crate::FrameSink;
use crate::content::{Content, SharedContent};
use crate::platform::{Engine, view_state};
use crate::profile::{Profile, connect, decide_policy};

pub(crate) const CONTENT_KEY: &std::ffi::CStr = c"michi-content";
const TRUST_KEY: &std::ffi::CStr = c"michi-trust";
const GESTURE_KEY: &std::ffi::CStr = c"michi-gesture";

unsafe extern "C" fn free_gesture(data: gpointer) {
    drop(unsafe { Box::from_raw(data as *mut crate::profile::LastGesture) });
}

/// The origin a page is trusted as while it shows that origin's pages, such
/// as an extension's, with what that lets it read.
type Trust = std::cell::RefCell<Option<String>>;

pub struct Page {
    pub(crate) web_view: *mut wk::WebKitWebView,
    content: SharedContent,
    manager: *mut wk::WebKitUserContentManager,
    view: *mut ffi::WPEView,
    toplevel: *mut ffi::WPEToplevel,
    /// The mouse buttons held down over the page, as WPE's pointer modifier
    /// bits. WebKit reads `MouseEvent.buttons` from these, so pages that
    /// track presses themselves see which buttons are down.
    held: Cell<ffi::WPEModifiers>,
    /// When WebKit last replaced the page's icons, as [`icons_notified`]
    /// numbers it.
    pub(crate) icons_changed: std::rc::Rc<Cell<usize>>,
    /// When the page shown arrived, as [`note_arrival`] keeps it.
    arrived: std::rc::Rc<Cell<Option<std::time::Instant>>>,
}

impl Page {
    /// Creates a page of `width` × `height` logical pixels in `profile`, whose
    /// frames go to `sink`.
    pub fn new(engine: &Engine, profile: &Profile, width: i32, height: i32, sink: Box<dyn FrameSink>) -> Result<Self> {
        let context = engine.context_for(profile)?;
        let manager = Content::new_manager(&profile.content);
        unsafe {
            let web_view = g_object_new(
                wk::webkit_web_view_get_type(),
                c"display".as_ptr(),
                engine.display,
                c"web-context".as_ptr(),
                context,
                c"network-session".as_ptr(),
                profile.session,
                c"user-content-manager".as_ptr(),
                manager,
                ptr::null::<c_char>(),
            ) as *mut wk::WebKitWebView;
            Self::wrap(engine, web_view, profile.content.clone(), manager, width, height, sink)
        }
    }

    /// Creates a page that shares this page's profile and web process, such
    /// as an extension's popup sharing its background page's.
    pub fn new_related(&self, engine: &Engine, width: i32, height: i32, sink: Box<dyn FrameSink>) -> Result<Page> {
        let manager = Content::new_manager(&self.content);
        unsafe {
            let web_view = g_object_new(
                wk::webkit_web_view_get_type(),
                c"related-view".as_ptr(),
                self.web_view,
                c"user-content-manager".as_ptr(),
                manager,
                ptr::null::<c_char>(),
            ) as *mut wk::WebKitWebView;
            Self::wrap(engine, web_view, self.content.clone(), manager, width, height, sink)
        }
    }

    /// Takes ownership of a new web view and shows it through a Michi view.
    unsafe fn wrap(
        engine: &Engine,
        web_view: *mut wk::WebKitWebView,
        content: SharedContent,
        manager: *mut wk::WebKitUserContentManager,
        width: i32,
        height: i32,
        sink: Box<dyn FrameSink>,
    ) -> Result<Self> {
        unsafe {
            if web_view.is_null() {
                Content::release_manager(&content, manager);
                anyhow::bail!("WebKit created no web view");
            }
            let shared = Box::into_raw(Box::new(content.clone()));
            gobject_sys::g_object_set_data_full(
                web_view.cast(),
                CONTENT_KEY.as_ptr(),
                shared.cast(),
                Some(free_content),
            );
            // Console messages go to standard error, despite the setting's
            // name: the only place WebKit reports what the content blocker
            // stopped. The embedder reads them there.
            let settings = wk::webkit_web_view_get_settings(web_view);
            wk::webkit_settings_set_enable_write_console_messages_to_stdout(settings, 1);
            // Tests can try another user agent: MICHI_USER_AGENT.
            #[cfg(feature = "control")]
            let agent = std::env::var("MICHI_USER_AGENT").unwrap_or_else(|_| USER_AGENT.to_string());
            #[cfg(not(feature = "control"))]
            let agent = USER_AGENT;
            wk::webkit_settings_set_user_agent(settings, crate::c_string(agent).as_ptr());
            save_power(web_view);
            if wk::webkit_network_session_is_ephemeral(wk::webkit_web_view_get_network_session(web_view)) != GFALSE {
                stop_click_reports(settings);
            }
            // Clicks are noted first, as HTTPS-only may take a click over.
            let gesture: *mut crate::profile::LastGesture = Box::into_raw(Box::default());
            gobject_sys::g_object_set_data_full(
                web_view.cast(),
                GESTURE_KEY.as_ptr(),
                gesture.cast(),
                Some(free_gesture),
            );
            connect(web_view.cast(), c"decide-policy", decide_policy as *const (), gesture.cast(), None);
            // HTTPS-only goes next, so its upgrades happen before anything else.
            crate::https::watch(web_view);
            // Then the sites' browsers, which settle what the others leave.
            crate::agents::watch(web_view);
            crate::crash::watch(web_view);
            let trust: *mut Trust = Box::into_raw(Box::default());
            gobject_sys::g_object_set_data_full(web_view.cast(), TRUST_KEY.as_ptr(), trust.cast(), Some(free_trust));
            connect(web_view.cast(), c"load-changed", end_trust as *const (), trust.cast(), None);
            connect(web_view.cast(), c"load-changed", crate::content::page_loading as *const (), ptr::null_mut(), None);
            // On failure the web view goes, and its content manager with it.
            let fail = |why: &str| {
                g_object_unref(web_view.cast());
                Content::release_manager(&content, manager);
                anyhow::anyhow!("{why}")
            };
            let view = wk::webkit_web_view_get_wpe_view(web_view);
            if view.is_null() {
                return Err(fail("WebKit created no WPE view"));
            }
            view_state(view).sink = Some(sink);

            let toplevel = ffi::wpe_display_create_toplevel(engine.display, 1);
            if toplevel.is_null() {
                return Err(fail("couldn't create a WPE toplevel"));
            }
            ffi::wpe_view_set_toplevel(view, toplevel);
            ffi::wpe_toplevel_resize(toplevel, width, height);
            ffi::wpe_view_map(view);
            ffi::wpe_view_focus_in(view);

            let icons_changed = std::rc::Rc::new(Cell::new(0));
            connect(
                web_view.cast(),
                c"notify::page-icons",
                icons_notified as *const (),
                std::rc::Rc::into_raw(icons_changed.clone()) as gpointer,
                Some(drop_icons_counter),
            );
            let arrived = std::rc::Rc::new(Cell::new(None));
            connect(
                web_view.cast(),
                c"load-changed",
                note_arrival as *const (),
                std::rc::Rc::into_raw(arrived.clone()) as gpointer,
                Some(drop_arrival),
            );
            connect(
                web_view.cast(),
                c"notify::is-loading",
                note_stay as *const (),
                std::rc::Rc::into_raw(arrived.clone()) as gpointer,
                Some(drop_arrival),
            );
            let page = Self { web_view, content, manager, view, toplevel, held: Cell::new(0), icons_changed, arrived };
            page.enable_permissions();
            Ok(page)
        }
    }

    /// Shows or hides the page. A hidden page stops drawing, and the page
    /// sees itself as hidden through the Page Visibility API.
    pub fn set_visible(&self, visible: bool) {
        unsafe { ffi::wpe_view_set_visible(self.view, visible as glib_sys::gboolean) }
        crate::wake();
    }

    pub fn is_loading(&self) -> bool {
        unsafe { wk::webkit_web_view_is_loading(self.web_view) != 0 }
    }

    /// How far the current load has got, from 0 to 1.
    pub fn progress(&self) -> f64 {
        unsafe { wk::webkit_web_view_get_estimated_load_progress(self.web_view) }
    }

    pub fn can_go_back(&self) -> bool {
        unsafe { wk::webkit_web_view_can_go_back(self.web_view) != 0 }
    }

    pub fn can_go_forward(&self) -> bool {
        unsafe { wk::webkit_web_view_can_go_forward(self.web_view) != 0 }
    }

    pub fn stop_loading(&self) {
        unsafe { wk::webkit_web_view_stop_loading(self.web_view) }
        crate::wake();
    }

    /// Called when the page asks for a new window, such as a link with
    /// `target="_blank"` or `window.open()`. The handler may create the new
    /// page with [`NewPage::create`]; if it doesn't, nothing opens.
    pub fn on_new_page(&self, handler: impl Fn(&NewPage) + 'static) {
        let handler: Box<NewPageHandler> = Box::new(Box::new(handler));
        unsafe {
            connect(
                self.web_view.cast(),
                c"create",
                create_requested as *const (),
                Box::into_raw(handler).cast(),
                Some(free_new_page_handler),
            );
        }
    }

    /// Called when a link is clicked with the middle button, or with Ctrl
    /// held, instead of following it here. The handler gets the address and
    /// whether Shift was held, which asks to switch to the new tab.
    pub fn on_open_link(&self, handler: impl Fn(&str, bool) + 'static) {
        let handler: Box<OpenLinkHandler> = Box::new(Box::new(handler));
        unsafe {
            connect(
                self.web_view.cast(),
                c"decide-policy",
                link_policy as *const (),
                Box::into_raw(handler).cast(),
                Some(free_open_link_handler),
            );
        }
    }

    /// Called when the page asks to close itself with `window.close()`.
    pub fn on_close(&self, handler: impl Fn() + 'static) {
        let handler: Box<CloseHandler> = Box::new(Box::new(handler));
        unsafe {
            connect(
                self.web_view.cast(),
                c"close",
                close_requested as *const (),
                Box::into_raw(handler).cast(),
                Some(free_close_handler),
            );
        }
    }

    /// Notes that the reader asked for what loads next, which may be a
    /// download.
    fn reader_asked(&self) {
        let gesture = unsafe { gobject_sys::g_object_get_data(self.web_view.cast(), GESTURE_KEY.as_ptr()) }
            as *const crate::profile::LastGesture;
        if let Some(gesture) = unsafe { gesture.as_ref() } {
            gesture.set(Some(std::time::Instant::now()));
        }
    }

    pub fn load_uri(&self, uri: &str) {
        self.reader_asked();
        let uri = crate::https::address_for(self.web_view, uri);
        let uri = crate::c_string(uri);
        // WebKit gives the new address from here on, before it starts loading.
        self.arrived.set(None);
        unsafe { wk::webkit_web_view_load_uri(self.web_view, uri.as_ptr()) }
        crate::wake();
    }

    /// Resizes the page, in logical pixels.
    pub fn resize(&self, width: i32, height: i32) {
        unsafe {
            ffi::wpe_toplevel_resize(self.toplevel, width, height);
        }
        crate::wake();
    }

    /// Sets the scale factor between logical and device pixels.
    pub fn set_scale(&self, scale: f64) {
        unsafe { ffi::wpe_toplevel_scale_changed(self.toplevel, scale) }
        crate::wake();
    }

    pub fn title(&self) -> Option<String> {
        unsafe {
            let title = wk::webkit_web_view_get_title(self.web_view);
            (!title.is_null()).then(|| std::ffi::CStr::from_ptr(title).to_string_lossy().into_owned())
        }
    }
}

fn set_cors_allowlist(web_view: *mut wk::WebKitWebView, patterns: &[&str]) {
    let patterns: Vec<CString> = patterns.iter().filter_map(|p| CString::new(*p).ok()).collect();
    let mut pointers: Vec<*const c_char> = patterns.iter().map(|p| p.as_ptr()).collect();
    pointers.push(ptr::null());
    unsafe { wk::webkit_web_view_set_cors_allowlist(web_view, pointers.as_ptr()) }
}

unsafe fn trust_of<'a>(web_view: *mut wk::WebKitWebView) -> Option<&'a Trust> {
    unsafe { (gobject_sys::g_object_get_data(web_view.cast(), TRUST_KEY.as_ptr()) as *const Trust).as_ref() }
}

/// The origin a web view is trusted as, if any: see [`Page::trust`].
pub(crate) fn trusted_origin(web_view: *mut wk::WebKitWebView) -> Option<String> {
    unsafe { trust_of(web_view) }.and_then(|trust| trust.borrow().clone())
}

unsafe extern "C" fn free_trust(data: gpointer) {
    drop(unsafe { Box::from_raw(data as *mut Trust) });
}

/// Ends a page's trust as it starts loading from another origin, before
/// that origin's page can make a request.
unsafe extern "C" fn end_trust(web_view: *mut wk::WebKitWebView, event: wk::WebKitLoadEvent, data: gpointer) {
    if event != wk::WEBKIT_LOAD_STARTED && event != wk::WEBKIT_LOAD_REDIRECTED {
        return;
    }
    let trust = unsafe { &*(data as *const Trust) };
    let Some(origin) = trust.borrow().clone() else { return };
    let uri = unsafe { wk::webkit_web_view_get_uri(web_view) };
    let uri = if uri.is_null() {
        String::new()
    } else {
        unsafe { std::ffi::CStr::from_ptr(uri) }.to_string_lossy().into_owned()
    };
    if crate::url::origin(&uri).as_deref() != Some(origin.as_str()) {
        trust.borrow_mut().take();
        set_cors_allowlist(web_view, &[]);
    }
}

/// Marks the page's icons changed with a number no page has had, so a tab
/// given a new page can't mistake it for its old one's.
unsafe extern "C" fn icons_notified(_: *mut GObject, _: gpointer, data: gpointer) {
    static CHANGES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
    let changed = unsafe { &*(data as *const Cell<usize>) };
    changed.set(CHANGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
}

/// Notes when a page arrives, and forgets it as the next load starts: from
/// then on the web view gives the address it's going to.
unsafe extern "C" fn note_arrival(_: *mut wk::WebKitWebView, event: wk::WebKitLoadEvent, data: gpointer) {
    let arrived = unsafe { &*(data as *const Cell<Option<std::time::Instant>>) };
    match event {
        wk::WEBKIT_LOAD_STARTED | wk::WEBKIT_LOAD_REDIRECTED => arrived.set(None),
        wk::WEBKIT_LOAD_COMMITTED => arrived.set(Some(std::time::Instant::now())),
        _ => {}
    }
}

/// Notes that a load ended without another page arriving, as one that turns
/// into a download does: the page it started from is still there.
unsafe extern "C" fn note_stay(web_view: *mut wk::WebKitWebView, _: gpointer, data: gpointer) {
    let arrived = unsafe { &*(data as *const Cell<Option<std::time::Instant>>) };
    if unsafe { wk::webkit_web_view_is_loading(web_view) } == 0 && arrived.get().is_none() {
        arrived.set(Some(std::time::Instant::now()));
    }
}

unsafe extern "C" fn drop_arrival(data: gpointer, _: *mut gobject_sys::GClosure) {
    drop(unsafe { std::rc::Rc::from_raw(data as *const Cell<Option<std::time::Instant>>) });
}

unsafe extern "C" fn drop_icons_counter(data: gpointer, _: *mut gobject_sys::GClosure) {
    drop(unsafe { std::rc::Rc::from_raw(data as *const Cell<usize>) });
}

impl Drop for Page {
    fn drop(&mut self) {
        unsafe {
            ffi::wpe_view_unmap(self.view);
            ffi::wpe_view_set_toplevel(self.view, ptr::null_mut());
            g_object_unref(self.toplevel.cast());
            g_object_unref(self.web_view.cast());
        }
        Content::release_manager(&self.content, self.manager);
    }
}

unsafe fn script_result(value: *mut wpe_jsc_sys::JSCValue, error: *mut glib_sys::GError, data: gpointer) {
    let done = unsafe { Box::from_raw(data as *mut Box<dyn FnOnce(Result<String>)>) };
    let result = unsafe {
        if value.is_null() {
            let message = if error.is_null() {
                "the script failed".to_string()
            } else {
                std::ffi::CStr::from_ptr((*error).message).to_string_lossy().into_owned()
            };
            if !error.is_null() {
                glib_sys::g_error_free(error);
            }
            Err(anyhow::anyhow!(message))
        } else {
            let json = wpe_jsc_sys::jsc_value_to_json(value, 0);
            let text = if json.is_null() {
                "null".to_string()
            } else {
                std::ffi::CStr::from_ptr(json).to_string_lossy().into_owned()
            };
            glib_sys::g_free(json.cast());
            g_object_unref(value.cast());
            Ok(text)
        }
    };
    done(result);
}

unsafe extern "C" fn script_done(
    object: *mut gobject_sys::GObject,
    result: *mut gio_sys::GAsyncResult,
    data: gpointer,
) {
    let mut error = ptr::null_mut();
    let value = unsafe { wk::webkit_web_view_evaluate_javascript_finish(object.cast(), result, &mut error) };
    unsafe { script_result(value, error, data) };
}

unsafe extern "C" fn function_done(
    object: *mut gobject_sys::GObject,
    result: *mut gio_sys::GAsyncResult,
    data: gpointer,
) {
    let mut error = ptr::null_mut();
    let value = unsafe { wk::webkit_web_view_call_async_javascript_function_finish(object.cast(), result, &mut error) };
    unsafe { script_result(value, error, data) };
}

unsafe extern "C" fn free_content(data: gpointer) {
    drop(unsafe { Box::from_raw(data as *mut SharedContent) });
}

impl Page {
    /// Identifies the page to script messages; see [`Profile::on_script_message`].
    pub fn content_id(&self) -> u64 {
        crate::content::page_id(self.manager)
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
        crate::wake();
    }

    pub fn pointer_button(&self, pressed: bool, button: Button, x: f64, y: f64, clicks: u32, modifiers: Modifiers) {
        let kind = if pressed { ffi::WPE_EVENT_POINTER_DOWN } else { ffi::WPE_EVENT_POINTER_UP };
        let (button, bit) = match button {
            Button::Primary => (ffi::WPE_BUTTON_PRIMARY, ffi::WPE_MODIFIER_POINTER_BUTTON1),
            Button::Middle => (ffi::WPE_BUTTON_MIDDLE, ffi::WPE_MODIFIER_POINTER_BUTTON2),
            Button::Secondary => (ffi::WPE_BUTTON_SECONDARY, ffi::WPE_MODIFIER_POINTER_BUTTON3),
        };
        // As WPE's own Wayland backend does: a press counts its button as
        // held, a release no longer does.
        let held = if pressed { self.held.get() | bit } else { self.held.get() & !bit };
        self.held.set(held);
        self.send(unsafe {
            ffi::wpe_event_pointer_button_new(
                kind,
                self.view,
                ffi::WPE_INPUT_SOURCE_MOUSE,
                now_ms(),
                modifiers.to_wpe() | held,
                button as u32,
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
                modifiers.to_wpe() | self.held.get(),
                x,
                y,
                0.,
                0.,
            )
        });
    }

    pub fn pointer_leave(&self) {
        // A release outside the page never reaches it, so nothing stays held.
        self.held.set(0);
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
            ffi::wpe_event_scroll_new(self.view, source, now_ms(), modifiers.to_wpe(), dx, dy, precise as i32, 0, x, y)
        });
    }

    /// Sends a key press or release. `keyval` is an XKB keysym; `keycode` is
    /// the XKB keycode, or 0 to look it up in the keymap.
    pub fn key(&self, pressed: bool, keycode: u32, keyval: u32, modifiers: Modifiers) {
        let keycode = if keycode == 0 { self.keycode_for(keyval) } else { keycode };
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

    /// The keycode that produces `keyval` in the display's keymap, or 0.
    fn keycode_for(&self, keyval: u32) -> u32 {
        unsafe {
            let display = ffi::wpe_view_get_display(self.view);
            let keymap = ffi::wpe_display_get_keymap(display);
            if keymap.is_null() {
                return 0;
            }
            let mut entries: *mut ffi::WPEKeymapEntry = ptr::null_mut();
            let mut n = 0;
            if ffi::wpe_keymap_get_entries_for_keyval(keymap, keyval, &mut entries, &mut n) == 0 || entries.is_null() {
                return 0;
            }
            let keycode = if n > 0 { (*entries).keycode } else { 0 };
            glib_sys::g_free(entries.cast());
            keycode
        }
    }

    pub fn focus(&self, focused: bool) {
        unsafe {
            if focused {
                ffi::wpe_view_focus_in(self.view);
            } else {
                ffi::wpe_view_focus_out(self.view);
            }
        }
        crate::wake();
    }

    /// The page's history, to restore it in a new page with
    /// [`Page::restore_history`] once this one is gone.
    pub fn history(&self) -> Option<Vec<u8>> {
        unsafe {
            let state = wk::webkit_web_view_get_session_state(self.web_view);
            if state.is_null() {
                return None;
            }
            let bytes = wk::webkit_web_view_session_state_serialize(state);
            wk::webkit_web_view_session_state_unref(state);
            if bytes.is_null() {
                return None;
            }
            let mut size = 0;
            let data = glib_sys::g_bytes_get_data(bytes, &mut size) as *const u8;
            let copy = if data.is_null() { Vec::new() } else { std::slice::from_raw_parts(data, size).to_vec() };
            glib_sys::g_bytes_unref(bytes);
            Some(copy)
        }
    }

    /// Which step of its back and forward history the page is on, to tell a
    /// page that only changed its own address from one gone to: the first
    /// stays on its step. Only good for comparing with this page's others.
    pub fn step(&self) -> usize {
        unsafe {
            let list = wk::webkit_web_view_get_back_forward_list(self.web_view);
            wk::webkit_back_forward_list_get_current_item(list) as usize
        }
    }

    /// How long ago the page at [`Page::uri`] arrived, which is before it
    /// finishes loading. `None` while another page is on its way.
    pub fn arrived(&self) -> Option<std::time::Duration> {
        self.arrived.get().map(|at| at.elapsed())
    }

    /// Restores a history from [`Page::history`], and loads the page it was
    /// on. Gives false if the history can't be read.
    pub fn restore_history(&self, history: &[u8]) -> bool {
        unsafe {
            let bytes = glib_sys::g_bytes_new(history.as_ptr().cast(), history.len());
            let state = wk::webkit_web_view_session_state_new(bytes);
            glib_sys::g_bytes_unref(bytes);
            if state.is_null() {
                return false;
            }
            wk::webkit_web_view_restore_session_state(self.web_view, state);
            wk::webkit_web_view_session_state_unref(state);
            let list = wk::webkit_web_view_get_back_forward_list(self.web_view);
            let current = wk::webkit_back_forward_list_get_current_item(list);
            if current.is_null() {
                return false;
            }
            wk::webkit_web_view_go_to_back_forward_list_item(self.web_view, current);
        }
        crate::wake();
        true
    }

    /// Whether the page's process has died since this was last asked.
    pub fn take_crashed(&self) -> bool {
        crate::crash::take_crashed(self.web_view)
    }

    /// Whether the page is playing sound.
    pub fn is_playing_audio(&self) -> bool {
        unsafe { wk::webkit_web_view_is_playing_audio(self.web_view) != glib_sys::GFALSE }
    }

    /// Whether the page's sound is turned off.
    pub fn is_muted(&self) -> bool {
        unsafe { wk::webkit_web_view_get_is_muted(self.web_view) != glib_sys::GFALSE }
    }

    pub fn set_muted(&self, muted: bool) {
        unsafe { wk::webkit_web_view_set_is_muted(self.web_view, muted as glib_sys::gboolean) }
        crate::wake();
    }

    /// Turns off keeping left pages in memory for going back, for pages no
    /// one goes back in, such as extension pages.
    pub fn without_page_cache(&self) {
        unsafe {
            let settings = wk::webkit_web_view_get_settings(self.web_view);
            wk::webkit_settings_set_enable_page_cache(settings, glib_sys::GFALSE);
        }
    }

    /// Makes the page see-through where it draws nothing, for pages shown
    /// over others.
    pub fn set_transparent(&self) {
        let mut clear = wk::WebKitColor { red: 0., green: 0., blue: 0., alpha: 0. };
        unsafe { wk::webkit_web_view_set_background_color(self.web_view, &mut clear) }
    }

    /// Trusts the page as `origin`, such as an extension's, while it shows
    /// that origin's pages: it may read addresses matching `cors`, such as
    /// `https://*/*`, without the sites' consent, and [`trusted_origin`]
    /// names it. Both end as soon as the page loads anything else.
    pub fn trust(&self, origin: &str, cors: &[&str]) {
        if let Some(trust) = unsafe { trust_of(self.web_view) } {
            *trust.borrow_mut() = Some(origin.to_string());
        }
        set_cors_allowlist(self.web_view, cors);
    }

    /// Runs a script in the top frame, in `world` or the page's own, and
    /// calls `done` with its result as JSON. With `function`, the script is
    /// a function body, and a promise it returns is awaited.
    pub fn evaluate(
        &self,
        script: &str,
        world: Option<&str>,
        function: bool,
        done: impl FnOnce(Result<String>) + 'static,
    ) {
        let script = crate::c_string(script);
        let world = world.map(crate::c_string);
        let world = world.as_ref().map_or(ptr::null(), |w| w.as_ptr());
        let done: Box<Box<dyn FnOnce(Result<String>)>> = Box::new(Box::new(done));
        let data = Box::into_raw(done).cast();
        unsafe {
            if function {
                wk::webkit_web_view_call_async_javascript_function(
                    self.web_view,
                    script.as_ptr(),
                    -1,
                    ptr::null_mut(),
                    world,
                    ptr::null(),
                    ptr::null_mut(),
                    Some(function_done),
                    data,
                );
            } else {
                wk::webkit_web_view_evaluate_javascript(
                    self.web_view,
                    script.as_ptr(),
                    -1,
                    world,
                    ptr::null(),
                    ptr::null_mut(),
                    Some(script_done),
                    data,
                );
            }
        }
        crate::wake();
    }

    /// Runs a script in the page's main world, ignoring its result.
    pub fn run_javascript(&self, script: &str) {
        let script = crate::c_string(script);
        unsafe {
            wk::webkit_web_view_evaluate_javascript(
                self.web_view,
                script.as_ptr(),
                -1,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                None,
                ptr::null_mut(),
            );
        }
        crate::wake();
    }

    pub fn go_back(&self) {
        unsafe { wk::webkit_web_view_go_back(self.web_view) }
        crate::wake();
    }

    pub fn go_forward(&self) {
        unsafe { wk::webkit_web_view_go_forward(self.web_view) }
        crate::wake();
    }

    /// Reloads without the cache, fetching everything again.
    pub fn reload_bypass_cache(&self) {
        unsafe { wk::webkit_web_view_reload_bypass_cache(self.web_view) }
        crate::wake();
    }

    /// Shows `html` in place of the page at `uri`, as if it came from
    /// there: links and images resolve against `uri`.
    pub fn show_html(&self, html: &str, uri: &str) {
        let (html, uri) = (crate::c_string(html), crate::c_string(uri));
        unsafe { wk::webkit_web_view_load_alternate_html(self.web_view, html.as_ptr(), uri.as_ptr(), uri.as_ptr()) }
        crate::wake();
    }

    pub fn reload(&self) {
        self.reader_asked();
        unsafe { wk::webkit_web_view_reload(self.web_view) }
        crate::wake();
    }

    pub fn uri(&self) -> Option<String> {
        unsafe {
            let uri = wk::webkit_web_view_get_uri(self.web_view);
            (!uri.is_null()).then(|| {
                crate::https::shown_uri(self.web_view, std::ffi::CStr::from_ptr(uri).to_string_lossy().into_owned())
            })
        }
    }

    /// How safely the page reached us.
    pub fn security(&self) -> Security {
        let uri = self.uri().unwrap_or_default();
        if uri.starts_with("http://") {
            return Security::NotSecure;
        }
        if !uri.starts_with("https://") {
            return Security::Local;
        }
        let mut certificate = ptr::null_mut();
        let mut errors = 0;
        let answered = unsafe { wk::webkit_web_view_get_tls_info(self.web_view, &mut certificate, &mut errors) != 0 };
        if answered && errors != 0 { Security::NotSecure } else { Security::Secure }
    }

    /// What the certificate of a page loaded over HTTPS says.
    pub fn certificate(&self) -> Option<Certificate> {
        if !self.uri().unwrap_or_default().starts_with("https://") {
            return None;
        }
        let mut certificate = ptr::null_mut();
        let mut errors = 0;
        unsafe {
            if wk::webkit_web_view_get_tls_info(self.web_view, &mut certificate, &mut errors) == 0
                || certificate.is_null()
            {
                return None;
            }
            let issuer = gio_sys::g_tls_certificate_get_issuer_name(certificate.cast());
            let issuer = if issuer.is_null() {
                None
            } else {
                let name = std::ffi::CStr::from_ptr(issuer).to_string_lossy().into_owned();
                glib_sys::g_free(issuer.cast());
                issuer_name(&name)
            };
            let until = gio_sys::g_tls_certificate_get_not_valid_after(certificate.cast());
            let valid_until = (!until.is_null()).then(|| {
                let seconds = glib_sys::g_date_time_to_unix(until);
                glib_sys::g_date_time_unref(until);
                seconds
            });
            Some(Certificate { issuer, valid_until, problems: CertificateProblem::from_flags(errors) })
        }
    }
}

/// What a page's certificate says, for showing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Certificate {
    /// Who issued it: its organisation, or failing that its common name.
    pub issuer: Option<String>,
    /// When it stops being valid, in seconds since 1970.
    pub valid_until: Option<i64>,
    pub problems: Vec<CertificateProblem>,
}

/// Something wrong with a certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertificateProblem {
    /// It wasn't issued by an authority the system trusts.
    UntrustedIssuer,
    /// It's for a different site.
    WrongSite,
    NotYetValid,
    Expired,
    Revoked,
    /// It uses weak cryptography.
    Weak,
    Other,
}

impl CertificateProblem {
    fn from_flags(flags: u32) -> Vec<Self> {
        let known = [
            (gio_sys::G_TLS_CERTIFICATE_UNKNOWN_CA, Self::UntrustedIssuer),
            (gio_sys::G_TLS_CERTIFICATE_BAD_IDENTITY, Self::WrongSite),
            (gio_sys::G_TLS_CERTIFICATE_NOT_ACTIVATED, Self::NotYetValid),
            (gio_sys::G_TLS_CERTIFICATE_EXPIRED, Self::Expired),
            (gio_sys::G_TLS_CERTIFICATE_REVOKED, Self::Revoked),
            (gio_sys::G_TLS_CERTIFICATE_INSECURE, Self::Weak),
        ];
        let mut problems: Vec<Self> = known.iter().filter(|(flag, _)| flags & flag != 0).map(|(_, p)| *p).collect();
        let rest = flags & !known.iter().fold(0, |all, (flag, _)| all | flag);
        if rest != 0 {
            problems.push(Self::Other);
        }
        problems
    }
}

/// The name to show from a certificate's issuer, given as a distinguished
/// name such as `CN=R11,O=Let's Encrypt,C=US`: its organisation, or else its
/// common name.
fn issuer_name(dn: &str) -> Option<String> {
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut chars = dn.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => part.extend(chars.next()),
            ',' => parts.push(std::mem::take(&mut part)),
            _ => part.push(c),
        }
    }
    parts.push(part);
    let value = |key: &str| {
        parts.iter().find_map(|p| {
            let (k, v) = p.split_once('=')?;
            (k.trim().eq_ignore_ascii_case(key) && !v.trim().is_empty()).then(|| v.trim().to_string())
        })
    };
    value("O").or_else(|| value("CN"))
}

/// How a page reached us.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Security {
    /// Over HTTPS with a valid certificate.
    Secure,
    /// Over plain HTTP, or HTTPS with certificate errors.
    NotSecure,
    /// Not from the network: a local file, `about:` or `data:`.
    #[default]
    Local,
}

type NewPageHandler = Box<dyn Fn(&NewPage)>;
type CloseHandler = Box<dyn Fn()>;
type OpenLinkHandler = Box<dyn Fn(&str, bool)>;

/// A page's request for a new window.
pub struct NewPage {
    parent: *mut wk::WebKitWebView,
    created: Cell<*mut wk::WebKitWebView>,
}

impl NewPage {
    /// Creates the page the request asked for. It shares the requesting
    /// page's profile and web process, so `window.opener` works.
    pub fn create(&self, engine: &Engine, width: i32, height: i32, sink: Box<dyn FrameSink>) -> Result<Page> {
        anyhow::ensure!(self.created.get().is_null(), "this request already has its page");
        unsafe {
            let shared =
                gobject_sys::g_object_get_data(self.parent.cast(), CONTENT_KEY.as_ptr()) as *const SharedContent;
            anyhow::ensure!(!shared.is_null(), "the opening page has no profile content");
            let content = (*shared).clone();
            let manager = Content::new_manager(&content);
            let web_view = g_object_new(
                wk::webkit_web_view_get_type(),
                c"related-view".as_ptr(),
                self.parent,
                c"user-content-manager".as_ptr(),
                manager,
                ptr::null::<c_char>(),
            ) as *mut wk::WebKitWebView;
            let page = Page::wrap(engine, web_view, content, manager, width, height, sink)?;
            self.created.set(web_view);
            Ok(page)
        }
    }
}

unsafe extern "C" fn create_requested(
    web_view: *mut wk::WebKitWebView,
    _action: gpointer,
    handler: gpointer,
) -> *mut wk::WebKitWebView {
    let handler = unsafe { &*(handler as *const NewPageHandler) };
    let request = NewPage { parent: web_view, created: Cell::new(ptr::null_mut()) };
    handler(&request);
    let created = request.created.get();
    if created.is_null() {
        return ptr::null_mut();
    }
    // WebKit takes a reference of its own; the Page keeps the other.
    unsafe { gobject_sys::g_object_ref(created.cast()) };
    created
}

unsafe extern "C" fn free_new_page_handler(data: gpointer, _: *mut gobject_sys::GClosure) {
    drop(unsafe { Box::from_raw(data as *mut NewPageHandler) });
}

unsafe extern "C" fn close_requested(_: *mut wk::WebKitWebView, handler: gpointer) {
    let handler = unsafe { &*(handler as *const CloseHandler) };
    handler();
}

/// Mouse buttons as WebKit numbers them in navigation actions.
const MIDDLE_BUTTON: u32 = 2;
const LEFT_BUTTON: u32 = 1;

/// Whether a click asks for a new tab rather than this one.
pub(crate) fn opens_new_tab(button: u32, modifiers: u32) -> bool {
    button == MIDDLE_BUTTON || (button == LEFT_BUTTON && modifiers & ffi::WPE_MODIFIER_KEYBOARD_CONTROL != 0)
}

unsafe extern "C" fn link_policy(
    _: *mut wk::WebKitWebView,
    decision: *mut wk::WebKitPolicyDecision,
    kind: wk::WebKitPolicyDecisionType,
    handler: gpointer,
) -> glib_sys::gboolean {
    if kind != wk::WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION {
        return glib_sys::GFALSE;
    }
    unsafe {
        let action = wk::webkit_navigation_policy_decision_get_navigation_action(decision.cast());
        if action.is_null()
            || wk::webkit_navigation_action_get_navigation_type(action) != wk::WEBKIT_NAVIGATION_TYPE_LINK_CLICKED
        {
            return glib_sys::GFALSE;
        }
        let modifiers = wk::webkit_navigation_action_get_modifiers(action);
        if !opens_new_tab(wk::webkit_navigation_action_get_mouse_button(action), modifiers) {
            return glib_sys::GFALSE;
        }
        let uri = wk::webkit_uri_request_get_uri(wk::webkit_navigation_action_get_request(action));
        if uri.is_null() {
            return glib_sys::GFALSE;
        }
        wk::webkit_policy_decision_ignore(decision);
        let handler = &*(handler as *const OpenLinkHandler);
        handler(&std::ffi::CStr::from_ptr(uri).to_string_lossy(), modifiers & ffi::WPE_MODIFIER_KEYBOARD_SHIFT != 0);
    }
    glib_sys::GTRUE
}

unsafe extern "C" fn free_open_link_handler(data: gpointer, _: *mut gobject_sys::GClosure) {
    drop(unsafe { Box::from_raw(data as *mut OpenLinkHandler) });
}

unsafe extern "C" fn free_close_handler(data: gpointer, _: *mut gobject_sys::GClosure) {
    drop(unsafe { Box::from_raw(data as *mut CloseHandler) });
}

/// Michi presents itself as Safari on a Mac, as GNOME Web does. WebKit's own
/// user agent says Safari on Linux, at a version that doesn't exist, and
/// some sites, claude.ai's artifacts among them, turn that away as an
/// unsupported browser. The engine is the same as Safari's, so the pages
/// they send work, and Michi blends in with a common browser rather than
/// standing out. Like Safari, it keeps the macOS version frozen. Move the
/// Safari version on when Safari's moves.
pub const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.0 Safari/605.1.15";

/// Stops the reports links and ads send about clicks from a private page.
/// WebKit already hides the graphics card and rounds timers. Its own
/// setting to hide installed fonts does nothing in WPE, so the
/// `michi-private-fonts` library does that.
unsafe fn stop_click_reports(settings: *mut wk::WebKitSettings) {
    unsafe {
        wk::webkit_settings_set_enable_hyperlink_auditing(settings, GFALSE);
        let list = wk::webkit_settings_get_all_features();
        let feature = wk::webkit_feature_list_find(list, c"PrivateClickMeasurement".as_ptr());
        if feature.is_null() {
            log::warn!("WebKit has no PrivateClickMeasurement feature");
        } else {
            wk::webkit_settings_set_feature_enabled(settings, feature, GFALSE);
        }
        wk::webkit_feature_list_unref(list);
    }
}

/// Hidden pages wake less: their timers slow down the longer they stay
/// hidden, and their CSS animations pause, as in Safari. WPE leaves these
/// off.
unsafe fn save_power(web_view: *mut wk::WebKitWebView) {
    const FEATURES: [&std::ffi::CStr; 3] = [
        c"HiddenPageDOMTimerThrottling",
        c"HiddenPageDOMTimerThrottlingAutoIncreases",
        c"HiddenPageCSSAnimationSuspension",
    ];
    unsafe {
        let settings = wk::webkit_web_view_get_settings(web_view);
        let list = wk::webkit_settings_get_all_features();
        for id in FEATURES {
            let feature = wk::webkit_feature_list_find(list, id.as_ptr());
            if feature.is_null() {
                log::warn!("WebKit has no {id:?} feature");
                continue;
            }
            wk::webkit_settings_set_feature_enabled(settings, feature, glib_sys::GTRUE);
        }
        wk::webkit_feature_list_unref(list);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn middle_and_ctrl_clicks_open_new_tabs() {
        let ctrl = ffi::WPE_MODIFIER_KEYBOARD_CONTROL;
        assert!(opens_new_tab(MIDDLE_BUTTON, 0));
        assert!(opens_new_tab(LEFT_BUTTON, ctrl));
        assert!(!opens_new_tab(LEFT_BUTTON, 0));
        assert!(!opens_new_tab(3, ctrl));
    }

    #[test]
    fn names_certificate_issuers() {
        assert_eq!(issuer_name("CN=R11,O=Let's Encrypt,C=US").as_deref(), Some("Let's Encrypt"));
        assert_eq!(issuer_name("CN=Example Root").as_deref(), Some("Example Root"));
        assert_eq!(issuer_name(r"CN=x,O=Acme\, Inc.,C=US").as_deref(), Some("Acme, Inc."));
        assert_eq!(issuer_name("C=US"), None);
    }

    #[test]
    fn reads_certificate_problems() {
        assert_eq!(CertificateProblem::from_flags(0), vec![]);
        let flags = gio_sys::G_TLS_CERTIFICATE_EXPIRED | gio_sys::G_TLS_CERTIFICATE_BAD_IDENTITY | 1 << 10;
        assert_eq!(
            CertificateProblem::from_flags(flags),
            vec![CertificateProblem::WrongSite, CertificateProblem::Expired, CertificateProblem::Other]
        );
    }
}
