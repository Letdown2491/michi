//! What each site has stored, and forgetting one site.

use std::ffi::{CStr, CString};

use glib_sys::{GFALSE, gpointer};
use gobject_sys::GObject;
use wpe_webkit_sys as wk;

use crate::profile::Profile;

/// What one site stores. WebKit groups data by registrable domain, such as
/// `example.org` for `www.example.org`.
#[derive(Clone, Debug, PartialEq)]
pub struct SiteData {
    pub domain: String,
    pub cookies: bool,
    /// Local storage, databases, service workers and the like.
    pub storage: bool,
    pub cache: bool,
    /// The size WebKit knows of, which is only the cache.
    pub bytes: u64,
}

type Fetched = Box<dyn FnOnce(Vec<SiteData>)>;
type Removed = Box<dyn FnOnce(bool)>;

const COOKIES: wk::WebKitWebsiteDataTypes = wk::WEBKIT_WEBSITE_DATA_COOKIES;
const CACHE: wk::WebKitWebsiteDataTypes =
    wk::WEBKIT_WEBSITE_DATA_DISK_CACHE | wk::WEBKIT_WEBSITE_DATA_MEMORY_CACHE | wk::WEBKIT_WEBSITE_DATA_HSTS_CACHE;

type Counted = Box<dyn FnOnce(usize)>;

impl Profile {
    /// Counts the cookies a request to `uri` would carry: the site's own.
    pub fn cookie_count(&self, uri: &str, done: impl FnOnce(usize) + 'static) {
        let uri = crate::c_string(uri);
        let done: Box<Counted> = Box::new(Box::new(done));
        unsafe {
            let manager = wk::webkit_network_session_get_cookie_manager(self.session);
            wk::webkit_cookie_manager_get_cookies(
                manager,
                uri.as_ptr(),
                std::ptr::null_mut(),
                Some(counted),
                Box::into_raw(done).cast(),
            );
        }
        crate::wake();
    }

    /// Lists what every site has stored.
    pub fn site_data(&self, done: impl FnOnce(Vec<SiteData>) + 'static) {
        let done: Box<Fetched> = Box::new(Box::new(done));
        unsafe {
            let manager = wk::webkit_network_session_get_website_data_manager(self.session);
            wk::webkit_website_data_manager_fetch(
                manager,
                wk::WEBKIT_WEBSITE_DATA_ALL,
                std::ptr::null_mut(),
                Some(fetched),
                Box::into_raw(done).cast(),
            );
        }
        crate::wake();
    }

    /// Deletes everything `domain` has stored.
    pub fn forget_site(&self, domain: &str, done: impl FnOnce(bool) + 'static) {
        let Ok(domain) = CString::new(domain) else { return done(false) };
        let done: Box<(CString, Removed)> = Box::new((domain, Box::new(done)));
        unsafe {
            let manager = wk::webkit_network_session_get_website_data_manager(self.session);
            wk::webkit_website_data_manager_fetch(
                manager,
                wk::WEBKIT_WEBSITE_DATA_ALL,
                std::ptr::null_mut(),
                Some(fetched_to_forget),
                Box::into_raw(done).cast(),
            );
        }
        crate::wake();
    }
}

/// Finishes a fetch: the list of `WebKitWebsiteData`, which the caller frees.
unsafe fn finish_fetch(source: *mut GObject, result: *mut gio_sys::GAsyncResult) -> *mut glib_sys::GList {
    let mut error = std::ptr::null_mut();
    let list = unsafe { wk::webkit_website_data_manager_fetch_finish(source.cast(), result, &mut error) };
    if !error.is_null() {
        unsafe {
            log::warn!("couldn't list site data: {}", CStr::from_ptr((*error).message).to_string_lossy());
            glib_sys::g_error_free(error);
        }
    }
    list
}

unsafe fn free_list(list: *mut glib_sys::GList) {
    let mut item = list;
    while !item.is_null() {
        unsafe {
            wk::webkit_website_data_unref((*item).data.cast());
            item = (*item).next;
        }
    }
    unsafe { glib_sys::g_list_free(list) }
}

unsafe extern "C" fn fetched(source: *mut GObject, result: *mut gio_sys::GAsyncResult, data: gpointer) {
    let done = unsafe { Box::from_raw(data as *mut Fetched) };
    let list = unsafe { finish_fetch(source, result) };
    let mut sites = Vec::new();
    let mut item = list;
    while !item.is_null() {
        unsafe {
            let data = (*item).data as *mut wk::WebKitWebsiteData;
            let name = wk::webkit_website_data_get_name(data);
            if !name.is_null() {
                let types = wk::webkit_website_data_get_types(data);
                sites.push(SiteData {
                    domain: CStr::from_ptr(name).to_string_lossy().into_owned(),
                    cookies: types & COOKIES != 0,
                    storage: types & !(COOKIES | CACHE) != 0,
                    cache: types & CACHE != 0,
                    bytes: wk::webkit_website_data_get_size(data, wk::WEBKIT_WEBSITE_DATA_DISK_CACHE),
                });
            }
            item = (*item).next;
        }
    }
    unsafe { free_list(list) };
    done(sites);
}

unsafe extern "C" fn fetched_to_forget(source: *mut GObject, result: *mut gio_sys::GAsyncResult, data: gpointer) {
    let boxed = unsafe { Box::from_raw(data as *mut (CString, Removed)) };
    let (domain, done) = *boxed;
    let list = unsafe { finish_fetch(source, result) };
    // Keep only the domain's entry, and remove it.
    let mut matching = std::ptr::null_mut();
    let mut item = list;
    while !item.is_null() {
        unsafe {
            let data = (*item).data as *mut wk::WebKitWebsiteData;
            let name = wk::webkit_website_data_get_name(data);
            if !name.is_null() && CStr::from_ptr(name) == domain.as_c_str() {
                matching = glib_sys::g_list_prepend(matching, wk::webkit_website_data_ref(data).cast());
            }
            item = (*item).next;
        }
    }
    unsafe { free_list(list) };
    if matching.is_null() {
        return done(true);
    }
    let pending: Box<(*mut glib_sys::GList, Removed)> = Box::new((matching, done));
    unsafe {
        wk::webkit_website_data_manager_remove(
            source.cast(),
            wk::WEBKIT_WEBSITE_DATA_ALL,
            matching,
            std::ptr::null_mut(),
            Some(removed),
            Box::into_raw(pending).cast(),
        );
    }
}

unsafe extern "C" fn removed(source: *mut GObject, result: *mut gio_sys::GAsyncResult, data: gpointer) {
    let pending = unsafe { Box::from_raw(data as *mut (*mut glib_sys::GList, Removed)) };
    let (list, done) = *pending;
    let mut error = std::ptr::null_mut();
    let ok = unsafe { wk::webkit_website_data_manager_remove_finish(source.cast(), result, &mut error) } != GFALSE;
    if !error.is_null() {
        unsafe {
            log::warn!("couldn't forget the site: {}", CStr::from_ptr((*error).message).to_string_lossy());
            glib_sys::g_error_free(error);
        }
    }
    unsafe { free_list(list) };
    done(ok);
}

unsafe extern "C" fn counted(source: *mut GObject, result: *mut gio_sys::GAsyncResult, data: gpointer) {
    let done = unsafe { Box::from_raw(data as *mut Counted) };
    let mut error = std::ptr::null_mut();
    let list = unsafe { wk::webkit_cookie_manager_get_cookies_finish(source.cast(), result, &mut error) };
    if !error.is_null() {
        unsafe { glib_sys::g_error_free(error) };
    }
    let count = unsafe { glib_sys::g_list_length(list) } as usize;
    unsafe {
        glib_sys::g_list_free_full(list, Some(free_cookie));
    }
    done(count);
}

unsafe extern "C" fn free_cookie(cookie: gpointer) {
    unsafe { soup3_sys::soup_cookie_free(cookie.cast()) }
}
