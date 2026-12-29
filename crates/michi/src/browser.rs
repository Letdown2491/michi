//! The browser window: tabs on the left, the address bar above the page.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use anyhow::{Result, bail};
use gpui::{
    AnyWindowHandle, AppContext, Bounds, ClickEvent, Context, Decorations, DispatchEventResult, Entity, FocusHandle,
    Focusable, InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent, ParentElement,
    Pixels, PlatformInput, Point, Render, ScrollDelta, SharedString, StatefulInteractiveElement, Styled, Window,
    WindowCompositionSurface, actions, anchored, canvas, deferred, div, prelude::*, px, rgb, svg,
};
use gpui_kit::component::input::{InputEvent, InputState};
use michi_engine::{Button, CookiePolicy, Engine, Modifiers, NewPage, Page, Profile, Security};
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle, RawWindowHandle};

use crate::history::History;
use crate::presenter::Presenter;
use crate::settings::{self, PageColors, SettingsStore, Startup};
use crate::sites::{self, SiteStore};
use crate::tabs::{Active, PinnedStore, SessionStore, Tab, TabSink, UiState, address_for};
use crate::{blocklists, keys, niri, pump};

mod address;
mod bookmark;
#[cfg(feature = "control")]
mod control;
mod date_picker;
mod downloads;
mod extension_panel;
mod extensions;
mod feed;
mod find_bar;
mod fullscreen;
mod history_page;
mod page_dialog;
mod page_menu;
mod permission_prompt;
mod privacy;
mod reader;
mod recall;
mod screens;
mod settings_page;
mod tooltip;
mod visits;
mod zoom;

use downloads::Downloads;
use find_bar::FindState;
use history_page::{HistoryEvent, HistoryPage, View};
use page_menu::PageMenu;
use settings_page::{About, SETTINGS_URI, SettingsPage};

actions!(
    michi,
    [
        NewTab,
        NewPrivateTab,
        CloseTab,
        NextTab,
        PreviousTab,
        LastTab,
        ReopenTab,
        ToggleFullscreen,
        HardReload,
        ShowDownloads,
        SavePage,
        ClearBrowsingData,
        MoveTabUp,
        MoveTabDown,
        MuteTab,
        FocusAddress,
        Reload,
        Back,
        Forward,
        ToggleSidebar,
        Find,
        FindNext,
        FindPrevious,
        CloseFind,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        OpenSettings,
        OpenHistory,
        OpenBookmarks,
        BookmarkPage,
        ToggleReading
    ]
);

/// Shows the tab at this place in the list, counting from 0.
#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = michi, no_json)]
pub struct SelectTab(pub usize);

/// The key context of the page area.
const PAGE_CONTEXT: &str = "Page";

pub fn key_bindings() -> Vec<gpui::KeyBinding> {
    use gpui::KeyBinding;
    vec![
        KeyBinding::new("ctrl-t", NewTab, None),
        // Michi has one window, so a new window is a new tab.
        KeyBinding::new("ctrl-n", NewTab, None),
        KeyBinding::new("ctrl-shift-p", NewPrivateTab, None),
        KeyBinding::new("ctrl-w", CloseTab, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("ctrl-pagedown", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, None),
        KeyBinding::new("ctrl-pageup", PreviousTab, None),
        KeyBinding::new("ctrl-1", SelectTab(0), None),
        KeyBinding::new("ctrl-2", SelectTab(1), None),
        KeyBinding::new("ctrl-3", SelectTab(2), None),
        KeyBinding::new("ctrl-4", SelectTab(3), None),
        KeyBinding::new("ctrl-5", SelectTab(4), None),
        KeyBinding::new("ctrl-6", SelectTab(5), None),
        KeyBinding::new("ctrl-7", SelectTab(6), None),
        KeyBinding::new("ctrl-8", SelectTab(7), None),
        KeyBinding::new("ctrl-9", LastTab, None),
        KeyBinding::new("ctrl-shift-t", ReopenTab, None),
        KeyBinding::new("ctrl-l", FocusAddress, None),
        KeyBinding::new("alt-d", FocusAddress, None),
        KeyBinding::new("f6", FocusAddress, None),
        KeyBinding::new("ctrl-shift-r", HardReload, None),
        KeyBinding::new("ctrl-f5", HardReload, None),
        KeyBinding::new("shift-f5", HardReload, None),
        KeyBinding::new("ctrl-j", ShowDownloads, None),
        KeyBinding::new("ctrl-s", SavePage, None),
        KeyBinding::new("ctrl-shift-delete", ClearBrowsingData, None),
        KeyBinding::new("ctrl-shift-pageup", MoveTabUp, None),
        KeyBinding::new("ctrl-shift-pagedown", MoveTabDown, None),
        KeyBinding::new("ctrl-m", MuteTab, None),
        KeyBinding::new("ctrl-r", Reload, None),
        KeyBinding::new("f11", ToggleFullscreen, None),
        KeyBinding::new("f5", Reload, None),
        KeyBinding::new("alt-left", Back, None),
        KeyBinding::new("alt-right", Forward, None),
        KeyBinding::new("ctrl-alt-z", ToggleSidebar, None),
        KeyBinding::new("ctrl-alt-r", ToggleReading, None),
        KeyBinding::new("ctrl-f", Find, None),
        KeyBinding::new("ctrl-g", FindNext, None),
        KeyBinding::new("f3", FindNext, None),
        KeyBinding::new("ctrl-shift-g", FindPrevious, None),
        KeyBinding::new("shift-f3", FindPrevious, None),
        KeyBinding::new("escape", CloseFind, Some("FindBar")),
        // gpui-kit binds Tab and Shift+Tab to move between its own controls, and
        // Ctrl+C to its own Copy, for the whole window. On the page they belong
        // to WebKit: moving between a form's fields, and copying from the page.
        KeyBinding::new("tab", gpui::NoAction, Some(PAGE_CONTEXT)),
        KeyBinding::new("shift-tab", gpui::NoAction, Some(PAGE_CONTEXT)),
        KeyBinding::new("ctrl-c", gpui::NoAction, Some(PAGE_CONTEXT)),
        KeyBinding::new("ctrl-=", ZoomIn, None),
        KeyBinding::new("ctrl-+", ZoomIn, None),
        KeyBinding::new("ctrl-shift-=", ZoomIn, None),
        KeyBinding::new("ctrl--", ZoomOut, None),
        KeyBinding::new("ctrl-0", ZoomReset, None),
        KeyBinding::new("ctrl-,", OpenSettings, None),
        KeyBinding::new("ctrl-h", OpenHistory, None),
        KeyBinding::new("ctrl-shift-o", OpenBookmarks, None),
        KeyBinding::new("ctrl-d", BookmarkPage, None),
    ]
}

/// Gestures over the page that Michi answers rather than WebKit.
#[derive(Default)]
struct PageGestures {
    /// A side button: `true` for forward.
    navigate: Cell<Option<bool>>,
    /// Wheel notches with Ctrl held, up as more, not yet zoomed.
    zoom: Cell<f32>,
    /// When the last of them came, so a new gesture starts afresh.
    zoomed_at: Cell<Option<std::time::Instant>>,
}

impl PageGestures {
    /// Adds wheel notches with Ctrl held. What's left of an earlier gesture,
    /// or of one going the other way, is dropped rather than added on.
    fn add_zoom(&self, notches: f32) {
        let pause = self.zoomed_at.replace(Some(std::time::Instant::now()));
        let fresh = pause.is_none_or(|at| at.elapsed() > std::time::Duration::from_millis(500));
        let left = self.zoom.get();
        let turned = left != 0. && left.signum() != notches.signum();
        self.zoom.set(if fresh || turned { notches } else { left + notches });
    }
}

/// A bar saying the last save failed, until it's dismissed.
fn render_save_problem(cx: &mut Context<Browser>) -> Option<impl IntoElement> {
    let problem = crate::store::problem()?;
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(14.))
            .py(px(8.))
            .bg(rgb(RAISED))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(div().flex_1().min_w_0().child(problem))
            .child(
                div()
                    .id("dismiss-save-problem")
                    .cursor_pointer()
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .hover(|s| s.bg(rgb(LINE)))
                    .child("Dismiss")
                    .on_click(cx.listener(|_, _, _, cx| {
                        crate::store::dismiss_problem();
                        cx.notify();
                    })),
            ),
    )
}

const STRIP_HEIGHT: f32 = 44.;
const SIDEBAR_WIDTH: f32 = 252.;
const COLLAPSED_WIDTH: f32 = 56.;
/// Below this page width, the tab list shrinks to icons.
const READING_WIDTH: f32 = 600.;

use crate::theme::*;

/// Something a page asked for while WebKit was running.
enum PageEvent {
    Opened {
        page: Page,
        shown: Rc<Cell<bool>>,
        opener: u64,
        /// The opener's identity, if it's private.
        private: Option<Rc<Profile>>,
    },
    CloseRequested(u64),
    /// A link to open in a new tab, next to the tab it came from.
    OpenLink {
        uri: String,
        opener: u64,
        switch: bool,
    },
    FindResult {
        tab: u64,
        count: u32,
    },
    Menu {
        tab: u64,
        target: michi_engine::MenuTarget,
    },
    Download(michi_engine::DownloadEvent),
    /// A page copied this text.
    Copied(String),
    Permission {
        tab: u64,
        request: michi_engine::PermissionRequest,
    },
    /// A page asked for files.
    FileChooser(michi_engine::FileChooser),
    /// A page went fullscreen, or left it.
    Fullscreen {
        tab: u64,
        on: bool,
    },
    /// A page opened a dialog and waits for the answer.
    Dialog {
        tab: u64,
        dialog: michi_engine::ScriptDialog,
    },
    /// A script message from an extension.
    Extension {
        page: u64,
        channel: usize,
        message: String,
        reply: michi_engine::Reply,
    },
    /// A page's notification was clicked on the desktop.
    NotificationClicked {
        page: u64,
    },
    /// The extension popup asked to close.
    /// An extension popup closed itself; which, as a closed one may linger.
    PopupClosed {
        page: u64,
    },
}

/// A tab being dragged to a new place in the list.
#[derive(Clone)]
struct DraggedTab {
    id: u64,
    label: SharedString,
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .h(px(32.))
            .px(px(10.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .bg(rgb(SELECTED))
            .text_color(rgb(TEXT_STRONG))
            .text_size(px(13.))
            .font_family(FONT)
            .opacity(0.9)
            .child(self.label.clone())
    }
}

pub struct Browser {
    /// For tests only; see `crate::control`.
    #[cfg(feature = "control")]
    control: Option<crate::control::Control>,
    engine: Rc<Engine>,
    profile: Rc<Profile>,
    presenter: Rc<RefCell<Presenter>>,
    surface: Rc<WindowCompositionSurface>,
    /// The page on screen, shared with the pointer input handler.
    current: Rc<RefCell<Option<Rc<Page>>>>,
    page_bounds: Rc<Cell<Bounds<Pixels>>>,
    page_size: Rc<Cell<(i32, i32)>>,
    scale: Rc<Cell<f64>>,
    events: Rc<RefCell<Vec<PageEvent>>>,
    page_clicked: Rc<Cell<bool>>,
    /// Side buttons and Ctrl+wheel over the page, for the next sync.
    page_gestures: Rc<PageGestures>,
    tabs: Vec<Tab>,
    active: u64,
    next_id: u64,
    pinned_store: PinnedStore,
    session_store: SessionStore,
    address: Entity<InputState>,
    /// The address of the page shown, as WebKit has it. The address bar
    /// shows it as `url::display` makes it readable while you aren't typing.
    address_shown: String,
    page_focus: FocusHandle,
    menu: Option<(u64, Point<Pixels>)>,
    ui: UiState,
    page_menu: Option<PageMenu>,
    downloads: Downloads,
    /// Where the pointer last right-clicked the page, in window coordinates.
    right_click_at: Rc<Cell<Point<Pixels>>>,
    find_input: Entity<InputState>,
    find: FindState,
    settings_page: Entity<SettingsPage>,
    history_page: Entity<HistoryPage>,
    /// The ad blocking lists in use, and a count of changes to them.
    blocklists: Option<Vec<&'static str>>,
    blocklists_generation: Rc<Cell<u64>>,
    prompts: Vec<permission_prompt::Prompt>,
    /// Pages' own dialogs waiting for an answer.
    dialogs: page_dialog::DialogState,
    dialog_focus: FocusHandle,
    fullscreen: fullscreen::FullscreenState,
    date_picker: Option<date_picker::DatePicker>,
    date_focus: FocusHandle,
    /// The permission answers, for pages checking them.
    answers: Rc<RefCell<crate::sites::Answers>>,
    /// niri's answer to whether the window floats; `None` outside niri.
    niri_floating: Option<bool>,
    ext: extensions::Extensions,
    /// Tabs closed lately, the last closed last, for reopening.
    closed: Vec<ClosedTab>,
    /// The privacy and site data panel, while it's open.
    privacy: Option<privacy::Privacy>,
    /// Whether the address panel is open over the page.
    address_open: bool,
    /// The address panel is open for a new tab: going somewhere opens one,
    /// and closing the panel leaves none behind.
    address_for_new_tab: bool,
    /// Whether that new tab is a private one.
    address_private: bool,
    history: Rc<History>,
    /// The popover for the page's bookmark, while it's open.
    bookmark_editor: Option<bookmark::BookmarkEditor>,
    /// What the address panel offers for what's typed.
    recall: recall::Recall,
    /// How many tabs wait under Earlier, moved to History unseen.
    earlier: u32,
    /// Whether the window has been told History isn't being kept.
    history_problem: bool,
    /// Whether a page still loading is waiting to be noted in History.
    visit_waiting: bool,
    /// Whether last time ended in a crash, and that this one hasn't.
    start_guard: Rc<crate::start_guard::StartGuard>,
    /// The screen shown over the page, if one is.
    screen: Option<screens::Screen>,
}

/// A tab closed lately: enough to bring it back as it was.
struct ClosedTab {
    uri: String,
    title: SharedString,
    history: Option<Vec<u8>>,
    entry: Option<i64>,
    /// Where it was in the list.
    index: usize,
}

/// How many closed tabs can be reopened.
const MOST_CLOSED: usize = 20;

impl Browser {
    /// Opens Michi's window. Addresses given on the command line open as
    /// tabs in that order, the first one shown; with none, last time's tabs
    /// come back.
    pub fn new(
        uris: Vec<String>,
        blocked: Option<async_channel::Receiver<crate::console::Blocked>>,
        requests: async_channel::Receiver<crate::instance::Open>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Self> {
        let engine = Rc::new(Engine::new()?);
        let (data_dir, cache_dir) = profile_dirs();
        cx.set_global(SettingsStore::load(&data_dir));
        let (history, history_problem) = History::open_or_start_afresh(&data_dir);
        let history = Rc::new(history);
        if let Some(problem) = &history_problem {
            log::warn!("{problem}");
            crate::store::tell(problem.clone());
        }
        if let Err(error) = history.fade(crate::history::now()) {
            log::warn!("couldn't let old History go: {error}");
        }
        if settings::get(cx).forget_history_on_close
            && let Err(error) = history.clear(None)
        {
            crate::store::tell(format!("Michi couldn't clear History as it started: {error}"));
        }
        if settings::get(cx).forget_on_close {
            // Also done as Michi closes, but WebKit may still be writing then.
            michi_engine::forget_site_data(&data_dir, &cache_dir);
        }
        let quitting_history = history.clone();
        cx.on_app_quit(move |_, cx| {
            if settings::get(cx).forget_on_close {
                michi_engine::forget_site_data(&data_dir, &cache_dir);
            }
            if settings::get(cx).forget_history_on_close
                && let Err(error) = quitting_history.clear(None)
            {
                log::warn!("couldn't clear History as Michi closed: {error}");
            }
            async {}
        })
        .detach();
        let (profile, profile_dir) = open_profile()?;
        if settings::get(cx).forget_history_on_close {
            // The icon database lists the pages visited, as History did.
            profile.clear_page_icons();
        }
        let start_guard = Rc::new(crate::start_guard::StartGuard::new(&profile_dir));
        start_guard.watch_signals();
        let closing_guard = start_guard.clone();
        cx.on_app_quit(move |_, _| {
            closing_guard.closing();
            async {}
        })
        .detach();
        cx.set_global(SiteStore::load(&profile_dir));
        cx.set_global(crate::extensions::ExtensionStore::load(&profile_dir));
        let profile = Rc::new(profile);
        let settings_profile = profile.clone();
        let history_profile = profile.clone();

        let display =
            match window.display_handle().map_err(|error| anyhow::anyhow!("no display handle: {error:?}"))?.as_raw() {
                RawDisplayHandle::Wayland(handle) => handle.display.as_ptr(),
                _ => bail!("Michi needs a Wayland session"),
            };
        let composition = window.enable_window_composition()?;
        let (surface, presenter) = presented_surface(&composition, display, None, "the page")?;

        // Pointer input over the page goes straight to WebKit.
        let current: Rc<RefCell<Option<Rc<Page>>>> = Rc::default();
        let page_bounds = Rc::new(Cell::new(Bounds::default()));
        let page_clicked = Rc::new(Cell::new(false));
        let right_click_at = Rc::new(Cell::new(Point::default()));
        let page_gestures = Rc::new(PageGestures::default());
        {
            let gestures = page_gestures.clone();
            let current = current.clone();
            let page_bounds = page_bounds.clone();
            let page_clicked = page_clicked.clone();
            let right_click_at = right_click_at.clone();
            composition.on_input(surface.id(), move |input| {
                let handled = DispatchEventResult { propagate: false, default_prevented: true };
                match input {
                    // The mouse's side buttons go back and forward.
                    PlatformInput::MouseDown(e) if matches!(e.button, MouseButton::Navigate(_)) => {
                        let forward = e.button == MouseButton::Navigate(gpui::NavigationDirection::Forward);
                        gestures.navigate.set(Some(forward));
                        return handled;
                    }
                    // Ctrl and the wheel zoom, a step a notch.
                    PlatformInput::Scroll(e) if e.modifiers.control => {
                        let notches = match e.delta {
                            ScrollDelta::Lines(d) => d.y,
                            ScrollDelta::Pixels(d) => f32::from(d.y) / 50.,
                            // A page at a time: a notch each.
                            ScrollDelta::Pages(d) if d.y != 0. => d.y.signum(),
                            ScrollDelta::Pages(_) => 0.,
                        };
                        // A sideways scroll doesn't zoom.
                        if notches != 0. {
                            gestures.add_zoom(notches);
                        }
                        return handled;
                    }
                    // A right-click opens the page's menu, which a click closes.
                    PlatformInput::MouseDown(e) if e.button == MouseButton::Right => right_click_at.set(e.position),
                    PlatformInput::MouseDown(_) => page_clicked.set(true),
                    _ => {}
                }
                if let Some(page) = current.borrow().as_ref() {
                    forward_pointer(page, page_bounds.get(), input);
                }
                DispatchEventResult { propagate: false, default_prevented: true }
            })?;
        }

        // Frames extensions put in pages show on surfaces of their own, over
        // the page, so sites' policies can't block them.
        let mut overlay_slots = Vec::new();
        let mut below = surface.id();
        for _ in 0..extensions::OVERLAY_SLOTS {
            let (slot_surface, slot_presenter) =
                presented_surface(&composition, display, Some(below), "an extension frame")?;
            below = slot_surface.id();
            let slot = extensions::OverlaySlot::new(slot_surface.clone(), slot_presenter);
            let (slot_page, slot_bounds) = (slot.page.clone(), slot.bounds.clone());
            composition.on_input(slot_surface.id(), move |input| {
                if let Some(page) = slot_page.borrow().as_ref() {
                    forward_pointer(page, slot_bounds.get(), input);
                }
                DispatchEventResult { propagate: false, default_prevented: true }
            })?;
            overlay_slots.push(slot);
        }

        // An extension's side panel has a surface beside the page.
        let (panel_surface, panel_presenter) =
            presented_surface(&composition, display, Some(below), "extension panels")?;
        below = panel_surface.id();
        let panel_page: Rc<RefCell<Option<Rc<Page>>>> = Rc::default();
        let panel_bounds = Rc::new(Cell::new(Bounds::default()));
        let panel_clicked = Rc::new(Cell::new(false));
        {
            let panel_page = panel_page.clone();
            let panel_bounds = panel_bounds.clone();
            let panel_clicked = panel_clicked.clone();
            composition.on_input(panel_surface.id(), move |input| {
                if let PlatformInput::MouseDown(_) = input {
                    panel_clicked.set(true);
                }
                if let Some(page) = panel_page.borrow().as_ref() {
                    forward_pointer(page, panel_bounds.get(), input);
                }
                DispatchEventResult { propagate: false, default_prevented: true }
            })?;
        }

        // Extension popups show on a surface above the page and its frames.
        let (popup_surface, popup_presenter) =
            presented_surface(&composition, display, Some(below), "extension popups")?;
        let popup_page: Rc<RefCell<Option<Rc<Page>>>> = Rc::default();
        let popup_bounds = Rc::new(Cell::new(Bounds::default()));
        let popup_clicked = Rc::new(Cell::new(false));
        {
            let popup_page = popup_page.clone();
            let popup_bounds = popup_bounds.clone();
            let popup_clicked = popup_clicked.clone();
            composition.on_input(popup_surface.id(), move |input| {
                if let PlatformInput::MouseDown(_) = input {
                    popup_clicked.set(true);
                }
                if let Some(page) = popup_page.borrow().as_ref() {
                    forward_pointer(page, popup_bounds.get(), input);
                }
                DispatchEventResult { propagate: false, default_prevented: true }
            })?;
        }
        // The full screen notice shows above everything else.
        let notice = match fullscreen::notice_surface(&composition, display, popup_surface.id()) {
            Ok(notice) => {
                // It sits over the page: what the pointer does there is the
                // page's.
                let current = current.clone();
                let page_bounds = page_bounds.clone();
                composition.on_input(notice.surface_id(), move |input| {
                    if let Some(page) = current.borrow().as_ref() {
                        forward_pointer(page, page_bounds.get(), input);
                    }
                    DispatchEventResult { propagate: false, default_prevented: true }
                })?;
                Some(notice)
            }
            Err(error) => {
                log::warn!("no full screen notice: {error:#}");
                None
            }
        };
        drop(composition);
        let ext = extensions::Extensions::new(
            popup_surface,
            popup_presenter,
            popup_page,
            popup_bounds,
            popup_clicked,
            overlay_slots,
            cx.focus_handle(),
            extension_panel::Panel::new(
                panel_surface,
                panel_presenter,
                panel_page,
                panel_bounds,
                panel_clicked,
                cx.focus_handle(),
            ),
        );

        let address = cx.new(|cx| InputState::new(window, cx).placeholder("Search or enter address"));
        cx.subscribe_in(&address, window, |browser, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                if !browser.go_to_chosen(window, cx) {
                    browser.go_to_typed_address(window, cx)
                }
            }
            InputEvent::Change => cx.notify(),
            InputEvent::Blur => {
                let shown = michi_engine::url::display(&browser.address_shown);
                browser.address.update(cx, |input, cx| input.set_value(shown, window, cx));
            }
            _ => {}
        })
        .detach();

        let mut browser = Self {
            engine,
            profile,
            presenter: presenter.clone(),
            surface,
            current,
            page_bounds,
            page_size: Rc::new(Cell::new((1028, 800))),
            scale: Rc::new(Cell::new(window.scale_factor() as f64)),
            events: Rc::default(),
            page_clicked,
            page_gestures,
            #[cfg(feature = "control")]
            control: crate::control::Control::open(),
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            pinned_store: PinnedStore::new(&profile_dir),
            session_store: SessionStore::new(&profile_dir),
            address,
            address_shown: String::new(),
            page_focus: cx.focus_handle(),
            menu: None,
            ui: UiState::load(&profile_dir),
            page_menu: None,
            downloads: Downloads::default(),
            right_click_at,
            find_input: Self::find_input(window, cx),
            find: FindState::default(),
            settings_page: cx.new(|cx| {
                SettingsPage::new(
                    About {
                        webkit: michi_engine::webkit_version(),
                        blocklists: std::fs::read_to_string(glib::user_cache_dir().join("michi/blocklists/release"))
                            .ok()
                            .and_then(|stamp| blocklists::release(&stamp).map(str::to_string)),
                    },
                    settings_profile,
                    history.clone(),
                    window,
                    cx,
                )
            }),
            history_page: cx.new(|cx| HistoryPage::new(history.clone(), history_profile, window, cx)),
            niri_floating: niri::present().then_some(false),
            blocklists: None,
            blocklists_generation: Rc::default(),
            prompts: Vec::new(),
            dialogs: Default::default(),
            dialog_focus: cx.focus_handle(),
            fullscreen: fullscreen::FullscreenState::new(notice),
            date_picker: None,
            date_focus: cx.focus_handle(),
            answers: Rc::default(),
            ext,
            closed: Vec::new(),
            privacy: None,
            address_open: false,
            address_for_new_tab: false,
            address_private: false,
            history,
            bookmark_editor: None,
            recall: Default::default(),
            earlier: 0,
            history_problem: history_problem.is_some(),
            visit_waiting: false,
            screen: None,
            start_guard,
        };
        browser.count_earlier();

        for (url, title) in browser.pinned_store.load() {
            let mut tab = Tab::new(browser.take_id());
            tab.uri = url.clone();
            tab.title = title.into();
            tab.pinned = Some(url);
            browser.tabs.push(tab);
        }
        // Last time's open tabs come back without their pages, which load
        // when each tab is first shown.
        let mut session = browser.session_store.load();
        if settings::get(cx).startup == Startup::Fresh {
            session = Default::default();
        }
        let pinned_ids: Vec<u64> = browser.tabs.iter().map(|tab| tab.id).collect();
        let mut open_ids = Vec::new();
        // Screens were tabs before they were shown over the page. They're
        // dropped, and the tab that was shown is counted without them.
        let active = match session.active {
            Active::Open(index) => {
                let screens_before = session.open.iter().take(index).filter(|saved| is_screen_uri(&saved.url)).count();
                match session.open.get(index) {
                    Some(saved) if is_screen_uri(&saved.url) => Active::None,
                    _ => Active::Open(index - screens_before),
                }
            }
            other => other,
        };
        for saved in session.open.into_iter().filter(|saved| !is_screen_uri(&saved.url)) {
            let mut tab = Tab::new(browser.take_id());
            tab.uri = saved.url;
            tab.title = saved.title.into();
            // Its back and forward history comes back with its page.
            tab.history = saved.history.as_deref().and_then(crate::base64::decode);
            tab.set_saved_history(saved.history);
            if let Some(seen) = saved.seen {
                tab.seen = seen;
            }
            tab.entry = saved.entry;
            open_ids.push(tab.id);
            browser.tabs.push(tab);
        }
        let restored = match active {
            Active::Pinned(index) => pinned_ids.get(index).copied(),
            Active::Open(index) => open_ids.get(index).copied(),
            Active::None => None,
        };
        let restored = restored.or_else(|| open_ids.first().copied()).or_else(|| pinned_ids.first().copied());
        if !browser.open_uris(&uris, window, cx)? {
            match restored {
                Some(_) if browser.start_guard.crashed() => {
                    log::warn!("Michi crashed soon after opening a page last time, so none opens now");
                    browser.show_nothing(window, cx);
                    crate::store::tell(
                        "Michi crashed soon after opening a page last time, so it hasn't opened any of your tabs. Click a tab to open it, or close the one that caused the crash.".into(),
                    );
                }
                Some(id) => browser.activate(id, window, cx),
                None => browser.show_no_tab(window, cx),
            }
            // A screen shows over the tab that would have been shown.
            if let Some(uri) = uris.iter().find(|uri| is_screen_uri(uri)) {
                browser.show_michi_address(uri, window, cx);
            }
        }
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(request) = requests.recv().await {
                let opened = this.update_in(cx, |browser, window, cx| browser.open_from_outside(request, window, cx));
                if opened.is_err() {
                    break;
                }
            }
        })
        .detach();

        browser.apply_settings(window, cx);
        cx.observe_global_in::<SettingsStore>(window, |browser, window, cx| browser.apply_settings(window, cx))
            .detach();
        cx.observe_window_appearance(window, |browser, window, cx| browser.apply_settings(window, cx)).detach();
        browser.apply_sites(cx);
        let events = browser.events.clone();
        browser.engine.on_notification_clicked(move |page| {
            events.borrow_mut().push(PageEvent::NotificationClicked { page });
        });
        cx.observe_global::<SiteStore>(|browser, cx| browser.apply_sites(cx)).detach();

        if let Some(floating) = niri::watch_floating() {
            cx.spawn(async move |this, cx| {
                while let Ok(floating) = floating.recv().await {
                    let still_open = this.update(cx, |browser, cx| {
                        browser.niri_floating = Some(floating);
                        cx.notify();
                    });
                    if still_open.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }

        let events = browser.events.clone();
        browser.profile.on_download(move |event| events.borrow_mut().push(PageEvent::Download(event)));
        let events = browser.events.clone();
        browser.engine.on_copy(move |text| events.borrow_mut().push(PageEvent::Copied(text)));

        cx.spawn(async move |this, cx| {
            // History fades at start, then hourly while Michi stays open.
            let mut ticks: u32 = 0;
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(30)).await;
                ticks = ticks.wrapping_add(1);
                let checked = this.update(cx, |browser, cx| {
                    if ticks.is_multiple_of(120)
                        && let Err(error) = browser.history.fade(crate::history::now())
                    {
                        log::warn!("couldn't let old History go: {error}");
                    }
                    browser.settle_idle_tabs(cx);
                    browser.put_away_idle_tabs();
                    browser.restart_crashed_backgrounds();
                    browser.sleep_idle_backgrounds();
                });
                if checked.is_err() {
                    break;
                }
            }
        })
        .detach();

        // WebKit runs on GLib's main loop; see pump.rs.
        browser.start_extensions(cx);
        let mut presenters = vec![presenter, browser.ext.presenter()];
        presenters.extend(browser.ext.overlay_presenters());
        presenters.push(browser.ext.panel.presenter.clone());
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            pump::run(presenters, cx, |cx| sync_after_dispatch(&this, window_handle, cx)).await;
        })
        .detach();

        browser.show_kept_icons(cx);

        // Sites that delete their data on close, closed when Michi last quit.
        let marked: Vec<String> = sites::get(cx).deleted_on_close().map(String::from).collect();
        for site in marked {
            browser.delete_site_data(&site);
        }
        if let Some(blocked) = blocked {
            cx.spawn(async move |this, cx| {
                while let Ok(first) = blocked.recv().await {
                    // Count everything waiting, then draw once.
                    let mut all = vec![first];
                    while let Ok(more) = blocked.try_recv() {
                        all.push(more);
                    }
                    let counted = this.update(cx, |browser, cx| {
                        let mut shown = false;
                        for request in all {
                            let page = request.page.split('#').next().unwrap_or_default();
                            if let Some(tab) = browser
                                .tabs
                                .iter_mut()
                                .find(|tab| tab.uri.split('#').next() == Some(page) || tab.blocked.page == page)
                            {
                                tab.blocked.add(&request.page, &request.url);
                                shown |= tab.id == browser.active;
                            }
                        }
                        if shown && browser.privacy.is_some() {
                            cx.notify();
                        }
                    });
                    if counted.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }

        cx.subscribe_in(&browser.history_page.clone(), window, |browser, _, event: &HistoryEvent, window, cx| {
            browser.on_history_event(event, window, cx)
        })
        .detach();
        Ok(browser)
    }

    fn take_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn tab(&self, id: u64) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    fn tab_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    fn pinned_count(&self) -> usize {
        self.tabs.iter().take_while(|tab| tab.pinned.is_some()).count()
    }

    fn active_page(&self) -> Option<Rc<Page>> {
        self.tab(self.active).and_then(|tab| tab.page.clone())
    }

    /// A page for a tab, with its frames going through `shown`.
    fn create_page(&self, shown: &Rc<Cell<bool>>, private: Option<&Rc<Profile>>, cx: &gpui::App) -> Result<Rc<Page>> {
        self.start_guard.page_opens(cx);
        let (width, height) = self.page_size.get();
        let sink = TabSink { presenter: self.presenter.clone(), shown: shown.clone() };
        let page = Page::new(&self.engine, private.unwrap_or(&self.profile), width, height, Box::new(sink))?;
        // Drawn once its tab is shown.
        page.set_visible(false);
        page.set_scale(self.scale.get());
        let settings = settings::get(cx);
        page.set_font_sizes(settings.font_size, settings.minimum_font_size);
        Ok(Rc::new(page))
    }

    /// Hooks up a tab's page: its requests for new windows and for closing.
    /// Windows a private tab opens share its identity, so signing in through
    /// one works.
    fn connect_page(&self, id: u64, page: &Page, private: Option<Rc<Profile>>) {
        let is_private = private.is_some();
        self.connect_dialogs(id, page);
        self.connect_fullscreen(id, page);
        let engine = self.engine.clone();
        let presenter = self.presenter.clone();
        let page_size = self.page_size.clone();
        let scale = self.scale.clone();
        let events = self.events.clone();
        page.on_new_page(move |request: &NewPage| {
            let shown = Rc::new(Cell::new(false));
            let sink = TabSink { presenter: presenter.clone(), shown: shown.clone() };
            let (width, height) = page_size.get();
            match request.create(&engine, width, height, Box::new(sink)) {
                Ok(page) => {
                    page.set_scale(scale.get());
                    events.borrow_mut().push(PageEvent::Opened { page, shown, opener: id, private: private.clone() });
                }
                Err(error) => log::warn!("couldn't open a new tab: {error:#}"),
            }
        });
        self.connect_find(id, page);
        self.connect_permissions(id, page, is_private);
        let events = self.events.clone();
        page.on_context_menu(move |target| events.borrow_mut().push(PageEvent::Menu { tab: id, target }));
        let events = self.events.clone();
        page.on_open_link(move |uri, switch| {
            events.borrow_mut().push(PageEvent::OpenLink { uri: uri.to_string(), opener: id, switch });
        });
        let events = self.events.clone();
        page.on_close(move || events.borrow_mut().push(PageEvent::CloseRequested(id)));
        let events = self.events.clone();
        page.on_file_chooser(move |request| events.borrow_mut().push(PageEvent::FileChooser(request)));
    }

    /// Asks for files with the desktop's file chooser, through the portal,
    /// which works the same on the host and in Flatpak. Files picked there
    /// are shared with Michi by the portal, so the page can read them.
    fn choose_files(&mut self, request: michi_engine::FileChooser, cx: &mut Context<Self>) {
        let options =
            gpui::PathPromptOptions { files: true, directories: false, multiple: request.multiple, prompt: None };
        let chosen = cx.prompt_for_paths(options);
        cx.spawn(async move |_, _| match chosen.await {
            Ok(Ok(Some(paths))) => request.choose(&paths),
            Ok(Err(error)) => log::warn!("couldn't ask for files: {error:#}"),
            // Cancelled: dropping the request tells the page.
            _ => {}
        })
        .detach();
    }

    /// Opens web addresses and files as new tabs and shows the first, then
    /// any screen among them over it. Says whether a tab was shown.
    fn open_uris(&mut self, uris: &[String], window: &mut Window, cx: &mut Context<Self>) -> Result<bool> {
        // Each new tab goes on top, so the last address opens first.
        let mut first = None;
        for uri in uris.iter().rev().filter(|uri| !is_screen_uri(uri)) {
            first = Some(self.open_tab(Some(uri), None, cx)?);
        }
        let Some(first) = first else { return Ok(false) };
        self.activate(first, window, cx);
        if let Some(uri) = uris.iter().find(|uri| is_screen_uri(uri)) {
            self.show_michi_address(uri, window, cx);
        }
        Ok(true)
    }

    /// Another app, or a second start, asked for Michi: opens what it gave
    /// and brings the window forward.
    fn open_from_outside(&mut self, request: crate::instance::Open, window: &mut Window, cx: &mut Context<Self>) {
        match self.open_uris(&request.uris, window, cx) {
            Ok(true) => {}
            Ok(false) => {
                if let Some(uri) = request.uris.iter().find(|uri| is_screen_uri(uri)) {
                    self.show_michi_address(uri, window, cx);
                }
            }
            Err(error) => log::error!("couldn't open a tab: {error:#}"),
        }
        match request.token {
            Some(token) => {
                if let Err(error) = raise(window, token) {
                    log::warn!("couldn't bring the window forward: {error:#}");
                }
            }
            None => window.activate_window(),
        }
        cx.notify();
    }

    /// The identity a tab lives in, if it's private.
    fn private_of(&self, id: u64) -> Option<Rc<Profile>> {
        self.tab(id)?.private.clone()
    }

    /// Opens a tab at the top of the open tabs, in `private`'s identity when
    /// it's given. Doesn't switch to it.
    fn open_tab(&mut self, uri: Option<&str>, private: Option<Rc<Profile>>, cx: &gpui::App) -> Result<u64> {
        let mut tab = Tab::new(self.take_id());
        let page = self.create_page(&tab.shown, private.as_ref(), cx)?;
        self.connect_page(tab.id, &page, private.clone());
        tab.private = private;
        if let Some(uri) = uri {
            page.load_uri(uri);
            tab.uri = uri.to_string();
        }
        tab.page = Some(page);
        let id = tab.id;
        let at = self.pinned_count();
        self.tabs.insert(at, tab);
        Ok(id)
    }

    /// Moves a new tab next to the tab that opened it, if that tab is open
    /// rather than pinned.
    fn place_next_to(&mut self, id: u64, opener: u64) {
        let Some(at) = self.index_of(opener).filter(|&at| self.tabs[at].pinned.is_none()) else { return };
        let Some(from) = self.index_of(id) else { return };
        let tab = self.tabs.remove(from);
        let at = if from < at { at - 1 } else { at };
        self.tabs.insert(at, tab);
    }

    /// Shows one of Michi's own addresses: a screen, or the privacy panel,
    /// which is about the page shown, whatever site it names.
    fn show_michi_address(&mut self, uri: &str, window: &mut Window, cx: &mut Context<Self>) {
        if uri == SETTINGS_URI {
            self.open_settings(&OpenSettings, window, cx);
        } else if let Some(view) = screen_view(uri) {
            self.open_history_view(view, window, cx);
        } else if is_privacy_uri(uri) {
            self.show_address(window, cx);
            self.open_privacy(window, cx);
        }
    }

    /// Switches to a tab that a page or an extension opened, leaving a
    /// screen that's open where it is: the reader didn't ask to leave it.
    pub(super) fn activate_behind(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let screen = self.screen;
        self.activate(id, window, cx);
        self.screen = screen;
    }

    fn activate(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.page_menu = None;
        self.address_open = false;
        self.keep_bookmark_name(cx);
        self.bookmark_editor = None;
        self.screen = None;
        if id != self.active {
            self.close_find(&CloseFind, window, cx);
            self.dialogs.forget_focus();
        }
        if let Some(old) = self.tab(self.active).filter(|_| self.active != id) {
            old.shown.set(false);
            if let Some(page) = &old.page {
                page.set_visible(false);
            }
        }
        if let Some(old) = self.tab_mut(self.active).filter(|tab| tab.id != id) {
            old.hidden_since = Some(std::time::Instant::now());
            old.seen = std::time::SystemTime::now();
        }
        self.open_page(id, cx);
        let Some(tab) = self.tab_mut(id) else { return };
        tab.hidden_since = None;
        tab.seen = std::time::SystemTime::now();
        tab.shown.set(true);
        let page = tab.page.clone();
        self.active = id;
        match &page {
            Some(page) => {
                let (width, height) = self.page_size.get();
                page.resize(width, height);
                page.set_visible(true);
            }
            None => self.presenter.borrow_mut().clear(),
        }
        *self.current.borrow_mut() = page;
        self.show_address(window, cx);
        self.page_focus.focus(window, cx);
        cx.notify();
    }

    /// Gives a tab without a page one: a pinned tab the first time it's
    /// used, or a tab put away to save memory, which gets its history back.
    fn open_page(&mut self, id: u64, cx: &gpui::App) {
        let needs_page =
            |tab: &Tab| tab.page.is_none() && (!tab.uri.is_empty() || tab.pinned.is_some() || tab.history.is_some());
        if !self.tab(id).is_some_and(needs_page) {
            return;
        }
        let shown = self.tab(id).map(|tab| tab.shown.clone()).unwrap_or_default();
        let private = self.private_of(id);
        match self.create_page(&shown, private.as_ref(), cx) {
            Ok(page) => {
                self.connect_page(id, &page, private);
                let tab = self.tab_mut(id).expect("checked above");
                let restored = tab.history.take().is_some_and(|history| page.restore_history(&history));
                if !restored {
                    let start =
                        if tab.uri.is_empty() { tab.pinned.clone().unwrap_or_default() } else { tab.uri.clone() };
                    page.load_uri(&start);
                }
                tab.page = Some(page);
            }
            Err(error) => log::error!("couldn't open the tab: {error:#}"),
        }
    }

    /// Puts away the pages of tabs hidden for a while, and of the tabs
    /// hidden longest while more than a few pages are open, keeping their
    /// history. Tabs playing sound, loading, or not showing a web page
    /// stay.
    fn put_away_idle_tabs(&mut self) {
        const AFTER: std::time::Duration = std::time::Duration::from_secs(5 * 60);
        const MOST_PAGES: usize = 5;
        let mut idle: Vec<(std::time::Instant, u64)> = self
            .tabs
            .iter()
            .filter(|tab| tab.id != self.active && !tab.loading && michi_engine::url::is_web(&tab.uri))
            .filter(|tab| tab.page.as_ref().is_some_and(|page| !page.is_playing_audio()))
            // A page waiting on a dialog stays until it's answered, and one
            // whose site may notify stays to hear its messages.
            .filter(|tab| !self.has_dialog(tab.id))
            .filter(|tab| !self.may_notify(&tab.uri))
            .filter_map(|tab| Some((tab.hidden_since?, tab.id)))
            .collect();
        idle.sort();
        let open = self.tabs.iter().filter(|tab| tab.page.is_some()).count();
        let mut over = open.saturating_sub(MOST_PAGES);
        let mut put_away = false;
        for (since, id) in idle {
            if over == 0 && since.elapsed() < AFTER {
                continue;
            }
            over = over.saturating_sub(1);
            let Some(tab) = self.tab_mut(id) else { continue };
            let Some(page) = tab.page.take() else { continue };
            tab.history = page.history();
            put_away = true;
            log::debug!("put away a hidden tab's page");
        }
        if put_away {
            // Only now does the memory come back.
            self.profile.end_idle_processes();
        }
    }

    /// Whether the site at `uri` has been allowed to show notifications.
    fn may_notify(&self, uri: &str) -> bool {
        michi_engine::url::host(uri).is_some_and(|host| {
            self.answers.borrow().decision(&host, michi_engine::Permission::Notifications)
                == Some(crate::sites::Decision::Allow)
        })
    }

    fn show_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let uri = self.tab(self.active).map(|tab| tab.uri.clone()).unwrap_or_default();
        let shown = if uri == "about:blank" { String::new() } else { uri };
        if shown != self.address_shown {
            self.address_shown = shown.clone();
            if !self.address.read(cx).focus_handle(cx).is_focused(window) {
                let shown = michi_engine::url::display(&shown);
                self.address.update(cx, |input, cx| input.set_value(shown, window, cx));
            }
        }
    }

    fn go_to_typed_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let new_tab =
            (self.address_open && std::mem::take(&mut self.address_for_new_tab)) || self.tab(self.active).is_none();
        let private = std::mem::take(&mut self.address_private);
        self.address_open = false;
        let typed = self.address.read(cx).value().to_string();
        // The address shown, unchanged: load it exactly, not as decoded.
        let unchanged =
            !self.address_shown.is_empty() && typed.trim() == michi_engine::url::display(&self.address_shown);
        let uri = if unchanged {
            Some(self.address_shown.clone())
        } else {
            address_for(&typed, settings::get(cx).search_template())
        };
        let Some(uri) = uri else { return };
        if is_screen_uri(&uri) {
            self.address_shown.clear();
            return self.show_michi_address(&uri, window, cx);
        }
        if new_tab {
            let mut tab = Tab::new(self.take_id());
            if private {
                match self.profile.private() {
                    Ok(profile) => tab.private = Some(profile),
                    // Never an ordinary tab in its place.
                    Err(error) => {
                        crate::store::tell(format!("Michi couldn't open a private tab: {error:#}"));
                        return cx.notify();
                    }
                }
            }
            tab.uri = uri;
            let id = tab.id;
            let at = self.pinned_count();
            self.tabs.insert(at, tab);
            self.activate(id, window, cx);
        } else if let Some(page) = self.active_page() {
            page.load_uri(&uri);
            if let Some(tab) = self.tab_mut(self.active) {
                tab.uri = uri;
            }
        } else {
            // An empty tab becomes a web page.
            if let Some(tab) = self.tab_mut(self.active) {
                tab.uri = uri;
                tab.title = SharedString::default();
            }
            self.activate(self.active, window, cx);
        }
        self.address_shown.clear();
        self.show_address(window, cx);
        self.page_focus.focus(window, cx);
        cx.notify();
    }

    /// Gives tabs that came back without their pages the icons WebKit kept
    /// from their last visit, so the list isn't a row of blanks.
    fn show_kept_icons(&self, cx: &mut Context<Self>) {
        for tab in self.tabs.iter().filter(|tab| tab.icon.is_none() && michi_engine::url::is_web(&tab.uri)) {
            let (id, uri) = (tab.id, tab.uri.clone());
            let (tx, rx) = async_channel::bounded(1);
            self.profile.page_icon(&uri, move |icon| {
                tx.try_send(icon).ok();
            });
            cx.spawn(async move |browser, cx| {
                let Ok(Some(icon)) = rx.recv().await else { return };
                browser
                    .update(cx, |browser, cx| {
                        // The page may have loaded and brought its own.
                        if let Some(tab) = browser.tab_mut(id).filter(|tab| tab.icon.is_none() && tab.uri == uri)
                            && tab.take_icon(icon)
                        {
                            cx.notify();
                        }
                    })
                    .ok();
            })
            .detach();
        }
    }

    /// Reads the next steps each page links to, once it has loaded.
    fn read_page_links(&mut self, cx: &mut Context<Self>) {
        for tab in &mut self.tabs {
            let Some(page) = tab.page.clone() else { continue };
            if tab.loading || tab.links_for == tab.uri {
                continue;
            }
            tab.links_for = tab.uri.clone();
            tab.links = Default::default();
            if !michi_engine::url::is_web(&tab.uri) {
                continue;
            }
            let (id, uri) = (tab.id, tab.uri.clone());
            let (tx, rx) = async_channel::bounded(1);
            page.evaluate(crate::tabs::LINKS_SCRIPT, Some("michi-links"), false, move |result| {
                tx.try_send(result).ok();
            });
            cx.spawn(async move |browser, cx| {
                let Ok(Ok(json)) = rx.recv().await else { return };
                let Ok(links) = serde_json::from_str::<crate::tabs::PageLinks>(&json) else { return };
                browser
                    .update(cx, |browser, cx| {
                        if let Some(tab) = browser.tab_mut(id).filter(|tab| tab.uri == uri) {
                            tab.links = links;
                            browser.keep_reading(id, cx);
                            cx.notify();
                        }
                    })
                    .ok();
            })
            .detach();
        }
    }

    /// The tabs in the order Ctrl+Tab visits them: pinned, then open.
    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.index_of(self.active) else { return };
        let count = self.tabs.len() as isize;
        let next = (index as isize + by).rem_euclid(count) as usize;
        let id = self.tabs[next].id;
        self.activate(id, window, cx);
    }

    /// Brings back the tab closed last, where it was, with its history.
    fn reopen_tab(&mut self, _: &ReopenTab, window: &mut Window, cx: &mut Context<Self>) {
        let Some(closed) = self.closed.pop() else { return };
        let mut tab = Tab::new(self.take_id());
        tab.uri = closed.uri;
        tab.title = closed.title;
        tab.set_saved_history(closed.history.as_deref().map(|bytes| crate::base64::encode(bytes).into()));
        tab.history = closed.history;
        tab.entry = closed.entry;
        let id = tab.id;
        let at = closed.index.clamp(self.pinned_count(), self.tabs.len());
        self.tabs.insert(at, tab);
        self.activate(id, window, cx);
    }

    fn close(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.index_of(id) else { return };
        let was_active = id == self.active;
        let closed_host = michi_engine::url::host(&self.tabs[index].uri).filter(|_| !self.tabs[index].is_private());
        if self.tabs[index].pinned.is_some() {
            // Closing a pinned tab only puts its page away.
            let tab = &mut self.tabs[index];
            tab.shown.set(false);
            tab.page = None;
            tab.loading = false;
            if let Some(pinned) = tab.pinned.clone() {
                tab.uri = pinned;
            }
        } else {
            let mut tab = self.tabs.remove(index);
            // A private tab is gone once closed, with all it had.
            if !tab.uri.is_empty() && !tab.is_private() {
                let history = match &tab.page {
                    Some(page) => page.history(),
                    None => tab.history.take(),
                };
                if self.closed.len() == MOST_CLOSED {
                    self.closed.remove(0);
                }
                self.note_last_title(&tab);
                if let Some(entry) = tab.entry {
                    self.history.set_tab_history(entry, history.as_deref()).ok();
                }
                self.closed.push(ClosedTab {
                    uri: std::mem::take(&mut tab.uri),
                    title: tab.title.clone(),
                    history,
                    entry: tab.entry,
                    index,
                });
            }
        }
        // Its web process would otherwise linger in WebKit's cache.
        self.profile.end_idle_processes();
        if let Some(host) = closed_host.filter(|host| sites::get(cx).deletes_on_close(host)) {
            self.delete_site_data(&host);
        }
        if was_active {
            *self.current.borrow_mut() = None;
            // The tab below, or failing that the one above.
            let open: Vec<u64> = self.tabs.iter().filter(|tab| tab.pinned.is_none()).map(|tab| tab.id).collect();
            let next = self
                .tabs
                .get(index)
                .filter(|tab| tab.pinned.is_none())
                .map(|tab| tab.id)
                .or_else(|| open.last().copied())
                .or_else(|| self.tabs.iter().find(|tab| tab.page.is_some()).map(|tab| tab.id));
            match next {
                Some(next) => self.activate(next, window, cx),
                None => self.show_no_tab(window, cx),
            }
        }
        cx.notify();
    }

    fn toggle_pin(&mut self, id: u64, cx: &mut Context<Self>) {
        // A pinned tab is kept on disk, which a private one never is.
        let Some(index) = self.index_of(id).filter(|&at| !self.tabs[at].is_private()) else { return };
        let mut tab = self.tabs.remove(index);
        if tab.pinned.take().is_none() {
            tab.pinned = Some(tab.uri.clone());
            let at = self.pinned_count();
            self.tabs.insert(at, tab);
        } else {
            let at = self.pinned_count();
            self.tabs.insert(at, tab);
        }
        self.save_pinned();
        self.menu = None;
        cx.notify();
    }

    fn save_pinned(&self) {
        let pinned = self.tabs.iter().filter_map(|tab| Some((tab.pinned.as_deref()?, tab.title.as_ref())));
        self.pinned_store.save(pinned);
    }

    fn back_to_pinned(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(tab) = self.tab(id)
            && let (Some(pinned), Some(page)) = (&tab.pinned, &tab.page)
        {
            page.load_uri(pinned);
        }
        self.menu = None;
        cx.notify();
    }

    /// Runs after WebKit has done some work: picks up new tabs and state.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let events = std::mem::take(&mut *self.events.borrow_mut());
        for event in events {
            match event {
                PageEvent::Opened { page, shown, opener, private } => {
                    let settings = settings::get(cx);
                    page.set_font_sizes(settings.font_size, settings.minimum_font_size);
                    let mut tab = Tab::new(self.take_id());
                    tab.shown = shown;
                    self.connect_page(tab.id, &page, private.clone());
                    tab.private = private;
                    tab.page = Some(Rc::new(page));
                    let id = tab.id;
                    // Next to the tab that opened it, or at the top.
                    let at = match self.index_of(opener) {
                        Some(index) if self.tabs[index].pinned.is_none() => index,
                        _ => self.pinned_count(),
                    };
                    self.tabs.insert(at, tab);
                    self.activate_behind(id, window, cx);
                }
                PageEvent::CloseRequested(id) => self.close(id, window, cx),
                PageEvent::OpenLink { uri, opener, switch } => {
                    match self.open_tab(Some(&uri), self.private_of(opener), cx) {
                        Ok(id) => {
                            self.place_next_to(id, opener);
                            if switch {
                                self.activate(id, window, cx);
                            }
                            cx.notify();
                        }
                        Err(error) => log::warn!("couldn't open a new tab: {error:#}"),
                    }
                }
                PageEvent::Menu { tab, target } => {
                    if tab == self.active {
                        self.open_page_menu(tab, target, cx);
                    }
                }
                PageEvent::Download(event) => {
                    self.downloads.apply(event);
                    cx.notify();
                }
                PageEvent::Copied(text) => cx.write_to_clipboard(gpui::ClipboardItem::new_string(text)),
                PageEvent::Permission { tab, request } => self.permission_requested(tab, request, cx),
                PageEvent::FileChooser(request) => self.choose_files(request, cx),
                PageEvent::Dialog { tab, dialog } => self.dialog_opened(tab, dialog, window, cx),
                PageEvent::Fullscreen { tab, on } => self.page_fullscreen(tab, on, window, cx),
                // The date fields' channel; see `date_picker`.
                PageEvent::Extension { page, channel: 1, message, reply } => self.date_asked(page, message, reply, cx),
                PageEvent::Extension { page, channel: 2, message, reply } => self.frames_seen(page, &message, reply),
                PageEvent::Extension { page, channel, message, reply } => {
                    self.extension_message(page, channel, message, reply, window, cx)
                }
                PageEvent::NotificationClicked { page } => {
                    let tab = self.tabs.iter().find(|t| t.page.as_ref().is_some_and(|p| p.content_id() == page));
                    if let Some(id) = tab.map(|t| t.id) {
                        self.activate(id, window, cx);
                        window.activate_window();
                    }
                }
                PageEvent::PopupClosed { page } => {
                    if self.ext_popup_is(page) {
                        self.close_popup(cx);
                        self.page_focus.focus(window, cx);
                    } else if self.ext.panel.shows(page) {
                        self.close_panel(cx);
                        self.page_focus.focus(window, cx);
                    }
                }
                PageEvent::FindResult { tab, count } => {
                    if tab == self.active && self.find.open {
                        self.found(count, cx);
                    }
                }
            }
        }
        let mut changed = false;
        for tab in &mut self.tabs {
            changed |= tab.refresh();
        }
        self.read_page_links(cx);
        self.search_new_page(cx);
        self.note_visits(cx);
        self.drop_stale_prompts();
        self.drop_stale_dialogs();
        self.leave_hidden_fullscreen();
        self.drop_stale_fullscreen(window, cx);
        if self.chrome_hidden() && (self.has_dialog(self.active) || self.has_prompt(self.active)) {
            self.show_chrome(window, cx);
        }
        self.drop_stale_date_picker();
        self.extension_tab_events();
        self.wake_backgrounds();
        self.prune_overlays();
        self.apply_zoom(cx);
        #[cfg(feature = "control")]
        self.answer_control(window, cx);
        if self.ext.popup_clicked.take() {
            self.ext.focus_popup(window, cx);
        }
        if self.ext.panel.clicked.take() {
            self.close_popup(cx);
            self.focus_panel(window, cx);
        }
        if let Some(forward) = self.page_gestures.navigate.take() {
            if forward {
                self.forward(&Forward, window, cx);
            } else {
                self.back(&Back, window, cx);
            }
        }
        let zoom = self.page_gestures.zoom.get();
        if zoom.abs() >= 1. {
            self.page_gestures.zoom.set(zoom - zoom.trunc());
            for _ in 0..(zoom.abs() as usize).min(3) {
                if zoom > 0. {
                    self.zoom_in(&ZoomIn, window, cx);
                } else {
                    self.zoom_out(&ZoomOut, window, cx);
                }
            }
        }
        if self.page_clicked.take() {
            self.close_popup(cx);
            self.blur_panel();
            self.date_picker = None;
            self.page_focus.focus(window, cx);
            self.menu = None;
            self.page_menu = None;
            self.downloads.close();
            changed = true;
        }
        if changed {
            self.show_address(window, cx);
            cx.notify();
        }
    }

    /// Moves a tab to just before `before`, or to the end of a section when
    /// `before` is `None`. The tab takes on its new section: pinned or open.
    fn move_tab(&mut self, id: u64, before: Option<u64>, pinned: bool, cx: &mut Context<Self>) {
        // The list around a tab takes drops too; the innermost target wins.
        cx.stop_propagation();
        if before == Some(id) {
            return;
        }
        let Some(index) = self.index_of(id) else { return };
        let mut tab = self.tabs.remove(index);
        match (pinned, tab.pinned.is_some()) {
            (true, false) => tab.pinned = Some(tab.uri.clone()),
            (false, true) => tab.pinned = None,
            _ => {}
        }
        let at = match before.and_then(|b| self.index_of(b)) {
            Some(at) => at,
            None if pinned => self.pinned_count(),
            None => self.tabs.len(),
        };
        self.tabs.insert(at, tab);
        self.save_pinned();
        cx.notify();
    }

    fn open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.show_screen(screens::Screen::Settings, window, cx);
    }

    fn open_history(&mut self, _: &OpenHistory, window: &mut Window, cx: &mut Context<Self>) {
        self.open_history_view(View::History, window, cx);
    }

    fn open_bookmarks(&mut self, _: &OpenBookmarks, window: &mut Window, cx: &mut Context<Self>) {
        self.open_history_view(View::Bookmarks, window, cx);
    }

    fn on_history_event(&mut self, event: &HistoryEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            HistoryEvent::Reopen(entry) => {
                self.close_screen(window, cx);
                self.reopen_entry(*entry, window, cx);
            }
            HistoryEvent::OpenPage(url) => {
                self.close_screen(window, cx);
                if let Ok(id) = self.open_tab(Some(url), None, cx) {
                    self.activate(id, window, cx);
                }
            }
            HistoryEvent::BookmarksChanged => self.recheck_bookmarks(cx),
        }
    }

    /// Brings back an entry's tab, with its back and forward history, or
    /// switches to it if it's open.
    fn reopen_entry(&mut self, entry: i64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.iter().find(|tab| tab.entry == Some(entry)).map(|tab| tab.id) {
            return self.activate(id, window, cx);
        }
        let Some(found) = self.history.entry(entry) else { return };
        let mut tab = Tab::new(self.take_id());
        tab.uri = found.url;
        tab.title = found.title.into();
        let history = self.history.tab_history(entry);
        tab.set_saved_history(history.as_deref().map(|bytes| crate::base64::encode(bytes).into()));
        tab.history = history;
        tab.entry = Some(entry);
        let id = tab.id;
        let at = self.pinned_count();
        self.tabs.insert(at, tab);
        self.activate(id, window, cx);
        self.count_earlier();
    }

    /// Shows History's changes on its screen, if it's showing.
    fn refresh_history_page(&mut self, cx: &mut Context<Self>) {
        if self.screen == Some(screens::Screen::History) {
            self.history_page.update(cx, |page, cx| page.refresh(cx));
        }
    }

    /// The row under the open tabs for the tabs moved to History.
    fn render_earlier(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        (self.earlier > 0).then(|| {
            div()
                .id("earlier")
                .h(px(32.))
                .px(px(8.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(10.))
                .rounded(px(6.))
                .text_size(px(13.))
                .text_color(rgb(MUTED))
                .hover(|s| s.bg(rgb(RAISED)).text_color(rgb(TEXT)))
                .child(svg().path("icons/history.svg").size(px(14.)).text_color(rgb(MUTED)))
                .child(div().flex_1().child("Earlier"))
                .child(div().font_family(MONO).text_size(px(11.)).child(self.earlier.to_string()))
                .on_click(cx.listener(|b, _, w, cx| b.open_history(&OpenHistory, w, cx)))
        })
    }

    /// Reads again which tabs show bookmarked pages.
    fn recheck_bookmarks(&mut self, cx: &mut Context<Self>) {
        for tab in &mut self.tabs {
            tab.bookmark = self.history.bookmark_for(&tab.uri);
        }
        cx.notify();
    }

    /// Brings every part of Michi in line with the settings.
    fn apply_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = settings::get(cx).clone();
        let dark = match settings.page_colors {
            PageColors::System => {
                matches!(window.appearance(), gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark)
            }
            PageColors::Dark => true,
            PageColors::Light => false,
        };
        self.engine.set_dark_pages(dark);
        for page in self.tabs.iter().filter_map(|tab| tab.page.as_ref()) {
            page.set_font_sizes(settings.font_size, settings.minimum_font_size);
        }
        self.profile.set_cookie_policy(match settings.cookies {
            settings::Cookies::BlockCrossSite => CookiePolicy::BlockCrossSite,
            settings::Cookies::AllowAll => CookiePolicy::AllowAll,
            settings::Cookies::BlockAll => CookiePolicy::BlockAll,
        });
        self.profile.set_tracking_prevention(settings.tracking_prevention);
        self.profile.set_global_privacy_control(settings.global_privacy_control);
        self.profile.set_https_only(settings.https_only);
        let lists = settings.blocklists();
        if lists != self.blocklists {
            self.apply_blocklists(lists, cx);
        }
        self.profile
            .set_downloads_dir(settings.downloads_dir.clone().unwrap_or_else(settings_page::default_downloads_dir));
        self.reapply_zoom(cx);
        cx.notify();
    }

    /// Starts blocking with `lists`, or stops blocking.
    fn apply_blocklists(&mut self, lists: Option<Vec<&'static str>>, cx: &mut Context<Self>) {
        self.blocklists = lists.clone();
        self.blocklists_generation.set(self.blocklists_generation.get() + 1);
        let Some(lists) = lists else {
            self.profile.clear_content_filter();
            return;
        };
        let generation = self.blocklists_generation.get();
        let current = self.blocklists_generation.clone();
        let profile = self.profile.clone();
        let dir = glib::user_cache_dir().join("michi").join("blocklists");
        cx.spawn(async move |_, _| blocklists::run(profile, dir, lists, move || current.get() == generation).await)
            .detach();
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.ui.sidebar_collapsed = !self.ui.sidebar_collapsed;
        self.ui.save();
        cx.notify();
    }

    /// Opens an empty tab. It gets a page once an address is typed.
    /// Opens the address panel for a new tab, over the page shown. The tab
    /// comes when there's somewhere to go.
    fn new_tab(&mut self, _: &NewTab, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_address(&FocusAddress, window, cx);
        self.address_for_new_tab = true;
        self.address.update(cx, |input, cx| input.set_value("", window, cx));
    }

    /// Opens the address panel for a new private tab, each an identity of
    /// its own.
    fn new_private_tab(&mut self, _: &NewPrivateTab, window: &mut Window, cx: &mut Context<Self>) {
        self.new_tab(&NewTab, window, cx);
        self.address_private = true;
    }

    /// With no tab to show, the address panel over an empty page: the tab
    /// comes when there's somewhere to go, so the list never holds an empty
    /// one.
    fn show_no_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_nothing(window, cx);
        self.new_tab(&NewTab, window, cx);
    }

    /// Shows no tab, leaving the address panel closed.
    fn show_nothing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // No tab has the id 0: activating it hides the page shown, if any.
        self.activate(0, window, cx);
        self.active = 0;
        self.presenter.borrow_mut().clear();
        *self.current.borrow_mut() = None;
        self.show_address(window, cx);
    }

    fn focus_address(&mut self, _: &FocusAddress, window: &mut Window, cx: &mut Context<Self>) {
        // It would open under a screen, out of sight.
        self.close_screen(window, cx);
        self.close_find(&CloseFind, window, cx);
        self.address_open = true;
        self.address_for_new_tab = false;
        self.address_private = false;
        self.recall = Default::default();
        cx.notify();
        self.address.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }
}

/// A surface of its own in the window, with a presenter showing frames on
/// it. One placed above another starts hidden, until something shows on it.
fn presented_surface(
    composition: &gpui::WindowComposition,
    display: *mut std::ffi::c_void,
    above: Option<gpui::CompositionSurfaceId>,
    what: &str,
) -> Result<(Rc<WindowCompositionSurface>, Rc<RefCell<Presenter>>)> {
    let surface = Rc::new(composition.create_native_surface()?);
    if let Some(below) = above {
        composition.place_above(surface.id(), below).ok();
    }
    let handle = surface.platform_surface()?.platform_handle()?;
    let Ok(handle) = handle.downcast::<RawWindowHandle>() else { bail!("the surface for {what} has no window handle") };
    let RawWindowHandle::Wayland(handle) = *handle else { bail!("the surface for {what} isn't a Wayland surface") };
    // Safety: `display` is GPUI's own Wayland display, and the surface is
    // GPUI's, on it.
    let presenter = Rc::new(RefCell::new(unsafe { Presenter::new(display)? }));
    unsafe { presenter.borrow_mut().set_surface(handle.surface.as_ptr())? };
    if above.is_some() {
        surface.platform_surface()?.set_visible(false).ok();
        presenter.borrow_mut().set_hidden(true);
    }
    Ok((surface, presenter))
}

/// Lets pages paste what's on the system clipboard.
fn share_clipboard(engine: &Engine, cx: &mut gpui::App) {
    let text = cx.read_from_clipboard().and_then(|item| item.text());
    engine.set_clipboard_text(text.as_deref());
}

fn sync_after_dispatch(this: &gpui::WeakEntity<Browser>, window: AnyWindowHandle, cx: &mut gpui::AsyncApp) -> bool {
    let Some(this) = this.upgrade() else { return false };
    cx.update_window(window, |_, window, cx| this.update(cx, |browser, cx| browser.sync(window, cx))).is_ok()
}

/// The default profile, in the usual XDG places:
/// `~/.local/share/michi/default`, `~/.cache/michi/default`, and the user's
/// downloads folder.
/// Where the profile keeps its data, and its cache.
pub(crate) fn profile_dirs() -> (PathBuf, PathBuf) {
    (glib::user_data_dir().join("michi").join("default"), glib::user_cache_dir().join("michi").join("default"))
}

fn open_profile() -> Result<(Profile, PathBuf)> {
    let (data, cache) = profile_dirs();
    let downloads =
        glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(|| glib::home_dir().join("Downloads"));
    log::info!("profile at {}, downloads to {}", data.display(), downloads.display());
    Ok((Profile::persistent(&data, &cache, &downloads)?, data))
}

/// What a private tab does, and what it can't, in the address panel and the
/// privacy panel.
fn private_note(cx: &gpui::App) -> String {
    let allowed: Vec<String> =
        crate::extensions::get(cx).list.iter().filter(|e| e.private_tabs).map(|e| e.name.clone()).collect();
    let extensions = match allowed.as_slice() {
        [] => "extensions can't see it".to_string(),
        names => format!("the only extensions that can see it are those you allowed: {}", names.join(", ")),
    };
    format!(
        "Nothing from this tab is kept: no History, cookies or sign-ins, and {extensions}. Closing it deletes everything but files you download and pages you bookmark. Sites and your network can still see your IP address, and a site may recognise your computer by details such as its screen size, language and time zone. Your system may also move some of what's in memory to disk."
    )
}

/// The mark of a private tab.
fn private_mark(size: f32) -> impl IntoElement {
    svg().path("icons/venetian-mask.svg").size(px(size)).flex_shrink_0().text_color(rgb(PRIVATE))
}

/// Says beside the address that the tab is private.
fn private_badge() -> impl IntoElement {
    div()
        .mr(px(6.))
        .h(px(22.))
        .px(px(7.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(5.))
        .rounded(px(5.))
        .bg(rgb(SELECTED))
        .text_size(px(12.))
        .text_color(rgb(PRIVATE))
        .child(private_mark(13.))
        .child("Private")
}

/// What shows with no tab open: the keys that open one, quietly.
fn empty_screen(can_reopen: bool) -> impl IntoElement {
    let rows = [
        Some(("New tab", "Ctrl+T")),
        Some(("New private tab", "Ctrl+Shift+P")),
        can_reopen.then_some(("Reopen closed tab", "Ctrl+Shift+T")),
        Some(("Search or enter address", "Ctrl+L")),
    ];
    let (names, keys): (Vec<_>, Vec<_>) = rows.into_iter().flatten().unzip();
    let column = || div().flex().flex_col().gap(px(14.));
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(28.))
        .text_size(px(14.))
        .text_color(rgb(MUTED))
        .child(column().items_end().children(names.into_iter().map(|name| div().child(name))))
        .child(
            column()
                .font_family(MONO)
                .text_color(rgb(TEXT_SOFT))
                .children(keys.into_iter().map(|key| div().child(key))),
        )
}

fn raise(window: &Window, token: String) -> Result<()> {
    let no_handle = |error| anyhow::anyhow!("no window handle: {error:?}");
    let RawDisplayHandle::Wayland(display) = window.display_handle().map_err(no_handle)?.as_raw() else {
        bail!("not a Wayland display")
    };
    let RawWindowHandle::Wayland(surface) =
        raw_window_handle::HasWindowHandle::window_handle(window).map_err(no_handle)?.as_raw()
    else {
        bail!("not a Wayland window")
    };
    // SAFETY: both are GPUI's own, live as long as the window.
    unsafe { crate::activation::activate(display.display.as_ptr(), surface.surface.as_ptr(), token) }
}

fn modifiers(m: &gpui::Modifiers) -> Modifiers {
    Modifiers { control: m.control, shift: m.shift, alt: m.alt, meta: m.platform }
}

fn button(button: MouseButton) -> Option<Button> {
    match button {
        MouseButton::Left => Some(Button::Primary),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::Right => Some(Button::Secondary),
        _ => None,
    }
}

fn forward_pointer(page: &Page, bounds: Bounds<Pixels>, input: &PlatformInput) {
    let local =
        |p: gpui::Point<Pixels>| (f32::from(p.x - bounds.origin.x) as f64, f32::from(p.y - bounds.origin.y) as f64);
    match input {
        PlatformInput::MouseMove(e) => {
            let (x, y) = local(e.position);
            page.pointer_move(x, y, modifiers(&e.modifiers));
        }
        PlatformInput::MouseDown(e) => {
            if let Some(b) = button(e.button) {
                let (x, y) = local(e.position);
                page.pointer_button(true, b, x, y, e.click_count as u32, modifiers(&e.modifiers));
            }
        }
        PlatformInput::MouseUp(e) => {
            if let Some(b) = button(e.button) {
                let (x, y) = local(e.position);
                page.pointer_button(false, b, x, y, e.click_count as u32, modifiers(&e.modifiers));
            }
        }
        PlatformInput::Scroll(e) => {
            let (x, y) = local(e.position);
            let delta = match e.delta {
                ScrollDelta::Pixels(d) => {
                    michi_engine::ScrollDelta::Pixels(f32::from(d.x) as f64, f32::from(d.y) as f64)
                }
                ScrollDelta::Lines(d) => michi_engine::ScrollDelta::Lines(d.x as f64, d.y as f64),
                // GPUI's pages are the page's own width and height.
                ScrollDelta::Pages(d) => michi_engine::ScrollDelta::Pixels(
                    (d.x * f32::from(bounds.size.width)) as f64,
                    (d.y * f32::from(bounds.size.height)) as f64,
                ),
            };
            page.scroll(delta, x, y, modifiers(&e.modifiers));
        }
        PlatformInput::MouseExited(_) => page.pointer_leave(),
        _ => {}
    }
}

/// The dot on a pinned tab whose page counts something unread in its title.
fn unread_dot(right: f32) -> gpui::Div {
    div().absolute().top(px(6.)).right(px(right)).size(px(6.)).rounded(px(3.)).bg(rgb(WARNING))
}

fn tab_icon(tab: &Tab, size: f32) -> gpui::AnyElement {
    let uri = if tab.uri.is_empty() { tab.pinned.as_deref().unwrap_or_default() } else { &tab.uri };
    site_icon(tab.icon.clone().map(|icon| (icon, tab.icon_dark)), uri, &tab.label(), size)
}

/// A site's icon, given it and whether it's dark, or a letter tile
/// standing in for it.
fn site_icon(
    icon: Option<(std::sync::Arc<gpui::RenderImage>, bool)>,
    uri: &str,
    title: &str,
    size: f32,
) -> gpui::AnyElement {
    match icon {
        // A dark icon on a light tile, so it shows on Michi's dark colours.
        Some((icon, true)) => div()
            .size(px(size))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(size * 0.22))
            .bg(rgb(ICON_TILE))
            .child(gpui::img(icon).size(px(size * 0.8)))
            .into_any_element(),
        Some((icon, false)) => gpui::img(icon).size(px(size)).flex_shrink_0().into_any_element(),
        None => site_tile(uri, title, size).into_any_element(),
    }
}

/// Whether an address is one of Michi's own, shown over the page rather
/// than loaded in a tab.
fn is_screen_uri(uri: &str) -> bool {
    uri == SETTINGS_URI || screen_view(uri).is_some() || is_privacy_uri(uri)
}

fn is_privacy_uri(uri: &str) -> bool {
    uri == privacy::PRIVACY_URI || uri.starts_with(&format!("{}?", privacy::PRIVACY_URI))
}

/// The view of the History screen an address asks for.
fn screen_view(uri: &str) -> Option<View> {
    match uri {
        history_page::HISTORY_URI => Some(View::History),
        history_page::BOOKMARKS_URI => Some(View::Bookmarks),
        _ => None,
    }
}

/// A square standing in for a site's icon: its first letter on a colour
/// picked from its host.
pub(super) fn site_tile(uri: &str, label: &str, size: f32) -> impl IntoElement {
    const COLORS: [u32; 8] = [0x5b6fa8, 0x4f8a6e, 0x8a5c9e, 0xb0803a, 0xa8503f, 0x3f7f8f, 0x5f6f3e, 0x3d5a80];
    let site = michi_engine::url::site_of(uri);
    let key = site.as_deref().unwrap_or(label);
    let hash = key.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    let letter: String =
        key.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_default();
    div()
        .size(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size / 4.5))
        .bg(rgb(COLORS[hash as usize % COLORS.len()]))
        .text_color(rgb(0xf6f3ee))
        .text_size(px(size * 0.55))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(letter)
}

fn icon_button(id: impl Into<SharedString>, path: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .tooltip(tooltip::tip(label))
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .text_color(rgb(STATUS))
        .hover(|s| s.bg(rgb(RAISED)))
        // In the strip above the page, a press would otherwise start moving
        // the window, and the button would never see its click.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(svg().path(path).size(px(16.)).text_color(rgb(STATUS)))
}

impl Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Every change to the tabs ends in a render, so this keeps the
        // session file current. It's only written when something changed.
        self.session_store.save(&self.tabs, self.active);
        crate::tabs::free_retired(window, cx);
        let find_field = self.find.open.then(|| self.render_find_field(cx));
        // A page's dialog comes first: the page is waiting on it.
        let page_dialog = self.render_page_dialog(window, cx);
        let date_picker = self.render_date_picker(window, cx);
        let permission_prompt = if page_dialog.is_some() { None } else { self.render_permission_prompt(cx) };
        let downloads_button = self.render_downloads_button(window, cx);
        let extension_buttons = self.render_extension_buttons(cx);
        let width = f32::from(window.viewport_size().width);
        let narrow = settings::get(cx).collapse_when_narrow && width - SIDEBAR_WIDTH < READING_WIDTH;
        let collapsed = narrow || self.ui.sidebar_collapsed;
        let chrome_hidden = self.chrome_hidden();
        let decorations = window.window_decorations();
        let show_controls = match self.niri_floating {
            Some(floating) => floating,
            None => matches!(decorations, Decorations::Client { tiling } if !tiling.is_tiled()),
        };
        let active = self.tab(self.active);
        let loading = active.is_some_and(|tab| tab.loading);
        let progress = active.map(|tab| tab.progress).unwrap_or_default();
        let security = active.map(|tab| tab.security).unwrap_or_default();
        let private = active.is_some_and(|tab| tab.is_private());
        let page = self.active_page();
        let can_back = page.as_ref().is_some_and(|p| p.can_go_back());
        let can_forward = page.as_ref().is_some_and(|p| p.can_go_forward());

        let nav = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(
                icon_button("back", "icons/arrow-left.svg", "Back (Alt+Left)")
                    .when(!can_back, |b| b.opacity(0.45))
                    .on_click(cx.listener(|b, _, w, cx| b.back(&Back, w, cx))),
            )
            .when(!collapsed, |nav| {
                nav.child(
                    icon_button("forward", "icons/arrow-right.svg", "Forward (Alt+Right)")
                        .when(!can_forward, |b| b.opacity(0.45))
                        .on_click(cx.listener(|b, _, w, cx| b.forward(&Forward, w, cx))),
                )
            })
            .child(if loading {
                icon_button("reload", "icons/close.svg", "Stop (Esc)").on_click(cx.listener(|b, _, _, cx| {
                    if let Some(page) = b.active_page() {
                        page.stop_loading();
                    }
                    cx.notify();
                }))
            } else {
                icon_button("reload", "icons/refresh-cw.svg", "Reload (Ctrl+R)")
                    .on_click(cx.listener(|b, _, w, cx| b.reload(&Reload, w, cx)))
            });

        let sidebar = if collapsed {
            self.render_collapsed_sidebar(!narrow, cx).into_any_element()
        } else {
            self.render_sidebar(nav, cx).into_any_element()
        };

        let strip = div()
            .id("strip")
            .h(px(STRIP_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(if collapsed { 6. } else { 12. }))
            .pr(px(8.))
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(LINE))
            .on_mouse_down(MouseButton::Left, |event: &MouseDownEvent, window, _| {
                if event.click_count == 2 {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
            })
            .when(collapsed, |strip| {
                strip
                    .child(
                        icon_button("back-strip", "icons/arrow-left.svg", "Back (Alt+Left)")
                            .when(!can_back, |b| b.opacity(0.45))
                            .on_click(cx.listener(|b, _, w, cx| b.back(&Back, w, cx))),
                    )
                    .child(
                        icon_button("reload-strip", "icons/refresh-cw.svg", "Reload (Ctrl+R)")
                            .on_click(cx.listener(|b, _, w, cx| b.reload(&Reload, w, cx))),
                    )
            })
            .child(
                div()
                    .id("address")
                    .flex_1()
                    .min_w_0()
                    .h(px(30.))
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .bg(rgb(FIELD))
                    .relative()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(page_dialog)
                    .children(permission_prompt)
                    .when_some(find_field, |field, find| field.child(find))
                    .when(!self.find.open, |field| {
                        let badge = div().id("site-info-button").child(security_badge(security));
                        let badge = if security == Security::Local {
                            badge
                        } else {
                            badge
                                .rounded(px(5.))
                                .pr(px(4.))
                                .hover(|s| s.bg(rgb(SELECTED)))
                                .tooltip(tooltip::tip("Privacy and site data"))
                                .on_click(
                                    cx.listener(|b, _: &gpui::ClickEvent, window, cx| b.toggle_privacy(window, cx)),
                                )
                        };
                        field
                            .child(badge)
                            .when(private, |field| field.child(private_badge()))
                            .child(self.render_address_path(cx))
                    }),
            )
            .children(self.render_page_actions(cx))
            .children(self.render_bookmark_button(cx))
            .when_some(self.active_zoom(cx), |strip, level| {
                strip.child(
                    div()
                        .id("zoom")
                        .h(px(26.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .hover(|s| s.bg(rgb(SELECTED)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .tooltip(tooltip::tip("Reset zoom (Ctrl+0)"))
                        .on_click(cx.listener(|b, _, w, cx| b.zoom_reset(&ZoomReset, w, cx)))
                        .child(format!("{:.0}%", level * 100.)),
                )
            })
            .children(extension_buttons)
            .children(downloads_button)
            .when(show_controls, |strip| strip.child(window_controls()));

        let progress_bar =
            div().h(px(2.)).w_full().flex_shrink_0().bg(rgb(PANEL)).when(loading, |bar| {
                bar.child(div().h_full().w(gpui::relative(progress.max(0.08) as f32)).bg(rgb(SEAL)))
            });

        let surface = self.surface.clone();
        let page_bounds = self.page_bounds.clone();
        let page_size = self.page_size.clone();
        let scale_cell = self.scale.clone();
        let all_pages: Vec<Rc<Page>> = self.tabs.iter().filter_map(|tab| tab.page.clone()).collect();
        let host = canvas(
            move |bounds, window, _| {
                // Native surfaces are placed while their host prepaints.
                let scale = window.scale_factor();
                if let Ok(platform) = surface.platform_surface() {
                    platform.set_bounds(bounds.to_device_pixels(scale)).ok();
                }
                // Panels over the page are sized from its bounds. They were
                // laid out with the old ones, and a frame being drawn can't
                // ask for another, so the next frame draws them again.
                if page_bounds.replace(bounds) != bounds {
                    window.on_next_frame(|window, _| window.refresh());
                }
                let size = (f32::from(bounds.size.width) as i32, f32::from(bounds.size.height) as i32);
                let scale_changed = scale_cell.get() != scale as f64;
                if (size != page_size.get() || scale_changed) && size.0 > 0 && size.1 > 0 {
                    page_size.set(size);
                    scale_cell.set(scale as f64);
                    for page in &all_pages {
                        page.resize(size.0, size.1);
                        page.set_scale(scale as f64);
                    }
                }
            },
            |_, _, _, _| {},
        )
        .flex_1()
        .size_full();

        let key_page = self.current.clone();
        let key_up_page = self.current.clone();
        let key_engine = self.engine.clone();
        let privacy = self.render_privacy(cx);
        let panel = self.render_panel(chrome_hidden, window, cx);
        let page_area = div()
            .id("page")
            .key_context(PAGE_CONTEXT)
            .flex_1()
            .min_w_0()
            .min_h_0()
            .track_focus(&self.page_focus)
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                if keys::is_paste(&event.keystroke) {
                    share_clipboard(&key_engine, cx);
                }
                if let Some((keyval, _)) = keys::keyval(&event.keystroke)
                    && let Some(page) = key_page.borrow().as_ref()
                {
                    // Escape stops a page loading, and the page still hears it.
                    if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() && page.is_loading() {
                        page.stop_loading();
                    }
                    page.key(true, 0, keyval, modifiers(&event.keystroke.modifiers));
                }
            })
            .on_key_up(move |event: &KeyUpEvent, _, _| {
                if let Some((keyval, _)) = keys::keyval(&event.keystroke)
                    && let Some(page) = key_up_page.borrow().as_ref()
                {
                    page.key(false, 0, keyval, modifiers(&event.keystroke.modifiers));
                }
            })
            .child(host)
            .when(self.tab(self.active).is_none(), |area| area.relative().child(empty_screen(!self.closed.is_empty())));

        let mut root =
            div()
                .size_full()
                .flex()
                .bg(rgb(BG))
                .text_color(rgb(TEXT))
                .text_size(px(13.))
                .font_family(FONT)
                // Escape puts away a screen over the page, wherever the focus is.
                .capture_key_down(cx.listener(|b, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" && b.escape_fullscreen() {
                        cx.stop_propagation();
                        return;
                    }
                    if event.keystroke.key == "escape" && b.screen.is_some() {
                        // An open dropdown closes first.
                        if !b.settings_page.update(cx, |page, cx| page.close_menu(cx)) {
                            b.close_screen(window, cx);
                        }
                        cx.stop_propagation();
                    }
                }))
                .on_action(cx.listener(Self::new_tab))
                .on_action(cx.listener(Self::new_private_tab))
                .on_action(cx.listener(Self::focus_address))
                .on_action(cx.listener(Self::toggle_reading))
                // With a screen over the page, Ctrl+W puts the screen away, as
                // it did when screens were tabs.
                .on_action(cx.listener(|b, _: &CloseTab, w, cx| {
                    if b.screen.is_some() { b.close_screen(w, cx) } else { b.close(b.active, w, cx) }
                }))
                .on_action(cx.listener(|b, _: &NextTab, w, cx| b.step(1, w, cx)))
                .on_action(cx.listener(|b, _: &PreviousTab, w, cx| b.step(-1, w, cx)))
                .on_action(cx.listener(|b, action: &SelectTab, w, cx| {
                    if let Some(id) = b.tabs.get(action.0).map(|tab| tab.id) {
                        b.activate(id, w, cx);
                    }
                }))
                .on_action(cx.listener(|b, _: &LastTab, w, cx| {
                    if let Some(id) = b.tabs.last().map(|tab| tab.id) {
                        b.activate(id, w, cx);
                    }
                }))
                .on_action(cx.listener(Self::reopen_tab))
                .on_action(cx.listener(Self::reload))
                .on_action(cx.listener(Self::back))
                .on_action(cx.listener(Self::forward))
                .on_action(cx.listener(Self::toggle_sidebar))
                .on_action(cx.listener(Self::open_find))
                .on_action(cx.listener(Self::find_next))
                .on_action(cx.listener(Self::find_previous))
                .on_action(cx.listener(Self::zoom_in))
                .on_action(cx.listener(Self::zoom_out))
                .on_action(cx.listener(Self::zoom_reset))
                .on_action(cx.listener(Self::open_settings))
                .on_action(cx.listener(Self::open_history))
                .on_action(cx.listener(Self::open_bookmarks))
                .on_action(cx.listener(Self::bookmark_page))
                .on_action(cx.listener(Self::toggle_fullscreen))
                .on_action(cx.listener(|b, _: &HardReload, _, _| {
                    if let Some(page) = b.active_page() {
                        page.reload_bypass_cache();
                    }
                }))
                .on_action(cx.listener(|b, _: &ShowDownloads, _, cx| {
                    if !b.downloads.is_empty() {
                        b.toggle_downloads(cx);
                    }
                }))
                .on_action(cx.listener(|b, _: &SavePage, _, _| {
                    let Some(tab) = b.tab(b.active).filter(|t| michi_engine::url::is_web(&t.uri)) else { return };
                    if let Some(page) = &tab.page {
                        page.download(&tab.uri);
                    }
                }))
                .on_action(cx.listener(|b, _: &ClearBrowsingData, window, cx| {
                    b.show_screen(screens::Screen::Settings, window, cx);
                    b.settings_page.update(cx, |page, cx| page.show_privacy(window, cx));
                }))
                .on_action(cx.listener(|b, _: &MoveTabUp, _, cx| b.shift_tab(-1, cx)))
                .on_action(cx.listener(|b, _: &MoveTabDown, _, cx| b.shift_tab(1, cx)))
                .on_action(cx.listener(|b, _: &MuteTab, _, cx| {
                    if let Some(page) = b.active_page() {
                        page.set_muted(!page.is_muted());
                    }
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Navigate(gpui::NavigationDirection::Back),
                    cx.listener(|b, _, w, cx| {
                        if b.screen.is_none() {
                            b.back(&Back, w, cx)
                        }
                    }),
                )
                .on_mouse_down(
                    MouseButton::Navigate(gpui::NavigationDirection::Forward),
                    cx.listener(|b, _, w, cx| {
                        if b.screen.is_none() {
                            b.forward(&Forward, w, cx)
                        }
                    }),
                )
                .capture_key_down(cx.listener(|browser, event: &KeyDownEvent, window, cx| {
                    if browser.extension_shortcut(event, window, cx) {
                        cx.stop_propagation();
                    }
                }))
                .when(!chrome_hidden, |root| root.child(sidebar))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .when(!chrome_hidden, |column| column.child(strip).child(progress_bar))
                        .children(render_save_problem(cx))
                        .child(div().flex_1().min_h_0().flex().child(page_area).children(privacy).children(panel)),
                );

        root = root.children(self.render_overlays(window)).children(date_picker);
        if let Some(popup) = self.render_popup(window, cx) {
            root = root.child(popup);
        }
        if let Some(menu) = self.render_page_menu(cx) {
            root = root.child(menu);
        }
        if let Some(panel) = self.render_address_panel(cx) {
            root = root.child(panel);
        }
        if let Some(editor) = self.render_bookmark_editor(cx) {
            root = root.child(editor);
        }
        if let Some(screen) = self.render_screen(cx) {
            root = root.child(screen);
        }
        if let Some((id, position)) = self.menu
            && let Some(tab) = self.tab(id)
        {
            root = root.child(deferred(anchored().position(position).child(self.render_menu(tab, cx))));
        }
        root
    }
}

impl Browser {
    /// Moves the active tab up or down the list, among the pinned tabs or
    /// among the rest.
    fn shift_tab(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(index) = self.index_of(self.active) else { return };
        let pinned = self.pinned_count();
        let range = if index < pinned { 0..pinned } else { pinned..self.tabs.len() };
        let to = index as isize + by;
        if to < range.start as isize || to >= range.end as isize {
            return;
        }
        self.tabs.swap(index, to as usize);
        cx.notify();
    }

    fn reload(&mut self, _: &Reload, _: &mut Window, _: &mut Context<Self>) {
        if let Some(page) = self.active_page() {
            page.reload();
        }
    }

    fn back(&mut self, _: &Back, _: &mut Window, _: &mut Context<Self>) {
        if let Some(page) = self.active_page() {
            page.go_back();
        }
    }

    fn forward(&mut self, _: &Forward, _: &mut Window, _: &mut Context<Self>) {
        if let Some(page) = self.active_page() {
            page.go_forward();
        }
    }

    fn open_menu(&mut self, id: u64, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.menu = Some((id, position));
        cx.notify();
    }

    fn render_sidebar(&self, nav: gpui::Div, cx: &mut Context<Self>) -> impl IntoElement {
        let now = std::time::SystemTime::now();
        let top = div()
            .h(px(36.))
            .flex()
            .items_center()
            .gap(px(4.))
            .pl(px(2.))
            .child(
                icon_button("sidebar-toggle", "icons/panel-left-close.svg", "Collapse tabs (Ctrl+Alt+Z)")
                    .on_click(cx.listener(|b, _, w, cx| b.toggle_sidebar(&ToggleSidebar, w, cx))),
            )
            .child(div().flex_1())
            .child(nav);

        let pinned = div()
            .id("pinned-grid")
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .min_h(px(44.))
            .rounded(px(8.))
            .drag_over::<DraggedTab>(|s, _, _, _| s.bg(rgb(HOVER)))
            .on_drop(cx.listener(|b, dragged: &DraggedTab, _, cx| b.move_tab(dragged.id, None, true, cx)))
            .children(self.tabs.iter().filter(|tab| tab.pinned.is_some()).map(|tab| {
                let id = tab.id;
                let active = id == self.active;
                div()
                    .id(("pinned", id))
                    .w(px(52.))
                    .h(px(44.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(4.))
                    .rounded(px(8.))
                    .relative()
                    .bg(rgb(if active { SELECTED } else { RAISED }))
                    .hover(|s| s.bg(rgb(SELECTED)))
                    .child(tab_icon(tab, 22.))
                    .when(tab.drifted(), |cell| cell.child(div().w(px(14.)).h(px(2.)).rounded(px(1.)).bg(rgb(MARK))))
                    .when(!active && crate::tabs::unread(&tab.title).is_some(), |cell| cell.child(unread_dot(8.)))
                    .on_click(cx.listener(move |b, _: &ClickEvent, w, cx| b.activate(id, w, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |b, e: &MouseDownEvent, _, cx| b.open_menu(id, e.position, cx)),
                    )
                    .on_drag(DraggedTab { id, label: tab.label() }, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
                    .drag_over::<DraggedTab>(|s, _, _, _| s.border_l_2().border_color(rgb(SEAL)))
                    .on_drop(
                        cx.listener(move |b, dragged: &DraggedTab, _, cx| b.move_tab(dragged.id, Some(id), true, cx)),
                    )
            }));

        let open_header = div()
            .id("open-header")
            .flex()
            .items_center()
            .justify_between()
            .pt(px(10.))
            .pl(px(8.))
            .border_t_1()
            .border_color(rgb(LINE))
            .drag_over::<DraggedTab>(|s, _, _, _| s.border_color(rgb(SEAL)))
            .on_drop(cx.listener(|b, dragged: &DraggedTab, _, cx| {
                let first_open = b.tabs.iter().find(|t| t.pinned.is_none() && t.id != dragged.id).map(|t| t.id);
                b.move_tab(dragged.id, first_open, false, cx)
            }))
            .child(div().text_size(px(11.)).text_color(rgb(MUTED)).child("OPEN"))
            .child(
                div()
                    .id("new-tab")
                    .h(px(28.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(6.))
                    .text_size(px(12.))
                    .text_color(rgb(SOFT))
                    .hover(|s| s.bg(rgb(RAISED)))
                    .child(svg().path("icons/plus.svg").size(px(12.)).text_color(rgb(SOFT)))
                    .child("New tab")
                    .on_click(cx.listener(|b, _, w, cx| b.new_tab(&NewTab, w, cx))),
            );

        let open = div()
            .id("open-tabs")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(self.tabs.iter().filter(|tab| tab.pinned.is_none()).map(|tab| {
                let id = tab.id;
                let active = id == self.active;
                let age = if active { None } else { crate::tabs::age(tab.seen, now) };
                div()
                    .id(("tab", id))
                    .group("tab-row")
                    .relative()
                    .h(px(36.))
                    .flex_shrink_0()
                    .pl(px(8.))
                    .pr(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(6.))
                    .when(active, |row| row.bg(rgb(SELECTED)))
                    .hover(|s| s.bg(rgb(SELECTED)))
                    .text_color(rgb(if active {
                        TEXT_STRONG
                    } else if age.is_some() {
                        MUTED
                    } else {
                        TEXT_SOFT
                    }))
                    .child(div().when(age.is_some(), |icon| icon.opacity(0.55)).child(tab_icon(tab, 16.)))
                    .child(div().flex_1().min_w_0().truncate().child(tab.label()))
                    .when(tab.is_private() && age.is_none(), |row| row.child(private_mark(13.)))
                    .when_some(age, |row, age| {
                        // It gives way to the close button when hovered.
                        row.child(
                            div()
                                .absolute()
                                .right(px(10.))
                                .group_hover("tab-row", |s| s.invisible())
                                .font_family(MONO)
                                .text_size(px(11.))
                                .text_color(rgb(MUTED))
                                .child(age),
                        )
                    })
                    .child(
                        div()
                            .id(("close", id))
                            .size(px(28.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .when(!active, |b| b.opacity(0.))
                            .hover(|s| s.bg(rgb(0x353430)).opacity(1.))
                            .child(svg().path("icons/close.svg").size(px(12.)).text_color(rgb(SOFT)))
                            .tooltip(tooltip::tip("Close tab (Ctrl+W)"))
                            .on_click(cx.listener(move |b, _: &ClickEvent, w, cx| {
                                cx.stop_propagation();
                                b.close(id, w, cx)
                            })),
                    )
                    .on_click(cx.listener(move |b, _: &ClickEvent, w, cx| b.activate(id, w, cx)))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |b, _: &MouseDownEvent, w, cx| b.close(id, w, cx)),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |b, e: &MouseDownEvent, _, cx| b.open_menu(id, e.position, cx)),
                    )
                    .on_drag(DraggedTab { id, label: tab.label() }, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
                    .drag_over::<DraggedTab>(|s, _, _, _| s.border_t_2().border_color(rgb(SEAL)))
                    .on_drop(
                        cx.listener(move |b, dragged: &DraggedTab, _, cx| b.move_tab(dragged.id, Some(id), false, cx)),
                    )
            }))
            .on_drop(cx.listener(|b, dragged: &DraggedTab, _, cx| b.move_tab(dragged.id, None, false, cx)));

        div()
            .w(px(SIDEBAR_WIDTH))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(14.))
            .pt(px(8.))
            .px(px(10.))
            .pb(px(10.))
            .bg(rgb(PANEL))
            .border_r_1()
            .border_color(rgb(LINE))
            .child(top)
            .when(self.pinned_count() > 0, |s| s.child(pinned))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(open_header)
                    .child(open)
                    .children(self.render_earlier(cx)),
            )
            .child(
                div()
                    .pl(px(2.))
                    .flex()
                    .gap(px(4.))
                    .child(
                        icon_button("settings", "icons/settings.svg", "Settings (Ctrl+,)")
                            .on_click(cx.listener(|b, _, w, cx| b.open_settings(&OpenSettings, w, cx))),
                    )
                    .child(
                        icon_button("history", "icons/history.svg", "History and bookmarks (Ctrl+H)")
                            .on_click(cx.listener(|b, _, w, cx| b.open_history(&OpenHistory, w, cx))),
                    ),
            )
    }

    fn render_collapsed_sidebar(&self, can_expand: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let cell = |id: gpui::ElementId, active: bool| {
            div()
                .id(id)
                .w(px(44.))
                .h(px(40.))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(3.))
                .rounded(px(8.))
                .when(active, |c| c.bg(rgb(SELECTED)))
                .hover(|s| s.bg(rgb(SELECTED)))
        };
        let pinned = self.tabs.iter().filter(|tab| tab.pinned.is_some()).map(|tab| {
            let id = tab.id;
            cell(("pinned", id).into(), id == self.active)
                .tooltip(tooltip::plain(tab_tip(tab)))
                .on_drag(DraggedTab { id, label: tab.label() }, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
                .drag_over::<DraggedTab>(|s, _, _, _| s.border_t_2().border_color(rgb(SEAL)))
                .on_drop(cx.listener(move |b, dragged: &DraggedTab, _, cx| b.move_tab(dragged.id, Some(id), true, cx)))
                .relative()
                .child(tab_icon(tab, 22.))
                .when(tab.drifted(), |c| c.child(div().w(px(12.)).h(px(2.)).rounded(px(1.)).bg(rgb(MARK))))
                .when(id != self.active && crate::tabs::unread(&tab.title).is_some(), |c| c.child(unread_dot(7.)))
                .on_click(cx.listener(move |b, _: &ClickEvent, w, cx| b.activate(id, w, cx)))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |b, e: &MouseDownEvent, _, cx| b.open_menu(id, e.position, cx)),
                )
        });
        let now = std::time::SystemTime::now();
        let open = self.tabs.iter().filter(|tab| tab.pinned.is_none()).map(|tab| {
            let id = tab.id;
            let active = id == self.active;
            let aged = !active && crate::tabs::age(tab.seen, now).is_some();
            cell(("tab", id).into(), active)
                .tooltip(tooltip::plain(tab_tip(tab)))
                .relative()
                .when(active, |c| {
                    c.child(
                        div().absolute().left(px(-6.)).top(px(10.)).w(px(3.)).h(px(20.)).rounded(px(2.)).bg(rgb(SEAL)),
                    )
                })
                .on_drag(DraggedTab { id, label: tab.label() }, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
                .drag_over::<DraggedTab>(|s, _, _, _| s.border_t_2().border_color(rgb(SEAL)))
                .on_drop(cx.listener(move |b, dragged: &DraggedTab, _, cx| b.move_tab(dragged.id, Some(id), false, cx)))
                .child(div().when(aged, |icon| icon.opacity(0.55)).child(tab_icon(tab, 18.)))
                .on_click(cx.listener(move |b, _: &ClickEvent, w, cx| b.activate(id, w, cx)))
                .on_mouse_down(MouseButton::Middle, cx.listener(move |b, _: &MouseDownEvent, w, cx| b.close(id, w, cx)))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |b, e: &MouseDownEvent, _, cx| b.open_menu(id, e.position, cx)),
                )
        });
        div()
            .w(px(COLLAPSED_WIDTH))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .pt(px(8.))
            .pb(px(10.))
            .bg(rgb(PANEL))
            .border_r_1()
            .border_color(rgb(LINE))
            // The toggle sits where the expanded list has it, so a second
            // click needs no aim. A window too narrow for the list has none.
            .child(div().h(px(36.)).flex().items_center().when(can_expand, |row| {
                row.child(
                    icon_button("sidebar-toggle", "icons/panel-left-open.svg", "Show tabs (Ctrl+Alt+Z)")
                        .on_click(cx.listener(|b, _, w, cx| b.toggle_sidebar(&ToggleSidebar, w, cx))),
                )
            }))
            .when(self.pinned_count() > 0, |s| {
                s.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .py(px(6.))
                        .border_t_1()
                        .border_b_1()
                        .border_color(rgb(LINE))
                        .children(pinned),
                )
            })
            .child(
                div()
                    .id("open-tabs")
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .children(open)
                    .child(
                        cell("new-tab".into(), false)
                            .tooltip(tooltip::tip("New tab (Ctrl+T)"))
                            .child(svg().path("icons/plus.svg").size(px(14.)).text_color(rgb(SOFT)))
                            .on_click(cx.listener(|b, _, w, cx| b.new_tab(&NewTab, w, cx))),
                    ),
            )
            .child(
                icon_button("history", "icons/history.svg", "History and bookmarks (Ctrl+H)")
                    .on_click(cx.listener(|b, _, w, cx| b.open_history(&OpenHistory, w, cx))),
            )
            .child(
                icon_button("settings", "icons/settings.svg", "Settings (Ctrl+,)")
                    .on_click(cx.listener(|b, _, w, cx| b.open_settings(&OpenSettings, w, cx))),
            )
    }

    fn render_menu(&self, tab: &Tab, cx: &mut Context<Self>) -> impl IntoElement {
        let id = tab.id;
        let item = |key: &'static str, label: &'static str, command: TabCommand| {
            div()
                .id(key)
                .h(px(32.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .hover(|s| s.bg(rgb(SELECTED)))
                .child(label)
                .on_click(cx.listener(move |b, _, window, cx| b.tab_command(id, command, window, cx)))
        };
        let muted = tab.page.as_ref().map(|page| page.is_muted());
        let web = michi_engine::url::is_web(&tab.uri);
        let others = self.tabs.iter().any(|t| t.id != id && t.pinned.is_none());
        let line = || div().h(px(1.)).my(px(4.)).mx(px(6.)).bg(rgb(LINE));
        div()
            .id("tab-menu")
            .w(px(220.))
            .p(px(4.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(rgb(POPOVER))
            .border_1()
            .border_color(rgb(EDGE))
            .text_color(rgb(TEXT))
            .on_mouse_down_out(cx.listener(|b, _, _, cx| {
                b.menu = None;
                cx.notify();
            }))
            .child(item("reload", "Reload", TabCommand::Reload))
            .when(web, |menu| menu.child(item("duplicate", "Duplicate", TabCommand::Duplicate)))
            .when_some(muted, |menu, muted| {
                menu.child(item("mute", if muted { "Unmute tab" } else { "Mute tab" }, TabCommand::Mute(!muted)))
            })
            .when(web, |menu| menu.child(item("copy-address", "Copy address", TabCommand::CopyAddress)))
            .child(line())
            .when(!tab.is_private(), |menu| {
                menu.child(item("pin", if tab.pinned.is_some() { "Unpin tab" } else { "Pin tab" }, TabCommand::Pin))
            })
            .when(tab.drifted(), |menu| {
                menu.child(item("back-to-pinned", "Back to pinned page", TabCommand::BackToPinned))
            })
            .child(line())
            .child(item("close", if tab.pinned.is_some() { "Close page" } else { "Close tab" }, TabCommand::Close))
            .when(others, |menu| menu.child(item("close-others", "Close other tabs", TabCommand::CloseOthers)))
    }

    fn tab_command(&mut self, id: u64, command: TabCommand, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let Some(tab) = self.tab(id) else { return };
        let uri = tab.uri.clone();
        match command {
            TabCommand::Reload => match tab.page.clone() {
                Some(page) => page.reload(),
                // A put-away page loads again when shown.
                None => self.activate(id, window, cx),
            },
            TabCommand::Duplicate => match self.open_tab(Some(&uri), self.private_of(id), cx) {
                Ok(copy) => self.place_next_to(copy, id),
                Err(error) => log::warn!("couldn't open a new tab: {error:#}"),
            },
            TabCommand::Mute(muted) => {
                if let Some(page) = &tab.page {
                    page.set_muted(muted);
                }
            }
            TabCommand::CopyAddress => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(michi_engine::url::clean_link(&uri)))
            }
            TabCommand::Pin => self.toggle_pin(id, cx),
            TabCommand::BackToPinned => self.back_to_pinned(id, cx),
            TabCommand::Close => self.close(id, window, cx),
            TabCommand::CloseOthers => {
                let others: Vec<u64> =
                    self.tabs.iter().filter(|t| t.id != id && t.pinned.is_none()).map(|t| t.id).collect();
                self.activate(id, window, cx);
                for other in others {
                    self.close(other, window, cx);
                }
            }
        }
        cx.notify();
    }
}

/// What the tab menu can do.
#[derive(Clone, Copy)]
enum TabCommand {
    Reload,
    Duplicate,
    Mute(bool),
    CopyAddress,
    Pin,
    BackToPinned,
    Close,
    CloseOthers,
}

/// The padlock at the start of the address: how safely the page arrived.
fn security_badge(security: Security) -> impl IntoElement {
    let badge = div().flex().flex_shrink_0().items_center().gap(px(5.)).pl(px(6.)).text_size(px(12.));
    match security {
        Security::Secure => badge.child(svg().path("icons/lock.svg").size(px(13.)).text_color(rgb(MUTED))),
        Security::NotSecure => badge
            .text_color(rgb(WARNING))
            .child(svg().path("icons/lock-open.svg").size(px(13.)).text_color(rgb(WARNING)))
            .child("Not secure"),
        Security::Local => badge,
    }
}

/// What a tab in the folded tab list says when pointed at: its title, its
/// site, and its unread count.
fn tab_tip(tab: &Tab) -> String {
    let mut text = tab.label().to_string();
    if let Some(site) = michi_engine::url::site_of(&tab.uri).filter(|site| !text.contains(site.as_str())) {
        text = format!("{text} · {site}");
    }
    text
}

fn window_controls() -> impl IntoElement {
    let control = |id: &'static str, path: &'static str, label: &'static str| {
        div()
            .id(id)
            .tooltip(tooltip::tip(label))
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .hover(|s| s.bg(rgb(SELECTED)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(svg().path(path).size(px(14.)).text_color(rgb(STATUS)))
    };
    div()
        .flex()
        .items_center()
        .gap(px(2.))
        .pl(px(10.))
        .border_l_1()
        .border_color(rgb(EDGE))
        .child(
            control("minimize", "icons/window-minimize.svg", "Minimize")
                .on_click(|_, window, _| window.minimize_window()),
        )
        .child(
            control("maximize", "icons/window-maximize.svg", "Maximize").on_click(|_, window, _| window.zoom_window()),
        )
        .child(
            control("close-window", "icons/window-close.svg", "Close window")
                .on_click(|_, window, _| window.remove_window()),
        )
}

#[cfg(test)]
mod tests {
    use super::PageGestures;

    #[test]
    fn wheel_zoom_starts_afresh() {
        let gestures = PageGestures::default();
        gestures.add_zoom(0.6);
        gestures.add_zoom(0.6);
        assert!((gestures.zoom.get() - 1.2).abs() < 1e-6);
        // Turning the other way drops what was left.
        gestures.zoom.set(0.2);
        gestures.add_zoom(-0.3);
        assert!((gestures.zoom.get() + 0.3).abs() < 1e-6);
        // So does a pause.
        gestures.zoom.set(0.4);
        gestures.zoomed_at.set(Some(std::time::Instant::now() - std::time::Duration::from_secs(1)));
        gestures.add_zoom(0.3);
        assert!((gestures.zoom.get() - 0.3).abs() < 1e-6);
    }
}
