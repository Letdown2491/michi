//! Extensions in the window: their background pages, the API calls that
//! reach tabs and windows, the toolbar buttons, and the popup.
//!
//! The popup is a page on a second native surface, shown in a popover
//! under the extension's button. Side panels are in `extension_panel`.
//!
//! Frames an extension puts in a page, such as a password manager's list of
//! logins, show the same way: on surfaces over the page, at the place of an
//! empty frame left in the page. Sites' content security policies would
//! block them in the page, as WebKit offers no way to exempt extensions.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton,
    ParentElement, Pixels, StatefulInteractiveElement, Styled, Window, WindowCompositionSurface, anchored, canvas,
    deferred, div, point, prelude::*, px, rgb, svg,
};
use michi_engine::{Frame, FrameSink, NewPage, Page, Reply};
use serde_json::{Value, json};

use super::extension_panel::Panel;
use super::{Browser, PageEvent, modifiers, share_clipboard};
use crate::extensions::host::{self, Host, Running, err, ok};
use crate::extensions::{self, Extension, ExtensionStore, SCHEME, page_scripts};
use crate::keys;
use crate::presenter::Presenter;
use crate::tabs::{Tab, TabSink};
use crate::theme::*;

/// The window Michi tells extensions about; it has only one.
const WINDOW_ID: i64 = 1;
/// How long a background that may sleep waits with nothing to do first.
const BACKGROUND_IDLE: std::time::Duration = std::time::Duration::from_secs(30);

/// How many extension frames can show over the page at once.
pub(super) const OVERLAY_SLOTS: usize = 3;

/// A surface over the page that shows one extension frame at a time.
pub(super) struct OverlaySlot {
    surface: Rc<WindowCompositionSurface>,
    presenter: Rc<RefCell<Presenter>>,
    /// The page it shows, for pointer input.
    pub page: Rc<RefCell<Option<Rc<Page>>>>,
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
    used_by: Option<String>,
}

impl OverlaySlot {
    pub fn new(surface: Rc<WindowCompositionSurface>, presenter: Rc<RefCell<Presenter>>) -> Self {
        Self { surface, presenter, page: Rc::default(), bounds: Rc::default(), used_by: None }
    }
}

/// An extension frame in a page, shown over it.
struct Overlay {
    host: String,
    /// The content script context that made it, and its page.
    owner: String,
    owner_page: u64,
    /// The origin of the page it's in, which its messages come from.
    origin: String,
    page: Rc<Page>,
    target: Rc<RefCell<Option<Rc<RefCell<Presenter>>>>>,
    /// Where the empty frame is, in CSS pixels of the page's viewport.
    rect: (f32, f32, f32, f32),
    shown: bool,
    slot: Option<usize>,
    /// Its page's context, once it has said hello.
    context: Option<String>,
    /// Messages for it from before then.
    pending: Vec<Value>,
}

/// Shows an overlay's frames while it has a surface, and lets them go
/// while it hasn't.
struct OverlaySink {
    target: Rc<RefCell<Option<Rc<RefCell<Presenter>>>>>,
}

impl FrameSink for OverlaySink {
    fn frame(&mut self, frame: Frame) {
        match self.target.borrow().as_ref() {
            Some(presenter) => presenter.borrow_mut().present(frame),
            None => {
                frame.rendered();
                frame.release();
            }
        }
    }
}

pub(super) struct Extensions {
    pub host: Host,
    /// What `michi-extension://` serves, by host.
    files: Rc<RefCell<HashMap<String, Rc<Extension>>>>,
    /// The message channels opened in the profile; the first is for
    /// extension pages, the rest for each extension's content scripts.
    channels: Vec<(String, Option<String>)>,
    channel_of: HashMap<String, String>,
    popup: Option<Popup>,
    surface: Rc<WindowCompositionSurface>,
    presenter: Rc<RefCell<Presenter>>,
    popup_page: Rc<RefCell<Option<Rc<Page>>>>,
    popup_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub popup_clicked: Rc<Cell<bool>>,
    pub panel: Panel,
    focus: FocusHandle,
    buttons: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    seen: HashMap<u64, Seen>,
    /// The tab extensions were last told is shown: those not allowed in
    /// private tabs, and those that are.
    active: Option<u64>,
    active_private: Option<u64>,
    /// The tab each extension with `activeTab` may see, since its button
    /// or shortcut was used there, and the origin the tab was on.
    active_grants: HashMap<String, (u64, String)>,
    /// Each popup's last size, so the next opens at it.
    popup_sizes: HashMap<String, (f32, f32)>,
    slots: Vec<OverlaySlot>,
    /// Extension frames in pages, by the ID their content script gave.
    overlays: HashMap<String, Overlay>,
    /// The small windows extensions opened, which show as tabs, by the
    /// window ID they were given.
    popup_windows: HashMap<i64, PopupWindow>,
    last_window: i64,
}

struct PopupWindow {
    host: String,
    tab: u64,
    /// The tab that was active when it opened, to go back to.
    from: u64,
}

#[derive(Clone)]
struct Seen {
    page: Option<u64>,
    url: String,
    title: String,
    loading: bool,
    private: bool,
}

struct Popup {
    host: String,
    page: Rc<Page>,
    size: (f32, f32),
    /// Whether it has said its size, so has something to show.
    ready: bool,
}

/// Takes a background page's frames and lets them go at once.
struct Discard;

impl FrameSink for Discard {
    fn frame(&mut self, frame: Frame) {
        frame.rendered();
        frame.release();
    }
}

impl Extensions {
    // Each is a part the window makes for extensions.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        surface: Rc<WindowCompositionSurface>,
        presenter: Rc<RefCell<Presenter>>,
        popup_page: Rc<RefCell<Option<Rc<Page>>>>,
        popup_bounds: Rc<Cell<Bounds<Pixels>>>,
        popup_clicked: Rc<Cell<bool>>,
        slots: Vec<OverlaySlot>,
        focus: FocusHandle,
        panel: Panel,
    ) -> Self {
        Self {
            panel,
            host: Host::default(),
            files: Rc::default(),
            // Extensions' page channel, then the date fields' (see
            // `date_picker`), then the frame watcher's (see `page_dialog`);
            // each extension's comes after.
            channels: vec![
                (extensions::PAGE_CHANNEL.into(), None),
                (michi_engine::FORMS_CHANNEL.into(), Some(michi_engine::FORMS_WORLD.into())),
                (michi_engine::FRAMES_CHANNEL.into(), Some(michi_engine::FRAMES_WORLD.into())),
            ],
            channel_of: HashMap::new(),
            popup: None,
            surface,
            presenter,
            popup_page,
            popup_bounds,
            popup_clicked,
            focus,
            buttons: Rc::default(),
            seen: HashMap::new(),
            active: None,
            active_private: None,
            active_grants: HashMap::new(),
            popup_sizes: HashMap::new(),
            slots,
            overlays: HashMap::new(),
            popup_windows: HashMap::new(),
            last_window: WINDOW_ID,
        }
    }

    pub fn presenter(&self) -> Rc<RefCell<Presenter>> {
        self.presenter.clone()
    }

    pub fn overlay_presenters(&self) -> Vec<Rc<RefCell<Presenter>>> {
        self.slots.iter().map(|s| s.presenter.clone()).collect()
    }

    pub fn focus_popup(&self, window: &mut Window, cx: &mut gpui::App) {
        if self.popup.is_some() {
            window.focus(&self.focus, cx);
        }
    }
}

fn str_arg(args: &[Value], index: usize) -> Option<&str> {
    args.get(index).and_then(Value::as_str)
}

fn arg(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Null)
}

/// A copy of what a context is, to use while the browser changes.
#[derive(Clone)]
struct Caller {
    id: String,
    host: String,
    page: u64,
    frame: i64,
    url: String,
    content: bool,
}

impl Browser {
    /// Sets up extensions: the scheme their files load from, the channel
    /// their pages talk through, and the installed ones.
    pub(super) fn start_extensions(&mut self, cx: &mut Context<Self>) {
        let files = self.ext.files.clone();
        self.engine.register_scheme(SCHEME, move |uri, trusted, from, private| {
            let rest = uri.strip_prefix(&format!("{SCHEME}://"))?;
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            let extension = files.borrow().get(host).cloned()?;
            // To a private page, one not allowed there isn't installed.
            if private && !extension.installed.private_tabs {
                return None;
            }
            extension.serve(path, trusted, from)
        });
        let events = self.events.clone();
        self.profile.on_script_message(move |page, channel, message, reply| {
            events.borrow_mut().push(PageEvent::Extension { page, channel, message, reply });
        });
        self.profile.offer_date_picker();
        self.profile.watch_frames();
        #[cfg(feature = "control")]
        if self.control.is_some() {
            self.profile.collect_page_problems();
        }
        self.profile.set_channels(&self.ext.channels);
        cx.observe_global::<ExtensionStore>(|browser, cx| browser.apply_extensions(cx)).detach();
        self.apply_extensions(cx);
        // Wakes only when an alarm is due or storage needs saving.
        let (waker, woken) = async_channel::bounded::<()>(1);
        self.ext.host.waker = Some(waker);
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(due) = this.update(cx, |browser, _| browser.ext.host.next_due()) else { break };
                match due {
                    Some(due) => {
                        let timer = cx.background_executor().timer(due);
                        futures::future::select(Box::pin(timer), Box::pin(woken.recv())).await;
                    }
                    None => {
                        if woken.recv().await.is_err() {
                            break;
                        }
                    }
                }
                let done = this.update(cx, |browser, _| {
                    browser.ext.host.ring_alarms();
                    browser.wake_backgrounds();
                    browser.ext.host.save_storage();
                });
                if done.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.on_app_quit(|browser, _| {
            browser.ext.host.save_storage();
            crate::store::finish_writes();
            async {}
        })
        .detach();
    }

    /// Starts and stops extensions to match the installed list.
    fn apply_extensions(&mut self, cx: &mut Context<Self>) {
        let list = extensions::get(cx).list.clone();
        let running: Vec<String> = self.ext.host.running.keys().cloned().collect();
        for host in running {
            let keep = list.iter().find(|i| i.host == host);
            let restart = keep.is_some_and(|i| self.ext.host.running[&host].extension.installed.version != i.version);
            if keep.is_none() || restart {
                self.stop_extension(&host, cx);
            }
        }
        for installed in &list {
            let loaded = match Extension::load(extensions::get(cx), installed) {
                Ok(extension) => Rc::new(extension),
                Err(error) => {
                    log::warn!("couldn't load {}: {error:#}", installed.name);
                    continue;
                }
            };
            self.ext.files.borrow_mut().insert(installed.host.clone(), loaded.clone());
            match self.ext.host.running.get_mut(&installed.host) {
                Some(running) => {
                    running.extension = loaded.clone();
                    // The sites it may read may have changed.
                    self.retrust_extension_pages(&loaded);
                }
                None => self.start_extension(loaded, cx),
            }
        }
        self.apply_extension_scripts();
        self.leave_private_pages();
        cx.notify();
    }

    /// Cuts extensions not allowed in private tabs off from the private
    /// pages open, where one may have been allowed until now. Their scripts
    /// there go as the pages next load, and can't reach them meanwhile.
    fn leave_private_pages(&mut self) {
        let pages: HashSet<u64> = self
            .tabs
            .iter()
            .filter(|tab| tab.is_private())
            .filter_map(|tab| tab.page.as_ref().map(|page| page.content_id()))
            .collect();
        let mut cut = Vec::new();
        for (host, running) in &self.ext.host.running {
            if !running.extension.installed.private_tabs {
                cut.extend(self.ext.host.contexts_where(host, |c| pages.contains(&c.page)));
            }
        }
        for context in cut {
            self.ext.host.drop_context(&context);
        }
        let tabs = &self.tabs;
        let running = &self.ext.host.running;
        self.ext.active_grants.retain(|host, (id, _)| {
            running.get(host).is_some_and(|r| r.extension.installed.private_tabs)
                || !tabs.iter().any(|t| t.id == *id && t.is_private())
        });
    }

    fn start_extension(&mut self, extension: Rc<Extension>, cx: &mut Context<Self>) {
        let host = extension.host().to_string();
        let channel = match self.ext.channel_of.get(&host) {
            Some(channel) => channel.clone(),
            None => {
                let channel = format!("michi{}", self.ext.channels.len());
                self.ext.channels.push((channel.clone(), Some(extensions::host_world(&host))));
                self.ext.channel_of.insert(host.clone(), channel.clone());
                self.profile.set_channels(&self.ext.channels);
                channel
            }
        };
        let data_dir = extensions::get(cx).data_dir(&host);
        let mut running = Running::new(extension.clone(), channel, data_dir);
        running.background = self.open_background(&extension);
        log::info!("started {} {}", extension.name, extension.installed.version);
        self.ext.host.running.insert(host, running);
    }

    /// Opens an extension's background page, if it has one.
    fn open_background(&self, extension: &Extension) -> Option<Rc<Page>> {
        let url = extension.background_url()?;
        match Page::new(&self.engine, &self.profile, 800, 600, Box::new(Discard)) {
            Ok(page) => {
                let page = Rc::new(page);
                // Never on screen, so it shouldn't draw; no one goes back in it.
                page.set_visible(false);
                page.without_page_cache();
                self.connect_extension_page(&page, extension);
                page.load_uri(&url);
                Some(page)
            }
            Err(error) => {
                log::warn!("couldn't start {}'s background: {error:#}", extension.name);
                None
            }
        }
    }

    /// Lets the backgrounds that may sleep do so after 30 seconds with
    /// nothing to do, as Firefox does, and while none of the extension's
    /// pages are open: its popup, its frames in pages, or its pages in tabs.
    /// The first event for one wakes it.
    pub(super) fn sleep_idle_backgrounds(&mut self) {
        let mut slept = false;
        let hosts: Vec<String> = self.ext.host.running.keys().cloned().collect();
        for host in hosts {
            let running = &self.ext.host.running[&host];
            let Some(page) = running.background.as_ref().map(|p| p.content_id()) else { continue };
            let own = format!("{}/", running.extension.origin());
            let open = self.ext.popup.as_ref().is_some_and(|p| p.host == host)
                || self.ext.panel.is_open_for(&host)
                || self.ext.overlays.values().any(|o| o.host == host)
                || self.tabs.iter().any(|t| t.uri.starts_with(&own));
            let idle = running.background_loaded
                && running.extension.background_may_sleep()
                && running.last_active.elapsed() >= BACKGROUND_IDLE;
            if open || !idle || !self.ext.host.sleep(&host, page) {
                continue;
            }
            let running = self.ext.host.running.get_mut(&host).expect("still running");
            running.background = None;
            running.background_loaded = false;
            running.asleep = true;
            log::info!("{}'s background is asleep", running.extension.name);
            slept = true;
        }
        if slept {
            // End the process now, rather than keep it cached.
            self.profile.end_idle_processes();
        }
    }

    /// Wakes the sleeping backgrounds that have events waiting.
    pub(super) fn wake_backgrounds(&mut self) {
        for host in self.ext.host.take_wake_requests() {
            self.wake_background(&host);
        }
    }

    /// Wakes an extension's background if it's asleep, so its pages can
    /// open in its process and its events reach it.
    pub(super) fn wake_background(&mut self, host: &str) {
        let Some(running) = self.ext.host.running.get(host) else { return };
        if !running.asleep {
            return;
        }
        let extension = running.extension.clone();
        let page = self.open_background(&extension);
        let running = self.ext.host.running.get_mut(host).expect("still running");
        running.asleep = false;
        running.last_active = std::time::Instant::now();
        running.background = page;
        log::info!("waking {}'s background", extension.name);
    }

    /// Starts again the backgrounds whose process died, a few times, so an
    /// extension doesn't stay broken until Michi restarts.
    pub(super) fn restart_crashed_backgrounds(&mut self) {
        let mut crashed = Vec::new();
        for running in self.ext.host.running.values_mut() {
            let Some(page) = &running.background else { continue };
            if !page.take_crashed() {
                continue;
            }
            if running.restarts >= 3 {
                log::warn!("{}'s background keeps stopping, so it stays stopped", running.extension.name);
                continue;
            }
            running.restarts += 1;
            running.background_loaded = false;
            crashed.push((page.clone(), running.extension.clone()));
        }
        for (page, extension) in crashed {
            log::info!("restarting {}'s background", extension.name);
            self.ext.host.drop_page(page.content_id());
            if let Some(url) = extension.background_url() {
                Self::trust_extension_page(&page, &extension);
                page.load_uri(&url);
            }
        }
    }

    fn stop_extension(&mut self, host: &str, cx: &mut Context<Self>) {
        if self.ext.popup.as_ref().is_some_and(|p| p.host == host) {
            self.close_popup(cx);
        }
        self.forget_panel(host, cx);
        self.ext.host.stop(host);
        self.ext.files.borrow_mut().remove(host);
    }

    /// Trusts a page as the extension's while it shows the extension's
    /// pages: it may load all their files, and read the sites the
    /// extension may without their consent.
    fn trust_extension_page(page: &Page, extension: &Extension) {
        let patterns = extension.cors_patterns();
        let patterns: Vec<&str> = patterns.iter().map(String::as_str).collect();
        page.trust(&extension.origin(), &patterns);
    }

    /// Trusts the extension's open pages again, with what it may read now.
    fn retrust_extension_pages(&self, extension: &Extension) {
        let host = extension.host();
        let own = format!("{}/", extension.origin());
        let pages = self
            .ext
            .host
            .running
            .get(host)
            .and_then(|r| r.background.clone())
            .into_iter()
            .chain(self.ext.popup.iter().filter(|p| p.host == host).map(|p| p.page.clone()))
            .chain(self.ext.panel.page().filter(|_| self.ext.panel.is_open_for(host)))
            .chain(self.ext.overlays.values().filter(|o| o.host == host).map(|o| o.page.clone()))
            .chain(self.tabs.iter().filter(|t| t.uri.starts_with(&own)).filter_map(|t| t.page.clone()));
        for page in pages {
            if page.uri().is_some_and(|uri| uri.starts_with(&own)) {
                Self::trust_extension_page(&page, extension);
            }
        }
    }

    /// Gives a page of an extension's own what it needs: trust, and opening
    /// windows as tabs. For pages that aren't tabs, which have their own.
    pub(super) fn connect_extension_page(&self, page: &Page, extension: &Extension) {
        Self::trust_extension_page(page, extension);
        let engine = self.engine.clone();
        let presenter = self.presenter.clone();
        let page_size = self.page_size.clone();
        let scale = self.scale.clone();
        let events = self.events.clone();
        let origin = extension.origin();
        let patterns = extension.cors_patterns();
        page.on_new_page(move |request: &NewPage| {
            let shown = Rc::new(Cell::new(false));
            let sink = TabSink { presenter: presenter.clone(), shown: shown.clone() };
            let (width, height) = page_size.get();
            match request.create(&engine, width, height, Box::new(sink)) {
                Ok(page) => {
                    page.set_scale(scale.get());
                    // A window it opens on its own pages is its own too,
                    // until it leaves them.
                    page.trust(&origin, &patterns.iter().map(String::as_str).collect::<Vec<_>>());
                    events.borrow_mut().push(PageEvent::Opened { page, shown, opener: u64::MAX, private: None });
                }
                Err(error) => log::warn!("couldn't open a new tab: {error:#}"),
            }
        });
        let events = self.events.clone();
        page.on_open_link(move |uri, switch| {
            events.borrow_mut().push(PageEvent::OpenLink { uri: uri.to_string(), opener: u64::MAX, switch });
        });
    }

    fn apply_extension_scripts(&self) {
        let (mut scripts, mut private, mut worlds) = (Vec::new(), Vec::new(), Vec::new());
        for running in self.ext.host.running.values() {
            let own = page_scripts(&running.extension, &running.channel, &running.token);
            if running.extension.installed.private_tabs {
                private.extend(own.iter().cloned());
                worlds.push(extensions::host_world(running.extension.host()));
            }
            scripts.extend(own);
        }
        self.profile.set_scripts(&scripts);
        self.profile.set_private_scripts(&private, &worlds);
    }

    fn ext_tab_id(id: u64) -> i64 {
        id as i64 + 1
    }

    fn tab_by_ext_id(&self, id: i64, viewer: &Extension) -> Option<&Tab> {
        self.ext_tabs(viewer).find(|t| Self::ext_tab_id(t.id) == id)
    }

    /// Whether a tab exists for the extension: a private one doesn't,
    /// unless the extension is allowed in private tabs.
    fn knows_tab(extension: &Extension, tab: &Tab) -> bool {
        !tab.is_private() || extension.installed.private_tabs
    }

    /// The tabs an extension knows of.
    fn ext_tabs(&self, viewer: &Extension) -> impl Iterator<Item = &Tab> {
        let private = viewer.installed.private_tabs;
        self.tabs.iter().filter(move |tab| private || !tab.is_private())
    }

    /// The tab shown, for an extension that means the current one.
    fn ext_active(&self, viewer: &Extension) -> Option<u64> {
        self.tab(self.active).filter(|tab| Self::knows_tab(viewer, tab)).map(|tab| tab.id)
    }

    /// Whether the tab shown is one the extension mustn't know of. Its
    /// button and shortcuts are off meanwhile, as using one would tell it
    /// about the tab.
    fn off_here(&self, extension: &Extension) -> bool {
        self.tab(self.active).is_some_and(|tab| !Self::knows_tab(extension, tab))
    }

    fn tab_for_page(&self, page: u64) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.page.as_ref().is_some_and(|p| p.content_id() == page))
    }

    /// The tab `page` shows in: its own, or for an extension frame Michi
    /// draws over a page, that page's, as for a frame inside it.
    fn tab_holding(&self, page: u64) -> Option<&Tab> {
        self.tab_for_page(page).or_else(|| {
            let overlay = self.ext.overlays.values().find(|o| o.page.content_id() == page)?;
            self.tab_for_page(overlay.owner_page)
        })
    }

    /// Whether `page` is one Michi has open: a tab, a popup, an extension
    /// frame or a background page.
    fn page_is_live(&self, page: u64) -> bool {
        self.tab_for_page(page).is_some()
            || self.ext.popup.as_ref().is_some_and(|p| p.page.content_id() == page)
            || self.ext.panel.shows(page)
            || self.ext.overlays.values().any(|o| o.page.content_id() == page)
            || self.ext.host.running.values().any(|r| r.background.as_ref().is_some_and(|b| b.content_id() == page))
    }

    /// Whether the extension may see the tab's address and title: with the
    /// `tabs` permission, access to its site, or `activeTab` after its
    /// button or shortcut was used there.
    fn can_see_tab(&self, extension: &Extension, tab: &Tab) -> bool {
        Self::knows_tab(extension, tab)
            && (extension.has_permission("tabs")
                || extension.may_access(&tab.uri)
                || extension.has_permission("activeTab")
                    && self.ext.active_grants.get(extension.host()).is_some_and(|(id, origin)| {
                        *id == tab.id && michi_engine::url::origin(&tab.uri).as_deref() == Some(origin.as_str())
                    }))
    }

    /// The extension's button or shortcut was used: with `activeTab`, it
    /// may see the active tab until the tab leaves its site.
    fn grant_active_tab(&mut self, host: &str) {
        let Some(extension) = self.ext.host.running.get(host).map(|r| r.extension.clone()) else { return };
        if let Some(tab) = self.tab(self.active).filter(|tab| Self::knows_tab(&extension, tab))
            && let Some(origin) = michi_engine::url::origin(&tab.uri)
        {
            self.ext.active_grants.insert(host.to_string(), (tab.id, origin));
        }
    }

    /// A tab as an extension sees it: without its address and title when
    /// it may not see them.
    fn tab_json(&self, tab: &Tab, viewer: &Extension) -> Value {
        let index = self.ext_tabs(viewer).position(|t| t.id == tab.id).unwrap_or(0);
        let active = tab.id == self.active;
        let (width, height) = self.page_size.get();
        let mut value = json!({
            "id": Self::ext_tab_id(tab.id),
            "index": index,
            "windowId": self.window_of(tab.id),
            "active": active,
            "highlighted": active,
            "selected": active,
            "pinned": tab.pinned.is_some(),
            "incognito": tab.is_private(),
            "discarded": tab.page.is_none(),
            "autoDiscardable": true,
            "audible": false,
            "mutedInfo": { "muted": false },
            "status": if tab.loading { "loading" } else { "complete" },
            "url": tab.uri,
            "title": tab.title.to_string(),
            "width": width,
            "height": height,
            "lastAccessed": host::now_ms(),
        });
        if !self.can_see_tab(viewer, tab)
            && let Some(object) = value.as_object_mut()
        {
            object.remove("url");
            object.remove("title");
        }
        value
    }

    /// The window extensions are told a tab is in.
    fn window_of(&self, tab: u64) -> i64 {
        self.ext.popup_windows.iter().find(|(_, w)| w.tab == tab).map_or(WINDOW_ID, |(id, _)| *id)
    }

    /// A small window an extension opened, as long as its tab is.
    fn popup_window_json(&self, id: i64, viewer: &Extension) -> Option<Value> {
        let tab = self.tab(self.ext.popup_windows.get(&id)?.tab)?;
        let (width, height) = self.page_size.get();
        Some(json!({
            "id": id, "focused": tab.id == self.active, "top": 0, "left": 0, "width": width, "height": height,
            "incognito": false, "type": "popup", "state": "normal", "alwaysOnTop": false,
            "tabs": [self.tab_json(tab, viewer)],
        }))
    }

    fn window_json(&self, populate: bool, viewer: &Extension) -> Value {
        let (width, height) = self.page_size.get();
        let mut window = json!({
            "id": WINDOW_ID, "focused": true, "top": 0, "left": 0, "width": width, "height": height,
            "incognito": false, "type": "normal", "state": "normal", "alwaysOnTop": false,
        });
        if populate {
            window["tabs"] = Value::Array(self.ext_tabs(viewer).map(|t| self.tab_json(t, viewer)).collect());
        }
        window
    }

    fn sender(&self, caller: &Caller) -> Value {
        let Some(running) = self.ext.host.running.get(&caller.host) else { return Value::Null };
        let mut sender = json!({
            "id": running.extension.installed.id,
            "url": caller.url,
            "frameId": caller.frame,
            "documentLifecycle": "active",
            "envType": if caller.content { "content_child" } else { "addon_child" },
        });
        if let Some(origin) = michi_engine::url::origin(&caller.url) {
            sender["origin"] = json!(origin);
        }
        if let Some(tab) = self.tab_holding(caller.page) {
            sender["tab"] = self.tab_json(tab, &running.extension);
            // It's in the page, so it knows.
            sender["tab"]["url"] = json!(tab.uri);
            sender["tab"]["title"] = json!(tab.title.to_string());
        }
        sender
    }

    /// A script message from an extension's page or content scripts.
    pub(super) fn extension_message(
        &mut self,
        page: u64,
        channel: usize,
        message: String,
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(message) = serde_json::from_str::<Value>(&message) else { return err(reply, "unreadable message") };
        let content = channel != 0;
        let host = if content {
            let Some((name, _)) = self.ext.channels.get(channel) else { return err(reply, "unknown channel") };
            self.ext.host.running_for_channel(name)
        } else {
            self.ext.host.running_for_token(message["t"].as_str().unwrap_or(""))
        };
        let Some(host) = host.map(str::to_string) else { return err(reply, "not an extension") };
        // One turned off in private tabs may still have scripts in a page.
        let known = self.ext.host.running.get(&host).zip(self.tab_holding(page));
        if known.is_some_and(|(running, tab)| !Self::knows_tab(&running.extension, tab)) {
            return err(reply, "not allowed in private tabs");
        }
        let context = message["c"].as_str().unwrap_or("").to_string();
        let call = message["call"].as_str().unwrap_or("").to_string();
        let args: Vec<Value> = message["args"].as_array().cloned().unwrap_or_default();
        if context.is_empty() {
            return err(reply, "no context");
        }
        if call == "hello" {
            // Only pages Michi has: not one already closed, whose address
            // another page may get.
            if !self.page_is_live(page) {
                return err(reply, "the page has closed");
            }
            let info = arg(&args, 0);
            let url = info["url"].as_str().unwrap_or("").to_string();
            let top = info["top"].as_bool().unwrap_or(true);
            let frame = self.ext.host.hello(&context, &host, page, content, url, top);
            let background = self.ext.host.running.get(&host).and_then(|r| r.background.as_ref());
            if !content && top && background.is_some_and(|b| b.content_id() == page) && self.ext.host.has_dormant(&host)
            {
                self.ext.host.mark_starting(&context);
            }
            let overlay = !content && top && self.attach_overlay(page, &context);
            return ok(reply, json!({ "frameId": frame, "overlay": overlay }));
        }
        let Some(found) = self.ext.host.contexts.get(&context) else { return err(reply, "say hello first") };
        if found.host != host || found.page != page {
            return err(reply, "wrong context");
        }
        let caller = Caller {
            id: context.clone(),
            host: host.clone(),
            page,
            frame: found.frame,
            url: found.url.clone(),
            content,
        };
        let top = found.top;
        if !content {
            self.ext.host.touch(&host);
        }
        if call != "poll" {
            log::trace!("{host} {} {call}", if content { "content" } else { "page" });
        }
        // Content scripts run in pages that may be hostile, so they get
        // only what content scripts get elsewhere; the rest is for the
        // extension's own pages.
        if content && !content_may_call(&call) {
            log::info!("refused {call} from a content script of {host}");
            return err(reply, format!("{call} isn't available to content scripts"));
        }
        match call.as_str() {
            "poll" => self.ext.host.poll(&context, reply),
            "listen" => {
                self.ext.host.listen(&context, str_arg(&args, 0).unwrap_or(""));
                ok(reply, Value::Null);
            }
            "bye" => {
                self.ext.host.drop_context(&context);
                ok(reply, Value::Null);
            }
            "respond" => {
                self.ext.host.respond(&context, &arg(&args, 0));
                ok(reply, Value::Null);
            }
            "portPost" => {
                let details = arg(&args, 0);
                self.ext.host.port_post(&context, details["port"].as_str().unwrap_or(""), details["msg"].clone());
                ok(reply, Value::Null);
            }
            "portClose" => {
                let details = arg(&args, 0);
                self.ext.host.close_port(details["port"].as_str().unwrap_or(""), Some(&context));
                ok(reply, Value::Null);
            }
            "connect" => {
                let details = arg(&args, 0);
                let targets = self.message_targets(&caller, &details["target"]);
                let sender = self.sender(&caller);
                let port = details["port"].as_str().unwrap_or("").to_string();
                let name = details["name"].as_str().unwrap_or("").to_string();
                self.ext.host.connect(&context, &port, &name, targets, sender);
                ok(reply, Value::Null);
            }
            "loaded" => {
                ok(reply, Value::Null);
                self.background_loaded(&caller, top, cx);
            }
            "size" => {
                ok(reply, Value::Null);
                let size = arg(&args, 0);
                if let Some(popup) = &mut self.ext.popup
                    && popup.page.content_id() == page
                    && top
                {
                    let width = size["width"].as_f64().unwrap_or(360.).clamp(40., 800.) as f32;
                    let height = size["height"].as_f64().unwrap_or(200.).clamp(30., 600.) as f32;
                    self.ext.popup_sizes.insert(popup.host.clone(), (width, height));
                    if !popup.ready {
                        popup.ready = true;
                        cx.notify();
                    }
                    if (width, height) != popup.size {
                        popup.size = (width, height);
                        popup.page.resize(width as i32, height as i32);
                        cx.notify();
                    }
                }
            }
            "frameOpen" | "framePost" | "frameRect" | "frameClose" if content && top => {
                let details = arg(&args, 0);
                match self.overlay_call(&caller, &call, &details, cx) {
                    Ok(()) => ok(reply, Value::Null),
                    Err(message) => err(reply, message),
                }
            }
            "frameReply" => {
                ok(reply, Value::Null);
                let data = arg(&args, 0);
                if let Some(overlay) =
                    self.ext.overlays.values().find(|o| o.page.content_id() == page && o.host == host)
                {
                    let event = json!({ "e": "frameMessage", "data": data, "origin": format!("{SCHEME}://{host}") });
                    let owner = overlay.owner.clone();
                    self.ext.host.deliver(&owner, event);
                }
            }
            "closePage" => {
                ok(reply, Value::Null);
                if self.ext.popup.as_ref().is_some_and(|p| p.page.content_id() == page) {
                    self.close_popup(cx);
                } else if self.ext.panel.shows(page) {
                    self.close_panel(cx);
                } else if let Some(id) = self.tab_for_page(page).map(|t| t.id) {
                    self.close(id, window, cx);
                }
            }
            _ => self.extension_call(&caller, &call, &args, reply, window, cx),
        }
    }

    /// An overlay's page has said hello: it gets the messages sent before.
    fn attach_overlay(&mut self, page: u64, context: &str) -> bool {
        let Some(overlay) = self.ext.overlays.values_mut().find(|o| o.page.content_id() == page) else { return false };
        overlay.context = Some(context.to_string());
        let pending = std::mem::take(&mut overlay.pending);
        for event in pending {
            self.ext.host.deliver(context, event);
        }
        true
    }

    /// A content script's call about a frame it put in its page.
    fn overlay_call(
        &mut self,
        caller: &Caller,
        call: &str,
        details: &Value,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let id = details["id"].as_str().ok_or("no frame")?.to_string();
        if let Some(overlay) = self.ext.overlays.get(&id)
            && overlay.owner != caller.id
        {
            return Err("not your frame".into());
        }
        match call {
            "frameOpen" => {
                let url = details["url"].as_str().unwrap_or("");
                if !url.starts_with(&format!("{SCHEME}://{}/", caller.host)) {
                    return Err("not the extension's page".into());
                }
                if let Some(overlay) = self.ext.overlays.get(&id) {
                    overlay.page.load_uri(url);
                    return Ok(());
                }
                self.wake_background(&caller.host);
                let running = self.ext.host.running.get(&caller.host).ok_or("not running")?;
                let background = running.background.clone().ok_or("no background page")?;
                let extension = running.extension.clone();
                let target: Rc<RefCell<Option<Rc<RefCell<Presenter>>>>> = Rc::default();
                let sink = OverlaySink { target: target.clone() };
                let page = background.new_related(&self.engine, 300, 100, Box::new(sink)).map_err(|e| e.to_string())?;
                let page = Rc::new(page);
                // Drawn only while it has a place on screen.
                page.set_visible(false);
                page.without_page_cache();
                page.set_transparent();
                page.set_scale(self.scale.get());
                if let Some(owner) = self.tab_for_page(caller.page).and_then(|t| t.page.clone()) {
                    page.set_zoom(owner.zoom());
                }
                self.connect_extension_page(&page, &extension);
                page.load_uri(url);
                self.ext.overlays.insert(
                    id,
                    Overlay {
                        host: caller.host.clone(),
                        owner: caller.id.clone(),
                        owner_page: caller.page,
                        origin: michi_engine::url::origin(&caller.url).unwrap_or_default(),
                        page,
                        target,
                        rect: (0., 0., 0., 0.),
                        shown: false,
                        slot: None,
                        context: None,
                        pending: Vec::new(),
                    },
                );
            }
            "framePost" => {
                let overlay = self.ext.overlays.get_mut(&id).ok_or("no such frame")?;
                let event = json!({ "e": "frameMessage", "data": details["data"], "origin": overlay.origin });
                match overlay.context.clone() {
                    Some(context) => self.ext.host.deliver(&context, event),
                    None => overlay.pending.push(event),
                }
            }
            "frameRect" => {
                let overlay = self.ext.overlays.get_mut(&id).ok_or("no such frame")?;
                let number = |key: &str| details[key].as_f64().unwrap_or(0.) as f32;
                let rect = (number("x"), number("y"), number("width"), number("height"));
                let shown = details["shown"].as_bool().unwrap_or(false);
                if shown && (rect.2, rect.3) != (overlay.rect.2, overlay.rect.3) {
                    let zoom = overlay.page.zoom() as f32;
                    overlay.page.resize((rect.2 * zoom).round() as i32, (rect.3 * zoom).round() as i32);
                }
                if shown {
                    overlay.rect = rect;
                }
                overlay.shown = shown;
                cx.notify();
            }
            "frameClose" => {
                self.remove_overlay(&id);
                cx.notify();
            }
            _ => {}
        }
        Ok(())
    }

    fn remove_overlay(&mut self, id: &str) {
        let Some(overlay) = self.ext.overlays.remove(id) else { return };
        if let Some(slot) = overlay.slot {
            self.release_slot(slot, &overlay);
        }
        self.ext.host.drop_page(overlay.page.content_id());
    }

    fn release_slot(&mut self, index: usize, overlay: &Overlay) {
        let slot = &mut self.ext.slots[index];
        slot.used_by = None;
        *slot.page.borrow_mut() = None;
        *overlay.target.borrow_mut() = None;
        overlay.page.set_visible(false);
        slot.presenter.borrow_mut().set_hidden(true);
        if let Ok(platform) = slot.surface.platform_surface() {
            platform.set_visible(false).ok();
        }
    }

    /// Frames whose page has gone go too.
    pub(super) fn prune_overlays(&mut self) {
        let gone: Vec<String> = self
            .ext
            .overlays
            .iter()
            .filter(|(_, o)| !self.ext.host.contexts.contains_key(&o.owner))
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.remove_overlay(&id);
        }
    }

    /// The extension frames showing in the current page, over it.
    pub(super) fn render_overlays(&mut self, window: &mut Window) -> Vec<AnyElement> {
        let Some(current) = self.current.borrow().clone() else {
            self.hide_overlays(None);
            return Vec::new();
        };
        let area = self.page_bounds.get();
        let zoom = current.zoom() as f32;
        let (width, height) = (f32::from(area.size.width), f32::from(area.size.height));
        // Shown only whole, as a surface can't be cut to the page's edges.
        let wanted: HashSet<String> = self
            .ext
            .overlays
            .iter()
            .filter(|(_, o)| {
                let (x, y, w, h) = (o.rect.0 * zoom, o.rect.1 * zoom, o.rect.2 * zoom, o.rect.3 * zoom);
                o.owner_page == current.content_id()
                    && o.shown
                    && x >= -1.
                    && y >= -1.
                    && x + w <= width + 1.
                    && y + h <= height + 1.
            })
            .map(|(id, _)| id.clone())
            .collect();
        self.hide_overlays(Some(&wanted));
        let scale = window.scale_factor();
        let mut elements = Vec::new();
        for id in wanted {
            let slot = match self.ext.overlays[&id].slot {
                Some(slot) => slot,
                None => {
                    let Some(free) = self.ext.slots.iter().position(|s| s.used_by.is_none()) else { continue };
                    let overlay = self.ext.overlays.get_mut(&id).expect("wanted overlays exist");
                    overlay.slot = Some(free);
                    let slot = &mut self.ext.slots[free];
                    slot.used_by = Some(id.clone());
                    *slot.page.borrow_mut() = Some(overlay.page.clone());
                    *overlay.target.borrow_mut() = Some(slot.presenter.clone());
                    slot.presenter.borrow_mut().set_hidden(false);
                    // Draws, now that its frames have somewhere to go.
                    overlay.page.set_visible(true);
                    free
                }
            };
            let overlay = &self.ext.overlays[&id];
            let (x, y, w, h) =
                (overlay.rect.0 * zoom, overlay.rect.1 * zoom, overlay.rect.2 * zoom, overlay.rect.3 * zoom);
            let surface = self.ext.slots[slot].surface.clone();
            let bounds_cell = self.ext.slots[slot].bounds.clone();
            let area_canvas = canvas(
                move |bounds, _, _| {
                    if let Ok(platform) = surface.platform_surface() {
                        platform.set_bounds(bounds.to_device_pixels(scale)).ok();
                        platform.set_visible(true).ok();
                    }
                    bounds_cell.set(bounds);
                },
                |_, _, _, _| {},
            )
            .w(px(w))
            .h(px(h));
            elements.push(
                deferred(anchored().position(point(area.origin.x + px(x), area.origin.y + px(y))).child(area_canvas))
                    .with_priority(1)
                    .into_any_element(),
            );
        }
        elements
    }

    /// Gives back the surfaces of overlays that aren't `wanted`.
    fn hide_overlays(&mut self, wanted: Option<&HashSet<String>>) {
        let unwanted: Vec<(String, usize)> = self
            .ext
            .overlays
            .iter()
            .filter(|(id, _)| !wanted.is_some_and(|w| w.contains(*id)))
            .filter_map(|(id, o)| o.slot.map(|slot| (id.clone(), slot)))
            .collect();
        for (id, slot) in unwanted {
            if let Some(mut overlay) = self.ext.overlays.remove(&id) {
                overlay.slot = None;
                self.release_slot(slot, &overlay);
                self.ext.overlays.insert(id, overlay);
            }
        }
    }

    /// The background page has loaded: tell it why it started.
    fn background_loaded(&mut self, caller: &Caller, top: bool, cx: &mut Context<Self>) {
        let Some(running) = self.ext.host.running.get_mut(&caller.host) else { return };
        let is_background = running.background.as_ref().is_some_and(|p| p.content_id() == caller.page);
        if !is_background || !top || running.background_loaded {
            return;
        }
        running.background_loaded = true;
        // Woken from sleep: it carries on where the sleeping one left off.
        if self.ext.host.adopt_dormant(&caller.host, &caller.id) {
            return;
        }
        let Some(running) = self.ext.host.running.get(&caller.host) else { return };
        let welcomed = running.extension.installed.welcomed;
        if welcomed {
            self.ext.host.fire(&caller.host, "runtime.onStartup", json!([]));
        } else {
            self.ext.host.fire(
                &caller.host,
                "runtime.onInstalled",
                json!([{ "reason": "install", "temporary": false }]),
            );
            let host = caller.host.clone();
            extensions::update(cx, |store| store.change(&host, |e| e.welcomed = true));
        }
    }

    /// The page in a tab the extension knows of.
    fn known_page(&self, host: &str, tab: i64) -> Option<u64> {
        let extension = &self.ext.host.running.get(host)?.extension;
        self.tab_by_ext_id(tab, extension)?.page.as_ref().map(|p| p.content_id())
    }

    /// Who a message or port reaches: the extension's own pages, or the
    /// frames of a tab.
    fn message_targets(&self, caller: &Caller, target: &Value) -> Vec<String> {
        match target["tabId"].as_i64() {
            Some(tab) => {
                let Some(page) = self.known_page(&caller.host, tab) else {
                    return Vec::new();
                };
                let frame = target["frameId"].as_i64();
                self.ext.host.contexts_where(&caller.host, |c| c.page == page && frame.is_none_or(|f| c.frame == f))
            }
            None => self
                .ext
                .host
                .contexts_where(&caller.host, |c| !c.content)
                .into_iter()
                .filter(|id| *id != caller.id)
                .collect(),
        }
    }

    fn extension_call(
        &mut self,
        caller: &Caller,
        call: &str,
        args: &[Value],
        reply: Reply,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(extension) = self.ext.host.running.get(&caller.host).map(|r| r.extension.clone()) else {
            return err(reply, "the extension isn't running");
        };
        let host = caller.host.clone();
        match call {
            _ if call.starts_with("storage.") => match self.ext.host.storage(&host, call, args) {
                Ok(value) => ok(reply, value),
                Err(error) => err(reply, error),
            },
            _ if call.starts_with("alarms.") => match self.ext.host.alarms(&host, call, args) {
                Ok(value) => ok(reply, value),
                Err(error) => err(reply, error),
            },
            "runtime.sendMessage" => {
                let targets = self.message_targets(caller, &Value::Null);
                let sender = self.sender(caller);
                self.ext.host.send_message(targets, arg(args, 0), sender, reply);
            }
            "tabs.sendMessage" => {
                let Some(tab) = args.first().and_then(Value::as_i64) else {
                    return err(reply, "tabs.sendMessage needs a tab");
                };
                let mut target = json!({ "tabId": tab });
                if let Some(frame) = args.get(2).and_then(|o| o["frameId"].as_i64()) {
                    target["frameId"] = json!(frame);
                }
                let targets = self.message_targets(caller, &target);
                let sender = self.sender(caller);
                self.ext.host.send_message(targets, arg(args, 1), sender, reply);
            }
            "runtime.openOptionsPage" => match extension.options_page() {
                Some(url) => {
                    self.extension_open_tab(&url, true, None, &extension, window, cx);
                    ok(reply, Value::Null);
                }
                None => err(reply, "this extension has no options page"),
            },
            "runtime.reload" => {
                ok(reply, Value::Null);
                self.stop_extension(&host, cx);
                self.apply_extensions(cx);
            }
            "i18n.getAcceptLanguages" => {
                let lang = extensions::ui_language();
                let short = lang.split('-').next().unwrap_or("en").to_string();
                ok(reply, json!([lang, short]));
            }
            "tabs.query" => {
                let query = arg(args, 0);
                let found: Vec<Value> = self
                    .ext_tabs(&extension)
                    .filter(|t| self.tab_matches(t, &query, &extension))
                    .map(|t| self.tab_json(t, &extension))
                    .collect();
                ok(reply, Value::Array(found));
            }
            "tabs.get" => {
                match args.first().and_then(Value::as_i64).and_then(|id| self.tab_by_ext_id(id, &extension)) {
                    Some(tab) => ok(reply, self.tab_json(tab, &extension)),
                    None => err(reply, "No tab with that id"),
                }
            }
            "tabs.getCurrent" => {
                let tab = self.tab_holding(caller.page).map(|t| self.tab_json(t, &extension)).unwrap_or(Value::Null);
                ok(reply, tab);
            }
            "tabs.create" => {
                let details = arg(args, 0);
                let url = match details["url"].as_str().map(|u| openable(u, &extension)).transpose() {
                    Ok(url) => url,
                    Err(error) => return err(reply, error),
                };
                let active = details["active"].as_bool().or(details["selected"].as_bool()).unwrap_or(true);
                let opener = details["openerTabId"].as_i64();
                let beside = opener.and_then(|id| self.tab_by_ext_id(id, &extension)).map(|t| t.id);
                match self.extension_open_tab(url.as_deref().unwrap_or(""), active, beside, &extension, window, cx) {
                    Some(id) => {
                        let tab = self.tab(id).map(|t| self.tab_json(t, &extension)).unwrap_or(Value::Null);
                        ok(reply, tab);
                    }
                    None => err(reply, "couldn't open a tab"),
                }
            }
            "tabs.duplicate" => {
                let from = args.first().and_then(Value::as_i64).and_then(|id| self.tab_by_ext_id(id, &extension));
                let from = from.map(|t| (t.id, t.uri.clone()));
                match from.and_then(|(id, url)| self.extension_open_tab(&url, true, Some(id), &extension, window, cx)) {
                    Some(id) => {
                        let tab = self.tab(id).map(|t| self.tab_json(t, &extension)).unwrap_or(Value::Null);
                        ok(reply, tab);
                    }
                    None => err(reply, "No tab with that id"),
                }
            }
            "tabs.update" => {
                let id = match args.first().and_then(Value::as_i64) {
                    Some(id) => self.tab_by_ext_id(id, &extension).map(|t| t.id),
                    None => self.ext_active(&extension),
                };
                let Some(id) = id else { return err(reply, "No tab with that id") };
                let details = arg(args, 1);
                if details["active"].as_bool() == Some(true) || details["selected"].as_bool() == Some(true) {
                    self.activate_behind(id, window, cx);
                }
                if let Some(url) = details["url"].as_str() {
                    let url = match openable(url, &extension) {
                        Ok(url) => url,
                        Err(error) => return err(reply, error),
                    };
                    self.open_page(id, cx);
                    if let Some(page) = self.tab(id).and_then(|t| t.page.clone()) {
                        // Its own pages only: not another extension's.
                        if url.starts_with(&format!("{}/", extension.origin())) {
                            Self::trust_extension_page(&page, &extension);
                        }
                        page.load_uri(&url);
                    }
                    if let Some(tab) = self.tab_mut(id) {
                        tab.uri = url;
                    }
                }
                cx.notify();
                let tab = self.tab(id).map(|t| self.tab_json(t, &extension)).unwrap_or(Value::Null);
                ok(reply, tab);
            }
            "tabs.remove" => {
                let ids: Vec<u64> = arg(args, 0)
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_i64)
                    .filter_map(|id| self.tab_by_ext_id(id, &extension).map(|t| t.id))
                    .collect();
                for id in ids {
                    self.close(id, window, cx);
                }
                ok(reply, Value::Null);
            }
            "tabs.reload" => {
                let id = match args.first().and_then(Value::as_i64) {
                    Some(id) => match self.tab_by_ext_id(id, &extension) {
                        Some(tab) => tab.id,
                        None => return err(reply, "No tab with that id"),
                    },
                    None => match self.ext_active(&extension) {
                        Some(id) => id,
                        None => return err(reply, "No tab with that id"),
                    },
                };
                if let Some(page) = self.tab(id).and_then(|t| t.page.clone()) {
                    page.reload();
                }
                ok(reply, Value::Null);
            }
            "windows.get" => {
                let populate = args.get(1).and_then(|o| o["populate"].as_bool()).unwrap_or(false);
                match args.first().and_then(Value::as_i64) {
                    Some(id) if id != WINDOW_ID && id != -2 => match self.popup_window_json(id, &extension) {
                        Some(window) => ok(reply, window),
                        None => err(reply, "No window with that id"),
                    },
                    _ => ok(reply, self.window_json(populate, &extension)),
                }
            }
            "windows.getAll" => {
                let populate = args.first().and_then(|o| o["populate"].as_bool()).unwrap_or(false);
                ok(reply, json!([self.window_json(populate, &extension)]));
            }
            "windows.create" => {
                let details = arg(args, 0);
                let urls: Vec<String> = match &details["url"] {
                    Value::String(url) => vec![url.clone()],
                    Value::Array(urls) => urls.iter().filter_map(Value::as_str).map(str::to_string).collect(),
                    _ => Vec::new(),
                };
                let urls = match urls.iter().map(|u| openable(u, &extension)).collect::<Result<Vec<_>, _>>() {
                    Ok(urls) => urls,
                    Err(error) => return err(reply, error),
                };
                let from = self.active;
                let popup = details["type"].as_str() == Some("popup");
                let mut opened = None;
                for url in urls {
                    opened = self.extension_open_tab(&url, true, None, &extension, window, cx);
                }
                // A small window of its own shows as a tab, but keeps an ID,
                // so the extension can close it when it's done.
                match opened.filter(|_| popup) {
                    Some(tab) => {
                        self.ext.last_window += 1;
                        let id = self.ext.last_window;
                        self.ext.popup_windows.insert(id, PopupWindow { host, tab, from });
                        let window = self.popup_window_json(id, &extension);
                        ok(reply, window.unwrap_or(Value::Null));
                    }
                    None => ok(reply, self.window_json(true, &extension)),
                }
            }
            "windows.update" => {
                let id = args.first().and_then(Value::as_i64).unwrap_or(WINDOW_ID);
                let focus = args.get(1).is_some_and(|o| o["focused"].as_bool() == Some(true));
                match self.ext.popup_windows.get(&id).map(|w| w.tab) {
                    Some(tab) => {
                        if focus {
                            self.activate(tab, window, cx);
                        }
                        let window = self.popup_window_json(id, &extension);
                        ok(reply, window.unwrap_or(Value::Null));
                    }
                    None => ok(reply, self.window_json(false, &extension)),
                }
            }
            // Only a small window the extension opened; never Michi's own.
            "windows.remove" => {
                let id = args.first().and_then(Value::as_i64).unwrap_or(WINDOW_ID);
                let found = self.ext.popup_windows.get(&id).filter(|w| w.host == host).map(|w| (w.tab, w.from));
                ok(reply, Value::Null);
                if let Some((tab, from)) = found {
                    if tab == self.active && self.tab(from).is_some() {
                        self.activate(from, window, cx);
                    }
                    self.close(tab, window, cx);
                }
            }
            "permissions.contains" => {
                let details = arg(args, 0);
                ok(reply, json!(self.has_permissions(&extension, &details)));
            }
            "permissions.request" => {
                let details = arg(args, 0);
                let asked: Vec<String> = details["permissions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                // Only optional permissions it declared, and only those
                // that show nothing more of what you do: Michi doesn't ask.
                let optional = extension.optional_permissions();
                if asked.iter().any(|p| !optional.contains(p) || !QUIET_PERMISSIONS.contains(&p.as_str())) {
                    log::info!("{} asked for {asked:?}, which Michi doesn't give", extension.name);
                    return ok(reply, json!(false));
                }
                let new: Vec<String> = asked.into_iter().filter(|p| !extension.has_permission(p)).collect();
                if !new.is_empty() {
                    let added = new.clone();
                    extensions::update(cx, |store| store.change(&host, |e| e.granted.extend(added)));
                }
                let origins = details["origins"].as_array().cloned().unwrap_or_default();
                let origins_ok = self.has_permissions(&extension, &json!({ "origins": origins }));
                // Sites are given in Settings, not here, so the origins asked
                // for are either there already or refused. Those already
                // there are still announced: an extension that asks is one
                // that thinks it lacks them, and some, such as Proton Pass,
                // only check again when they hear of a change.
                let origins = if origins_ok { origins } else { Vec::new() };
                if !new.is_empty() || !origins.is_empty() {
                    self.ext.host.fire(
                        &host,
                        "permissions.onAdded",
                        json!([{ "permissions": new, "origins": origins }]),
                    );
                }
                ok(reply, json!(origins_ok));
            }
            "permissions.getAll" => {
                ok(reply, json!({ "permissions": extension.permissions(), "origins": extension.cors_patterns() }));
            }
            "scripting.executeScript" => self.execute_script(&extension.clone(), &arg(args, 0), reply),
            "scripting.insertCSS" | "scripting.removeCSS" => {
                let details = arg(args, 0);
                let (page, origin) = match self.script_target(&extension, &details) {
                    Ok(target) => target,
                    Err(error) => return err(reply, error),
                };
                let mut css = details["css"].as_str().unwrap_or("").to_string();
                for file in details["files"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    match extension.file(file).and_then(|f| std::fs::read_to_string(f).ok()) {
                        Some(text) => css.push_str(&text),
                        None => return err(reply, format!("Could not load file: {file}")),
                    }
                }
                // Marked, so removeCSS finds the same style again.
                let key = format!(
                    "{:016x}",
                    css.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
                );
                let body = if call == "scripting.insertCSS" {
                    format!(
                        "const s = document.createElement('style'); s.dataset.michiCss = {key:?}; s.textContent = {}; (document.head || document.documentElement).appendChild(s);",
                        Value::String(css)
                    )
                } else {
                    format!("for (const s of document.querySelectorAll('style[data-michi-css=\"{key}\"]')) s.remove();")
                };
                let script = format!("{}{body}", origin_guard(&origin));
                let world = extensions::host_world(extension.host());
                page.evaluate(&script, Some(&world), true, move |result| match result {
                    Ok(_) => ok(reply, Value::Null),
                    Err(error) => err(reply, format!("{error:#}")),
                });
            }
            "webNavigation.getAllFrames" | "webNavigation.getFrame" => {
                let details = arg(args, 0);
                let Some(tab) = details["tabId"].as_i64().and_then(|id| self.tab_by_ext_id(id, &extension)) else {
                    return ok(reply, Value::Null);
                };
                let page = tab.page.as_ref().map(|p| p.content_id());
                let mut frames: Vec<Value> = Vec::new();
                let mut seen = HashSet::new();
                for context in self.ext.host.contexts.values() {
                    if context.host != host || Some(context.page) != page || !seen.insert(context.frame) {
                        continue;
                    }
                    frames.push(json!({
                        "frameId": context.frame,
                        "parentFrameId": if context.frame == 0 { -1 } else { 0 },
                        "url": context.url,
                        "errorOccurred": false,
                        "processId": 0,
                    }));
                }
                if seen.insert(0) {
                    frames.push(json!({ "frameId": 0, "parentFrameId": -1, "url": tab.uri, "errorOccurred": false, "processId": 0 }));
                }
                if call == "webNavigation.getFrame" {
                    let wanted = details["frameId"].as_i64().unwrap_or(0);
                    ok(
                        reply,
                        frames.into_iter().find(|f| f["frameId"].as_i64() == Some(wanted)).unwrap_or(Value::Null),
                    );
                } else {
                    frames.sort_by_key(|f| f["frameId"].as_i64());
                    ok(reply, Value::Array(frames));
                }
            }
            "action.setIcon" => {
                let details = arg(args, 0);
                let icon = icon_from(&extension, &details);
                if let Some(running) = self.ext.host.running.get_mut(&host) {
                    let old = match (host::detail_tab(&details), icon) {
                        (Some(tab), Some(icon)) => running.action.tab_icons.insert(tab, icon),
                        (Some(tab), None) => running.action.tab_icons.remove(&tab),
                        (None, icon) => std::mem::replace(&mut running.action.icon, icon),
                    };
                    if let Some(old) = old {
                        crate::tabs::retire(old);
                    }
                }
                cx.notify();
                ok(reply, Value::Null);
            }
            "action.set" => {
                let key = str_arg(args, 0).unwrap_or("").to_string();
                let details = arg(args, 1);
                let value = match key.as_str() {
                    "badge" => details["text"].clone(),
                    "badgeColor" | "badgeTextColor" => details["color"].clone(),
                    "title" => details["title"].clone(),
                    "popup" => details["popup"].clone(),
                    "enabled" => details["enabled"].clone(),
                    _ => Value::Null,
                };
                if let Some(running) = self.ext.host.running.get_mut(&host) {
                    let action = &mut running.action;
                    match host::detail_tab(&details) {
                        Some(tab) if value.is_null() => {
                            if let Some(values) = action.tab_values.get_mut(&tab) {
                                values.remove(&key);
                            }
                        }
                        Some(tab) => {
                            action.tab_values.entry(tab).or_default().insert(key, value);
                        }
                        None => {
                            action.values.insert(key, value);
                        }
                    }
                }
                cx.notify();
                ok(reply, Value::Null);
            }
            "action.get" => {
                let key = str_arg(args, 0).unwrap_or("");
                let details = arg(args, 1);
                let value = self
                    .ext
                    .host
                    .running
                    .get(&host)
                    .and_then(|r| r.action.value(key, host::detail_tab(&details)).cloned())
                    .unwrap_or_else(|| match key {
                        "title" => json!(extension.name),
                        "popup" => json!(extension.popup().map(|p| extension.url(&p)).unwrap_or_default()),
                        "badgeColor" => json!([0xc8, 0x43, 0x1f, 255]),
                        "badgeTextColor" => json!([255, 255, 255, 255]),
                        _ => json!(""),
                    });
                ok(reply, value);
            }
            "action.openPopup" => {
                ok(reply, Value::Null);
                self.open_popup(&host, window, cx);
            }
            _ if call.starts_with("sidebarAction.") => {
                let value = self.panel_call(&host, call, &arg(args, 0), cx);
                ok(reply, value);
            }
            "commands.getAll" => {
                let commands = extension.manifest["commands"].as_object().cloned().unwrap_or_default();
                let list: Vec<Value> = commands
                    .iter()
                    .map(|(name, c)| {
                        json!({
                            "name": name,
                            "description": c["description"].as_str().unwrap_or(""),
                            "shortcut": c["suggested_key"]["linux"].as_str().or(c["suggested_key"]["default"].as_str()).unwrap_or(""),
                        })
                    })
                    .collect();
                ok(reply, Value::Array(list));
            }
            _ => {
                log::info!("{} called {call}, which Michi doesn't have yet", extension.name);
                err(reply, format!("{call} isn't available in Michi yet"));
            }
        }
    }

    fn has_permissions(&self, extension: &Extension, details: &Value) -> bool {
        let have = extension.permissions();
        let permissions_ok = details["permissions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .all(|p| have.iter().any(|h| h == p));
        let origins_ok = details["origins"].as_array().into_iter().flatten().filter_map(Value::as_str).all(|origin| {
            let pattern = if origin == "<all_urls>" { "*://*/*" } else { origin };
            let example = pattern.replace("*.", "").replace('*', "x");
            extension.installed.all_sites
                && extension.host_permissions().iter().any(|p| extensions::url_matches(p, &example))
                || !pattern.contains('*') && extension.may_access(origin)
        });
        permissions_ok && origins_ok
    }

    fn tab_matches(&self, tab: &Tab, query: &Value, viewer: &Extension) -> bool {
        let active = tab.id == self.active;
        if query["active"].as_bool().is_some_and(|a| a != active)
            || query["highlighted"].as_bool().is_some_and(|a| a != active)
        {
            return false;
        }
        if query["pinned"].as_bool().is_some_and(|p| p != tab.pinned.is_some()) {
            return false;
        }
        if let Some(window) = query["windowId"].as_i64()
            && window != self.window_of(tab.id)
            && window != -2
        {
            return false;
        }
        if let Some(status) = query["status"].as_str()
            && status != if tab.loading { "loading" } else { "complete" }
        {
            return false;
        }
        if let Some(index) = query["index"].as_u64()
            && self.ext_tabs(viewer).position(|t| t.id == tab.id) != Some(index as usize)
        {
            return false;
        }
        let patterns: Vec<&str> = match &query["url"] {
            Value::String(p) => vec![p.as_str()],
            Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        // Asking by address or title mustn't reveal what it can't see.
        if (!patterns.is_empty() || query["title"].is_string()) && !self.can_see_tab(viewer, tab) {
            return false;
        }
        if !patterns.is_empty() && !patterns.iter().any(|p| extensions::url_matches(p, &tab.uri)) {
            return false;
        }
        if let Some(title) = query["title"].as_str()
            && !extensions::glob_matches(title, &tab.title)
        {
            return false;
        }
        true
    }

    /// The page an extension may run scripts in, with the origin it was
    /// checked at: it needs the `scripting` permission and access to the
    /// tab's site.
    fn script_target(&self, extension: &Extension, details: &Value) -> Result<(Rc<Page>, String), String> {
        if !extension.has_permission("scripting") {
            return Err("this needs the scripting permission".into());
        }
        let id = details["target"]["tabId"].as_i64().ok_or("this needs a tab")?;
        let tab = self.tab_by_ext_id(id, extension).ok_or("No tab with that id")?;
        let page = tab.page.clone().ok_or("the tab hasn't loaded")?;
        let uri = page.uri().unwrap_or_default();
        if !extension.may_access(&uri) {
            return Err("Missing host permission for the tab".into());
        }
        Ok((page, michi_engine::url::origin(&uri).unwrap_or_default()))
    }

    fn execute_script(&mut self, extension: &Extension, details: &Value, reply: Reply) {
        let (page, origin) = match self.script_target(extension, details) {
            Ok(target) => target,
            Err(error) => return err(reply, error),
        };
        let target = &details["target"];
        let frames: Option<Vec<i64>> =
            target["frameIds"].as_array().map(|ids| ids.iter().filter_map(Value::as_i64).collect());
        let all_frames = target["allFrames"].as_bool() == Some(true);
        let top = frames.as_ref().is_none_or(|ids| ids.contains(&0));
        // Frames below the top are reached through their content scripts.
        let below: Vec<String> = self.ext.host.contexts_where(extension.host(), |c| {
            c.content
                && c.page == page.content_id()
                && c.frame != 0
                && (all_frames || frames.as_ref().is_some_and(|ids| ids.contains(&c.frame)))
        });
        let files: Vec<&str> = details["files"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let mut sources = Vec::new();
        if details["func"].as_str().is_none() {
            for file in &files {
                match extension.script(file) {
                    Some(text) => sources.push(text),
                    None => return err(reply, format!("Could not load file: {file}")),
                }
            }
        }
        if !below.is_empty() {
            let code = match details["func"].as_str() {
                Some(func) => format!(
                    "({func}).apply(null, {});",
                    Value::Array(details["args"].as_array().cloned().unwrap_or_default())
                ),
                None => sources.join("\n;\n"),
            };
            let main = details["world"].as_str() == Some("MAIN");
            let code = if main { format!("{}{code}", extensions::MAIN_WORLD_SUPPORT) } else { code };
            let event: Rc<str> = json!({ "e": "exec", "main": main, "code": code }).to_string().into();
            for id in &below {
                self.ext.host.deliver_json(id, event.clone());
            }
        }
        // Frames below the top run the script but don't send results back.
        let below_results: Vec<Value> = self
            .ext
            .host
            .contexts
            .iter()
            .filter(|(id, _)| below.contains(id))
            .map(|(_, c)| json!({ "frameId": c.frame, "result": null }))
            .collect();
        if !top {
            return ok(reply, Value::Array(below_results));
        }
        let world = (details["world"].as_str() != Some("MAIN")).then(|| extensions::host_world(extension.host()));
        let (script, function) = match details["func"].as_str() {
            Some(func) => {
                let args = details["args"].as_array().cloned().unwrap_or_default();
                (format!("return ({func}).apply(null, {});", Value::Array(args)), true)
            }
            None => (sources.join("\n;\n"), false),
        };
        let script =
            if world.is_none() && !function { format!("{}{script}", extensions::MAIN_WORLD_SUPPORT) } else { script };
        // Checked in the page as it runs, as the tab may have moved on.
        let script = format!("{}{script}", origin_guard(&origin));
        page.evaluate(&script, world.as_deref(), function, move |result| match result {
            Ok(json) => match serde_json::from_str::<Value>(&json) {
                Ok(result) => {
                    let mut results = vec![json!({ "frameId": 0, "result": result })];
                    results.extend(below_results);
                    ok(reply, Value::Array(results));
                }
                Err(_) => err(reply, "the script's result can't be sent"),
            },
            Err(error) => err(reply, format!("{error:#}")),
        });
    }

    /// Opens a tab for an extension. Returns its ID. A web page it opens from
    /// a private tab, `beside` or else the one shown, opens in the same
    /// identity, so nothing of it reaches History or the ordinary cookies.
    fn extension_open_tab(
        &mut self,
        url: &str,
        active: bool,
        beside: Option<u64>,
        extension: &Extension,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let private = self
            .private_of(beside.unwrap_or(self.active))
            .filter(|_| extension.installed.private_tabs && michi_engine::url::is_web(url));
        let id = match self.open_tab(None, private, cx) {
            Ok(id) => id,
            Err(error) => {
                log::warn!("couldn't open a tab for {}: {error:#}", extension.name);
                return None;
            }
        };
        if !url.is_empty()
            && let Some(page) = self.tab(id).and_then(|t| t.page.clone())
        {
            // Trusted before it loads, so its first request is let through.
            if url.starts_with(&format!("{}/", extension.origin())) {
                Self::trust_extension_page(&page, extension);
            }
            page.load_uri(url);
            if let Some(tab) = self.tab_mut(id) {
                tab.uri = url.to_string();
            }
        }
        self.place_next_to(id, self.active);
        if active {
            self.close_popup(cx);
            self.activate_behind(id, window, cx);
        }
        cx.notify();
        Some(id)
    }

    /// Tells extensions what changed in the tabs since the last look. Each
    /// hears only about tabs it may see, and only events it listens for.
    pub(super) fn extension_tab_events(&mut self) {
        let mut seen = std::mem::take(&mut self.ext.seen);
        let mut gone_pages = Vec::new();
        let removed: Vec<u64> = seen.keys().filter(|id| self.tab(**id).is_none()).copied().collect();
        // Created tabs have no earlier state.
        let mut changed: Vec<(u64, Option<Seen>)> = Vec::new();
        for tab in &self.tabs {
            let page = tab.page.as_ref().map(|p| p.content_id());
            match seen.get_mut(&tab.id) {
                Some(s) if s.page == page && s.loading == tab.loading && s.url == tab.uri && *s.title == *tab.title => {
                }
                Some(s) => {
                    if s.page.is_some() && s.page != page {
                        gone_pages.extend(s.page);
                    }
                    changed.push((tab.id, Some(s.clone())));
                    *s = Seen {
                        page,
                        url: tab.uri.clone(),
                        title: tab.title.to_string(),
                        loading: tab.loading,
                        private: tab.is_private(),
                    };
                }
                None => {
                    changed.push((tab.id, None));
                    seen.insert(
                        tab.id,
                        Seen {
                            page,
                            url: tab.uri.clone(),
                            title: tab.title.to_string(),
                            loading: tab.loading,
                            private: tab.is_private(),
                        },
                    );
                }
            }
        }
        let mut gone_private = HashSet::new();
        for id in &removed {
            if let Some(before) = seen.remove(id) {
                gone_pages.extend(before.page);
                if before.private {
                    gone_private.insert(*id);
                }
            }
            self.ext.host.forget_tab(Self::ext_tab_id(*id));
            self.ext.active_grants.retain(|_, (tab, _)| tab != id);
        }
        for page in gone_pages {
            self.ext.host.drop_page(page);
        }
        // A tab that left the site it was granted on is no longer granted.
        let tabs = &self.tabs;
        self.ext.active_grants.retain(|_, (id, origin)| {
            tabs.iter().any(|t| t.id == *id && michi_engine::url::origin(&t.uri).as_deref() == Some(origin.as_str()))
        });
        self.ext.seen = seen;
        // A small window closed with its tab, whoever closed it.
        let closed: Vec<i64> =
            self.ext.popup_windows.iter().filter(|(_, w)| self.tab(w.tab).is_none()).map(|(id, _)| *id).collect();
        for id in closed {
            if let Some(window) = self.ext.popup_windows.remove(&id) {
                self.ext.host.fire(&window.host, "windows.onRemoved", json!([id]));
            }
        }
        if self.ext.host.running.is_empty() {
            let ordinary = self.tab(self.active).filter(|tab| !tab.is_private()).map(|tab| tab.id);
            self.ext.active = ordinary.or(self.ext.active);
            self.ext.active_private = Some(self.active);
            return;
        }
        for id in removed {
            let args = json!([Self::ext_tab_id(id), { "windowId": WINDOW_ID, "isWindowClosing": false }]);
            let private = gone_private.contains(&id);
            self.fire_to_listeners("tabs.onRemoved", |_, e| {
                (!private || e.installed.private_tabs).then(|| args.clone())
            });
        }
        for (id, before) in changed {
            let Some(tab) = self.tab(id) else { continue };
            let ext_id = Self::ext_tab_id(id);
            let (url, loading) = (tab.uri.clone(), tab.loading);
            let Some(before) = before else {
                self.fire_to_listeners("tabs.onCreated", |b, e| {
                    b.tab(id).filter(|tab| Self::knows_tab(e, tab)).map(|tab| json!([b.tab_json(tab, e)]))
                });
                continue;
            };
            let stamp = host::now_ms();
            let navigation = json!({ "tabId": ext_id, "frameId": 0, "parentFrameId": -1, "url": url, "timeStamp": stamp, "processId": 0 });
            let visible = |b: &Self, e: &Extension| b.tab(id).is_some_and(|t| b.can_see_tab(e, t));
            // Navigation events tell where you go, so they need access.
            let navigating = |b: &Self, e: &Extension| e.has_permission("webNavigation") && visible(b, e);
            if loading && !before.loading {
                let args = json!([navigation.clone()]);
                self.fire_to_listeners("webNavigation.onBeforeNavigate", |b, e| navigating(b, e).then(|| args.clone()));
            }
            if url != before.url {
                let mut committed = navigation.clone();
                committed["transitionType"] = json!("link");
                committed["transitionQualifiers"] = json!([]);
                let args = json!([committed]);
                self.fire_to_listeners("webNavigation.onCommitted", |b, e| navigating(b, e).then(|| args.clone()));
            }
            if !loading && before.loading {
                let args = json!([navigation]);
                self.fire_to_listeners("webNavigation.onDOMContentLoaded", |b, e| {
                    navigating(b, e).then(|| args.clone())
                });
                self.fire_to_listeners("webNavigation.onCompleted", |b, e| navigating(b, e).then(|| args.clone()));
            }
            self.fire_to_listeners("tabs.onUpdated", |b, e| {
                let tab = b.tab(id).filter(|tab| Self::knows_tab(e, tab))?;
                let mut change = serde_json::Map::new();
                if tab.loading != before.loading {
                    change.insert("status".into(), json!(if tab.loading { "loading" } else { "complete" }));
                }
                if b.can_see_tab(e, tab) {
                    if tab.uri != before.url {
                        change.insert("url".into(), json!(tab.uri));
                    }
                    if *tab.title != *before.title {
                        change.insert("title".into(), json!(tab.title.to_string()));
                    }
                }
                (!change.is_empty()).then(|| json!([ext_id, Value::Object(change), b.tab_json(tab, e)]))
            });
        }
        // A private tab being shown is told only to those allowed there.
        let activated = |active: u64, previous: Option<u64>| {
            let mut info = json!({ "tabId": Self::ext_tab_id(active), "windowId": WINDOW_ID });
            if let Some(previous) = previous {
                info["previousTabId"] = json!(Self::ext_tab_id(previous));
            }
            json!([info])
        };
        let Some((active, private)) = self.tab(self.active).map(|tab| (tab.id, tab.is_private())) else { return };
        if self.ext.active_private != Some(active) {
            let args = activated(active, self.ext.active_private);
            self.fire_to_listeners("tabs.onActivated", |_, e| e.installed.private_tabs.then(|| args.clone()));
            self.ext.active_private = Some(active);
        }
        if !private && self.ext.active != Some(active) {
            let args = activated(active, self.ext.active);
            self.fire_to_listeners("tabs.onActivated", |_, e| (!e.installed.private_tabs).then(|| args.clone()));
            self.ext.active = Some(active);
        }
    }

    /// Fires `name` in each extension that listens for it, with the
    /// arguments `args` makes for it, if any.
    fn fire_to_listeners(&mut self, name: &str, args: impl Fn(&Self, &Extension) -> Option<Value>) {
        let listeners: Vec<(String, Rc<Extension>)> = self
            .ext
            .host
            .running
            .iter()
            .filter(|(host, _)| self.ext.host.listened(host, name))
            .map(|(host, running)| (host.clone(), running.extension.clone()))
            .collect();
        for (host, extension) in listeners {
            if let Some(args) = args(self, &extension) {
                self.ext.host.fire(&host, name, args);
            }
        }
    }

    /// Opens an extension's popup, or tells it its button was clicked.
    pub(super) fn open_popup(&mut self, host: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.close_popup(cx);
        if self.ext.host.running.get(host).is_some_and(|r| self.off_here(&r.extension)) {
            return;
        }
        self.grant_active_tab(host);
        // The popup opens in the background's process, so wake it first.
        self.wake_background(host);
        let Some(running) = self.ext.host.running.get(host) else { return };
        let extension = running.extension.clone();
        let tab = Self::ext_tab_id(self.active);
        let popup = running
            .action
            .value("popup", Some(tab))
            .and_then(Value::as_str)
            .map(|p| resolve(p, &extension))
            .or_else(|| extension.popup().map(|p| extension.url(&p)))
            .filter(|p| !p.is_empty());
        let Some(url) = popup else {
            // A button nothing listens to opens the extension's panel.
            if !self.ext.host.listened(host, "action.onClicked") && self.panel_url(host).is_some() {
                self.toggle_panel(host, cx);
                return;
            }
            let tab = self.tab(self.active).map(|t| self.tab_json(t, &extension)).unwrap_or(Value::Null);
            self.ext.host.fire(host, "action.onClicked", json!([tab]));
            return;
        };
        let sink = TabSink { presenter: self.ext.presenter.clone(), shown: Rc::new(Cell::new(true)) };
        let size = self.ext.popup_sizes.get(host).copied().unwrap_or((360., 200.));
        // In the extension's own web process, which is already running.
        let created = match &running.background {
            Some(background) => background.new_related(&self.engine, size.0 as i32, size.1 as i32, Box::new(sink)),
            None => Page::new(&self.engine, &self.profile, size.0 as i32, size.1 as i32, Box::new(sink)),
        };
        let page = match created {
            Ok(page) => Rc::new(page),
            Err(error) => {
                log::warn!("couldn't open {}'s popup: {error:#}", extension.name);
                return;
            }
        };
        page.set_scale(self.scale.get());
        page.without_page_cache();
        self.connect_extension_page(&page, &extension);
        let events = self.events.clone();
        let closing = page.content_id();
        page.on_close(move || events.borrow_mut().push(PageEvent::PopupClosed { page: closing }));
        page.load_uri(&url);
        page.set_visible(true);
        page.focus(true);
        if let Some(current) = self.current.borrow().as_ref() {
            current.focus(false);
        }
        *self.ext.popup_page.borrow_mut() = Some(page.clone());
        self.ext.popup = Some(Popup { host: host.to_string(), page, size, ready: false });
        self.ext.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn ext_popup_is(&self, page: u64) -> bool {
        self.ext.popup.as_ref().is_some_and(|p| p.page.content_id() == page)
    }

    pub(super) fn close_popup(&mut self, cx: &mut Context<Self>) {
        let Some(popup) = self.ext.popup.take() else { return };
        *self.ext.popup_page.borrow_mut() = None;
        self.ext.host.drop_page(popup.page.content_id());
        // Before the page goes, as hiding answers its frames.
        self.ext.presenter.borrow_mut().set_hidden(true);
        popup.page.set_visible(false);
        drop(popup);
        self.ext.presenter.borrow_mut().forget_waiting();
        if let Ok(platform) = self.ext.surface.platform_surface() {
            platform.set_visible(false).ok();
        }
        if let Some(current) = self.current.borrow().as_ref() {
            current.focus(true);
        }
        cx.notify();
    }

    fn toggle_popup(&mut self, host: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.ext.popup.as_ref().is_some_and(|p| p.host == host) {
            self.close_popup(cx);
            self.page_focus.focus(window, cx);
        } else {
            self.open_popup(host, window, cx);
        }
    }

    /// Runs an extension's keyboard shortcut. Returns whether one matched.
    pub(super) fn extension_shortcut(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let keystroke = &event.keystroke;
        // Michi's own shortcuts and text editing keys come first.
        if RESERVED_KEYS.iter().any(|keys| shortcut_matches(keys, keystroke)) {
            return false;
        }
        let mut matched: Option<(String, String)> = None;
        'outer: for (host, running) in &self.ext.host.running {
            if self.off_here(&running.extension) {
                continue;
            }
            for (name, keys) in running.extension.shortcuts() {
                if shortcut_allowed(&keys) && shortcut_matches(&keys, keystroke) {
                    matched = Some((host.clone(), name));
                    break 'outer;
                }
            }
        }
        let Some((host, name)) = matched else { return false };
        if name == "_execute_action" || name == "_execute_browser_action" {
            self.toggle_popup(&host, window, cx);
        } else if name == "_execute_sidebar_action" {
            self.toggle_panel(&host, cx);
        } else {
            self.grant_active_tab(&host);
            let extension = self.ext.host.running.get(&host).map(|r| r.extension.clone());
            let tab = self
                .tab(self.active)
                .zip(extension.as_deref())
                .map(|(t, e)| self.tab_json(t, e))
                .unwrap_or(Value::Null);
            self.ext.host.fire(&host, "commands.onCommand", json!([name, tab]));
        }
        true
    }

    /// The site of the active tab, when it's a web page. Never a private
    /// tab's, as allowing an extension on a site is remembered.
    fn active_site(&self) -> Option<String> {
        let uri = &self.tab(self.active).filter(|tab| !tab.is_private())?.uri;
        if !michi_engine::url::is_web(uri) {
            return None;
        }
        michi_engine::url::site_of(uri)
    }

    /// The extensions' buttons, for the toolbar.
    pub(super) fn render_extension_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let tab = Some(Self::ext_tab_id(self.active));
        let site = self.active_site();
        self.ext
            .host
            .running
            .iter()
            .map(|(host, running)| {
                let extension = &running.extension;
                // Dimmed rather than gone where it's off, so the bookmark
                // button doesn't move there and get clicked by mistake.
                let off = self.off_here(extension);
                let icon = running.action.icon(tab).or_else(|| extension.icon.clone());
                let badge = running.action.value("badge", tab).and_then(Value::as_str).unwrap_or("").to_string();
                let color = running.action.value("badgeColor", tab).and_then(color_of).unwrap_or(0xc8431f);
                let open = self.ext.popup.as_ref().is_some_and(|p| &p.host == host) || self.ext.panel.is_open_for(host);
                let waiting =
                    site.as_ref().is_some_and(|s| wants_sites(extension) && !extension.installed.allowed_on(s));
                let buttons = self.ext.buttons.clone();
                let bounds_host = host.clone();
                let click_host = host.clone();
                div()
                    .id(gpui::SharedString::from(format!("extension-{host}")))
                    .when(!open, |b| {
                        b.tooltip(super::tooltip::plain(if off {
                            format!("{} is off in private tabs", extension.name)
                        } else {
                            extension.name.clone()
                        }))
                    })
                    .when(off, |b| b.opacity(0.35))
                    .relative()
                    .size(px(32.))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .when(open, |b| b.bg(rgb(SELECTED)))
                    .when(!off, |b| b.hover(|s| s.bg(rgb(RAISED))))
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                buttons.borrow_mut().insert(bounds_host.clone(), bounds);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    )
                    .child(match icon {
                        Some(icon) => {
                            gpui::img(icon).size(px(18.)).when(waiting, |i| i.opacity(0.55)).into_any_element()
                        }
                        None => svg().path("icons/puzzle.svg").size(px(16.)).text_color(rgb(STATUS)).into_any_element(),
                    })
                    .when(!badge.is_empty(), |b| {
                        b.child(
                            div()
                                .absolute()
                                .bottom(px(2.))
                                .right(px(1.))
                                .h(px(13.))
                                .min_w(px(13.))
                                .px(px(3.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .bg(rgb(color))
                                .text_size(px(9.))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(rgb(0xffffff))
                                .child(badge),
                        )
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |browser, _, window, cx| browser.toggle_popup(&click_host, window, cx)))
                    .into_any_element()
            })
            .collect()
    }

    /// Asks for access to the site, where an extension that works on pages
    /// doesn't have it: in its popup or panel.
    pub(super) fn access_bar(&self, host: &str, width: f32, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let extension = self.ext.host.running.get(host)?.extension.clone();
        let site = self.active_site().filter(|s| wants_sites(&extension) && !extension.installed.allowed_on(s));
        site.map(|site| {
            let allow_host = host.to_string();
            let all_host = host.to_string();
            let allow_site = site.clone();
            div()
                .w(px(width))
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .bg(rgb(PANEL))
                .border_b_1()
                .border_color(rgb(LINE))
                .text_size(px(13.))
                .text_color(rgb(TEXT))
                .child(format!("{} can't see {site} yet.", extension.name))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(popup_button("allow-site", &format!("Allow on {site}"), true).on_click(cx.listener(
                            move |browser, _, window, cx| {
                                let site = allow_site.clone();
                                let host = allow_host.clone();
                                extensions::update(cx, |store| {
                                    store.change(&host, |e| {
                                        if !e.sites.contains(&site) {
                                            e.sites.push(site);
                                        }
                                    })
                                });
                                browser.reload_after_access(window, cx);
                            },
                        )))
                        .child(popup_button("allow-all", "Allow on all sites", false).on_click(cx.listener(
                            move |browser, _, window, cx| {
                                let host = all_host.clone();
                                extensions::update(cx, |store| store.change(&host, |e| e.all_sites = true));
                                browser.reload_after_access(window, cx);
                            },
                        ))),
                )
        })
    }

    /// The open popup, under its button.
    pub(super) fn render_popup(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        // Hidden until the popup has something to show.
        let visible = self.ext.popup.as_ref().is_some_and(|p| p.ready);
        self.ext.presenter.borrow_mut().set_hidden(!visible);
        if let Ok(platform) = self.ext.surface.platform_surface() {
            platform.set_visible(visible).ok();
        }
        let popup = self.ext.popup.as_ref().filter(|p| p.ready)?;
        let anchor = self.ext.buttons.borrow().get(&popup.host).copied()?;
        self.ext.host.running.get(&popup.host)?;
        let (width, height) = popup.size;
        let bar = self.access_bar(&popup.host, width, cx);
        let surface = self.ext.surface.clone();
        let bounds_cell = self.ext.popup_bounds.clone();
        let scale = window.scale_factor();
        let area = canvas(
            move |bounds, _, _| {
                if let Ok(platform) = surface.platform_surface() {
                    platform.set_bounds(bounds.to_device_pixels(scale)).ok();
                }
                bounds_cell.set(bounds);
            },
            |_, _, _, _| {},
        )
        .w(px(width))
        .h(px(height));
        let key_page = popup.page.clone();
        let key_up_page = popup.page.clone();
        let engine = self.engine.clone();
        let buttons = self.ext.buttons.clone();
        let popup_bounds = self.ext.popup_bounds.clone();
        let card = div()
            .id("extension-popup")
            .track_focus(&self.ext.focus)
            .flex()
            .flex_col()
            .border_1()
            .border_color(rgb(POPOVER_LINE))
            .shadow_lg()
            .on_key_down(cx.listener(move |browser, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    browser.close_popup(cx);
                    return;
                }
                if keys::is_paste(&event.keystroke) {
                    share_clipboard(&engine, cx);
                }
                if let Some((keyval, _)) = keys::keyval(&event.keystroke) {
                    key_page.key(true, 0, keyval, modifiers(&event.keystroke.modifiers));
                }
            }))
            .on_key_up(move |event: &KeyUpEvent, _, _| {
                if let Some((keyval, _)) = keys::keyval(&event.keystroke) {
                    key_up_page.key(false, 0, keyval, modifiers(&event.keystroke.modifiers));
                }
            })
            .on_mouse_down_out(cx.listener(move |browser, event: &gpui::MouseDownEvent, window, cx| {
                let on_button = buttons.borrow().values().any(|b| b.contains(&event.position));
                if !on_button && !popup_bounds.get().contains(&event.position) {
                    browser.close_popup(cx);
                    browser.page_focus.focus(window, cx);
                }
            }))
            .children(bar)
            .child(area);
        Some(
            deferred(
                anchored()
                    .position(point(anchor.right(), anchor.bottom() + px(6.)))
                    .anchor(gpui::Anchor::TopRight)
                    .snap_to_window_with_margin(px(8.))
                    .child(card),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    /// After an extension is allowed on the site, the page reloads so its
    /// scripts run.
    fn reload_after_access(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.ext.popup.as_ref().map(|p| p.host.clone());
        if let Some(page) = self.tab(self.active).and_then(|t| t.page.clone()) {
            page.reload();
        }
        if let Some(host) = host {
            self.open_popup(&host, window, cx);
        }
    }
}

/// What content scripts may ask for, as in other browsers: messaging,
/// storage, translations, and the frames they put in their page.
fn content_may_call(call: &str) -> bool {
    matches!(
        call,
        "poll"
            | "listen"
            | "bye"
            | "respond"
            | "portPost"
            | "portClose"
            | "connect"
            | "runtime.sendMessage"
            | "i18n.getAcceptLanguages"
            | "frameOpen"
            | "framePost"
            | "frameRect"
            | "frameClose"
    ) || call.starts_with("storage.")
}

/// Whether an extension does anything on the sites you visit.
fn wants_sites(extension: &Extension) -> bool {
    extension.manifest["content_scripts"].as_array().is_some_and(|s| !s.is_empty())
}

fn popup_button(id: &'static str, label: &str, primary: bool) -> gpui::Stateful<gpui::Div> {
    crate::theme::popover_button(id, label.to_string(), primary)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// Optional permissions Michi gives when asked, as they show nothing more
/// of what you do.
const QUIET_PERMISSIONS: &[&str] =
    &["alarms", "storage", "unlimitedStorage", "activeTab", "clipboardWrite", "notifications", "idle"];

/// Stops a script from running if the page has moved to another origin
/// since it was checked.
fn origin_guard(origin: &str) -> String {
    format!(
        "if (location.origin !== {}) throw new Error('The tab moved to another site');\n",
        Value::String(origin.to_string())
    )
}

/// An address an extension may open in a tab: a web page, one of its own
/// pages, or a blank page. Not files, settings or other extensions.
fn openable(url: &str, extension: &Extension) -> Result<String, String> {
    let url = resolve(url, extension);
    if url == "about:blank" || michi_engine::url::is_web(&url) || url.starts_with(&format!("{}/", extension.origin())) {
        Ok(url)
    } else {
        Err(format!("Michi doesn't let extensions open {url}"))
    }
}

/// An address an extension gave, made whole: paths are inside the extension.
pub(super) fn resolve(url: &str, extension: &Extension) -> String {
    if url.contains("://") || url.starts_with("about:") || url.starts_with("data:") || url.starts_with("michi:") {
        url.to_string()
    } else {
        extension.url(url)
    }
}

/// A badge colour, as `#rrggbb` or `[r, g, b, a]`.
fn color_of(value: &Value) -> Option<u32> {
    match value {
        Value::String(text) => {
            let hex = text.strip_prefix('#')?;
            match hex.len() {
                6 | 8 => u32::from_str_radix(&hex[..6], 16).ok(),
                3 => {
                    let v = u32::from_str_radix(hex, 16).ok()?;
                    let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
                    Some(((r * 17) << 16) | ((g * 17) << 8) | (b * 17))
                }
                _ => None,
            }
        }
        Value::Array(parts) if parts.len() >= 3 => {
            let part = |i: usize| parts[i].as_u64().unwrap_or(0).min(255) as u32;
            Some(part(0) << 16 | part(1) << 8 | part(2))
        }
        _ => None,
    }
}

/// An icon an extension set: a path, paths by size, or drawn pixels.
fn icon_from(extension: &Extension, details: &Value) -> Option<std::sync::Arc<gpui::RenderImage>> {
    let pick = |value: &Value| -> Option<Value> {
        match value {
            Value::Object(sizes) if !sizes.contains_key("rgba") => {
                let mut sizes: Vec<(u32, &Value)> =
                    sizes.iter().filter_map(|(k, v)| Some((k.parse().ok()?, v))).collect();
                sizes.sort_by_key(|(s, _)| *s);
                sizes.iter().find(|(s, _)| *s >= 32).or(sizes.last()).map(|(_, v)| (*v).clone())
            }
            Value::Null => None,
            other => Some(other.clone()),
        }
    };
    if let Some(path) = pick(&details["path"]).and_then(|p| p.as_str().map(str::to_string)) {
        return extension.image(&path);
    }
    let data = pick(&details["imageData"])?;
    let width = data["width"].as_u64()? as u32;
    let height = data["height"].as_u64()? as u32;
    let rgba = crate::base64::decode(data["rgba"].as_str()?)?;
    let image = image::RgbaImage::from_raw(width, height, rgba)?;
    Some(extensions::bgra_image(image))
}

/// Keys an extension can't take: Michi's own shortcuts, and editing.
const RESERVED_KEYS: &[&str] = &[
    "Ctrl+T",
    "Ctrl+W",
    "Ctrl+Tab",
    "Ctrl+PageDown",
    "Ctrl+Shift+Tab",
    "Ctrl+PageUp",
    "Ctrl+1",
    "Ctrl+2",
    "Ctrl+3",
    "Ctrl+4",
    "Ctrl+5",
    "Ctrl+6",
    "Ctrl+7",
    "Ctrl+8",
    "Ctrl+9",
    "Ctrl+Shift+T",
    "Ctrl+L",
    "Alt+D",
    "Ctrl+R",
    "F5",
    "F11",
    "Ctrl+N",
    "F6",
    "Ctrl+Shift+R",
    "Ctrl+F5",
    "Shift+F5",
    "Ctrl+J",
    "Ctrl+S",
    "Ctrl+Shift+Delete",
    "Ctrl+Shift+P",
    "Ctrl+Shift+PageUp",
    "Ctrl+Shift+PageDown",
    "Ctrl+M",
    "Alt+Left",
    "Alt+Right",
    "Ctrl+Alt+Z",
    "Ctrl+Alt+R",
    "Ctrl+F",
    "Ctrl+G",
    "F3",
    "Ctrl+Shift+G",
    "Shift+F3",
    "Ctrl+=",
    "Ctrl++",
    "Ctrl+Shift+=",
    "Ctrl+-",
    "Ctrl+0",
    "Ctrl+,",
    "Ctrl+H",
    "Ctrl+Shift+O",
    "Ctrl+D",
    "Ctrl+A",
    "Ctrl+C",
    "Ctrl+V",
    "Ctrl+X",
    "Ctrl+Z",
    "Ctrl+Y",
    "Ctrl+Shift+Z",
    "Ctrl+Shift+V",
    "Ctrl+Q",
];

/// Whether an extension may use keys such as `Ctrl+Shift+Y`: they need
/// Ctrl or Alt, as in other browsers, so typing never reaches extensions.
fn shortcut_allowed(keys: &str) -> bool {
    keys.split('+')
        .map(|p| p.trim().to_lowercase())
        .any(|p| matches!(p.as_str(), "ctrl" | "alt" | "macctrl" | "command"))
}

/// Whether keys such as `Ctrl+Shift+Y` match a key press.
fn shortcut_matches(keys: &str, keystroke: &gpui::Keystroke) -> bool {
    // The plus key itself ends in "++".
    let (keys, plus) = match keys.strip_suffix("++") {
        Some(rest) => (rest, true),
        None => (keys, false),
    };
    let mut parts: Vec<String> = keys.split('+').map(|p| p.trim().to_lowercase()).collect();
    if plus {
        parts.push("+".into());
    }
    let Some(key) = parts.last() else { return false };
    let has = |name: &str| parts.iter().any(|p| p == name);
    let m = &keystroke.modifiers;
    m.control == (has("ctrl") || has("macctrl"))
        && m.shift == has("shift")
        && m.alt == has("alt")
        && m.platform == (has("command") || has("meta"))
        && keystroke.key.to_lowercase() == *key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_colors() {
        assert_eq!(color_of(&json!("#c8431f")), Some(0xc8431f));
        assert_eq!(color_of(&json!("#fff")), Some(0xffffff));
        assert_eq!(color_of(&json!([1, 2, 3, 255])), Some(0x010203));
    }

    #[test]
    fn keeps_michis_keys() {
        assert!(shortcut_allowed("Ctrl+Shift+Y"));
        assert!(shortcut_allowed("Alt+P"));
        assert!(!shortcut_allowed("Y"));
        assert!(!shortcut_allowed("Shift+Y"));
        // Every key Michi binds is kept from extensions.
        for binding in crate::browser::key_bindings() {
            let keystroke = &binding.keystrokes()[0];
            // Escape closes the find bar only, and the unbound keys go to the page.
            if keystroke.key() == "escape" || gpui::is_no_action(binding.action()) {
                continue;
            }
            let reserved = RESERVED_KEYS.iter().any(|keys| shortcut_matches(keys, keystroke.inner()));
            assert!(reserved, "{keystroke:?} isn't reserved");
        }
    }
}
