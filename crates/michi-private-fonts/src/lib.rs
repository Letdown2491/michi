//! WebKit loads this library into the web processes of private tabs, and
//! only those. The fonts installed on a computer are among the most telling
//! things a page can find out, so here a page that asks for a font by name
//! gets it only when the name is one that pages commonly use. Any other
//! looks as if it isn't installed.
//!
//! Text looks as it did: the reader's own default fonts are asked for by
//! kind, such as `sans-serif`, and a font for characters the page's fonts
//! lack is found by the characters and language, not by name.

use std::ffi::{c_int, c_void};
use std::ptr;

/// The names a page may ask for: the kinds of font, and the fonts that come
/// with Windows and macOS and that pages have long named. Many systems show
/// a lookalike for these, so the pages that name them look as they should.
const ALLOWED: &[&str] = &[
    // Kinds, and the names WebKit gives the system's own font.
    "serif",
    "sans-serif",
    "sans",
    "monospace",
    "mono",
    "cursive",
    "fantasy",
    "math",
    "emoji",
    "system-ui",
    // Fonts pages have long named.
    "Arial",
    "Arial Black",
    "Comic Sans MS",
    "Courier",
    "Courier New",
    "Georgia",
    "Helvetica",
    "Helvetica Neue",
    "Impact",
    "Palatino",
    "Tahoma",
    "Times",
    "Times New Roman",
    "Trebuchet MS",
    "Verdana",
];

/// The name a font not allowed is looked for under. Nothing has it.
const HIDDEN: &str = "Michi hidden font";

#[repr(C)]
struct FcConfig(c_void);

#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcConfigCreate() -> *mut FcConfig;
    fn FcConfigDestroy(config: *mut FcConfig);
    fn FcConfigParseAndLoadFromMemory(config: *mut FcConfig, buffer: *const u8, complain: c_int) -> c_int;
    fn FcConfigParseAndLoad(config: *mut FcConfig, file: *const u8, complain: c_int) -> c_int;
    fn FcConfigBuildFonts(config: *mut FcConfig) -> c_int;
    fn FcConfigSetRescanInterval(config: *mut FcConfig, seconds: c_int) -> c_int;
    fn FcConfigSetCurrent(config: *mut FcConfig) -> c_int;
}

/// The rule, as fontconfig reads it, ending in a NUL.
fn rule() -> String {
    // Only the name asked for counts, not those other rules add after it.
    // A search without a name, for characters, doesn't match.
    let tests: String = ALLOWED
        .iter()
        .map(|name| format!(r#"<test name="family" qual="first" compare="not_eq"><string>{name}</string></test>"#))
        .collect();
    format!(
        r#"<?xml version="1.0"?><!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd"><fontconfig><match target="pattern">{tests}<edit name="family" mode="assign" binding="same"><string>{HIDDEN}</string></edit></match></fontconfig>{}"#,
        '\0'
    )
}

/// Puts the rule in front of the system's font settings, for this process.
fn hide_fonts() -> bool {
    let rule = rule();
    unsafe {
        let config = FcConfigCreate();
        if config.is_null() {
            return false;
        }
        let ready = FcConfigParseAndLoadFromMemory(config, rule.as_ptr(), 1) != 0
            && FcConfigParseAndLoad(config, ptr::null(), 1) != 0
            && FcConfigBuildFonts(config) != 0
            // Otherwise a font installed later makes fontconfig read the
            // system's settings again, without the rule.
            && FcConfigSetRescanInterval(config, 0) != 0
            && FcConfigSetCurrent(config) != 0;
        // Fontconfig keeps a reference of its own.
        FcConfigDestroy(config);
        ready
    }
}

/// WebKit calls this as a web process starts, before it opens a page.
///
/// # Safety
/// For WebKit only. The extension it passes isn't used.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webkit_web_process_extension_initialize(_extension: *mut c_void) {
    if !hide_fonts() {
        eprintln!("Michi couldn't hide the installed fonts from a private tab");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::{CStr, CString, c_char};

    #[link(name = "fontconfig")]
    unsafe extern "C" {
        fn FcNameParse(name: *const c_char) -> *mut c_void;
        fn FcPatternCreate() -> *mut c_void;
        fn FcPatternDestroy(pattern: *mut c_void);
        fn FcConfigSubstitute(config: *mut FcConfig, pattern: *mut c_void, kind: c_int) -> c_int;
        fn FcPatternGetString(pattern: *mut c_void, object: *const c_char, n: c_int, value: *mut *mut c_char) -> c_int;
    }

    /// The name looked for when a page asks for `name`, by the rule alone.
    fn looked_for(name: Option<&str>) -> Option<String> {
        unsafe {
            let config = FcConfigCreate();
            assert_ne!(FcConfigParseAndLoadFromMemory(config, rule().as_ptr(), 1), 0);
            let pattern = match name {
                Some(name) => FcNameParse(CString::new(name.replace('-', "\\-")).unwrap().as_ptr()),
                None => FcPatternCreate(),
            };
            FcConfigSubstitute(config, pattern, 0);
            let mut value = ptr::null_mut();
            let found = FcPatternGetString(pattern, c"family".as_ptr(), 0, &mut value) == 0;
            let family = found.then(|| CStr::from_ptr(value).to_string_lossy().into_owned());
            FcPatternDestroy(pattern);
            FcConfigDestroy(config);
            family
        }
    }

    #[test]
    fn hides_fonts_pages_dont_commonly_name() {
        for name in ["DejaVu Sans", "Fira Code", "Arial Unicode MS", "Noto Sans"] {
            assert_eq!(looked_for(Some(name)).as_deref(), Some(HIDDEN), "{name}");
        }
    }

    #[test]
    fn keeps_common_names_and_kinds() {
        for name in ["Arial", "times new roman", "sans-serif", "monospace"] {
            assert_eq!(looked_for(Some(name)).as_deref(), Some(name));
        }
    }

    #[test]
    fn leaves_searches_by_character_alone() {
        assert_eq!(looked_for(None), None);
    }
}
