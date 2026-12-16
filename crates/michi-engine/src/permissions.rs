//! Sites asking for the camera, microphone, location or notifications, frames
//! asking for their cookies, and showing notifications once allowed.

use std::ffi::{CStr, CString};
use std::ptr;

use glib_sys::{GFALSE, GTRUE, gboolean, gpointer};
use gobject_sys::{GTypeInstance, g_object_ref, g_object_unref, g_type_check_instance_is_a};
use wpe_webkit_sys as wk;

use crate::page::Page;
use crate::platform::Engine;
use crate::profile::connect;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Permission {
    Camera,
    Microphone,
    Location,
    Notifications,
    /// A frame from another site asking for its own cookies and data, which
    /// tracking prevention otherwise keeps from it: the Storage Access API.
    /// WebKit remembers the answer for the pair of sites, so it isn't one of
    /// [`Permission::ALL`], which are remembered per site.
    Cookies,
}

impl Permission {
    pub const ALL: [Permission; 4] =
        [Permission::Camera, Permission::Microphone, Permission::Location, Permission::Notifications];
}

/// A site's request. Dropping it without an answer denies it.
pub struct PermissionRequest {
    raw: *mut wk::WebKitPermissionRequest,
    /// What the site asked for; a call can ask for the camera and microphone
    /// together.
    pub permissions: Vec<Permission>,
    /// The host of the page that asked.
    pub site: String,
    /// For [`Permission::Cookies`], the site of the frame that asked.
    pub embedded: Option<String>,
}

impl PermissionRequest {
    pub fn allow(self) {
        unsafe { wk::webkit_permission_request_allow(self.raw) }
        crate::wake();
    }

    pub fn deny(self) {
        unsafe { wk::webkit_permission_request_deny(self.raw) }
        crate::wake();
    }
}

impl Drop for PermissionRequest {
    fn drop(&mut self) {
        // WebKit denies a request that's released unanswered.
        unsafe { g_object_unref(self.raw.cast()) }
    }
}

type PermissionHandler = Box<dyn Fn(PermissionRequest)>;

unsafe fn is_a(object: *mut wk::WebKitPermissionRequest, kind: glib_sys::GType) -> bool {
    unsafe { g_type_check_instance_is_a(object as *mut GTypeInstance, kind) != GFALSE }
}

/// What a request asks for, or `None` for kinds Michi doesn't handle, which
/// are denied.
unsafe fn classify(request: *mut wk::WebKitPermissionRequest) -> Option<Vec<Permission>> {
    unsafe {
        if is_a(request, wk::webkit_user_media_permission_request_get_type()) {
            let media = request as *mut wk::WebKitUserMediaPermissionRequest;
            // Sharing the screen needs the desktop portal, which comes later.
            if wk::webkit_user_media_permission_is_for_display_device(media) != GFALSE {
                return None;
            }
            let mut asked = Vec::new();
            if wk::webkit_user_media_permission_is_for_video_device(media) != GFALSE {
                asked.push(Permission::Camera);
            }
            if wk::webkit_user_media_permission_is_for_audio_device(media) != GFALSE {
                asked.push(Permission::Microphone);
            }
            return (!asked.is_empty()).then_some(asked);
        }
        if is_a(request, wk::webkit_geolocation_permission_request_get_type()) {
            return Some(vec![Permission::Location]);
        }
        if is_a(request, wk::webkit_notification_permission_request_get_type()) {
            return Some(vec![Permission::Notifications]);
        }
        if is_a(request, wk::webkit_website_data_access_permission_request_get_type()) {
            return Some(vec![Permission::Cookies]);
        }
        None
    }
}

impl Page {
    /// Called when the page asks for a permission. Without a handler, every
    /// request is denied.
    pub fn on_permission(&self, handler: impl Fn(PermissionRequest) + 'static) {
        let handler: Box<PermissionHandler> = Box::new(Box::new(handler));
        unsafe {
            connect(
                self.web_view.cast(),
                c"permission-request",
                permission_requested as *const (),
                Box::into_raw(handler).cast(),
                Some(free_handler),
            );
        }
    }

    /// Called when the page checks a permission ahead of asking, through
    /// `navigator.permissions.query`. The handler gets the site's host and
    /// returns the answer given before, or `None` if it would be asked.
    pub fn on_permission_query(&self, handler: impl Fn(&str, Permission) -> Option<bool> + 'static) {
        let handler: Box<QueryHandler> = Box::new(Box::new(handler));
        unsafe {
            connect(
                self.web_view.cast(),
                c"query-permission-state",
                permission_queried as *const (),
                Box::into_raw(handler).cast(),
                Some(free_query_handler),
            );
        }
    }

    /// Lets the page use the camera and microphone once allowed, and shows
    /// its notifications on the desktop.
    pub(crate) fn enable_permissions(&self) {
        unsafe {
            let settings = wk::webkit_web_view_get_settings(self.web_view);
            wk::webkit_settings_set_enable_media_stream(settings, GTRUE);
            wk::webkit_settings_set_enable_webrtc(settings, GTRUE);
            connect(self.web_view.cast(), c"show-notification", show_notification as *const (), ptr::null_mut(), None);
        }
    }
}

unsafe extern "C" fn permission_requested(
    web_view: *mut wk::WebKitWebView,
    request: *mut wk::WebKitPermissionRequest,
    handler: gpointer,
) -> gboolean {
    unsafe {
        let Some(permissions) = classify(request) else { return GFALSE };
        let uri = wk::webkit_web_view_get_uri(web_view);
        let uri = if uri.is_null() { String::new() } else { CStr::from_ptr(uri).to_string_lossy().into_owned() };
        let Some(mut site) = crate::url::host(&uri) else { return GFALSE };
        let embedded = if permissions == [Permission::Cookies] {
            let data = request as *mut wk::WebKitWebsiteDataAccessPermissionRequest;
            let domain = wk::webkit_website_data_access_permission_request_get_requesting_domain(data);
            // The site the grant is for, which the view's address may have
            // moved on from.
            let current = wk::webkit_website_data_access_permission_request_get_current_domain(data);
            if domain.is_null() || current.is_null() {
                return GFALSE;
            }
            site = CStr::from_ptr(current).to_string_lossy().into_owned();
            Some(CStr::from_ptr(domain).to_string_lossy().into_owned())
        } else {
            None
        };
        g_object_ref(request.cast());
        let handler = &*(handler as *const PermissionHandler);
        handler(PermissionRequest { raw: request, permissions, site: site.to_string(), embedded });
    }
    GTRUE
}

type QueryHandler = Box<dyn Fn(&str, Permission) -> Option<bool>>;

unsafe extern "C" fn permission_queried(
    _: *mut wk::WebKitWebView,
    query: *mut wk::WebKitPermissionStateQuery,
    handler: gpointer,
) -> gboolean {
    unsafe {
        let name = wk::webkit_permission_state_query_get_name(query);
        let permission = match (!name.is_null()).then(|| CStr::from_ptr(name).to_bytes()) {
            Some(b"geolocation") => Permission::Location,
            Some(b"camera") => Permission::Camera,
            Some(b"microphone") => Permission::Microphone,
            Some(b"notifications") => Permission::Notifications,
            _ => return GFALSE,
        };
        let origin = wk::webkit_permission_state_query_get_security_origin(query);
        let host = if origin.is_null() { ptr::null() } else { wk::webkit_security_origin_get_host(origin) };
        if host.is_null() {
            return GFALSE;
        }
        let host = CStr::from_ptr(host).to_string_lossy();
        let handler = &*(handler as *const QueryHandler);
        let state = match handler(&host, permission) {
            Some(true) => wk::WEBKIT_PERMISSION_STATE_GRANTED,
            Some(false) => wk::WEBKIT_PERMISSION_STATE_DENIED,
            None => wk::WEBKIT_PERMISSION_STATE_PROMPT,
        };
        wk::webkit_permission_state_query_finish(query, state);
    }
    GTRUE
}

unsafe extern "C" fn free_query_handler(data: gpointer, _: *mut gobject_sys::GClosure) {
    drop(unsafe { Box::from_raw(data as *mut QueryHandler) });
}

unsafe extern "C" fn free_handler(data: gpointer, _: *mut gobject_sys::GClosure) {
    drop(unsafe { Box::from_raw(data as *mut PermissionHandler) });
}

/// Shows a page's notification through the desktop's notification service.
unsafe extern "C" fn show_notification(
    web_view: *mut wk::WebKitWebView,
    notification: *mut wk::WebKitNotification,
    _: gpointer,
) -> gboolean {
    unsafe {
        let text = |s: *const std::ffi::c_char| {
            if s.is_null() { String::new() } else { CStr::from_ptr(s).to_string_lossy().into_owned() }
        };
        let title = text(wk::webkit_notification_get_title(notification));
        let body = text(wk::webkit_notification_get_body(notification));
        let uri = text(wk::webkit_web_view_get_uri(web_view));
        let site = crate::url::host(&uri).unwrap_or_default();
        let (title, body) = notification_text(&title, &body, &site);
        let page = crate::content::page_id(wk::webkit_web_view_get_user_content_manager(web_view));
        crate::desktop::notify(notification, page, &title, &body);
    }
    GTRUE
}

/// A notification's title and body as the desktop shows them: one short
/// title line, and a body that can't carry markup or push the site out of
/// sight, with the site always last.
fn notification_text(title: &str, body: &str, site: &str) -> (String, String) {
    let clean = |text: &str, limit: usize, lines: bool| -> String {
        let text: String = text
            .chars()
            .map(|c| {
                if c == '\n' && lines {
                    c
                } else if c.is_control() {
                    ' '
                } else {
                    c
                }
            })
            .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
            .take(limit)
            .collect();
        let text = text.lines().take(4).collect::<Vec<_>>().join("\n");
        text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    };
    let title = clean(title, 120, false);
    let body = clean(body, 400, true);
    let body = match (body.is_empty(), site.is_empty()) {
        (_, true) => body,
        (true, false) => site.to_string(),
        (false, false) => format!("{body}\n{site}"),
    };
    (title, body)
}

impl Engine {
    /// Called with the page, as [`crate::Page::content_id`], whose
    /// notification was clicked on the desktop. The page has been told.
    pub fn on_notification_clicked(&self, handler: impl Fn(u64) + 'static) {
        crate::desktop::on_clicked(handler);
    }

    /// Tells pages which sites may show notifications, so
    /// `Notification.permission` is right when they load. Each entry is an
    /// origin such as `https://example.org`.
    pub fn set_notification_permissions(&self, allowed: &[String], blocked: &[String]) {
        unsafe {
            let allowed = origins(allowed);
            let blocked = origins(blocked);
            wk::webkit_web_context_initialize_notification_permissions(self.context, allowed, blocked);
            free_origins(allowed);
            free_origins(blocked);
        }
        crate::wake();
    }
}

unsafe fn origins(uris: &[String]) -> *mut glib_sys::GList {
    let mut list = ptr::null_mut();
    for uri in uris {
        let Ok(uri) = CString::new(uri.as_str()) else { continue };
        let origin = unsafe { wk::webkit_security_origin_new_for_uri(uri.as_ptr()) };
        if !origin.is_null() {
            list = unsafe { glib_sys::g_list_prepend(list, origin.cast()) };
        }
    }
    list
}

unsafe fn free_origins(list: *mut glib_sys::GList) {
    let mut item = list;
    while !item.is_null() {
        unsafe {
            wk::webkit_security_origin_unref((*item).data.cast());
            item = (*item).next;
        }
    }
    unsafe { glib_sys::g_list_free(list) }
}

#[cfg(test)]
mod notification_tests {
    use super::notification_text;

    #[test]
    fn keeps_notifications_plain() {
        let (title, body) = notification_text("Hi\nthere", "<b>bold</b> & more\n\n\n\n\nhidden", "example.org");
        assert_eq!(title, "Hi there");
        assert!(body.starts_with("&lt;b&gt;bold&lt;/b&gt; &amp; more"));
        assert!(!body.contains("hidden"));
        assert!(body.ends_with("\nexample.org"));
        assert_eq!(notification_text("", "", "a.org").1, "a.org");
        assert!(!notification_text("a\u{202e}b", "", "").0.contains('\u{202e}'));
    }
}
