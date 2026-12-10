//! When a page's process dies, the page says so and offers to reload,
//! rather than freezing on its last frame.

use std::ffi::CStr;
use std::ptr;

use glib_sys::gpointer;
use wpe_webkit_sys as wk;

use crate::https::escape;
use crate::profile::connect;

const CRASHED: &CStr = c"michi-crashed";

/// Whether the page's process has died since it was last asked.
pub(crate) fn take_crashed(web_view: *mut wk::WebKitWebView) -> bool {
    unsafe { !gobject_sys::g_object_steal_data(web_view.cast(), CRASHED.as_ptr()).is_null() }
}

pub(crate) fn watch(web_view: *mut wk::WebKitWebView) {
    unsafe { connect(web_view.cast(), c"web-process-terminated", terminated as *const (), ptr::null_mut(), None) }
}

unsafe extern "C" fn terminated(
    web_view: *mut wk::WebKitWebView,
    reason: wk::WebKitWebProcessTerminationReason,
    _: gpointer,
) {
    if reason == wk::WEBKIT_WEB_PROCESS_TERMINATED_BY_API {
        return;
    }
    let uri = unsafe {
        let uri = wk::webkit_web_view_get_uri(web_view);
        if uri.is_null() { String::new() } else { CStr::from_ptr(uri).to_string_lossy().into_owned() }
    };
    let why = if reason == wk::WEBKIT_WEB_PROCESS_EXCEEDED_MEMORY_LIMIT { "ran out of memory" } else { "crashed" };
    // The address only when asked for more: the log isn't History.
    log::warn!("a page {why}");
    log::debug!("the page that {why} was {uri}");
    unsafe { gobject_sys::g_object_set_data(web_view.cast(), CRASHED.as_ptr(), 1 as gpointer) };
    let html = crate::c_string(crashed_page(&uri, why));
    let base = crate::c_string(uri);
    unsafe { wk::webkit_web_view_load_alternate_html(web_view, html.as_ptr(), base.as_ptr(), ptr::null()) };
    crate::wake();
}

fn crashed_page(uri: &str, why: &str) -> String {
    let link = escape(uri);
    format!(
        r#"<!DOCTYPE html>
<html><head><meta charset="utf-8"><meta name="color-scheme" content="dark light"><title>This page {why}</title>
<style>
body {{ font: 16px/1.5 system-ui, sans-serif; margin: 0; min-height: 100vh; display: grid; place-items: center; background: #121211; color: #e8e4da; }}
@media (prefers-color-scheme: light) {{ body {{ background: #f6f4ef; color: #22211f; }} p {{ color: #55524b !important; }} }}
main {{ max-width: 34rem; padding: 2rem; }}
h1 {{ font-size: 1.5rem; font-weight: 600; margin: 0 0 1rem; }}
p {{ color: #c9c4b8; margin: 0 0 1rem; }}
a {{ display: inline-block; margin-top: .75rem; text-decoration: none; padding: .55rem 1rem; border-radius: 7px; font-size: .95rem; background: #e8e4da; color: #121211; }}
</style></head>
<body><main>
<h1>This page {why}</h1>
<p>Something on the page stopped it from working. Reloading usually brings it back.</p>
<a href="{link}">Reload</a>
</main></body></html>"#
    )
}
