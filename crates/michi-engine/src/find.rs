//! Finding text in a page, and zoom.

use std::ffi::CString;
use std::rc::Rc;

use glib_sys::gpointer;
use wpe_webkit_sys as wk;

use crate::page::Page;
use crate::profile::connect;

/// The most matches WebKit counts and highlights.
const MAX_MATCHES: u32 = 1000;

type FindHandler = Rc<dyn Fn(u32)>;

impl Page {
    fn find_controller(&self) -> *mut wk::WebKitFindController {
        unsafe { wk::webkit_web_view_get_find_controller(self.web_view) }
    }

    /// Highlights `text` in the page, ignoring case, and scrolls to the first
    /// match. An empty `text` clears the highlights.
    pub fn find(&self, text: &str) {
        if text.is_empty() {
            return self.stop_finding();
        }
        let Ok(text) = CString::new(text) else { return };
        let options = wk::WEBKIT_FIND_OPTIONS_CASE_INSENSITIVE | wk::WEBKIT_FIND_OPTIONS_WRAP_AROUND;
        unsafe { wk::webkit_find_controller_search(self.find_controller(), text.as_ptr(), options, MAX_MATCHES) }
        crate::wake();
    }

    pub fn find_next(&self) {
        unsafe { wk::webkit_find_controller_search_next(self.find_controller()) }
        crate::wake();
    }

    pub fn find_previous(&self) {
        unsafe { wk::webkit_find_controller_search_previous(self.find_controller()) }
        crate::wake();
    }

    /// Clears the highlights.
    pub fn stop_finding(&self) {
        unsafe { wk::webkit_find_controller_search_finish(self.find_controller()) }
        crate::wake();
    }

    /// Called after each search with the number of matches, 0 if none.
    pub fn on_find_result(&self, handler: impl Fn(u32) + 'static) {
        let handler: FindHandler = Rc::new(handler);
        let controller = self.find_controller();
        unsafe {
            connect(
                controller.cast(),
                c"found-text",
                found_text as *const (),
                Box::into_raw(Box::new(handler.clone())).cast(),
                Some(free_find_handler),
            );
            connect(
                controller.cast(),
                c"failed-to-find-text",
                failed_to_find_text as *const (),
                Box::into_raw(Box::new(handler)).cast(),
                Some(free_find_handler),
            );
        }
    }

    /// The page's zoom, where 1 is normal size.
    pub fn zoom(&self) -> f64 {
        unsafe { wk::webkit_web_view_get_zoom_level(self.web_view) }
    }

    pub fn set_zoom(&self, level: f64) {
        unsafe { wk::webkit_web_view_set_zoom_level(self.web_view, level) }
        crate::wake();
    }
}

unsafe extern "C" fn found_text(_: *mut wk::WebKitFindController, count: u32, handler: gpointer) {
    let handler = unsafe { &*(handler as *const FindHandler) };
    handler(count);
}

unsafe extern "C" fn failed_to_find_text(_: *mut wk::WebKitFindController, handler: gpointer) {
    let handler = unsafe { &*(handler as *const FindHandler) };
    handler(0);
}

unsafe extern "C" fn free_find_handler(data: gpointer, _: *mut gobject_sys::GClosure) {
    drop(unsafe { Box::from_raw(data as *mut FindHandler) });
}
