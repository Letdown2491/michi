//! WebKit's compiled content blocker lists, kept on disk so they load
//! instantly after the first compile.

use std::ffi::{CStr, CString};
use std::path::Path;
use std::ptr;

use anyhow::{Result, anyhow};
use gio_sys::GAsyncResult;
use glib_sys::{GError, g_error_free, gpointer};
use gobject_sys::GObject;
use wpe_webkit_sys as wk;

/// A compiled rule list, ready to add to a profile.
pub struct ContentFilter(pub(crate) *mut wk::WebKitUserContentFilter);

impl Drop for ContentFilter {
    fn drop(&mut self) {
        unsafe { wk::webkit_user_content_filter_unref(self.0) }
    }
}

pub struct FilterStore {
    store: *mut wk::WebKitUserContentFilterStore,
}

type Done = Box<dyn FnOnce(Result<ContentFilter>)>;

impl FilterStore {
    pub fn new(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = CString::new(dir.as_os_str().as_encoded_bytes())?;
        let store = unsafe { wk::webkit_user_content_filter_store_new(path.as_ptr()) };
        anyhow::ensure!(!store.is_null(), "WebKit couldn't open a filter store");
        Ok(Self { store })
    }

    /// Loads the list stored as `id`. Calls `done` from the main loop.
    pub fn load(&self, id: &str, done: impl FnOnce(Result<ContentFilter>) + 'static) {
        let id = CString::new(id).expect("filter ids have no NUL bytes");
        let done: Box<Done> = Box::new(Box::new(done));
        unsafe {
            wk::webkit_user_content_filter_store_load(
                self.store,
                id.as_ptr(),
                ptr::null_mut(),
                Some(loaded),
                Box::into_raw(done).cast(),
            );
        }
        crate::wake();
    }

    /// Compiles a WebKit JSON rule list and stores it as `id`, replacing
    /// what was there. Calls `done` from the main loop.
    pub fn compile(&self, id: &str, json: String, done: impl FnOnce(Result<ContentFilter>) + 'static) {
        let id = CString::new(id).expect("filter ids have no NUL bytes");
        let done: Box<Done> = Box::new(Box::new(done));
        unsafe {
            let bytes = glib_sys::g_bytes_new(json.as_ptr().cast(), json.len());
            wk::webkit_user_content_filter_store_save(
                self.store,
                id.as_ptr(),
                bytes,
                ptr::null_mut(),
                Some(saved),
                Box::into_raw(done).cast(),
            );
            glib_sys::g_bytes_unref(bytes);
        }
        crate::wake();
    }
}

impl Drop for FilterStore {
    fn drop(&mut self) {
        unsafe { gobject_sys::g_object_unref(self.store.cast()) }
    }
}

unsafe extern "C" fn loaded(store: *mut GObject, result: *mut GAsyncResult, data: gpointer) {
    let done = unsafe { Box::from_raw(data as *mut Done) };
    let mut error: *mut GError = ptr::null_mut();
    let filter = unsafe { wk::webkit_user_content_filter_store_load_finish(store.cast(), result, &mut error) };
    done(unsafe { finish(filter, error) });
}

unsafe extern "C" fn saved(store: *mut GObject, result: *mut GAsyncResult, data: gpointer) {
    let done = unsafe { Box::from_raw(data as *mut Done) };
    let mut error: *mut GError = ptr::null_mut();
    let filter = unsafe { wk::webkit_user_content_filter_store_save_finish(store.cast(), result, &mut error) };
    done(unsafe { finish(filter, error) });
}

unsafe fn finish(filter: *mut wk::WebKitUserContentFilter, error: *mut GError) -> Result<ContentFilter> {
    if !error.is_null() {
        let message = unsafe { CStr::from_ptr((*error).message) }.to_string_lossy().into_owned();
        unsafe { g_error_free(error) };
        return Err(anyhow!(message));
    }
    if filter.is_null() {
        return Err(anyhow!("WebKit returned no filter"));
    }
    Ok(ContentFilter(filter))
}
