//! How pages look: font sizes, and light or dark.

use std::ptr;

use glib_sys::GError;
use wpe_platform_sys as ffi;
use wpe_webkit_sys as wk;

use crate::page::Page;
use crate::platform::Engine;

impl Page {
    /// The page's normal and smallest font sizes, in CSS pixels.
    pub fn set_font_sizes(&self, normal: u32, minimum: u32) {
        unsafe {
            let settings = wk::webkit_web_view_get_settings(self.web_view);
            wk::webkit_settings_set_default_font_size(settings, normal);
            wk::webkit_settings_set_minimum_font_size(settings, minimum);
        }
        crate::wake();
    }
}

impl Engine {
    /// Whether pages are told the reader prefers dark colours, through CSS's
    /// `prefers-color-scheme`.
    pub fn set_dark_pages(&self, dark: bool) {
        unsafe {
            let settings = ffi::wpe_display_get_settings(self.display);
            if settings.is_null() {
                return;
            }
            let mut error: *mut GError = ptr::null_mut();
            let key = ffi::WPE_SETTING_DARK_MODE.as_ptr().cast();
            ffi::wpe_settings_set_boolean(settings, key, dark.into(), ffi::WPE_SETTINGS_SOURCE_APPLICATION, &mut error);
            if !error.is_null() {
                log::warn!("couldn't set dark mode: {}", std::ffi::CStr::from_ptr((*error).message).to_string_lossy());
                glib_sys::g_error_free(error);
            }
        }
        crate::wake();
    }
}

/// The version of WebKit Michi is running on.
pub fn webkit_version() -> String {
    unsafe {
        format!(
            "{}.{}.{}",
            wk::webkit_get_major_version(),
            wk::webkit_get_minor_version(),
            wk::webkit_get_micro_version()
        )
    }
}
