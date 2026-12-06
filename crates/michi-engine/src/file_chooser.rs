//! A page asking for files, through `<input type="file">`.

use std::ffi::CString;
use std::path::PathBuf;
use std::ptr;

use glib_sys::{GFALSE, GTRUE, gboolean, gpointer};
use gobject_sys::{g_object_ref, g_object_unref};
use wpe_webkit_sys as wk;

use crate::page::Page;
use crate::profile::connect;

/// A page's request for files. Dropping it without an answer cancels it.
pub struct FileChooser {
    raw: *mut wk::WebKitFileChooserRequest,
    /// Whether the page takes more than one file.
    pub multiple: bool,
}

impl FileChooser {
    /// Gives the page these files. An empty list cancels.
    pub fn choose(self, files: &[PathBuf]) {
        let files: Vec<CString> =
            files.iter().filter_map(|path| CString::new(path.as_os_str().as_encoded_bytes()).ok()).collect();
        if files.is_empty() {
            return;
        }
        let mut pointers: Vec<*const std::ffi::c_char> = files.iter().map(|f| f.as_ptr()).collect();
        pointers.push(ptr::null());
        unsafe { wk::webkit_file_chooser_request_select_files(self.raw, pointers.as_ptr()) }
        crate::wake();
    }
}

impl Drop for FileChooser {
    fn drop(&mut self) {
        // WebKit cancels a request that's released unanswered.
        unsafe { g_object_unref(self.raw.cast()) }
        crate::wake();
    }
}

type FileChooserHandler = Box<dyn Fn(FileChooser)>;

impl Page {
    /// Called when the page asks for files. Without a handler, WPE has
    /// nothing to ask with, so the page never gets any.
    pub fn on_file_chooser(&self, handler: impl Fn(FileChooser) + 'static) {
        let handler: Box<FileChooserHandler> = Box::new(Box::new(handler));
        unsafe {
            connect(
                self.web_view.cast(),
                c"run-file-chooser",
                file_chooser_requested as *const (),
                Box::into_raw(handler).cast(),
                Some(free_handler),
            );
        }
    }
}

unsafe extern "C" fn file_chooser_requested(
    _: *mut wk::WebKitWebView,
    request: *mut wk::WebKitFileChooserRequest,
    handler: gpointer,
) -> gboolean {
    unsafe {
        g_object_ref(request.cast());
        let multiple = wk::webkit_file_chooser_request_get_select_multiple(request) != GFALSE;
        let handler = &*(handler as *const FileChooserHandler);
        handler(FileChooser { raw: request, multiple });
    }
    GTRUE
}

unsafe extern "C" fn free_handler(data: gpointer, _: *mut gobject_sys::GClosure) {
    drop(unsafe { Box::from_raw(data as *mut FileChooserHandler) });
}
