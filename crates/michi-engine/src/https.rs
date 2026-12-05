//! HTTPS-only: plain HTTP addresses load over HTTPS instead. When a site has
//! no working HTTPS, the page says so and offers to continue without it,
//! which allows HTTP for that site until Michi closes.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::{CStr, CString};
use std::ptr;
use std::rc::Rc;

use glib_sys::{GError, GFALSE, GTRUE, gboolean, gpointer};
use gobject_sys::{GObject, g_object_get_data, g_object_set_data_full};
use wpe_webkit_sys as wk;

use crate::profile::{Profile, connect};

/// Links on the "no secure connection" page lead here to continue over HTTP.
const ALLOW_SCHEME: &str = "michi-allow-http:";
const PROFILE_KEY: &CStr = c"michi-https-only";
const PAGE_KEY: &CStr = c"michi-https-page";
/// How long an upgraded address gets to answer before Michi says the site
/// may not support HTTPS. Some servers ignore HTTPS rather than refusing it.
const PATIENCE_MS: u32 = 5000;

/// A profile's HTTPS-only state, shared by its pages.
#[derive(Default)]
pub(crate) struct HttpsOnly {
    enabled: Cell<bool>,
    /// Hosts the reader chose to visit over HTTP.
    allowed: RefCell<HashSet<String>>,
}

impl HttpsOnly {
    /// The HTTPS address to load instead of `uri`, if it should be upgraded.
    fn upgrade(&self, uri: &str) -> Option<String> {
        if !self.enabled.get() {
            return None;
        }
        upgrade(uri, &self.allowed.borrow())
    }
}

fn upgrade(uri: &str, allowed: &HashSet<String>) -> Option<String> {
    let rest = uri.strip_prefix("http://")?;
    let host = host(uri)?;
    if is_local(host) || allowed.contains(host) {
        return None;
    }
    Some(format!("https://{rest}"))
}

/// An address's host, without port or user.
pub(crate) fn host(uri: &str) -> Option<&str> {
    let rest = uri.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    let host = if authority.starts_with('[') {
        authority.split_inclusive(']').next()?
    } else {
        authority.split(':').next()?
    };
    (!host.is_empty()).then_some(host)
}

/// Addresses on this machine or the local network, which rarely have HTTPS.
fn is_local(host: &str) -> bool {
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || host.ends_with(".lan") {
        return true;
    }
    match host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
        Err(_) => !host.contains('.'),
    }
}

/// What one page remembers: the profile's state, and which host it last
/// tried over HTTPS on the reader's behalf.
struct PageHttps {
    profile: Rc<HttpsOnly>,
    tried: RefCell<Option<String>>,
    /// While the "no secure connection" page shows: the HTTPS address
    /// WebKit shows it at, and the HTTP address it's really about.
    warning: RefCell<Option<(String, String)>>,
    /// The HTTP address of an upgraded load that hasn't been answered yet,
    /// and a count that tells its timer apart from earlier ones.
    pending: RefCell<Option<String>>,
    attempt: Cell<u64>,
}

impl PageHttps {
    /// Notes that `insecure` is being loaded over HTTPS instead, and gives
    /// it [`PATIENCE_MS`] to answer.
    fn upgrading(&self, web_view: *mut wk::WebKitWebView, insecure: &str) {
        *self.tried.borrow_mut() = host(insecure).map(str::to_string);
        *self.pending.borrow_mut() = Some(insecure.to_string());
        self.attempt.set(self.attempt.get() + 1);
        let timer = Box::new(Timer { web_view, attempt: self.attempt.get() });
        unsafe {
            gobject_sys::g_object_ref(web_view.cast());
            glib_sys::g_timeout_add_full(
                glib_sys::G_PRIORITY_DEFAULT,
                PATIENCE_MS,
                Some(out_of_patience),
                Box::into_raw(timer).cast(),
                Some(free_timer),
            );
        }
    }
}

struct Timer {
    web_view: *mut wk::WebKitWebView,
    attempt: u64,
}

unsafe extern "C" fn out_of_patience(data: gpointer) -> gboolean {
    let timer = unsafe { &*(data as *const Timer) };
    if let Some(state) = page_state(timer.web_view)
        && state.attempt.get() == timer.attempt
        && let Some(insecure) = state.pending.borrow_mut().take()
    {
        unsafe { wk::webkit_web_view_stop_loading(timer.web_view) };
        show_insecure_page(timer.web_view, &insecure);
    }
    GFALSE
}

unsafe extern "C" fn free_timer(data: gpointer) {
    let timer = unsafe { Box::from_raw(data as *mut Timer) };
    unsafe { gobject_sys::g_object_unref(timer.web_view.cast()) };
}

fn page_state<'a>(web_view: *mut wk::WebKitWebView) -> Option<&'a PageHttps> {
    unsafe { (g_object_get_data(web_view as *mut GObject, PAGE_KEY.as_ptr()) as *const PageHttps).as_ref() }
}

/// The address to show for `uri`: while the "no secure connection" page
/// shows, the HTTP address it's about, so the address bar says it isn't
/// secure.
pub(crate) fn shown_uri(web_view: *mut wk::WebKitWebView, uri: String) -> String {
    match page_state(web_view).and_then(|state| state.warning.borrow().clone()) {
        Some((shown, insecure)) if shown == uri => insecure,
        _ => uri,
    }
}

impl Profile {
    /// Whether HTTP addresses are loaded over HTTPS.
    pub fn set_https_only(&self, enabled: bool) {
        self.https.enabled.set(enabled);
    }

    /// Makes the HTTPS-only state reachable from the profile's web views.
    pub(crate) fn share_https(&self) {
        let shared = Box::into_raw(Box::new(self.https.clone()));
        unsafe {
            g_object_set_data_full(self.session.cast(), PROFILE_KEY.as_ptr(), shared.cast(), Some(free_profile_state));
        }
    }
}

unsafe extern "C" fn free_profile_state(data: gpointer) {
    drop(unsafe { Box::from_raw(data as *mut Rc<HttpsOnly>) });
}

unsafe extern "C" fn free_page_state(data: gpointer) {
    drop(unsafe { Box::from_raw(data as *mut PageHttps) });
}

/// Sets up HTTPS-only for a new web view.
pub(crate) unsafe fn watch(web_view: *mut wk::WebKitWebView) {
    unsafe {
        let session = wk::webkit_web_view_get_network_session(web_view);
        let shared = g_object_get_data(session.cast(), PROFILE_KEY.as_ptr()) as *const Rc<HttpsOnly>;
        if shared.is_null() {
            return;
        }
        let state = Box::into_raw(Box::new(PageHttps {
            profile: (*shared).clone(),
            tried: RefCell::new(None),
            warning: RefCell::new(None),
            pending: RefCell::new(None),
            attempt: Cell::new(0),
        }));
        g_object_set_data_full(web_view.cast(), PAGE_KEY.as_ptr(), state.cast(), Some(free_page_state));
        let data = state as gpointer;
        connect(web_view.cast(), c"decide-policy", navigation_policy as *const (), data, None);
        connect(web_view.cast(), c"load-changed", load_changed as *const (), data, None);
        connect(web_view.cast(), c"load-failed", load_failed as *const (), data, None);
    }
}

/// The address to load for `uri` in `web_view`: the HTTPS one if it should
/// be upgraded.
pub(crate) fn address_for(web_view: *mut wk::WebKitWebView, uri: &str) -> String {
    let Some(state) = page_state(web_view) else { return uri.to_string() };
    match state.profile.upgrade(uri) {
        Some(secure) => {
            state.upgrading(web_view, uri);
            secure
        }
        None => uri.to_string(),
    }
}

fn load(web_view: *mut wk::WebKitWebView, uri: &str) {
    let uri = CString::new(uri).unwrap_or_default();
    unsafe { wk::webkit_web_view_load_uri(web_view, uri.as_ptr()) }
}

unsafe fn request_uri(decision: *mut wk::WebKitPolicyDecision) -> Option<String> {
    unsafe {
        let action = wk::webkit_navigation_policy_decision_get_navigation_action(decision.cast());
        if action.is_null() {
            return None;
        }
        let uri = wk::webkit_uri_request_get_uri(wk::webkit_navigation_action_get_request(action));
        (!uri.is_null()).then(|| CStr::from_ptr(uri).to_string_lossy().into_owned())
    }
}

/// Catches the "continue" link, and upgrades link clicks before any request
/// goes out over HTTP.
unsafe extern "C" fn navigation_policy(
    web_view: *mut wk::WebKitWebView,
    decision: *mut wk::WebKitPolicyDecision,
    kind: wk::WebKitPolicyDecisionType,
    data: gpointer,
) -> gboolean {
    if kind != wk::WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION {
        return GFALSE;
    }
    let state = unsafe { &*(data as *const PageHttps) };
    let Some(uri) = (unsafe { request_uri(decision) }) else { return GFALSE };
    if let Some(insecure) = uri.strip_prefix(ALLOW_SCHEME) {
        unsafe { wk::webkit_policy_decision_ignore(decision) };
        if let Some(host) = host(insecure) {
            state.profile.allowed.borrow_mut().insert(host.to_string());
        }
        load(web_view, insecure);
        return GTRUE;
    }
    // Only clicks and form posts: other navigations may be in a frame, and
    // reloading the whole page for one would be wrong. The main frame's
    // other loads are caught as they start.
    let action = unsafe { wk::webkit_navigation_policy_decision_get_navigation_action(decision.cast()) };
    let kind = unsafe { wk::webkit_navigation_action_get_navigation_type(action) };
    let clicked = kind == wk::WEBKIT_NAVIGATION_TYPE_LINK_CLICKED;
    if clicked && let Some(secure) = state.profile.upgrade(&uri) {
        unsafe { wk::webkit_policy_decision_ignore(decision) };
        state.upgrading(web_view, &uri);
        load(web_view, &secure);
        return GTRUE;
    }
    GFALSE
}

/// Upgrades the main frame's loads that weren't caught earlier, such as
/// redirects and script navigations.
unsafe extern "C" fn load_changed(web_view: *mut wk::WebKitWebView, event: wk::WebKitLoadEvent, data: gpointer) {
    let state = unsafe { &*(data as *const PageHttps) };
    if event == wk::WEBKIT_LOAD_COMMITTED {
        // The site answered.
        state.pending.borrow_mut().take();
        return;
    }
    if event != wk::WEBKIT_LOAD_STARTED && event != wk::WEBKIT_LOAD_REDIRECTED {
        return;
    }
    let uri = unsafe { wk::webkit_web_view_get_uri(web_view) };
    if uri.is_null() {
        return;
    }
    let uri = unsafe { CStr::from_ptr(uri) }.to_string_lossy().into_owned();
    let Some(secure) = state.profile.upgrade(&uri) else { return };
    unsafe { wk::webkit_web_view_stop_loading(web_view) };
    let host = host(&uri).map(str::to_string);
    if *state.tried.borrow() == host {
        // The HTTPS address sent us back to HTTP.
        state.pending.borrow_mut().take();
        show_insecure_page(web_view, &uri);
    } else {
        state.upgrading(web_view, &uri);
        load(web_view, &secure);
    }
}

unsafe extern "C" fn load_failed(
    web_view: *mut wk::WebKitWebView,
    _: wk::WebKitLoadEvent,
    failing_uri: *const std::ffi::c_char,
    error: *mut GError,
    data: gpointer,
) -> gboolean {
    let state = unsafe { &*(data as *const PageHttps) };
    let code = unsafe { error.as_ref() }.map_or(0, |e| e.code);
    if failing_uri.is_null()
        || code == wk::WEBKIT_NETWORK_ERROR_CANCELLED
        || code == wk::WEBKIT_POLICY_ERROR_FRAME_LOAD_INTERRUPTED_BY_POLICY_CHANGE
    {
        return GFALSE;
    }
    let failing = unsafe { CStr::from_ptr(failing_uri) }.to_string_lossy().into_owned();
    let Some(rest) = failing.strip_prefix("https://") else { return GFALSE };
    if host(&failing).map(str::to_string) != *state.tried.borrow() {
        return GFALSE;
    }
    state.pending.borrow_mut().take();
    show_insecure_page(web_view, &format!("http://{rest}"));
    GTRUE
}

/// Explains that the site has no secure connection, with a way through.
fn show_insecure_page(web_view: *mut wk::WebKitWebView, insecure: &str) {
    let site = host(insecure).unwrap_or(insecure);
    let html = insecure_page(site, insecure);
    let html = CString::new(html).unwrap_or_default();
    let shown = insecure.replacen("http://", "https://", 1);
    if let Some(state) = page_state(web_view) {
        *state.warning.borrow_mut() = Some((shown.clone(), insecure.to_string()));
    }
    let shown_at = CString::new(shown).unwrap_or_default();
    unsafe { wk::webkit_web_view_load_alternate_html(web_view, html.as_ptr(), shown_at.as_ptr(), ptr::null()) }
}

fn insecure_page(site: &str, insecure: &str) -> String {
    let site = escape(site);
    let continue_to = escape(&format!("{ALLOW_SCHEME}{insecure}"));
    format!(
        r#"<!DOCTYPE html>
<html><head><meta charset="utf-8"><meta name="color-scheme" content="dark light"><title>{site} isn't secure</title>
<style>
body {{ font: 16px/1.5 system-ui, sans-serif; margin: 0; min-height: 100vh; display: grid; place-items: center; background: #121211; color: #e8e4da; }}
@media (prefers-color-scheme: light) {{ body {{ background: #f6f4ef; color: #22211f; }} p {{ color: #55524b !important; }} a.second {{ color: #22211f !important; border-color: #c9c4b8 !important; }} }}
main {{ max-width: 34rem; padding: 2rem; }}
h1 {{ font-size: 1.5rem; font-weight: 600; margin: 0 0 1rem; }}
p {{ color: #c9c4b8; margin: 0 0 1rem; }}
.actions {{ display: flex; gap: .75rem; margin-top: 1.75rem; }}
a {{ text-decoration: none; padding: .55rem 1rem; border-radius: 7px; font-size: .95rem; white-space: nowrap; }}
a.first {{ background: #e8e4da; color: #121211; }}
a.second {{ color: #e8e4da; border: 1px solid #3a3936; }}
</style></head>
<body><main>
<h1>{site} doesn't offer a secure connection</h1>
<p>Michi tried to load this site over HTTPS, which keeps what you see and send private, but couldn't make a secure connection to it.</p>
<p>If you continue, the connection won't be encrypted. Others on your network could see the pages you visit there, and change them.</p>
<div class="actions"><a class="first" id="back" href="javascript:history.back()">Go back</a><a class="second" href="{continue_to}">Continue anyway</a></div>
</main><script>if (history.length < 2) document.getElementById("back").remove();</script></body></html>"#
    )
}

pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_public_sites_only() {
        let allowed = HashSet::from(["old.example".to_string()]);
        assert_eq!(upgrade("http://example.org/a?b", &allowed).as_deref(), Some("https://example.org/a?b"));
        assert_eq!(upgrade("https://example.org/", &allowed), None);
        assert_eq!(upgrade("http://old.example/", &allowed), None);
        assert_eq!(upgrade("http://localhost:8080/", &allowed), None);
        assert_eq!(upgrade("http://192.168.1.1/", &allowed), None);
        assert_eq!(upgrade("http://printer.local/", &allowed), None);
        assert_eq!(upgrade("http://router/", &allowed), None);
        assert_eq!(upgrade("http://[::1]:3000/", &allowed), None);
        assert_eq!(upgrade("http://8.8.8.8/", &allowed).as_deref(), Some("https://8.8.8.8/"));
    }

    #[test]
    fn finds_hosts() {
        assert_eq!(host("http://user:pw@example.org:80/x"), Some("example.org"));
        assert_eq!(host("http://[::1]:3000/"), Some("[::1]"));
        assert_eq!(host("about:blank"), None);
    }

    #[test]
    fn escapes_the_page() {
        let page = insecure_page("a<b", "http://a<b/");
        assert!(!page.contains("a<b"));
    }
}
