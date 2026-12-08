//! A page's own dialogs: `alert`, `confirm`, `prompt`, and the question a
//! page asks before you leave it. The page waits while Michi asks you.

use std::ffi::{CStr, CString};

use glib_sys::{GFALSE, GTRUE, gboolean, gpointer};
use wpe_webkit_sys as wk;

use crate::page::Page;
use crate::profile::connect;

/// The longest message Michi shows, in characters, and the most lines.
const MAX_CHARS: usize = 1000;
const MAX_LINES: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogKind {
    /// A message with only OK.
    Alert,
    /// A question answered OK or Cancel.
    Confirm,
    /// A question answered with text, starting from this.
    Prompt { default: String },
    /// Leaving a page that has asked to be asked first.
    LeavePage,
}

/// A dialog the page is waiting on. Dropping it without an answer cancels
/// it: an alert is closed, a question gets Cancel, and leaving is allowed
/// to stay put.
pub struct ScriptDialog {
    raw: *mut wk::WebKitScriptDialog,
    pub kind: DialogKind,
    /// The page's message, cleaned up to show safely. Empty for LeavePage,
    /// whose wording is Michi's own, as pages can't set it.
    pub message: String,
    /// The host of the page that asked, or empty for local files.
    pub site: String,
}

impl ScriptDialog {
    /// OK, Leave, or the text typed into a prompt.
    pub fn accept(self, text: Option<&str>) {
        unsafe {
            match self.kind {
                DialogKind::Confirm | DialogKind::LeavePage => {
                    wk::webkit_script_dialog_confirm_set_confirmed(self.raw, GTRUE)
                }
                DialogKind::Prompt { .. } => {
                    let text = CString::new(text.unwrap_or_default().replace('\0', "")).unwrap_or_default();
                    wk::webkit_script_dialog_prompt_set_text(self.raw, text.as_ptr())
                }
                DialogKind::Alert => {}
            }
        }
        // Dropping closes it, which lets the page carry on.
    }

    /// Cancel, Stay, or closing an alert.
    pub fn dismiss(self) {
        if matches!(self.kind, DialogKind::Confirm | DialogKind::LeavePage) {
            unsafe { wk::webkit_script_dialog_confirm_set_confirmed(self.raw, GFALSE) }
        }
    }
}

impl Drop for ScriptDialog {
    fn drop(&mut self) {
        unsafe {
            wk::webkit_script_dialog_close(self.raw);
            wk::webkit_script_dialog_unref(self.raw);
        }
        crate::wake();
    }
}

/// A page's message as Michi shows it: no control characters or direction
/// overrides that could disguise it, and short enough not to fill the window.
pub fn clean_message(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| {
            if c == '\n' {
                c
            } else if c.is_control() {
                ' '
            } else {
                c
            }
        })
        .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}'))
        .collect();
    let mut lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let cut_lines = lines.len() > MAX_LINES;
    lines.truncate(MAX_LINES);
    let mut text = lines.join("\n");
    let cut_chars = text.chars().count() > MAX_CHARS;
    if cut_chars {
        text = text.chars().take(MAX_CHARS).collect();
    }
    if cut_lines || cut_chars {
        text.push('…');
    }
    text
}

type DialogHandler = Box<dyn Fn(ScriptDialog)>;

impl Page {
    /// Called when the page opens a dialog. Without a handler, WebKit closes
    /// dialogs at once, so a page asking `confirm` always hears Cancel.
    pub fn on_script_dialog(&self, handler: impl Fn(ScriptDialog) + 'static) {
        let handler: Box<DialogHandler> = Box::new(Box::new(handler));
        unsafe {
            connect(
                self.web_view.cast(),
                c"script-dialog",
                dialog_opened as *const (),
                Box::into_raw(handler).cast(),
                Some(free_handler),
            );
        }
    }
}

unsafe extern "C" fn dialog_opened(
    web_view: *mut wk::WebKitWebView,
    dialog: *mut wk::WebKitScriptDialog,
    handler: gpointer,
) -> gboolean {
    unsafe {
        let text = |s: *const std::ffi::c_char| {
            if s.is_null() { String::new() } else { CStr::from_ptr(s).to_string_lossy().into_owned() }
        };
        let kind = match wk::webkit_script_dialog_get_dialog_type(dialog) {
            wk::WEBKIT_SCRIPT_DIALOG_ALERT => DialogKind::Alert,
            wk::WEBKIT_SCRIPT_DIALOG_CONFIRM => DialogKind::Confirm,
            wk::WEBKIT_SCRIPT_DIALOG_PROMPT => DialogKind::Prompt {
                default: clean_message(&text(wk::webkit_script_dialog_prompt_get_default_text(dialog)))
                    .replace('\n', " "),
            },
            _ => DialogKind::LeavePage,
        };
        let message = match kind {
            DialogKind::LeavePage => String::new(),
            _ => clean_message(&text(wk::webkit_script_dialog_get_message(dialog))),
        };
        let site = crate::url::host(&text(wk::webkit_web_view_get_uri(web_view))).unwrap_or_default();
        let raw = wk::webkit_script_dialog_ref(dialog);
        let handler = &*(handler as *const DialogHandler);
        handler(ScriptDialog { raw, kind, message, site });
        crate::wake();
    }
    // Handled: the page waits until the dialog is closed.
    GTRUE
}

unsafe extern "C" fn free_handler(data: gpointer, _: *mut gobject_sys::GClosure) {
    drop(unsafe { Box::from_raw(data as *mut DialogHandler) });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_messages() {
        assert_eq!(clean_message("Delete\u{202e}this?\t\n\n"), "Deletethis?");
        assert_eq!(clean_message("a\u{7}b"), "a b");
        let long = "x".repeat(MAX_CHARS + 5);
        assert_eq!(clean_message(&long).chars().count(), MAX_CHARS + 1);
        let many = vec!["line"; MAX_LINES + 3].join("\n");
        let cleaned = clean_message(&many);
        assert_eq!(cleaned.lines().count(), MAX_LINES);
        assert!(cleaned.ends_with('…'));
    }
}
