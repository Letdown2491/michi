//! Date fields. WPE's WebKit shows `<input type=date>` as a plain text box
//! with no picker, so Michi offers its own calendar: a script in a world of
//! its own asks Michi when such a field is clicked, and fills in the date
//! picked, written the way the field's value would be (`2026-12-07`).

use crate::content::{PageScript, user_script};
use crate::profile::Profile;

/// The world the script runs in, and the channel it asks Michi through.
pub const FORMS_WORLD: &str = "michi-forms";
pub const FORMS_CHANNEL: &str = "michiForms";

const DATE_SCRIPT: &str = r#"(() => {
  const isDate = (el) => el instanceof HTMLInputElement && el.type === "text"
    && (el.getAttribute("type") || "").toLowerCase() === "date";
  // Says how to type a date, unless the page already does.
  document.addEventListener("focusin", (e) => {
    const el = e.target;
    if (isDate(el) && !el.hasAttribute("placeholder")) el.placeholder = "YYYY-MM-DD";
  }, true);
  document.addEventListener("click", async (e) => {
    const el = e.target;
    // Only a real click: a page can't open the calendar by script.
    if (!e.isTrusted || !isDate(el) || el.readOnly || el.disabled) return;
    const r = el.getBoundingClientRect();
    let answer;
    try {
      answer = await webkit.messageHandlers.michiForms.postMessage(JSON.stringify({
        value: el.value, min: el.min, max: el.max,
        x: r.left, y: r.top, w: r.width, h: r.height,
      }));
    } catch (_) { return; }
    let date;
    try { date = JSON.parse(answer); } catch (_) { return; }
    if (typeof date !== "string" || !el.isConnected) return;
    el.focus();
    el.value = date;
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
  }, true);
})();"#;

impl Profile {
    /// Offers Michi's calendar on date fields, in pages loaded from now on.
    /// Answers come through the [`FORMS_CHANNEL`] channel, which the caller
    /// opens with [`Profile::set_channels`].
    pub fn offer_date_picker(&self) {
        let script = user_script(&PageScript {
            source: DATE_SCRIPT.to_string(),
            world: Some(FORMS_WORLD.to_string()),
            // The calendar is placed from the field's place in the window,
            // which only the top frame knows.
            all_frames: false,
            at_start: false,
            allow: Vec::new(),
            block: Vec::new(),
        });
        self.content.borrow_mut().set_own_script("dates", Some(script));
        crate::wake();
    }
}
