//! A browsing profile: where cookies, site data and cache live, and where
//! downloads go.

use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::path::Path;
use std::rc::{Rc, Weak};

use anyhow::{Context, Result};
use glib_sys::{GFALSE, GTRUE, gboolean, gpointer};
use gobject_sys::{GClosure, GObject, g_object_unref, g_signal_connect_data};
use wpe_webkit_sys as wk;

use crate::content::SharedContent;
use crate::downloads::Downloads;
use crate::filters::ContentFilter;
use crate::https::HttpsOnly;
use crate::privacy::CookiePolicy;

pub struct Profile {
    pub(crate) session: *mut wk::WebKitNetworkSession,
    /// What every page in the profile gets: the content blocker, scripts and
    /// message channels.
    pub(crate) content: SharedContent,
    pub(crate) downloads: Rc<Downloads>,
    pub(crate) https: Rc<HttpsOnly>,
    /// Whether Global Privacy Control is on.
    pub(crate) gpc: std::cell::Cell<bool>,
    /// Sites that get another browser's name.
    pub(crate) agents: crate::agents::Agents,
    /// The cookie setting, for private profiles made later.
    pub(crate) cookies: std::cell::Cell<CookiePolicy>,
    private: bool,
    /// The private profiles open beside this one, which follow its settings.
    beside: RefCell<Vec<Weak<Profile>>>,
}

impl Profile {
    /// A profile kept on disk: site data under `data_dir`, cache under
    /// `cache_dir`, downloads saved into `downloads_dir`.
    pub fn persistent(data_dir: &Path, cache_dir: &Path, downloads_dir: &Path) -> Result<Self> {
        for dir in [data_dir, cache_dir, downloads_dir] {
            std::fs::create_dir_all(dir).with_context(|| format!("couldn't create {}", dir.display()))?;
        }
        let data = path_cstring(data_dir)?;
        let cache = path_cstring(cache_dir)?;
        let cookies = path_cstring(&data_dir.join("cookies.sqlite"))?;
        unsafe {
            let session = wk::webkit_network_session_new(data.as_ptr(), cache.as_ptr());
            anyhow::ensure!(!session.is_null(), "WebKit couldn't create a network session");
            // A session with a data directory still keeps cookies in memory
            // unless told where to store them.
            let cookie_manager = wk::webkit_network_session_get_cookie_manager(session);
            wk::webkit_cookie_manager_set_persistent_storage(
                cookie_manager,
                cookies.as_ptr(),
                wk::WEBKIT_COOKIE_PERSISTENT_STORAGE_SQLITE,
            );
            let profile = Self::with_session(session, downloads_dir);
            profile.protect();
            Ok(profile)
        }
    }

    /// A profile that keeps nothing once closed.
    pub fn ephemeral(downloads_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(downloads_dir)?;
        let session = unsafe { wk::webkit_network_session_new_ephemeral() };
        anyhow::ensure!(!session.is_null(), "WebKit couldn't create a network session");
        let profile = Self::with_session(session, downloads_dir);
        profile.protect();
        Ok(profile)
    }

    /// A profile for a private tab, and the tabs it opens: a throwaway
    /// identity kept only in memory and gone when it's dropped. It blocks
    /// what this profile blocks and follows its settings, but shares none
    /// of its cookies or sign-ins, and extensions don't reach it.
    pub fn private(&self) -> Result<Rc<Self>> {
        let session = unsafe { wk::webkit_network_session_new_ephemeral() };
        anyhow::ensure!(!session.is_null(), "WebKit couldn't create a network session");
        let dir = self.downloads.dir();
        let mut profile = Self::with_session(session, &dir);
        profile.private = true;
        profile.content = Rc::new(RefCell::new(self.content.borrow().for_private()));
        profile.protect();
        profile.downloads.follow(&self.downloads);
        profile.set_https_only(self.https.enabled());
        profile.set_site_browsers(self.agents.borrow().clone());
        profile.set_cookie_policy(self.cookies.get());
        profile.gpc.set(self.gpc.get());
        profile.set_global_privacy_control(true);
        let profile = Rc::new(profile);
        self.beside.borrow_mut().push(Rc::downgrade(&profile));
        Ok(profile)
    }

    pub fn is_private(&self) -> bool {
        self.private
    }

    /// Does something to each private profile open beside this one.
    pub(crate) fn each_private(&self, mut act: impl FnMut(&Profile)) {
        self.beside.borrow_mut().retain(|profile| profile.strong_count() > 0);
        let open: Vec<_> = self.beside.borrow().iter().filter_map(Weak::upgrade).collect();
        open.iter().for_each(|profile| act(profile));
    }

    fn with_session(session: *mut wk::WebKitNetworkSession, downloads_dir: &Path) -> Self {
        unsafe {
            let manager = wk::webkit_network_session_get_website_data_manager(session);
            wk::webkit_website_data_manager_set_favicons_enabled(manager, GTRUE);
        }
        let downloads = Downloads::new(session, downloads_dir.to_path_buf());
        let profile = Self {
            session,
            content: Rc::default(),
            downloads,
            https: Rc::default(),
            gpc: Default::default(),
            agents: Rc::default(),
            cookies: std::cell::Cell::new(CookiePolicy::BlockCrossSite),
            private: false,
            beside: RefCell::default(),
        };
        profile.share_https();
        profile.share_agents();
        profile
    }

    /// Makes `filter` the profile's content blocker, replacing any other.
    /// Pages already open pick it up on their next load.
    pub fn set_content_filter(&self, filter: &ContentFilter) {
        self.each_private(|private| private.set_content_filter(filter));
        self.content.borrow_mut().set_filter(Some(filter.0));
        crate::wake();
    }

    /// Blocks what `guard` lists on every site, including those let off
    /// the content filter; `None` stops.
    pub fn set_guard_filter(&self, guard: Option<&ContentFilter>) {
        self.each_private(|private| private.set_guard_filter(guard));
        self.content.borrow_mut().set_guard(guard.map(|g| g.0));
        crate::wake();
    }

    /// Tracking prevention on; third-party cookies refused.
    fn protect(&self) {
        unsafe {
            wk::webkit_network_session_set_itp_enabled(self.session, GTRUE);
            let cookie_manager = wk::webkit_network_session_get_cookie_manager(self.session);
            wk::webkit_cookie_manager_set_accept_policy(cookie_manager, wk::WEBKIT_COOKIE_POLICY_ACCEPT_NO_THIRD_PARTY);
        }
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        unsafe {
            g_object_unref(self.session.cast());
        }
    }
}

pub(crate) fn path_cstring(path: &Path) -> Result<CString> {
    CString::new(path.as_os_str().as_encoded_bytes()).context("path contains a NUL byte")
}

/// Connects a C signal handler. `handler` must have the signal's signature.
pub(crate) unsafe fn connect(
    instance: *mut GObject,
    signal: &CStr,
    handler: *const (),
    data: gpointer,
    destroy: Option<unsafe extern "C" fn(gpointer, *mut GClosure)>,
) {
    unsafe {
        g_signal_connect_data(
            instance.cast(),
            signal.as_ptr(),
            Some(std::mem::transmute::<*const (), unsafe extern "C" fn()>(handler)),
            data,
            destroy,
            0,
        );
    }
}

/// How long after a click, or an address typed, a page may start a
/// download, such as a link that redirects to the file.
const DOWNLOAD_WINDOW: std::time::Duration = std::time::Duration::from_secs(10);

/// When the reader last did something that may lead to a download: a
/// click in the page, or a load Michi started.
pub(crate) type LastGesture = std::cell::Cell<Option<std::time::Instant>>;

/// Downloads start only soon after the reader did something, so a page
/// can't drop files on its own. WebKit ignores responses it can't display
/// unless they are marked as attachments; Michi downloads them instead.
pub(crate) unsafe extern "C" fn decide_policy(
    _: *mut wk::WebKitWebView,
    decision: *mut wk::WebKitPolicyDecision,
    kind: wk::WebKitPolicyDecisionType,
    data: gpointer,
) -> gboolean {
    let gesture = unsafe { &*(data as *const LastGesture) };
    unsafe {
        if kind == wk::WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION
            || kind == wk::WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION
        {
            let action = wk::webkit_navigation_policy_decision_get_navigation_action(decision.cast());
            if !action.is_null() && wk::webkit_navigation_action_is_user_gesture(action) != GFALSE {
                gesture.set(Some(std::time::Instant::now()));
            }
            return GFALSE;
        }
        if kind != wk::WEBKIT_POLICY_DECISION_TYPE_RESPONSE {
            return GFALSE;
        }
        let response = decision as *mut wk::WebKitResponsePolicyDecision;
        let main = wk::webkit_response_policy_decision_is_main_frame_main_resource(response) != GFALSE;
        let unshowable = wk::webkit_response_policy_decision_is_mime_type_supported(response) == GFALSE;
        let attachment = is_attachment(wk::webkit_response_policy_decision_get_response(response));
        if !(attachment || main && unshowable) {
            // Everything else: WebKit's default handling.
            return GFALSE;
        }
        if gesture.get().is_some_and(|at| at.elapsed() < DOWNLOAD_WINDOW) {
            wk::webkit_policy_decision_download(decision);
        } else {
            log::info!("refused a download the page started on its own");
            wk::webkit_policy_decision_ignore(decision);
        }
    }
    GTRUE
}

unsafe fn is_attachment(response: *mut wk::WebKitURIResponse) -> bool {
    if response.is_null() {
        return false;
    }
    unsafe {
        let headers = wk::webkit_uri_response_get_http_headers(response);
        if headers.is_null() {
            return false;
        }
        let value = soup3_sys::soup_message_headers_get_one(headers, c"Content-Disposition".as_ptr());
        !value.is_null()
            && CStr::from_ptr(value).to_string_lossy().trim_start().to_ascii_lowercase().starts_with("attachment")
    }
}
