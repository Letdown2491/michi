//! For testing only, built with the `control` feature: a script that keeps
//! what goes wrong on each page, so a test can ask what failed without
//! looking at a screenshot. Release builds never contain it.

use crate::content::{PageScript, user_script};
use crate::profile::Profile;

/// Keeps the page's problems, which [`PROBLEMS_SCRIPT`] reads.
const COLLECT_SCRIPT: &str = r#"(() => {
  if (window.__michiProblems) return;
  const problems = [];
  Object.defineProperty(window, "__michiProblems", { value: problems });
  const note = (kind, text) => {
    if (problems.length < 200) problems.push(kind + ": " + String(text).slice(0, 500));
  };
  addEventListener("error", (e) => {
    const t = e.target;
    if (t && t !== window && (t.src || t.href)) {
      note("didn't load", t.src || t.href);
    } else {
      const where = e.filename ? ` (${e.filename}:${e.lineno})` : "";
      note("error", (e.message || e.error) + where);
    }
  }, true);
  addEventListener("unhandledrejection", (e) => {
    const reason = e.reason;
    const where = reason && reason.stack ? ` (${String(reason.stack).split("\n")[0]})` : "";
    note("unhandled rejection", (reason && reason.message !== undefined ? reason.message : reason) + where);
  });
  addEventListener("securitypolicyviolation", (e) => {
    note("blocked by the page's policy", `${e.violatedDirective} ${e.blockedURI}`);
  });
  const error = console.error;
  console.error = function (...args) {
    note("console.error", args.map(String).join(" "));
    return error.apply(this, args);
  };
})();"#;

/// Gives the page's problems so far: a list of strings, which comes back
/// from `Page::evaluate` as JSON.
pub const PROBLEMS_SCRIPT: &str = "Array.from(window.__michiProblems || [])";

impl Profile {
    /// Keeps what goes wrong on pages loaded from now on: script errors,
    /// files that didn't load, rejected promises, policy violations and
    /// `console.error`. It runs in the page's own world, so it sees them.
    pub fn collect_page_problems(&self) {
        let script = user_script(&PageScript {
            source: COLLECT_SCRIPT.to_string(),
            world: None,
            all_frames: false,
            at_start: true,
            allow: Vec::new(),
            block: Vec::new(),
        });
        self.content.borrow_mut().set_own_script("control", Some(script));
        crate::wake();
    }
}
