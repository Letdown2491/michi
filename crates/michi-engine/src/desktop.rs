//! Talking to the desktop over D-Bus.

use std::ffi::CString;
use std::ptr;

use gio_sys as gio;
use glib_sys as glib;

/// Shows a notification through the freedesktop notification service. Fails
/// quietly: a missing service only means no notification.
pub(crate) fn notify(title: &str, body: &str) {
    let (Ok(title), Ok(body)) = (CString::new(title), CString::new(body)) else { return };
    unsafe {
        let mut error: *mut glib::GError = ptr::null_mut();
        let bus = gio::g_bus_get_sync(gio::G_BUS_TYPE_SESSION, ptr::null_mut(), &mut error);
        if bus.is_null() {
            let reason = if error.is_null() {
                "unknown error".to_string()
            } else {
                let reason = std::ffi::CStr::from_ptr((*error).message).to_string_lossy().into_owned();
                glib::g_error_free(error);
                reason
            };
            log::warn!("couldn't reach the session bus to show a notification: {reason}");
            return;
        }
        // Notify(app_name, replaces_id, app_icon, summary, body, actions, hints, timeout)
        let parameters = glib::g_variant_new(
            c"(susss@as@a{sv}i)".as_ptr(),
            c"Michi".as_ptr(),
            0u32,
            c"".as_ptr(),
            title.as_ptr(),
            body.as_ptr(),
            glib::g_variant_new_strv(ptr::null(), 0),
            glib::g_variant_new_array(c"{sv}".as_ptr().cast(), ptr::null(), 0),
            -1i32,
        );
        gio::g_dbus_connection_call(
            bus,
            c"org.freedesktop.Notifications".as_ptr(),
            c"/org/freedesktop/Notifications".as_ptr(),
            c"org.freedesktop.Notifications".as_ptr(),
            c"Notify".as_ptr(),
            parameters,
            ptr::null(),
            gio::G_DBUS_CALL_FLAGS_NONE,
            -1,
            ptr::null_mut(),
            None,
            ptr::null_mut(),
        );
        gobject_sys::g_object_unref(bus.cast());
    }
}
