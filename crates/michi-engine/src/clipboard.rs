//! The bridge between WebKit's clipboard and the system's.
//!
//! WPEPlatform keeps a clipboard per display. Text that pages copy arrives
//! here as local content, and goes to the embedder's handler, which puts it
//! on the system clipboard. Before a paste, the embedder hands over the
//! system clipboard's text, which pages then read as external content.

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};
use std::mem::size_of;
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, Ordering};

use glib_sys::{GBytes, GPtrArray, GType, gboolean, gpointer};
use gobject_sys::{g_object_new, g_type_class_peek_parent};
use wpe_platform_sys as ffi;

use crate::platform::{Engine, register};

static PARENT_CLASS: AtomicPtr<ffi::WPEClipboardClass> = AtomicPtr::new(ptr::null_mut());

const FORMATS: [&CStr; 2] = [c"text/plain", c"text/plain;charset=utf-8"];

#[derive(Default)]
struct State {
    clipboard: Option<*mut ffi::WPEClipboard>,
    /// The system clipboard's text, as pages see it.
    external: Option<CString>,
    /// The last text a page copied.
    copied: Option<String>,
    on_copy: Option<Box<dyn Fn(String)>>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

fn clipboard_type() -> GType {
    static TYPE: OnceLock<GType> = OnceLock::new();
    *TYPE.get_or_init(|| {
        register(
            unsafe { ffi::wpe_clipboard_get_type() },
            c"MichiClipboard",
            size_of::<ffi::WPEClipboardClass>(),
            class_init,
            size_of::<ffi::WPEClipboard>(),
            None,
        )
    })
}

unsafe extern "C" fn class_init(class: gpointer, _: gpointer) {
    let class = class as *mut ffi::WPEClipboardClass;
    unsafe {
        PARENT_CLASS.store(g_type_class_peek_parent(class.cast()) as *mut _, Ordering::Release);
        (*class).read = Some(read);
        (*class).changed = Some(changed);
    }
}

/// The display's clipboard, made on first use.
pub(crate) unsafe extern "C" fn display_get_clipboard(display: *mut ffi::WPEDisplay) -> *mut ffi::WPEClipboard {
    STATE.with_borrow_mut(|state| {
        *state.clipboard.get_or_insert_with(|| unsafe {
            g_object_new(clipboard_type(), c"display".as_ptr(), display, ptr::null::<c_char>())
                as *mut ffi::WPEClipboard
        })
    })
}

unsafe extern "C" fn changed(
    clipboard: *mut ffi::WPEClipboard,
    formats: *mut GPtrArray,
    local: gboolean,
    content: *mut ffi::WPEClipboardContent,
) {
    unsafe {
        let parent = PARENT_CLASS.load(Ordering::Acquire);
        if let Some(parent_changed) = (*parent).changed {
            parent_changed(clipboard, formats, local, content);
        }
    }
    if local == 0 || content.is_null() {
        return;
    }
    let text = unsafe { ffi::wpe_clipboard_content_get_text(content) };
    if text.is_null() {
        return;
    }
    let text = unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned();
    let handler = STATE.with_borrow_mut(|state| {
        state.copied = Some(text.clone());
        state.on_copy.take()
    });
    if let Some(handler) = handler {
        handler(text);
        STATE.with_borrow_mut(|state| {
            state.on_copy.get_or_insert(handler);
        });
    }
}

unsafe extern "C" fn read(_: *mut ffi::WPEClipboard, format: *const c_char) -> *mut GBytes {
    let format = unsafe { CStr::from_ptr(format) };
    if !FORMATS.contains(&format) {
        return ptr::null_mut();
    }
    STATE.with_borrow(|state| match &state.external {
        Some(text) => unsafe { glib_sys::g_bytes_new(text.as_ptr().cast(), text.as_bytes().len()) },
        None => ptr::null_mut(),
    })
}

impl Engine {
    /// Calls `handler` with the text each time a page copies some.
    pub fn on_copy(&self, handler: impl Fn(String) + 'static) {
        STATE.with_borrow_mut(|state| state.on_copy = Some(Box::new(handler)));
    }

    /// Tells pages what the system clipboard holds, before they paste.
    pub fn set_clipboard_text(&self, text: Option<&str>) {
        let clipboard = unsafe { ffi::wpe_display_get_clipboard(self.display) };
        let Some(text) = text.and_then(|t| CString::new(t).ok()) else { return };
        let unchanged = STATE.with_borrow(|state| {
            // Text a page copied itself is still there, richer than plain text.
            state.copied.as_deref() == text.to_str().ok() || state.external.as_ref() == Some(&text)
        });
        if unchanged || clipboard.is_null() {
            return;
        }
        STATE.with_borrow_mut(|state| {
            state.external = Some(text);
            state.copied = None;
        });
        unsafe {
            let formats = glib_sys::g_ptr_array_new();
            for format in FORMATS {
                glib_sys::g_ptr_array_add(formats, glib_sys::g_intern_static_string(format.as_ptr()) as gpointer);
            }
            // Null-terminated, without counting the terminator.
            glib_sys::g_ptr_array_add(formats, ptr::null_mut());
            glib_sys::g_ptr_array_set_size(formats, FORMATS.len() as i32);
            changed(clipboard, formats, 0, ptr::null_mut());
            glib_sys::g_ptr_array_unref(formats);
        }
    }
}
