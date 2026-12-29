//! A profile's privacy controls: cookies, tracking prevention, Global
//! Privacy Control, and clearing what sites have stored.

use std::path::Path;
use std::time::Duration;

use glib_sys::{GFALSE, GTRUE, gpointer};
use gobject_sys::GObject;
use wpe_webkit_sys as wk;

use crate::profile::Profile;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CookiePolicy {
    /// Cookies only from the site in the address bar.
    BlockCrossSite,
    AllowAll,
    BlockAll,
}

/// What [`Profile::clear_data`] removes.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClearData {
    /// Cookies and everything else sites store: signs out of sites.
    pub site_data: bool,
    /// Cached pages and images.
    pub cache: bool,
}

const SITE_DATA: wk::WebKitWebsiteDataTypes = wk::WEBKIT_WEBSITE_DATA_COOKIES
    | wk::WEBKIT_WEBSITE_DATA_LOCAL_STORAGE
    | wk::WEBKIT_WEBSITE_DATA_SESSION_STORAGE
    | wk::WEBKIT_WEBSITE_DATA_INDEXEDDB_DATABASES
    | wk::WEBKIT_WEBSITE_DATA_SERVICE_WORKER_REGISTRATIONS
    | wk::WEBKIT_WEBSITE_DATA_DOM_CACHE
    | wk::WEBKIT_WEBSITE_DATA_OFFLINE_APPLICATION_CACHE
    | wk::WEBKIT_WEBSITE_DATA_DEVICE_ID_HASH_SALT
    | wk::WEBKIT_WEBSITE_DATA_ITP;
const CACHE: wk::WebKitWebsiteDataTypes =
    wk::WEBKIT_WEBSITE_DATA_DISK_CACHE | wk::WEBKIT_WEBSITE_DATA_MEMORY_CACHE | wk::WEBKIT_WEBSITE_DATA_HSTS_CACHE;

/// Tells pages, through `navigator.globalPrivacyControl`, that the reader
/// doesn't want their data sold or shared.
const GPC_SCRIPT: &std::ffi::CStr = c"Object.defineProperty(Navigator.prototype, 'globalPrivacyControl', { get: () => true, configurable: true, enumerable: true });";

type ClearDone = Box<dyn FnOnce(bool)>;

impl Profile {
    pub fn set_cookie_policy(&self, policy: CookiePolicy) {
        self.cookies.set(policy);
        self.each_private(|private| private.set_cookie_policy(policy));
        // Never looser in a private tab than cookies from the site itself.
        let policy = match policy {
            CookiePolicy::AllowAll if self.is_private() => CookiePolicy::BlockCrossSite,
            policy => policy,
        };
        let policy = match policy {
            CookiePolicy::BlockCrossSite => wk::WEBKIT_COOKIE_POLICY_ACCEPT_NO_THIRD_PARTY,
            CookiePolicy::AllowAll => wk::WEBKIT_COOKIE_POLICY_ACCEPT_ALWAYS,
            CookiePolicy::BlockAll => wk::WEBKIT_COOKIE_POLICY_ACCEPT_NEVER,
        };
        unsafe {
            let cookies = wk::webkit_network_session_get_cookie_manager(self.session);
            wk::webkit_cookie_manager_set_accept_policy(cookies, policy);
        }
        crate::wake();
    }

    /// WebKit's Intelligent Tracking Prevention, which limits what sites
    /// recognised as trackers can store and see.
    pub fn set_tracking_prevention(&self, enabled: bool) {
        unsafe { wk::webkit_network_session_set_itp_enabled(self.session, if enabled { GTRUE } else { GFALSE }) }
        crate::wake();
    }

    /// Whether pages are told the reader asks not to have their data sold or
    /// shared. Applies to pages loaded after the change.
    pub fn set_global_privacy_control(&self, enabled: bool) {
        // Private tabs always say so, so they all look alike.
        let enabled = enabled || self.is_private();
        if enabled == self.gpc.get() {
            return;
        }
        self.gpc.set(enabled);
        self.each_private(|private| private.set_global_privacy_control(enabled));
        let script = enabled.then(|| {
            crate::content::user_script(&crate::content::PageScript {
                source: GPC_SCRIPT.to_string_lossy().into_owned(),
                world: None,
                all_frames: true,
                at_start: true,
                allow: Vec::new(),
                block: Vec::new(),
            })
        });
        self.content.borrow_mut().set_own_script("gpc", script);
        crate::wake();
    }

    /// Stops blocking content.
    pub fn clear_content_filter(&self) {
        self.each_private(Profile::clear_content_filter);
        let mut content = self.content.borrow_mut();
        content.set_filter(None);
        content.set_guard(None);
        crate::wake();
    }

    /// Removes what sites stored in the last `within`, or ever. `done` hears
    /// whether it worked.
    pub fn clear_data(&self, what: ClearData, within: Option<Duration>, done: impl FnOnce(bool) + 'static) {
        let mut types = 0;
        if what.site_data {
            types |= SITE_DATA;
        }
        if what.cache {
            types |= CACHE;
        }
        if types == 0 {
            return done(true);
        }
        let timespan = within.map_or(0, |d| d.as_micros().min(i64::MAX as u128) as i64);
        let done: Box<ClearDone> = Box::new(Box::new(done));
        unsafe {
            let manager = wk::webkit_network_session_get_website_data_manager(self.session);
            wk::webkit_website_data_manager_clear(
                manager,
                types,
                timespan,
                std::ptr::null_mut(),
                Some(cleared),
                Box::into_raw(done).cast(),
            );
        }
        crate::wake();
    }
}

impl Profile {
    /// Ends the web processes of closed pages. WebKit keeps up to 32 of them
    /// running in case their sites come back, each holding 50 to 200 MB;
    /// clearing the memory cache is the one way to end them early. Pages
    /// still open lose only their in-memory cache.
    pub fn end_idle_processes(&self) {
        self.each_private(Profile::end_idle_processes);
        unsafe {
            let manager = wk::webkit_network_session_get_website_data_manager(self.session);
            wk::webkit_website_data_manager_clear(
                manager,
                wk::WEBKIT_WEBSITE_DATA_MEMORY_CACHE,
                0,
                std::ptr::null_mut(),
                None,
                std::ptr::null_mut(),
            );
        }
        crate::wake();
    }
}

unsafe extern "C" fn cleared(source: *mut GObject, result: *mut gio_sys::GAsyncResult, data: gpointer) {
    let done = unsafe { Box::from_raw(data as *mut ClearDone) };
    let mut error = std::ptr::null_mut();
    let ok = unsafe { wk::webkit_website_data_manager_clear_finish(source.cast(), result, &mut error) } != GFALSE;
    if !error.is_null() {
        unsafe {
            log::warn!("couldn't clear site data: {}", std::ffi::CStr::from_ptr((*error).message).to_string_lossy());
            glib_sys::g_error_free(error);
        }
    }
    done(ok);
}

/// Deletes the cookies, site data and cache a persistent profile keeps in
/// `data_dir` and `cache_dir`. Call before the profile opens. Michi's own
/// files, such as settings and tabs, stay.
pub fn forget_site_data(data_dir: &Path, cache_dir: &Path) {
    for name in [
        "cookies.sqlite",
        "cookies.sqlite-wal",
        "cookies.sqlite-shm",
        "itp",
        "mediakeys",
        "serviceworkers",
        "storage",
        "deviceidhashsalts",
    ] {
        remove(&data_dir.join(name));
    }
    if let Ok(entries) = std::fs::read_dir(cache_dir) {
        for entry in entries.flatten() {
            remove(&entry.path());
        }
    }
}

fn remove(path: &Path) {
    let result = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
    if let Err(error) = result
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("couldn't delete {}: {error}", path.display());
    }
}
