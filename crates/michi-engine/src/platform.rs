//! Michi's WPEPlatform classes: a display, a toplevel and a view.
//!
//! They are registered as GObject subclasses through the raw `-sys` bindings,
//! because the safe bindings' subclass helpers can't create toplevels and get
//! the ownership of `create_view` wrong. The design follows WPE's own headless
//! platform (`Source/WebKit/WPEPlatform/wpe/headless`, BSD licensed).

use std::ffi::{c_char, c_int};
use std::mem::size_of;
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, Ordering};

use anyhow::{Result, bail};
use glib_sys::{GError, GFALSE, GTRUE, GType, gboolean, gpointer};
use gobject_sys::{GObject, GObjectClass, g_object_new, g_type_class_peek_parent, g_type_register_static_simple};
use wpe_platform_sys as ffi;

use crate::FrameSink;
use crate::frame::Frame;

unsafe extern "C" {
    // From wpe-platform-headless-2.0, which has no Rust bindings.
    fn wpe_display_headless_new() -> *mut ffi::WPEDisplay;
}

/// Michi's connection to WPE: one display that every page renders through,
/// and one web context that runs their web processes.
pub struct Engine {
    pub(crate) display: *mut ffi::WPEDisplay,
    pub(crate) context: *mut wpe_webkit_sys::WebKitWebContext,
    /// The context of private pages, made with the first. It's apart so
    /// that nothing given to the other reaches them, such as the sites
    /// allowed to notify, and so that extensions' files are served by whether
    /// the extension is allowed there: they would tell a site what's
    /// installed.
    pub(crate) private_context: std::cell::OnceCell<*mut wpe_webkit_sys::WebKitWebContext>,
    /// The schemes served, for the private context to serve as well.
    pub(crate) schemes: std::cell::RefCell<Vec<(std::ffi::CString, crate::content::SchemeHandler)>>,
}

/// Memory, in MB, a web process is meant to stay within. WebKit lets go of
/// caches past a third of this, about 250 MB, which trims an extension's
/// background page, and works harder past half. Lower makes heavy sites
/// clean up so often they stutter.
const MEMORY_LIMIT_MB: u32 = 768;

impl Engine {
    pub fn new() -> Result<Self> {
        unsafe {
            // Created first: it supplies the EGL display and DRM device.
            headless_display()?;
            let context = new_context()?;
            let display = g_object_new(display_type(), ptr::null()) as *mut ffi::WPEDisplay;
            let mut error: *mut GError = ptr::null_mut();
            if ffi::wpe_display_connect(display, &mut error) == GFALSE {
                bail!("couldn't connect the WPE display: {}", take_error(error));
            }
            ffi::wpe_display_set_primary(display);
            Ok(Self { display, context, private_context: std::cell::OnceCell::new(), schemes: Default::default() })
        }
    }

    /// The context a page of `profile` belongs in.
    pub(crate) fn context_for(&self, profile: &crate::Profile) -> Result<*mut wpe_webkit_sys::WebKitWebContext> {
        if !profile.is_private() {
            return Ok(self.context);
        }
        if let Some(&context) = self.private_context.get() {
            return Ok(context);
        }
        let context = unsafe { new_context()? };
        for (name, handler) in self.schemes.borrow().iter() {
            unsafe { crate::content::serve_scheme(context, name, handler.clone(), true) };
        }
        match font_hider() {
            Some(dir) => unsafe {
                wpe_webkit_sys::webkit_web_context_set_web_process_extensions_directory(context, dir.as_ptr());
            },
            None => log::warn!("private tabs can't hide the installed fonts: michi-private-fonts isn't there"),
        }
        Ok(*self.private_context.get_or_init(|| context))
    }
}

/// The folder with the library that hides installed fonts from private tabs:
/// where it's installed, or beside Michi when run from `target/`. WebKit
/// loads every library in it.
fn font_hider() -> Option<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    let exe = std::env::current_exe().ok()?;
    let beside = exe.parent()?;
    let dir = [beside.join("../lib/michi/private-tabs"), beside.to_path_buf()]
        .into_iter()
        .find(|dir| dir.join("libmichi_private_fonts.so").is_file())?;
    std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()
}

unsafe fn new_context() -> Result<*mut wpe_webkit_sys::WebKitWebContext> {
    use wpe_webkit_sys as wk;
    unsafe {
        // Web and network processes free caches well before memory runs
        // short, rather than at WebKit's default of most of the machine.
        let pressure = wk::webkit_memory_pressure_settings_new();
        wk::webkit_memory_pressure_settings_set_memory_limit(pressure, MEMORY_LIMIT_MB);
        wk::webkit_memory_pressure_settings_set_conservative_threshold(pressure, 0.33);
        wk::webkit_memory_pressure_settings_set_strict_threshold(pressure, 0.5);
        wk::webkit_memory_pressure_settings_set_poll_interval(pressure, 15.0);
        // Applies to sessions made after this, which is all of them.
        wk::webkit_network_session_set_memory_pressure_settings(pressure);
        let context = g_object_new(
            wk::webkit_web_context_get_type(),
            c"memory-pressure-settings".as_ptr(),
            pressure,
            ptr::null::<c_char>(),
        ) as *mut wk::WebKitWebContext;
        wk::webkit_memory_pressure_settings_free(pressure);
        anyhow::ensure!(!context.is_null(), "WebKit couldn't create a web context");
        // Keeps fewer pages and resources in memory than a full web
        // browser's model; back and forward stay quick.
        wk::webkit_web_context_set_cache_model(context, wk::WEBKIT_CACHE_MODEL_DOCUMENT_BROWSER);
        // Text fields check spelling in the languages the system is set
        // to; those without a dictionary are skipped.
        let languages = spelling_languages();
        let languages: Vec<std::ffi::CString> =
            languages.into_iter().filter_map(|l| std::ffi::CString::new(l).ok()).collect();
        let mut pointers: Vec<*const c_char> = languages.iter().map(|l| l.as_ptr()).collect();
        pointers.push(ptr::null());
        wk::webkit_web_context_set_spell_checking_languages(context, pointers.as_ptr());
        wk::webkit_web_context_set_spell_checking_enabled(context, GTRUE);
        Ok(context)
    }
}

unsafe fn take_error(error: *mut GError) -> String {
    if error.is_null() {
        return "unknown error".into();
    }
    unsafe {
        let message = std::ffi::CStr::from_ptr((*error).message).to_string_lossy().into_owned();
        glib_sys::g_error_free(error);
        message
    }
}

// The headless display supplies the EGL display and DRM device. Creating them
// ourselves would mean opening the render node and setting up GBM and EGL by
// hand, which the headless platform already does.
static HEADLESS: AtomicPtr<ffi::WPEDisplay> = AtomicPtr::new(ptr::null_mut());

unsafe fn headless_display() -> Result<*mut ffi::WPEDisplay> {
    let existing = HEADLESS.load(Ordering::Acquire);
    if !existing.is_null() {
        return Ok(existing);
    }
    unsafe {
        let display = wpe_display_headless_new();
        let mut error: *mut GError = ptr::null_mut();
        if ffi::wpe_display_connect(display, &mut error) == GFALSE {
            bail!("couldn't connect the headless WPE display: {}", take_error(error));
        }
        HEADLESS.store(display, Ordering::Release);
        Ok(display)
    }
}

pub(crate) fn register(
    parent: GType,
    name: &'static std::ffi::CStr,
    class_size: usize,
    class_init: unsafe extern "C" fn(gpointer, gpointer),
    instance_size: usize,
    instance_init: Option<unsafe extern "C" fn(*mut gobject_sys::GTypeInstance, gpointer)>,
) -> GType {
    unsafe {
        g_type_register_static_simple(
            parent,
            name.as_ptr(),
            class_size as u32,
            Some(class_init),
            instance_size as u32,
            instance_init,
            0,
        )
    }
}

// ---- Display ------------------------------------------------------------

fn display_type() -> GType {
    static TYPE: OnceLock<GType> = OnceLock::new();
    *TYPE.get_or_init(|| {
        register(
            unsafe { ffi::wpe_display_get_type() },
            c"MichiDisplay",
            size_of::<ffi::WPEDisplayClass>(),
            display_class_init,
            size_of::<ffi::WPEDisplay>(),
            None,
        )
    })
}

unsafe extern "C" fn display_class_init(class: gpointer, _: gpointer) {
    let class = class as *mut ffi::WPEDisplayClass;
    unsafe {
        (*class).connect = Some(display_connect);
        (*class).create_view = Some(display_create_view);
        (*class).create_toplevel = Some(display_create_toplevel);
        (*class).get_egl_display = Some(display_get_egl_display);
        (*class).get_drm_device = Some(display_get_drm_device);
        (*class).get_keymap = Some(display_get_keymap);
        (*class).get_clipboard = Some(crate::clipboard::display_get_clipboard);
    }
}

unsafe extern "C" fn display_get_keymap(_: *mut ffi::WPEDisplay) -> *mut ffi::WPEKeymap {
    // An XKB keymap built from the environment's defaults (RMLVO). WPE keeps
    // the reference; it lives as long as the process.
    static KEYMAP: AtomicPtr<ffi::WPEKeymap> = AtomicPtr::new(ptr::null_mut());
    let keymap = KEYMAP.load(Ordering::Acquire);
    if !keymap.is_null() {
        return keymap;
    }
    let keymap = unsafe { ffi::wpe_keymap_xkb_new() };
    KEYMAP.store(keymap, Ordering::Release);
    keymap
}

unsafe extern "C" fn display_connect(_: *mut ffi::WPEDisplay, _: *mut *mut GError) -> gboolean {
    GTRUE
}

unsafe extern "C" fn display_create_view(display: *mut ffi::WPEDisplay) -> *mut ffi::WPEView {
    unsafe { g_object_new(view_type(), c"display".as_ptr(), display, ptr::null::<c_char>()) as *mut ffi::WPEView }
}

unsafe extern "C" fn display_create_toplevel(display: *mut ffi::WPEDisplay, _max_views: u32) -> *mut ffi::WPEToplevel {
    unsafe {
        let toplevel =
            g_object_new(toplevel_type(), c"display".as_ptr(), display, ptr::null::<c_char>()) as *mut ffi::WPEToplevel;
        ffi::wpe_toplevel_state_changed(toplevel, ffi::WPE_TOPLEVEL_STATE_ACTIVE);
        toplevel
    }
}

unsafe extern "C" fn display_get_egl_display(_: *mut ffi::WPEDisplay, error: *mut *mut GError) -> gpointer {
    unsafe {
        match headless_display() {
            Ok(headless) => ffi::wpe_display_get_egl_display(headless, error),
            Err(_) => ptr::null_mut(),
        }
    }
}

unsafe extern "C" fn display_get_drm_device(_: *mut ffi::WPEDisplay) -> *mut ffi::WPEDRMDevice {
    unsafe {
        match headless_display() {
            Ok(headless) => ffi::wpe_display_get_drm_device(headless),
            Err(_) => ptr::null_mut(),
        }
    }
}

// ---- Toplevel -----------------------------------------------------------

pub(crate) fn toplevel_type() -> GType {
    static TYPE: OnceLock<GType> = OnceLock::new();
    *TYPE.get_or_init(|| {
        register(
            unsafe { ffi::wpe_toplevel_get_type() },
            c"MichiToplevel",
            size_of::<ffi::WPEToplevelClass>(),
            toplevel_class_init,
            size_of::<ffi::WPEToplevel>(),
            None,
        )
    })
}

unsafe extern "C" fn toplevel_class_init(class: gpointer, _: gpointer) {
    let class = class as *mut ffi::WPEToplevelClass;
    unsafe {
        (*class).resize = Some(toplevel_resize);
        (*class).set_fullscreen = Some(toplevel_set_fullscreen);
    }
}

/// A page going fullscreen, or leaving. WebKit waits for the toplevel to
/// say its state changed, so this says so at once; Michi's window hides its
/// own controls and makes the page fill it, which resizes the view.
unsafe extern "C" fn toplevel_set_fullscreen(toplevel: *mut ffi::WPEToplevel, fullscreen: gboolean) -> gboolean {
    let state = if fullscreen != GFALSE {
        ffi::WPE_TOPLEVEL_STATE_ACTIVE | ffi::WPE_TOPLEVEL_STATE_FULLSCREEN
    } else {
        ffi::WPE_TOPLEVEL_STATE_ACTIVE
    };
    unsafe { ffi::wpe_toplevel_state_changed(toplevel, state) };
    GTRUE
}

unsafe extern "C" fn toplevel_resize(toplevel: *mut ffi::WPEToplevel, width: c_int, height: c_int) -> gboolean {
    unsafe extern "C" fn resize_view(
        toplevel: *mut ffi::WPEToplevel,
        view: *mut ffi::WPEView,
        _: gpointer,
    ) -> gboolean {
        let (mut width, mut height) = (0, 0);
        unsafe {
            ffi::wpe_toplevel_get_size(toplevel, &mut width, &mut height);
            ffi::wpe_view_resized(view, width, height);
        }
        GFALSE
    }
    unsafe {
        ffi::wpe_toplevel_resized(toplevel, width, height);
        ffi::wpe_toplevel_foreach_view(toplevel, Some(resize_view), ptr::null_mut());
    }
    GTRUE
}

// ---- View ---------------------------------------------------------------

#[repr(C)]
pub(crate) struct MichiView {
    parent: ffi::WPEView,
    state: *mut ViewState,
}

#[derive(Default)]
pub(crate) struct ViewState {
    pub(crate) sink: Option<Box<dyn FrameSink>>,
}

static VIEW_PARENT_CLASS: AtomicPtr<GObjectClass> = AtomicPtr::new(ptr::null_mut());

pub(crate) fn view_type() -> GType {
    static TYPE: OnceLock<GType> = OnceLock::new();
    *TYPE.get_or_init(|| {
        register(
            unsafe { ffi::wpe_view_get_type() },
            c"MichiView",
            size_of::<ffi::WPEViewClass>(),
            view_class_init,
            size_of::<MichiView>(),
            Some(view_instance_init),
        )
    })
}

unsafe extern "C" fn view_class_init(class: gpointer, _: gpointer) {
    unsafe {
        VIEW_PARENT_CLASS.store(g_type_class_peek_parent(class) as *mut GObjectClass, Ordering::Release);
        (*(class as *mut GObjectClass)).finalize = Some(view_finalize);
        (*(class as *mut ffi::WPEViewClass)).render_buffer = Some(view_render_buffer);
    }
}

unsafe extern "C" fn view_instance_init(instance: *mut gobject_sys::GTypeInstance, _: gpointer) {
    unsafe {
        (*(instance as *mut MichiView)).state = Box::into_raw(Box::default());
    }
}

unsafe extern "C" fn view_finalize(object: *mut GObject) {
    unsafe {
        let view = object as *mut MichiView;
        drop(Box::from_raw((*view).state));
        (*view).state = ptr::null_mut();
        if let Some(finalize) = (*VIEW_PARENT_CLASS.load(Ordering::Acquire)).finalize {
            finalize(object);
        }
    }
}

/// The view's Rust state. The caller must ensure `view` is a `MichiView`.
pub(crate) unsafe fn view_state<'a>(view: *mut ffi::WPEView) -> &'a mut ViewState {
    unsafe { &mut *(*(view as *mut MichiView)).state }
}

unsafe extern "C" fn view_render_buffer(
    view: *mut ffi::WPEView,
    buffer: *mut ffi::WPEBuffer,
    _damage_rects: *const ffi::WPERectangle,
    _n_damage_rects: u32,
    _error: *mut *mut GError,
) -> gboolean {
    unsafe {
        let frame = Frame::new(view, buffer);
        match view_state(view).sink.as_mut() {
            Some(sink) => sink.frame(frame),
            None => {
                // Nobody is presenting this page: acknowledge the frame so
                // WebKit doesn't stall.
                frame.rendered();
                frame.release();
            }
        }
    }
    GTRUE
}

/// The system's languages as dictionaries name them, `en_US` or `de`: from
/// `LANGUAGE`, `LC_ALL`, `LC_MESSAGES` and `LANG`, without encodings or
/// the C locale.
fn spelling_languages() -> Vec<String> {
    let mut found = Vec::new();
    let names = unsafe { glib_sys::g_get_language_names() };
    let mut i = 0;
    while !names.is_null() {
        let name = unsafe { *names.add(i) };
        if name.is_null() {
            break;
        }
        i += 1;
        let name = unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy();
        if let Some(language) = dictionary_name(&name)
            && !found.contains(&language)
        {
            found.push(language);
        }
    }
    found
}

/// `en_US.UTF-8` → `en_US`; `C` and `POSIX` → nothing.
fn dictionary_name(locale: &str) -> Option<String> {
    let name = locale.split(['.', '@']).next()?;
    let language = name.split('_').next()?;
    (language.len() >= 2 && language.chars().all(|c| c.is_ascii_lowercase())).then(|| name.to_string())
}

#[cfg(test)]
mod spelling_tests {
    use super::dictionary_name;

    #[test]
    fn names_dictionaries() {
        assert_eq!(dictionary_name("en_US.UTF-8").as_deref(), Some("en_US"));
        assert_eq!(dictionary_name("de_DE@euro").as_deref(), Some("de_DE"));
        assert_eq!(dictionary_name("fr").as_deref(), Some("fr"));
        assert_eq!(dictionary_name("C"), None);
        assert_eq!(dictionary_name("POSIX"), None);
    }
}
