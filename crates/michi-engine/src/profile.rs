//! A browsing profile: where cookies, site data and cache live, and where
//! downloads go.

use std::ffi::{CStr, CString};
use std::path::Path;
use std::cell::RefCell;
use std::rc::Rc;

use anyhow::{Context, Result};
use glib_sys::{gboolean, gpointer, GFALSE, GTRUE};
use gobject_sys::{g_object_unref, g_signal_connect_data, GClosure, GObject};
use wpe_webkit_sys as wk;

use crate::downloads::Downloads;
use crate::filters::ContentFilter;
use crate::https::HttpsOnly;

pub struct Profile {
    pub(crate) session: *mut wk::WebKitNetworkSession,
    /// Shared by every page in the profile, so content filters apply to all.
    pub(crate) content_manager: *mut wk::WebKitUserContentManager,
    pub(crate) downloads: Rc<Downloads>,
    pub(crate) https: Rc<HttpsOnly>,
    /// The Global Privacy Control script, while it's on.
    pub(crate) gpc_script: RefCell<Option<*mut wk::WebKitUserScript>>,
}

impl Profile {
    /// A profile kept on disk: site data under `data_dir`, cache under
    /// `cache_dir`, downloads saved into `downloads_dir`.
    pub fn persistent(data_dir: &Path, cache_dir: &Path, downloads_dir: &Path) -> Result<Self> {
        for dir in [data_dir, cache_dir, downloads_dir] {
            std::fs::create_dir_all(dir).with_context(|| format!("couldn't create {}", dir.display()))?;
        }
        let data = path_cstring(data_dir)?;
        let cache = path_cstring(cache_dir)?;
        let cookies = path_cstring(&data_dir.join("cookies.sqlite"))?;
        unsafe {
            let session = wk::webkit_network_session_new(data.as_ptr(), cache.as_ptr());
            anyhow::ensure!(!session.is_null(), "WebKit couldn't create a network session");
            // A session with a data directory still keeps cookies in memory
            // unless told where to store them.
            let cookie_manager = wk::webkit_network_session_get_cookie_manager(session);
            wk::webkit_cookie_manager_set_persistent_storage(
                cookie_manager,
                cookies.as_ptr(),
                wk::WEBKIT_COOKIE_PERSISTENT_STORAGE_SQLITE,
            );
            let profile = Self::with_session(session, downloads_dir);
            profile.protect();
            Ok(profile)
        }
    }

    /// A profile that keeps nothing once closed.
    pub fn ephemeral(downloads_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(downloads_dir)?;
        let session = unsafe { wk::webkit_network_session_new_ephemeral() };
        anyhow::ensure!(!session.is_null(), "WebKit couldn't create a network session");
        let profile = Self::with_session(session, downloads_dir);
        profile.protect();
        Ok(profile)
    }

    fn with_session(session: *mut wk::WebKitNetworkSession, downloads_dir: &Path) -> Self {
        let content_manager = unsafe { wk::webkit_user_content_manager_new() };
        unsafe {
            let manager = wk::webkit_network_session_get_website_data_manager(session);
            wk::webkit_website_data_manager_set_favicons_enabled(manager, GTRUE);
        }
        let downloads = Downloads::new(session, downloads_dir.to_path_buf());
        let profile = Self { session, content_manager, downloads, https: Rc::default(), gpc_script: RefCell::new(None) };
        profile.share_https();
        profile
    }

    /// Makes `filter` the profile's content blocker, replacing any other.
    /// Pages already open pick it up on their next load.
    pub fn set_content_filter(&self, filter: &ContentFilter) {
        unsafe {
            wk::webkit_user_content_manager_remove_all_filters(self.content_manager);
            wk::webkit_user_content_manager_add_filter(self.content_manager, filter.0);
        }
        crate::wake();
    }

    /// Tracking prevention on; third-party cookies refused.
    fn protect(&self) {
        unsafe {
            wk::webkit_network_session_set_itp_enabled(self.session, GTRUE);
            let cookie_manager = wk::webkit_network_session_get_cookie_manager(self.session);
            wk::webkit_cookie_manager_set_accept_policy(
                cookie_manager,
                wk::WEBKIT_COOKIE_POLICY_ACCEPT_NO_THIRD_PARTY,
            );
        }
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        unsafe {
            if let Some(script) = self.gpc_script.take() {
                wk::webkit_user_script_unref(script);
            }
            g_object_unref(self.content_manager.cast());
            g_object_unref(self.session.cast());
        }
    }
}

pub(crate) fn path_cstring(path: &Path) -> Result<CString> {
    CString::new(path.as_os_str().as_encoded_bytes()).context("path contains a NUL byte")
}

/// Connects a C signal handler. `handler` must have the signal's signature.
pub(crate) unsafe fn connect(
    instance: *mut GObject,
    signal: &CStr,
    handler: *const (),
    data: gpointer,
    destroy: Option<unsafe extern "C" fn(gpointer, *mut GClosure)>,
) {
    unsafe {
        g_signal_connect_data(
            instance.cast(),
            signal.as_ptr(),
            Some(std::mem::transmute::<*const (), unsafe extern "C" fn()>(handler)),
            data,
            destroy,
            0,
        );
    }
}

/// WebKit ignores responses it can't display unless they are marked as
/// attachments. Michi downloads them instead.
pub(crate) unsafe extern "C" fn decide_policy(
    _: *mut wk::WebKitWebView,
    decision: *mut wk::WebKitPolicyDecision,
    kind: wk::WebKitPolicyDecisionType,
    _: gpointer,
) -> gboolean {
    if kind != wk::WEBKIT_POLICY_DECISION_TYPE_RESPONSE {
        return GFALSE;
    }
    unsafe {
        let response = decision as *mut wk::WebKitResponsePolicyDecision;
        if wk::webkit_response_policy_decision_is_mime_type_supported(response) == GFALSE
            && wk::webkit_response_policy_decision_is_main_frame_main_resource(response) != GFALSE
        {
            wk::webkit_policy_decision_download(decision);
            return GTRUE;
        }
    }
    // Everything else: WebKit's default handling.
    GFALSE
}
