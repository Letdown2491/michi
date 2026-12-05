//! A browsing profile: where cookies, site data and cache live, and where
//! downloads go.

use std::ffi::{CStr, CString, c_char};
use std::path::{Path, PathBuf};
use std::ptr;

use anyhow::{Context, Result};
use glib_sys::{GError, gboolean, gpointer, GFALSE, GTRUE};
use gobject_sys::{g_object_unref, g_signal_connect_data, GClosure, GObject};
use wpe_webkit_sys as wk;

use crate::filters::ContentFilter;

pub struct Profile {
    pub(crate) session: *mut wk::WebKitNetworkSession,
    /// Shared by every page in the profile, so content filters apply to all.
    pub(crate) content_manager: *mut wk::WebKitUserContentManager,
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
            let profile = Self::with_session(session);
            profile.protect();
            profile.handle_downloads(downloads_dir.to_path_buf());
            Ok(profile)
        }
    }

    /// A profile that keeps nothing once closed.
    pub fn ephemeral(downloads_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(downloads_dir)?;
        let session = unsafe { wk::webkit_network_session_new_ephemeral() };
        anyhow::ensure!(!session.is_null(), "WebKit couldn't create a network session");
        let profile = Self::with_session(session);
        profile.protect();
        profile.handle_downloads(downloads_dir.to_path_buf());
        Ok(profile)
    }

    fn with_session(session: *mut wk::WebKitNetworkSession) -> Self {
        let content_manager = unsafe { wk::webkit_user_content_manager_new() };
        unsafe {
            let manager = wk::webkit_network_session_get_website_data_manager(session);
            wk::webkit_website_data_manager_set_favicons_enabled(manager, GTRUE);
        }
        Self { session, content_manager }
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

    fn handle_downloads(&self, downloads_dir: PathBuf) {
        let dir = Box::into_raw(Box::new(downloads_dir));
        unsafe {
            connect(self.session.cast(), c"download-started", download_started as *const (), dir.cast(), Some(free_path));
        }
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        unsafe {
            g_object_unref(self.content_manager.cast());
            g_object_unref(self.session.cast());
        }
    }
}

fn path_cstring(path: &Path) -> Result<CString> {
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

unsafe extern "C" fn free_path(data: gpointer, _: *mut GClosure) {
    drop(unsafe { Box::from_raw(data as *mut PathBuf) });
}

unsafe extern "C" fn download_started(
    _: *mut wk::WebKitNetworkSession,
    download: *mut wk::WebKitDownload,
    dir: gpointer,
) {
    unsafe {
        connect(download.cast(), c"decide-destination", decide_destination as *const (), dir, None);
        connect(download.cast(), c"finished", download_finished as *const (), ptr::null_mut(), None);
        connect(download.cast(), c"failed", download_failed as *const (), ptr::null_mut(), None);
    }
}

unsafe extern "C" fn decide_destination(
    download: *mut wk::WebKitDownload,
    suggested: *const c_char,
    dir: gpointer,
) -> gboolean {
    let dir = unsafe { &*(dir as *const PathBuf) };
    let suggested = if suggested.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(suggested) }.to_string_lossy().into_owned()
    };
    let destination = free_destination(dir, &suggested);
    log::info!("downloading to {}", destination.display());
    if let Ok(path) = path_cstring(&destination) {
        unsafe { wk::webkit_download_set_destination(download, path.as_ptr()) };
    }
    GTRUE
}

unsafe extern "C" fn download_finished(download: *mut wk::WebKitDownload, _: gpointer) {
    let destination = unsafe { wk::webkit_download_get_destination(download) };
    if !destination.is_null() {
        log::info!("download finished: {}", unsafe { CStr::from_ptr(destination) }.to_string_lossy());
    }
}

unsafe extern "C" fn download_failed(_: *mut wk::WebKitDownload, error: *mut GError, _: gpointer) {
    if !error.is_null() {
        log::warn!("download failed: {}", unsafe { CStr::from_ptr((*error).message) }.to_string_lossy());
    }
}

/// A path in `dir` for `suggested` that doesn't exist yet: `name.ext`, then
/// `name (1).ext`, `name (2).ext` and so on. The suggested name is reduced to
/// its last component, so a server can't write outside `dir`.
fn free_destination(dir: &Path, suggested: &str) -> PathBuf {
    let name = Path::new(suggested)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty() && n != "." && n != "..")
        .unwrap_or_else(|| "download".into());
    let candidate = dir.join(&name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(&name);
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (1..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("ran out of numbers")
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

#[cfg(test)]
mod tests {
    use super::free_destination;

    #[test]
    fn picks_free_names_and_strips_directories() {
        let dir = std::env::temp_dir().join(format!("michi-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(free_destination(&dir, "report.pdf"), dir.join("report.pdf"));
        std::fs::write(dir.join("report.pdf"), b"").unwrap();
        assert_eq!(free_destination(&dir, "report.pdf"), dir.join("report (1).pdf"));
        assert_eq!(free_destination(&dir, "../../etc/passwd"), dir.join("passwd"));
        assert_eq!(free_destination(&dir, ""), dir.join("download"));
        assert_eq!(free_destination(&dir, ".."), dir.join("download"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
