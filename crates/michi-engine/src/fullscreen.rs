//! A page going fullscreen, such as a video's fullscreen button. WebKit
//! fills the page's view; the embedder hides its own controls around it.

use std::rc::Rc;

use glib_sys::{GFALSE, gboolean, gpointer};
use wpe_webkit_sys as wk;

use crate::page::Page;
use crate::profile::connect;

type FullscreenHandler = Rc<dyn Fn(bool)>;

impl Page {
    /// Called with `true` when the page goes fullscreen and `false` when it
    /// leaves, by Escape, the page's own button, or `document.exitFullscreen`.
    pub fn on_fullscreen(&self, handler: impl Fn(bool) + 'static) {
        let handler: FullscreenHandler = Rc::new(handler);
        unsafe {
            for (signal, callback) in
                [(c"enter-fullscreen", entered as *const ()), (c"leave-fullscreen", left as *const ())]
            {
                let data = Box::into_raw(Box::new(handler.clone()));
                connect(self.web_view.cast(), signal, callback, data.cast(), Some(free_handler));
            }
        }
    }

    /// Asks the page to leave fullscreen, as Escape would. It runs in a
    /// world of Michi's own, so the page can't replace `exitFullscreen`.
    pub fn leave_fullscreen(&self) {
        self.evaluate(
            "if (document.fullscreenElement) document.exitFullscreen();",
            Some("michi-fullscreen"),
            false,
            |_| {},
        );
    }
}

unsafe extern "C" fn entered(_: *mut wk::WebKitWebView, handler: gpointer) -> gboolean {
    unsafe { (*(handler as *const FullscreenHandler))(true) };
    crate::wake();
    // Not handled here: WebKit goes ahead and fills the view.
    GFALSE
}

unsafe extern "C" fn left(_: *mut wk::WebKitWebView, handler: gpointer) -> gboolean {
    unsafe { (*(handler as *const FullscreenHandler))(false) };
    crate::wake();
    GFALSE
}

unsafe extern "C" fn free_handler(data: gpointer, _: *mut gobject_sys::GClosure) {
    drop(unsafe { Box::from_raw(data as *mut FullscreenHandler) });
}
