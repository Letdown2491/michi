//! Talking to the desktop over D-Bus: pages' notifications, through the
//! freedesktop notification service.
//!
//! Each notification stays linked to the page's: clicking it on the desktop
//! tells the page and brings its tab forward, the page closing it takes it
//! off the desktop, and dismissing it on the desktop tells the page.

use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::ptr;
use std::rc::Rc;

use gio_sys as gio;
use glib_sys as glib;
use gobject_sys::{g_object_ref, g_object_unref};
use wpe_webkit_sys as wk;

use crate::profile::connect;

/// Michi's desktop entry and icon, so notifications carry its name and icon
/// and the desktop can group them.
const APP_ID: &CStr = c"io.github.Letdown2491.michi";
const SERVICE: &CStr = c"org.freedesktop.Notifications";
const PATH: &CStr = c"/org/freedesktop/Notifications";

struct Shown {
    notification: *mut wk::WebKitNotification,
    /// The page that showed it, as [`crate::Page::content_id`].
    page: u64,
    /// The desktop's number for it, once it has answered.
    id: Option<u32>,
    /// The page closed it before the desktop answered.
    closed: bool,
}

#[derive(Default)]
struct State {
    bus: Option<*mut gio::GDBusConnection>,
    shown: Vec<Shown>,
    clicked: Option<Rc<dyn Fn(u64)>>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// Called with the page whose notification was clicked.
pub(crate) fn on_clicked(handler: impl Fn(u64) + 'static) {
    STATE.with_borrow_mut(|state| state.clicked = Some(Rc::new(handler)));
}

/// The session bus, connected once, listening for clicks and dismissals.
/// `None` when there's no bus: then there are no notifications either.
fn bus() -> Option<*mut gio::GDBusConnection> {
    if let Some(bus) = STATE.with_borrow(|state| state.bus) {
        return Some(bus);
    }
    unsafe {
        let mut error: *mut glib::GError = ptr::null_mut();
        let bus = gio::g_bus_get_sync(gio::G_BUS_TYPE_SESSION, ptr::null_mut(), &mut error);
        if bus.is_null() {
            log::warn!("couldn't reach the session bus to show a notification: {}", take_error(error));
            return None;
        }
        for signal in [c"ActionInvoked", c"NotificationClosed"] {
            gio::g_dbus_connection_signal_subscribe(
                bus,
                SERVICE.as_ptr(),
                SERVICE.as_ptr(),
                signal.as_ptr(),
                PATH.as_ptr(),
                ptr::null(),
                gio::G_DBUS_SIGNAL_FLAGS_NONE,
                Some(signal_received),
                ptr::null_mut(),
                None,
            );
        }
        // A notification service that stops, or restarts, forgets what it
        // showed, and a new one may give the same numbers to others.
        gio::g_bus_watch_name_on_connection(
            bus,
            SERVICE.as_ptr(),
            gio::G_BUS_NAME_WATCHER_FLAGS_NONE,
            None,
            Some(service_gone),
            ptr::null_mut(),
            None,
        );
        STATE.with_borrow_mut(|state| state.bus = Some(bus));
        Some(bus)
    }
}

unsafe fn take_error(error: *mut glib::GError) -> String {
    if error.is_null() {
        return "unknown error".to_string();
    }
    unsafe {
        let reason = CStr::from_ptr((*error).message).to_string_lossy().into_owned();
        glib::g_error_free(error);
        reason
    }
}

/// Shows a page's notification. Fails quietly: a missing service only means
/// no notification.
pub(crate) fn notify(notification: *mut wk::WebKitNotification, page: u64, title: &str, body: &str) {
    let (Ok(title), Ok(body)) = (CString::new(title), CString::new(body)) else { return };
    let Some(bus) = bus() else { return };
    unsafe {
        g_object_ref(notification.cast());
        connect(notification.cast(), c"closed", page_closed as *const (), ptr::null_mut(), None);
        STATE.with_borrow_mut(|state| state.shown.push(Shown { notification, page, id: None, closed: false }));

        // Clicking the notification itself is the "default" action.
        let actions = [c"default".as_ptr(), c"Open".as_ptr()];
        let actions = glib::g_variant_new_strv(actions.as_ptr(), actions.len() as isize);
        let hints = glib::g_variant_builder_new(c"a{sv}".as_ptr().cast());
        glib::g_variant_builder_add(
            hints,
            c"{sv}".as_ptr(),
            c"desktop-entry".as_ptr(),
            glib::g_variant_new_string(APP_ID.as_ptr()),
        );
        let builder = hints;
        let hints = glib::g_variant_builder_end(builder);
        glib::g_variant_builder_unref(builder);
        // Notify(app_name, replaces_id, app_icon, summary, body, actions, hints, timeout)
        let parameters = glib::g_variant_new(
            c"(susss@as@a{sv}i)".as_ptr(),
            c"Michi".as_ptr(),
            0u32,
            APP_ID.as_ptr(),
            title.as_ptr(),
            body.as_ptr(),
            actions,
            hints,
            -1i32,
        );
        gio::g_dbus_connection_call(
            bus,
            SERVICE.as_ptr(),
            PATH.as_ptr(),
            SERVICE.as_ptr(),
            c"Notify".as_ptr(),
            parameters,
            c"(u)".as_ptr().cast(),
            gio::G_DBUS_CALL_FLAGS_NONE,
            -1,
            ptr::null_mut(),
            Some(shown),
            notification.cast(),
        );
    }
}

/// The desktop answered with its number for the notification.
unsafe extern "C" fn shown(source: *mut gobject_sys::GObject, result: *mut gio::GAsyncResult, data: glib::gpointer) {
    let notification = data as *mut wk::WebKitNotification;
    unsafe {
        let mut error: *mut glib::GError = ptr::null_mut();
        let reply = gio::g_dbus_connection_call_finish(source.cast(), result, &mut error);
        let id = if reply.is_null() {
            log::warn!("couldn't show a notification: {}", take_error(error));
            None
        } else {
            let mut id = 0u32;
            glib::g_variant_get(reply, c"(u)".as_ptr(), &mut id as *mut u32);
            glib::g_variant_unref(reply);
            Some(id)
        };
        let close_now = STATE.with_borrow_mut(|state| {
            let index = state.shown.iter().position(|s| s.notification == notification)?;
            match id {
                Some(id) if !state.shown[index].closed => {
                    state.shown[index].id = Some(id);
                    None
                }
                _ => Some((state.shown.remove(index), id)),
            }
        });
        // Closed by the page while the desktop was still showing it, or never
        // shown at all. The page hears it closed either way.
        if let Some((gone, id)) = close_now {
            match id {
                Some(id) => close_on_desktop(id),
                None => wk::webkit_notification_close(gone.notification),
            }
            g_object_unref(gone.notification.cast());
        }
    }
}

/// The page closed its notification, or WebKit did for it.
unsafe extern "C" fn page_closed(notification: *mut wk::WebKitNotification, _: glib::gpointer) {
    let gone = STATE.with_borrow_mut(|state| {
        let index = state.shown.iter().position(|s| s.notification == notification)?;
        if state.shown[index].id.is_none() {
            // Taken off once the desktop says which it is.
            state.shown[index].closed = true;
            return None;
        }
        Some(state.shown.remove(index))
    });
    if let Some(gone) = gone {
        if let Some(id) = gone.id {
            close_on_desktop(id);
        }
        unsafe { g_object_unref(gone.notification.cast()) };
    }
}

/// The notification service went away: what it showed is gone, and each
/// page hears its notification closed. Those it hasn't answered for yet
/// stay, as asking may be what starts it again.
unsafe extern "C" fn service_gone(_: *mut gio::GDBusConnection, _: *const std::ffi::c_char, _: glib::gpointer) {
    let gone: Vec<Shown> = STATE.with_borrow_mut(|state| {
        let (gone, kept) = std::mem::take(&mut state.shown).into_iter().partition(|s| s.id.is_some());
        state.shown = kept;
        gone
    });
    for entry in gone {
        unsafe {
            wk::webkit_notification_close(entry.notification);
            g_object_unref(entry.notification.cast());
        }
    }
    crate::wake();
}

fn close_on_desktop(id: u32) {
    let Some(bus) = STATE.with_borrow(|state| state.bus) else { return };
    unsafe {
        gio::g_dbus_connection_call(
            bus,
            SERVICE.as_ptr(),
            PATH.as_ptr(),
            SERVICE.as_ptr(),
            c"CloseNotification".as_ptr(),
            glib::g_variant_new(c"(u)".as_ptr(), id),
            ptr::null(),
            gio::G_DBUS_CALL_FLAGS_NONE,
            -1,
            ptr::null_mut(),
            None,
            ptr::null_mut(),
        );
    }
}

/// A notification was clicked or dismissed on the desktop. Other programs'
/// notifications come through here too, and are ignored.
unsafe extern "C" fn signal_received(
    _: *mut gio::GDBusConnection,
    _: *const std::ffi::c_char,
    _: *const std::ffi::c_char,
    _: *const std::ffi::c_char,
    signal: *const std::ffi::c_char,
    parameters: *mut glib::GVariant,
    _: glib::gpointer,
) {
    unsafe {
        let signal = CStr::from_ptr(signal).to_bytes();
        let mut id = 0u32;
        let clicked = match signal {
            b"ActionInvoked" => {
                let mut action: *mut std::ffi::c_char = ptr::null_mut();
                glib::g_variant_get(parameters, c"(us)".as_ptr(), &mut id as *mut u32, &mut action);
                let default = !action.is_null() && CStr::from_ptr(action).to_bytes() == b"default";
                glib::g_free(action.cast());
                if !default {
                    return;
                }
                true
            }
            b"NotificationClosed" => {
                let mut reason = 0u32;
                glib::g_variant_get(parameters, c"(uu)".as_ptr(), &mut id as *mut u32, &mut reason as *mut u32);
                false
            }
            _ => return,
        };
        // A click is followed by the notification closing, so the click keeps
        // it until then.
        let found = STATE.with_borrow_mut(|state| {
            let index = state.shown.iter().position(|s| s.id == Some(id))?;
            let entry = if clicked { Shown { closed: false, ..state.shown[index] } } else { state.shown.remove(index) };
            Some((entry, state.clicked.clone()))
        });
        let Some((entry, handler)) = found else { return };
        if clicked {
            wk::webkit_notification_clicked(entry.notification);
            if let Some(handler) = handler {
                handler(entry.page);
            }
        } else {
            // The page hears it was closed; its "closed" signal finds it gone.
            wk::webkit_notification_close(entry.notification);
            g_object_unref(entry.notification.cast());
        }
        crate::wake();
    }
}
