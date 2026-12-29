//! Which browser Michi says it is, site by site. Michi says it is Safari,
//! whose engine it shares; a few sites still turn that away, and the reader
//! can choose another browser's name for them.
//!
//! WebKit takes a user agent for each load of the main frame, so the choice
//! goes out with the page's first request and stays with the page: its
//! frames, its requests and `navigator.userAgent`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::{CStr, c_char};
use std::ptr;
use std::rc::Rc;

use glib_sys::{GFALSE, GTRUE, gboolean, gpointer};
use gobject_sys::{GClosure, GObject, g_object_get_data, g_object_set_data_full, g_object_unref};
use wpe_webkit_sys as wk;

use crate::profile::{Profile, connect};

/// The browsers Michi can say it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BrowserName {
    Safari,
    Chrome,
    Firefox,
}

impl BrowserName {
    pub const ALL: [BrowserName; 3] = [BrowserName::Safari, BrowserName::Chrome, BrowserName::Firefox];

    /// The browser's name, as people know it.
    pub fn name(self) -> &'static str {
        match self {
            BrowserName::Safari => "Safari",
            BrowserName::Chrome => "Chrome",
            BrowserName::Firefox => "Firefox",
        }
    }

    /// What Michi sends as this browser. Safari's says Mac, as Safari runs
    /// nowhere else; the others say Linux, as Michi does. Update the versions
    /// with each release.
    pub fn user_agent(self) -> &'static str {
        match self {
            BrowserName::Safari => crate::page::USER_AGENT,
            BrowserName::Chrome => {
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36"
            }
            BrowserName::Firefox => "Mozilla/5.0 (X11; Linux x86_64; rv:162.0) Gecko/20100101 Firefox/162.0",
        }
    }
}

const PROFILE_KEY: &CStr = c"michi-user-agents";

/// The sites that get another browser's name, such as `example.com`, which
/// covers its subdomains.
pub(crate) type Agents = Rc<RefCell<BTreeMap<String, BrowserName>>>;

impl Profile {
    /// Sites that get another browser's name in place of Safari's. A reload
    /// shows the change.
    pub fn set_site_browsers(&self, sites: BTreeMap<String, BrowserName>) {
        self.each_private(|private| private.set_site_browsers(sites.clone()));
        *self.agents.borrow_mut() = sites;
    }

    /// Makes the sites' browsers reachable from the profile's web views.
    pub(crate) fn share_agents(&self) {
        let shared = Box::into_raw(Box::new(self.agents.clone()));
        unsafe {
            g_object_set_data_full(self.session.cast(), PROFILE_KEY.as_ptr(), shared.cast(), Some(free_agents));
        }
    }
}

unsafe extern "C" fn free_agents(data: gpointer) {
    drop(unsafe { Box::from_raw(data as *mut Agents) });
}

unsafe extern "C" fn free_handler(data: gpointer, _: *mut GClosure) {
    drop(unsafe { Box::from_raw(data as *mut Agents) });
}

/// The browser `host` gets, if not Safari: its own choice or its nearest
/// parent domain's.
fn browser_for(agents: &BTreeMap<String, BrowserName>, host: &str) -> Option<BrowserName> {
    let mut host = crate::url::site(host);
    loop {
        if let Some(browser) = agents.get(host) {
            return Some(*browser);
        }
        host = host.split_once('.').map(|(_, rest)| rest).filter(|rest| rest.contains('.'))?;
    }
}

/// Sets up the sites' browsers for a new web view. Connect it after HTTPS-only,
/// whose upgrades come first. It leaves clicks that open a new tab alone, so
/// the handler that opens them, connected later, still sees them.
pub(crate) unsafe fn watch(web_view: *mut wk::WebKitWebView) {
    unsafe {
        let session = wk::webkit_web_view_get_network_session(web_view);
        let shared = g_object_get_data(session.cast(), PROFILE_KEY.as_ptr()) as *const Agents;
        if shared.is_null() {
            return;
        }
        let agents = Box::into_raw(Box::new((*shared).clone()));
        connect(web_view.cast(), c"decide-policy", navigation_policy as *const (), agents.cast(), Some(free_handler));
    }
}

unsafe extern "C" fn navigation_policy(
    _: *mut wk::WebKitWebView,
    decision: *mut wk::WebKitPolicyDecision,
    kind: wk::WebKitPolicyDecisionType,
    data: gpointer,
) -> gboolean {
    if kind != wk::WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION {
        return GFALSE;
    }
    let agents = unsafe { &*(data as *const Agents) };
    unsafe {
        let action = wk::webkit_navigation_policy_decision_get_navigation_action(decision.cast());
        if action.is_null() {
            return GFALSE;
        }
        // Clicks that open a new tab are left to it. WebKit uses the policies
        // only for the main frame; frames load under the page's choice.
        let button = wk::webkit_navigation_action_get_mouse_button(action);
        let modifiers = wk::webkit_navigation_action_get_modifiers(action);
        if wk::webkit_navigation_action_get_navigation_type(action) == wk::WEBKIT_NAVIGATION_TYPE_LINK_CLICKED
            && crate::page::opens_new_tab(button, modifiers)
        {
            return GFALSE;
        }
        let uri = wk::webkit_uri_request_get_uri(wk::webkit_navigation_action_get_request(action));
        if uri.is_null() {
            return GFALSE;
        }
        let uri = CStr::from_ptr(uri).to_string_lossy();
        let Some(host) = crate::url::host(&uri) else { return GFALSE };
        let Some(browser) = browser_for(&agents.borrow(), &host) else { return GFALSE };
        let agent = crate::c_string(browser.user_agent());
        let policies = wk::webkit_website_policies_new_with_policies(
            c"custom-user-agent".as_ptr(),
            agent.as_ptr(),
            ptr::null::<c_char>(),
        );
        wk::webkit_policy_decision_use_with_policies(decision, policies);
        g_object_unref(policies as *mut GObject);
    }
    GTRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_sites_browser() {
        let agents = BTreeMap::from([("claude.ai".to_string(), BrowserName::Chrome)]);
        assert_eq!(browser_for(&agents, "claude.ai"), Some(BrowserName::Chrome));
        assert_eq!(browser_for(&agents, "www.claude.ai"), Some(BrowserName::Chrome));
        assert_eq!(browser_for(&agents, "app.claude.ai"), Some(BrowserName::Chrome));
        assert_eq!(browser_for(&agents, "notclaude.ai"), None);
        assert_eq!(browser_for(&agents, "example.org"), None);
    }
}
