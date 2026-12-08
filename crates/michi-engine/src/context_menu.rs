//! Right-clicks in pages, and the commands their menus offer.

use std::ffi::{CStr, CString, c_char};

use glib_sys::{GFALSE, GTRUE, gboolean, gpointer};
use wpe_webkit_sys as wk;

use crate::page::Page;
use crate::profile::connect;

/// What was under the pointer when a page was right-clicked.
#[derive(Clone, Debug, Default)]
pub struct MenuTarget {
    pub link: Option<String>,
    /// The link's text, as the page shows it.
    pub link_text: Option<String>,
    pub image: Option<String>,
    /// A video or audio element's address.
    pub media: Option<String>,
    /// A text field or other editable area.
    pub editable: bool,
    /// Selected text.
    pub selection: bool,
    /// A misspelled word in a text field: the spellchecker's suggestions,
    /// which may be none.
    pub spelling: Option<Vec<String>>,
}

/// Editing commands, for menus.
#[derive(Clone, Copy, Debug)]
pub enum Edit {
    Cut,
    Copy,
    Paste,
    SelectAll,
}

type MenuHandler = Box<dyn Fn(MenuTarget)>;

impl Page {
    /// Called when the page is right-clicked, instead of WebKit's own menu.
    pub fn on_context_menu(&self, handler: impl Fn(MenuTarget) + 'static) {
        let handler: Box<MenuHandler> = Box::new(Box::new(handler));
        unsafe {
            connect(
                self.web_view.cast(),
                c"context-menu",
                context_menu as *const (),
                Box::into_raw(handler).cast(),
                Some(free_menu_handler),
            );
        }
    }

    pub fn edit(&self, command: Edit) {
        let command: &CStr = match command {
            Edit::Cut => c"Cut",
            Edit::Copy => c"Copy",
            Edit::Paste => c"Paste",
            Edit::SelectAll => c"SelectAll",
        };
        unsafe { wk::webkit_web_view_execute_editing_command(self.web_view, command.as_ptr()) }
        crate::wake();
    }

    /// Puts `text` in place of the word at the caret, where a right-click
    /// on a misspelled word left it.
    pub fn replace_word(&self, text: &str) {
        let Ok(text) = CString::new(text) else { return };
        unsafe {
            wk::webkit_web_view_execute_editing_command(self.web_view, c"SelectWord".as_ptr());
            wk::webkit_web_view_execute_editing_command_with_argument(
                self.web_view,
                c"InsertText".as_ptr(),
                text.as_ptr(),
            )
        }
        crate::wake();
    }

    /// Downloads `uri` to the downloads folder, as the page would.
    pub fn download(&self, uri: &str) {
        let Ok(uri) = CString::new(uri) else { return };
        unsafe {
            let download = wk::webkit_web_view_download_uri(self.web_view, uri.as_ptr());
            if !download.is_null() {
                gobject_sys::g_object_unref(download.cast());
            }
        }
        crate::wake();
    }
}

unsafe fn text(value: *const c_char) -> Option<String> {
    (!value.is_null()).then(|| unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned())
}

/// The spelling suggestions in WebKit's own menu, when it offers any or
/// says it has none.
unsafe fn spelling(menu: *mut wk::WebKitContextMenu) -> Option<Vec<String>> {
    if menu.is_null() {
        return None;
    }
    let mut misspelled = false;
    let mut guesses = Vec::new();
    let mut item = unsafe { wk::webkit_context_menu_get_items(menu) };
    while !item.is_null() {
        unsafe {
            let entry = (*item).data as *mut wk::WebKitContextMenuItem;
            match wk::webkit_context_menu_item_get_stock_action(entry) {
                wk::WEBKIT_CONTEXT_MENU_ACTION_SPELLING_GUESS => {
                    misspelled = true;
                    guesses.extend(text(wk::webkit_context_menu_item_get_title(entry)));
                }
                wk::WEBKIT_CONTEXT_MENU_ACTION_NO_GUESSES_FOUND => misspelled = true,
                _ => {}
            }
            item = (*item).next;
        }
    }
    misspelled.then_some(guesses)
}

unsafe extern "C" fn context_menu(
    _: *mut wk::WebKitWebView,
    menu: *mut wk::WebKitContextMenu,
    hit: *mut wk::WebKitHitTestResult,
    handler: gpointer,
) -> gboolean {
    if hit.is_null() {
        return GFALSE;
    }
    let target = unsafe {
        MenuTarget {
            link: wk::webkit_hit_test_result_context_is_link(hit)
                .ne(&0)
                .then(|| text(wk::webkit_hit_test_result_get_link_uri(hit)))
                .flatten(),
            link_text: text(wk::webkit_hit_test_result_get_link_label(hit))
                .map(|label| {
                    let label: String = label.chars().filter(|c| !crate::url::is_deceptive(*c)).collect();
                    label.split_whitespace().collect::<Vec<_>>().join(" ")
                })
                .filter(|label| !label.is_empty()),
            image: wk::webkit_hit_test_result_context_is_image(hit)
                .ne(&0)
                .then(|| text(wk::webkit_hit_test_result_get_image_uri(hit)))
                .flatten(),
            media: wk::webkit_hit_test_result_context_is_media(hit)
                .ne(&0)
                .then(|| text(wk::webkit_hit_test_result_get_media_uri(hit)))
                .flatten(),
            editable: wk::webkit_hit_test_result_context_is_editable(hit) != 0,
            selection: wk::webkit_hit_test_result_context_is_selection(hit) != 0,
            spelling: spelling(menu),
        }
    };
    let handler = unsafe { &*(handler as *const MenuHandler) };
    handler(target);
    GTRUE
}

unsafe extern "C" fn free_menu_handler(data: gpointer, _: *mut gobject_sys::GClosure) {
    drop(unsafe { Box::from_raw(data as *mut MenuHandler) });
}
