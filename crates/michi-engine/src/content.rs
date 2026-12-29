//! What a profile puts into its pages: the content blocker, scripts, and
//! the message channels extensions talk to Michi through.
//!
//! Each page gets its own `WebKitUserContentManager`, so a script message
//! says which page it came from. The profile keeps the blocker and scripts
//! and gives them to every page's manager, including pages opened later.

use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::ptr;
use std::rc::Rc;

use glib_sys::{GTRUE, gboolean, gpointer};
use gobject_sys::g_object_unref;
use wpe_jsc_sys as jsc;
use wpe_webkit_sys as wk;

use crate::platform::Engine;
use crate::profile::{Profile, connect};

/// A script for every page, from an extension or from Michi.
#[derive(Clone, Debug)]
pub struct PageScript {
    pub source: String,
    /// The isolated world to run in, or `None` for the page's own.
    pub world: Option<String>,
    pub all_frames: bool,
    /// Before the page's own scripts, rather than once it has loaded.
    pub at_start: bool,
    /// Address patterns, such as `https://*.example.com/*`, the script runs
    /// on, or every page when empty; and patterns it doesn't run on.
    pub allow: Vec<String>,
    pub block: Vec<String>,
}

/// What a custom scheme serves for an address.
pub struct Served {
    pub body: Vec<u8>,
    pub mime: String,
    /// Whether pages of other origins may read it.
    pub shared: bool,
}

/// A message from a script. The script waits for [`Reply::send`]; dropping
/// the reply unanswered fails its call.
pub struct Reply {
    raw: *mut wk::WebKitScriptMessageReply,
    context: *mut jsc::JSCContext,
}

impl Reply {
    /// Answers with a JSON string, which the script receives as a string.
    pub fn send(self, json: &str) {
        let text = crate::c_string(json);
        unsafe {
            let value = jsc::jsc_value_new_string(self.context, text.as_ptr());
            wk::webkit_script_message_reply_return_value(self.raw, value);
            g_object_unref(value.cast());
        }
        self.finish();
        crate::wake();
    }

    fn finish(mut self) {
        unsafe {
            wk::webkit_script_message_reply_unref(self.raw);
            g_object_unref(self.context.cast());
        }
        self.raw = ptr::null_mut();
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if self.raw.is_null() {
            return;
        }
        unsafe {
            wk::webkit_script_message_reply_return_error_message(self.raw, c"no answer".as_ptr());
            wk::webkit_script_message_reply_unref(self.raw);
            g_object_unref(self.context.cast());
        }
    }
}

/// Hears script messages: the page they came from (as [`crate::Page::content_id`]),
/// the channel's index in [`Profile::set_channels`], the message, and its reply.
pub type MessageHandler = Rc<dyn Fn(u64, usize, String, Reply)>;

#[derive(Default)]
pub(crate) struct Content {
    managers: Vec<*mut wk::WebKitUserContentManager>,
    /// The blocker: ads, trackers and whatever else was chosen. Sites can
    /// be let off it.
    filter: Option<*mut wk::WebKitUserContentFilter>,
    /// Sites known for malware and scams, blocked everywhere: no site is
    /// let off it, so it also holds while a load leaves a site that is let
    /// off the blocker, before Michi can tell where the load goes.
    guard: Option<*mut wk::WebKitUserContentFilter>,
    /// Michi's own scripts by name, such as Global Privacy Control, then
    /// extensions'.
    own_scripts: Vec<(&'static str, *mut wk::WebKitUserScript)>,
    scripts: Vec<*mut wk::WebKitUserScript>,
    /// Message channels: a handler name and the world it's in.
    channels: Vec<(CString, Option<CString>)>,
    /// Whether this is for private pages, which get only the channels of
    /// Michi's own scripts and of the extensions allowed there.
    private: bool,
    /// What the extensions allowed in private pages put there: their
    /// scripts, and the worlds whose channels open. The ordinary profile
    /// keeps them for the private ones made later.
    private_scripts: Vec<*mut wk::WebKitUserScript>,
    private_worlds: Vec<CString>,
    /// The channels open in each private page.
    opened: Vec<(*mut wk::WebKitUserContentManager, usize)>,
    handler: Option<MessageHandler>,
    /// Sites the blocker leaves alone, and the pages showing one now.
    unblocked_sites: Vec<String>,
    unblocked: Vec<*mut wk::WebKitUserContentManager>,
    /// The host each page last started loading.
    hosts: Vec<(*mut wk::WebKitUserContentManager, String)>,
}

pub(crate) type SharedContent = Rc<RefCell<Content>>;

/// Private pages only: a link's `ping`, which reports the click to addresses
/// of the site's choosing, goes as the link is clicked and before WebKit
/// reads it. WebKit has no setting for this any more.
const NO_PINGS: &str = r#"
for (const kind of ["click", "auxclick"]) {
  addEventListener(kind, event => {
    for (const node of event.composedPath()) {
      if (node instanceof Element && node.hasAttribute("ping")) node.removeAttribute("ping");
    }
  }, true);
}
"#;

/// The worlds of Michi's own scripts that answer through a channel.
const OWN_WORLDS: [&str; 2] = [crate::forms::FORMS_WORLD, crate::dialog::FRAMES_WORLD];

const PAGE_ID: &CStr = c"michi-page-id";

/// The page a content manager belongs to, numbered as pages are made, so a
/// closed page's number is never another's.
pub(crate) fn page_id(manager: *mut wk::WebKitUserContentManager) -> u64 {
    unsafe { gobject_sys::g_object_get_data(manager.cast(), PAGE_ID.as_ptr()) as u64 }
}

struct ChannelData {
    content: std::rc::Weak<RefCell<Content>>,
    index: usize,
}

unsafe extern "C" fn free_channel(data: gpointer, _: *mut gobject_sys::GClosure) {
    drop(unsafe { Box::from_raw(data as *mut ChannelData) });
}

unsafe extern "C" fn message_received(
    manager: *mut wk::WebKitUserContentManager,
    value: *mut jsc::JSCValue,
    reply: *mut wk::WebKitScriptMessageReply,
    data: gpointer,
) -> gboolean {
    let data = unsafe { &*(data as *const ChannelData) };
    let Some(content) = data.content.upgrade() else { return GTRUE };
    let handler = content.borrow().handler.clone();
    unsafe {
        let text = jsc::jsc_value_to_string(value);
        let message = if text.is_null() { String::new() } else { CStr::from_ptr(text).to_string_lossy().into_owned() };
        glib_sys::g_free(text.cast());
        let context = jsc::jsc_value_get_context(value);
        gobject_sys::g_object_ref(context.cast());
        wk::webkit_script_message_reply_ref(reply);
        let reply = Reply { raw: reply, context };
        match handler {
            Some(handler) => handler(page_id(manager), data.index, message, reply),
            None => drop(reply),
        }
    }
    GTRUE
}

impl Content {
    /// What a private profile's pages get: the blocker, and Michi's own
    /// scripts with the channels those answer through, but of extensions'
    /// only what those allowed in private pages have.
    pub(crate) fn for_private(&self) -> Self {
        let mut content = Self::default();
        content.private = true;
        content.channels = self.channels.clone();
        content.handler = self.handler.clone();
        content.unblocked_sites = self.unblocked_sites.clone();
        content.private_worlds = self.private_worlds.clone();
        unsafe {
            content.scripts = self.private_scripts.iter().map(|s| wk::webkit_user_script_ref(*s)).collect();
            content.filter = self.filter.map(|f| wk::webkit_user_content_filter_ref(f));
            content.guard = self.guard.map(|g| wk::webkit_user_content_filter_ref(g));
            for (name, script) in &self.own_scripts {
                content.own_scripts.push((name, wk::webkit_user_script_ref(*script)));
            }
        }
        // Beside the dialog script, so it needs no world of its own.
        let pings = user_script(&PageScript {
            source: NO_PINGS.to_string(),
            world: Some(crate::dialog::FRAMES_WORLD.to_string()),
            all_frames: true,
            at_start: true,
            allow: Vec::new(),
            block: Vec::new(),
        });
        content.own_scripts.push(("no-pings", pings));
        content
    }

    /// Whether a channel in `world` opens in these pages.
    fn opens(&self, world: Option<&CString>) -> bool {
        match world {
            _ if !self.private => true,
            Some(world) => {
                OWN_WORLDS.iter().any(|own| world.to_bytes() == own.as_bytes()) || self.private_worlds.contains(world)
            }
            // The one extensions' own pages use.
            None => !self.private_worlds.is_empty(),
        }
    }

    fn add_channel(content: &SharedContent, manager: *mut wk::WebKitUserContentManager, index: usize) {
        let (name, world) = {
            let mut state = content.borrow_mut();
            let (name, world) = state.channels[index].clone();
            if !state.opens(world.as_ref()) || state.opened.contains(&(manager, index)) {
                return;
            }
            if state.private {
                state.opened.push((manager, index));
            }
            (name, world)
        };
        unsafe {
            wk::webkit_user_content_manager_register_script_message_handler_with_reply(
                manager,
                name.as_ptr(),
                world.as_ref().map_or(ptr::null(), |w| w.as_ptr()),
            );
            let signal =
                CString::new(format!("script-message-with-reply-received::{}", name.to_string_lossy())).unwrap();
            let data = Box::new(ChannelData { content: Rc::downgrade(content), index });
            connect(
                manager.cast(),
                &signal,
                message_received as *const (),
                Box::into_raw(data).cast(),
                Some(free_channel),
            );
        }
    }

    fn add_scripts(&self, manager: *mut wk::WebKitUserContentManager) {
        unsafe {
            wk::webkit_user_content_manager_remove_all_scripts(manager);
            for script in self.own_scripts.iter().map(|(_, s)| s).chain(&self.scripts) {
                wk::webkit_user_content_manager_add_script(manager, *script);
            }
        }
    }

    /// A content manager for a new page, with everything the profile adds.
    pub(crate) fn new_manager(content: &SharedContent) -> *mut wk::WebKitUserContentManager {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let manager = unsafe { wk::webkit_user_content_manager_new() };
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        unsafe { gobject_sys::g_object_set_data(manager.cast(), PAGE_ID.as_ptr(), id as gpointer) };
        {
            let state = content.borrow();
            // A new page blocks until it starts loading somewhere.
            state.install_filters(manager, true);
            state.add_scripts(manager);
        }
        let count = content.borrow().channels.len();
        for index in 0..count {
            Self::add_channel(content, manager, index);
        }
        content.borrow_mut().managers.push(manager);
        manager
    }

    /// Forgets a closed page's manager.
    pub(crate) fn release_manager(content: &SharedContent, manager: *mut wk::WebKitUserContentManager) {
        {
            let mut state = content.borrow_mut();
            state.managers.retain(|m| *m != manager);
            state.unblocked.retain(|m| *m != manager);
            state.hosts.retain(|(m, _)| *m != manager);
            state.opened.retain(|(m, _)| *m != manager);
        }
        unsafe { g_object_unref(manager.cast()) };
    }

    pub(crate) fn set_filter(&mut self, filter: Option<*mut wk::WebKitUserContentFilter>) {
        replace_filter(&mut self.filter, filter);
        self.reinstall_filters();
    }

    pub(crate) fn set_guard(&mut self, guard: Option<*mut wk::WebKitUserContentFilter>) {
        replace_filter(&mut self.guard, guard);
        self.reinstall_filters();
    }

    fn reinstall_filters(&self) {
        for &manager in &self.managers {
            self.install_filters(manager, !self.unblocked.contains(&manager));
        }
    }

    /// Gives a page the guard, and the blocker when `blocking`.
    fn install_filters(&self, manager: *mut wk::WebKitUserContentManager, blocking: bool) {
        unsafe {
            wk::webkit_user_content_manager_remove_all_filters(manager);
            if let Some(guard) = self.guard {
                wk::webkit_user_content_manager_add_filter(manager, guard);
            }
            if let Some(filter) = self.filter.filter(|_| blocking) {
                wk::webkit_user_content_manager_add_filter(manager, filter);
            }
        }
    }

    /// Gives a page the blocker, or takes it away, for the host it's now
    /// loading.
    fn apply_blocking(&mut self, manager: *mut wk::WebKitUserContentManager, host: &str) {
        // A page already closed can still load for a moment while something
        // holds its view; its manager is gone from the lists and stays gone.
        if !self.managers.contains(&manager) {
            return;
        }
        match self.hosts.iter_mut().find(|(m, _)| *m == manager) {
            Some((_, last)) => host.clone_into(last),
            None => self.hosts.push((manager, host.to_string())),
        }
        let site = crate::url::site(host);
        let exempt = self.unblocked_sites.iter().any(|s| crate::url::within(site, s));
        if exempt == self.unblocked.contains(&manager) {
            return;
        }
        if exempt {
            self.unblocked.push(manager);
        } else {
            self.unblocked.retain(|m| *m != manager);
        }
        self.install_filters(manager, !exempt);
    }

    fn replace_scripts(&mut self, scripts: Vec<*mut wk::WebKitUserScript>) {
        for old in std::mem::replace(&mut self.scripts, scripts) {
            unsafe { wk::webkit_user_script_unref(old) };
        }
        for manager in &self.managers {
            self.add_scripts(*manager);
        }
    }

    /// Adds, replaces or removes one of Michi's own scripts.
    pub(crate) fn set_own_script(&mut self, name: &'static str, script: Option<*mut wk::WebKitUserScript>) {
        if let Some(index) = self.own_scripts.iter().position(|(n, _)| *n == name) {
            let (_, old) = self.own_scripts.remove(index);
            unsafe { wk::webkit_user_script_unref(old) };
        }
        self.own_scripts.extend(script.map(|s| (name, s)));
        for manager in &self.managers {
            self.add_scripts(*manager);
        }
    }
}

fn replace_filter(slot: &mut Option<*mut wk::WebKitUserContentFilter>, new: Option<*mut wk::WebKitUserContentFilter>) {
    if let Some(old) = slot.take() {
        unsafe { wk::webkit_user_content_filter_unref(old) };
    }
    *slot = new.map(|f| unsafe { wk::webkit_user_content_filter_ref(f) });
}

impl Drop for Content {
    fn drop(&mut self) {
        unsafe {
            for filter in [self.filter.take(), self.guard.take()].into_iter().flatten() {
                wk::webkit_user_content_filter_unref(filter);
            }
            for script in self
                .own_scripts
                .drain(..)
                .map(|(_, s)| s)
                .chain(self.scripts.drain(..))
                .chain(self.private_scripts.drain(..))
            {
                wk::webkit_user_script_unref(script);
            }
        }
    }
}

/// Makes a WebKit user script.
pub(crate) fn user_script(script: &PageScript) -> *mut wk::WebKitUserScript {
    let source = crate::c_string(&script.source);
    let frames = if script.all_frames {
        wk::WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES
    } else {
        wk::WEBKIT_USER_CONTENT_INJECT_TOP_FRAME
    };
    let time = if script.at_start {
        wk::WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START
    } else {
        wk::WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_END
    };
    let world = script.world.as_ref().map(|w| crate::c_string(w.as_str()));
    let list = |patterns: &[String]| -> Vec<CString> {
        patterns.iter().filter_map(|p| CString::new(p.as_str()).ok()).collect()
    };
    let (allow, block) = (list(&script.allow), list(&script.block));
    let pointers = |list: &[CString]| -> Vec<*const std::ffi::c_char> {
        if list.is_empty() {
            Vec::new()
        } else {
            list.iter().map(|c| c.as_ptr()).chain(std::iter::once(ptr::null())).collect()
        }
    };
    let (allow_ptrs, block_ptrs) = (pointers(&allow), pointers(&block));
    let or_null = |v: &Vec<*const std::ffi::c_char>| if v.is_empty() { ptr::null() } else { v.as_ptr() };
    unsafe {
        match &world {
            Some(world) => wk::webkit_user_script_new_for_world(
                source.as_ptr(),
                frames,
                time,
                world.as_ptr(),
                or_null(&allow_ptrs),
                or_null(&block_ptrs),
            ),
            None => {
                wk::webkit_user_script_new(source.as_ptr(), frames, time, or_null(&allow_ptrs), or_null(&block_ptrs))
            }
        }
    }
}

impl Profile {
    /// Replaces the extensions' scripts in every page. Pages pick them up on
    /// their next load.
    pub fn set_scripts(&self, scripts: &[PageScript]) {
        self.content.borrow_mut().replace_scripts(scripts.iter().map(user_script).collect());
        crate::wake();
    }

    /// Replaces what extensions have in private pages: the scripts of those
    /// allowed there, and the worlds their content scripts run in, whose
    /// channels open. Pages pick the scripts up on their next load.
    pub fn set_private_scripts(&self, scripts: &[PageScript], worlds: &[String]) {
        let worlds: Vec<CString> = worlds.iter().map(|w| crate::c_string(w.as_str())).collect();
        let made: Vec<_> = scripts.iter().map(user_script).collect();
        self.each_private(|private| {
            {
                let mut content = private.content.borrow_mut();
                content.private_worlds = worlds.clone();
                content.replace_scripts(made.iter().map(|s| unsafe { wk::webkit_user_script_ref(*s) }).collect());
            }
            private.open_channels(0);
        });
        let mut content = self.content.borrow_mut();
        content.private_worlds = worlds;
        for old in std::mem::replace(&mut content.private_scripts, made) {
            unsafe { wk::webkit_user_script_unref(old) };
        }
        drop(content);
        crate::wake();
    }

    /// Opens message channels: each a handler name scripts post to, as
    /// `webkit.messageHandlers[name]`, in a world or the page's own. Channels
    /// only get added; one already open stays at its index.
    pub fn set_channels(&self, channels: &[(String, Option<String>)]) {
        self.each_private(|private| private.set_channels(channels));
        let start = self.content.borrow().channels.len();
        for (name, world) in channels.iter().skip(start) {
            let channel = (crate::c_string(name.as_str()), world.as_ref().map(|w| crate::c_string(w.as_str())));
            self.content.borrow_mut().channels.push(channel);
        }
        self.open_channels(start);
    }

    /// Opens the channels from `start` on in every page.
    fn open_channels(&self, start: usize) {
        let end = self.content.borrow().channels.len();
        let managers = self.content.borrow().managers.clone();
        for manager in managers {
            for index in start..end {
                Content::add_channel(&self.content, manager, index);
            }
        }
    }

    /// Sites the blocker leaves alone, such as `example.com`, which covers
    /// its subdomains. Open pages change at once; a reload shows the change.
    pub fn set_unblocked_sites(&self, sites: Vec<String>) {
        self.each_private(|private| private.set_unblocked_sites(sites.clone()));
        let mut content = self.content.borrow_mut();
        content.unblocked_sites = sites;
        for (manager, host) in content.hosts.clone() {
            content.apply_blocking(manager, &host);
        }
        crate::wake();
    }

    /// Where script messages go.
    pub fn on_script_message(&self, handler: impl Fn(u64, usize, String, Reply) + 'static) {
        self.content.borrow_mut().handler = Some(Rc::new(handler));
    }
}

/// Gets the address asked for, the origin the asking page is trusted as
/// (see [`crate::Page::trust`]), the address of the asking page, and
/// whether that page is private.
pub(crate) type SchemeHandler = Rc<dyn Fn(&str, Option<&str>, &str, bool) -> Option<Served>>;

/// A scheme as one web context serves it.
struct SchemeData {
    handler: SchemeHandler,
    private: bool,
}

impl Engine {
    /// Serves addresses with `scheme`. The handler gets the address, the
    /// address of the page asking and whether it's private, and returns the
    /// content and its type. The scheme counts as secure, so HTTPS pages can
    /// load from it.
    pub fn register_scheme(
        &self,
        scheme: &str,
        handler: impl Fn(&str, Option<&str>, &str, bool) -> Option<Served> + 'static,
    ) {
        let name = crate::c_string(scheme);
        let handler: SchemeHandler = Rc::new(handler);
        unsafe { serve_scheme(self.context, &name, handler.clone(), false) };
        if let Some(&context) = self.private_context.get() {
            unsafe { serve_scheme(context, &name, handler.clone(), true) };
        }
        self.schemes.borrow_mut().push((name, handler));
    }
}

/// Serves `name` in `context`.
pub(crate) unsafe fn serve_scheme(
    context: *mut wk::WebKitWebContext,
    name: &CStr,
    handler: SchemeHandler,
    private: bool,
) {
    unsafe {
        wk::webkit_web_context_register_uri_scheme(
            context,
            name.as_ptr(),
            Some(scheme_request),
            Box::into_raw(Box::new(SchemeData { handler, private })).cast(),
            Some(free_scheme),
        );
        let security = wk::webkit_web_context_get_security_manager(context);
        wk::webkit_security_manager_register_uri_scheme_as_secure(security, name.as_ptr());
        wk::webkit_security_manager_register_uri_scheme_as_cors_enabled(security, name.as_ptr());
    }
}

unsafe extern "C" fn free_scheme(data: gpointer) {
    drop(unsafe { Box::from_raw(data as *mut SchemeData) });
}

unsafe extern "C" fn scheme_request(request: *mut wk::WebKitURISchemeRequest, data: gpointer) {
    let data = unsafe { &*(data as *const SchemeData) };
    unsafe {
        let text = |s: *const std::ffi::c_char| {
            if s.is_null() { String::new() } else { CStr::from_ptr(s).to_string_lossy().into_owned() }
        };
        let uri = text(wk::webkit_uri_scheme_request_get_uri(request));
        let view = wk::webkit_uri_scheme_request_get_web_view(request);
        let from = if view.is_null() { String::new() } else { text(wk::webkit_web_view_get_uri(view)) };
        let trusted = if view.is_null() { None } else { crate::page::trusted_origin(view) };
        match (data.handler)(&uri, trusted.as_deref(), &from, data.private) {
            Some(served) => {
                let length = served.body.len() as i64;
                let bytes = glib_sys::g_bytes_new(served.body.as_ptr().cast(), served.body.len());
                let stream = gio_sys::g_memory_input_stream_new_from_bytes(bytes);
                glib_sys::g_bytes_unref(bytes);
                let response = wk::webkit_uri_scheme_response_new(stream, length);
                let mime = crate::c_string(served.mime);
                wk::webkit_uri_scheme_response_set_content_type(response, mime.as_ptr());
                let headers = soup3_sys::soup_message_headers_new(soup3_sys::SOUP_MESSAGE_HEADERS_RESPONSE);
                soup3_sys::soup_message_headers_append(headers, c"Content-Type".as_ptr(), mime.as_ptr());
                if served.shared {
                    soup3_sys::soup_message_headers_append(
                        headers,
                        c"Access-Control-Allow-Origin".as_ptr(),
                        c"*".as_ptr(),
                    );
                }
                wk::webkit_uri_scheme_response_set_http_headers(response, headers);
                wk::webkit_uri_scheme_request_finish_with_response(request, response);
                g_object_unref(response.cast());
                g_object_unref(stream.cast());
            }
            None => {
                let error = glib_sys::g_error_new_literal(
                    wk::webkit_network_error_quark(),
                    wk::WEBKIT_NETWORK_ERROR_FILE_DOES_NOT_EXIST,
                    c"Not found".as_ptr(),
                );
                wk::webkit_uri_scheme_request_finish_error(request, error);
                glib_sys::g_error_free(error);
            }
        }
    }
}

/// Decides as a page starts loading, or is redirected, whether the blocker
/// applies to where it's going, before that page can make a request.
pub(crate) unsafe extern "C" fn page_loading(
    web_view: *mut wk::WebKitWebView,
    event: wk::WebKitLoadEvent,
    _: gpointer,
) {
    // Decided as a load starts or is redirected, for where it's going, and
    // again when it commits or ends, for where the page is: a load that
    // fails or turns into a download leaves the page it started from.
    if !matches!(
        event,
        wk::WEBKIT_LOAD_STARTED | wk::WEBKIT_LOAD_REDIRECTED | wk::WEBKIT_LOAD_COMMITTED | wk::WEBKIT_LOAD_FINISHED
    ) {
        return;
    }
    unsafe {
        let content =
            gobject_sys::g_object_get_data(web_view.cast(), crate::page::CONTENT_KEY.as_ptr()) as *const SharedContent;
        let Some(content) = content.as_ref() else { return };
        let uri = wk::webkit_web_view_get_uri(web_view);
        let uri = if uri.is_null() { String::new() } else { CStr::from_ptr(uri).to_string_lossy().into_owned() };
        let host = crate::url::host(&uri).unwrap_or_default();
        let manager = wk::webkit_web_view_get_user_content_manager(web_view);
        content.borrow_mut().apply_blocking(manager, &host);
    }
}
