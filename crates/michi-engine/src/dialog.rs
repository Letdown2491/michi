//! A page's own dialogs: `alert`, `confirm`, `prompt`, and the question a
//! page asks before you leave it. The page waits while Michi asks you.

use std::ffi::{CStr, CString};

use glib_sys::{GFALSE, GTRUE, gboolean, gpointer};
use wpe_webkit_sys as wk;

use crate::content::{PageScript, user_script};
use crate::page::Page;
use crate::profile::{Profile, connect};

/// The world the frame watcher runs in, and the channel it tells Michi
/// through. WebKit doesn't say which frame opened a dialog, so a dialog is
/// named after the page; the watcher says when the page holds a frame from
/// another site, which may have opened it instead.
pub const FRAMES_WORLD: &str = "michi-frames";
pub const FRAMES_CHANNEL: &str = "michiFrames";

/// Runs in the top frame, in a world the page can't reach, so the page
/// can't tell Michi anything through it. It says `false` as each document
/// starts, and `true` once, as soon as the document holds a frame from
/// another site, or a sandboxed one. A frame counts by its address as soon
/// as it's added, before it loads, as an embed's scripts may open a dialog
/// while it loads. It looks through frames of the page's own site, as those
/// may hold others. Frames inside shadow roots aren't seen.
const FRAMES_SCRIPT: &str = r#"(() => {
  const SELECTOR = "iframe, frame, object, embed";
  const say = (embeds) => {
    webkit.messageHandlers.michiFrames.postMessage(JSON.stringify(embeds)).catch(() => {});
  };
  say(false);
  const isFrame = (el) => el.localName === "iframe" || el.localName === "frame"
    || (el.localName === "object" && !!el.data) || (el.localName === "embed" && !!el.src);
  // Another origin by address, or one of its own: data: and sandboxed.
  const elsewhere = (el) => {
    const address = el.localName === "object" ? el.data : el.src;
    if (!address) return false;
    try {
      const url = new URL(address, el.ownerDocument.baseURI);
      if (url.protocol === "about:" || url.protocol === "javascript:") return false;
      if (url.protocol === "data:") return true;
      return url.origin !== el.ownerDocument.location.origin;
    } catch (_) { return false; }
  };
  const foreign = (el) => {
    if (elsewhere(el)) return true;
    if (el.localName === "object" || el.localName === "embed") return false;
    if (el.hasAttribute("sandbox") && !/\ballow-same-origin\b/.test(el.getAttribute("sandbox"))) return true;
    try { return el.contentDocument === null; } catch (_) { return true; }
  };
  // Each document watched, with its observer, until its frame goes.
  const watched = new WeakSet();
  let watching = [];
  const scan = (doc, depth) => {
    watch(doc);
    for (const el of doc.querySelectorAll(SELECTOR)) {
      if (!isFrame(el)) continue;
      if (foreign(el)) return true;
      const inner = el.localName === "embed" ? null : el.contentDocument;
      if (depth < 8 && inner && scan(inner, depth + 1)) return true;
    }
    return false;
  };
  const stop = (entry) => {
    entry.observer.disconnect();
    entry.doc.removeEventListener("load", onLoad, true);
  };
  const check = () => {
    // A document whose frame has gone has no window.
    watching = watching.filter((entry) => entry.doc.defaultView !== null || (stop(entry), false));
    if (!scan(document, 0)) return;
    say(true);
    watching.forEach(stop);
    watching = [];
  };
  // Frames that arrive, or change address or sandbox.
  const touches = (records) => records.some((r) => r.type === "attributes"
    ? r.target.matches(SELECTOR)
    : [...r.addedNodes].some((n) => n.nodeType === 1 && (n.matches(SELECTOR) || (n.firstElementChild && n.querySelector(SELECTOR)))));
  const onLoad = (e) => { if (e.target.nodeType === 1 && isFrame(e.target)) check(); };
  const watch = (doc) => {
    if (watched.has(doc)) return;
    watched.add(doc);
    const observer = new MutationObserver((records) => { if (touches(records)) check(); });
    observer.observe(doc, { childList: true, subtree: true, attributes: true, attributeFilter: ["src", "data", "sandbox"] });
    doc.addEventListener("load", onLoad, true);
    watching.push({ doc, observer });
  };
  check();
})();"#;

impl Profile {
    /// Watches pages loaded from now on for frames from other sites, and
    /// tells Michi through [`FRAMES_CHANNEL`], which the caller opens with
    /// [`Profile::set_channels`].
    pub fn watch_frames(&self) {
        let script = user_script(&PageScript {
            source: FRAMES_SCRIPT.to_string(),
            world: Some(FRAMES_WORLD.to_string()),
            all_frames: false,
            at_start: true,
            allow: Vec::new(),
            block: Vec::new(),
        });
        self.content.borrow_mut().set_own_script("frames", Some(script));
        crate::wake();
    }
}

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
        .filter(|c| !crate::url::is_deceptive(*c))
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
