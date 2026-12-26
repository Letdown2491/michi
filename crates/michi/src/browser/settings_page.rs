//! The settings screen, shown over the page at `michi:settings`.
//!
//! It's drawn with Michi's own controls rather than gpui-kit's settings
//! component, so its type and controls match the rest of the browser.

use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, IntoElement, ParentElement, PathPromptOptions, Render, SharedString,
    Styled, Window, anchored, deferred, div, prelude::*, px, rgb, svg,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};

mod extensions;

use crate::theme::*;
use std::rc::Rc;
use std::time::Duration;

use michi_engine::{BrowserName, ClearData, Permission, Profile, SiteData};

use crate::history::History;
use crate::settings::{self, Choice, Search, SettingsStore};
use crate::sites::{self, Decision, Site, SiteStore, permission_title};

/// What makes Michi the default browser, where the desktop has no setting.
const SET_DEFAULT: &str = "xdg-settings set default-web-browser io.github.Letdown2491.michi.desktop";

/// The settings screen's address.
pub(super) const SETTINGS_URI: &str = "michi:settings";

/// Facts for the About page, gathered when Michi starts.
#[derive(Clone)]
pub(super) struct About {
    pub webkit: String,
    pub blocklists: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Section {
    General,
    Privacy,
    Sites,
    Extensions,
    Appearance,
    About,
}

impl Section {
    const ALL: [(Section, &'static str, &'static str); 6] = [
        (Section::General, "General", "icons/sliders-horizontal.svg"),
        (Section::Privacy, "Privacy and security", "icons/shield.svg"),
        (Section::Sites, "Sites", "icons/globe.svg"),
        (Section::Extensions, "Extensions", "icons/puzzle.svg"),
        (Section::Appearance, "Appearance", "icons/palette.svg"),
        (Section::About, "About", "icons/info.svg"),
    ];
}

/// The zoom levels offered as the default.
const ZOOMS: [f64; 9] = [0.67, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
const FONT_SIZES: [u32; 10] = [12, 13, 14, 15, 16, 17, 18, 20, 22, 24];
const MINIMUM_FONT_SIZES: [u32; 8] = [0, 9, 10, 11, 12, 13, 14, 16];

pub(super) struct SettingsPage {
    section: Section,
    /// The dropdown whose list is open.
    open: Option<SharedString>,
    search_address: Entity<InputState>,
    about: About,
    profile: Rc<Profile>,
    history: Rc<History>,
    /// The Clear browsing data form, while it's open.
    clearing: Option<Clearing>,
    /// What sites have stored, once WebKit has said.
    site_data: Option<Vec<SiteData>>,
    site_filter: Entity<InputState>,
    /// The site being looked at, by name.
    site: Option<String>,
    /// Whether "Forget this site" is waiting for a second click.
    forgetting: bool,
    loading_sites: bool,
    /// What's typed in the settings search.
    query: Entity<InputState>,
    extensions: extensions::ExtensionsState,
}

/// The choices in the Clear browsing data form.
struct Clearing {
    range: &'static str,
    history: bool,
    site_data: bool,
    cache: bool,
    state: ClearState,
}

#[derive(Clone, Copy, PartialEq)]
enum ClearState {
    Choosing,
    Working,
    Done,
    Failed,
}

const RANGES: [(&str, &str, Option<u64>); 5] = [
    ("hour", "The last hour", Some(60 * 60)),
    ("day", "The last day", Some(24 * 60 * 60)),
    ("week", "The last week", Some(7 * 24 * 60 * 60)),
    ("month", "The last four weeks", Some(28 * 24 * 60 * 60)),
    ("all", "Everything", None),
];

/// A dropdown's choices: what's stored, and what's shown.
type Options = Vec<(SharedString, SharedString)>;

impl SettingsPage {
    /// Closes an open dropdown. Gives whether one was open.
    pub(super) fn close_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.open.take().is_some();
        if open {
            cx.notify();
        }
        open
    }

    pub(super) fn new(
        about: About,
        profile: Rc<Profile>,
        history: Rc<History>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let current = settings::get(cx).custom_search.clone();
        let search_address = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("https://example.org/search?q=%s");
            input.set_value(current, window, cx);
            input
        });
        cx.subscribe(&search_address, |_, input, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                let value = input.read(cx).value().trim().to_string();
                settings::update(cx, |s| s.custom_search = value);
            }
        })
        .detach();
        cx.observe_global::<SettingsStore>(|_, cx| cx.notify()).detach();
        cx.observe_global::<SiteStore>(|_, cx| cx.notify()).detach();
        let site_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Search sites"));
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search settings"));
        cx.subscribe(&query, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&site_filter, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        })
        .detach();
        Self {
            section: Section::General,
            open: None,
            search_address,
            about,
            profile,
            history,
            clearing: None,
            site_data: None,
            site_filter,
            site: None,
            forgetting: false,
            loading_sites: false,
            query,
            extensions: extensions::ExtensionsState::new(window, cx),
        }
    }

    /// Puts the cursor in the settings search.
    pub(super) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    /// Shows Privacy and security, where browsing data is cleared.
    pub(super) fn show_privacy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go_to(Section::Privacy, window, cx);
    }

    fn go_to(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.section = section;
        self.open = None;
        self.site = None;
        self.forgetting = false;
        self.query.update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    /// Matching settings from every section, each still working.
    fn render_search(&self, query: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut results = Vec::new();
        for (section, label, icon) in Section::ALL {
            let blocks = match section {
                Section::General => self.render_general(cx),
                Section::Privacy => self.render_privacy(cx),
                Section::Appearance => self.render_appearance(cx),
                Section::About => self.render_about(),
                Section::Extensions => self.render_extensions(cx),
                Section::Sites => {
                    let link = div()
                        .id("search-sites")
                        .hover(|s| s.bg(rgb(HOVER)))
                        .child(
                            row(
                                "Zoom, permissions and stored data for each site",
                                None,
                                svg()
                                    .path("icons/chevron-right.svg")
                                    .size(px(16.))
                                    .text_color(rgb(MUTED))
                                    .into_any_element(),
                            )
                            .element,
                        )
                        .on_click(cx.listener(|page, _, window, cx| page.go_to(Section::Sites, window, cx)))
                        .into_any_element();
                    vec![group(
                        "",
                        vec![item(
                            "permissions camera microphone location notifications zoom forget site data cookies",
                            link,
                        )],
                    )]
                }
            };
            let section_words = label.to_lowercase();
            let mut cards = Vec::new();
            for block in blocks {
                let Block::Group { heading, items } = block else { continue };
                let context = format!("{section_words} {}", heading.to_lowercase());
                let kept: Vec<AnyElement> = items
                    .into_iter()
                    .filter(|i| matches(&format!("{context} {}", i.words), query))
                    .map(|i| i.element)
                    .collect();
                if !kept.is_empty() {
                    cards.push(card(heading, kept));
                }
            }
            if cards.is_empty() {
                continue;
            }
            results.push(
                div()
                    .id(SharedString::from(format!("result-{label}")))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .mb(px(-12.))
                    .text_size(px(15.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(TEXT_STRONG))
                    .hover(|s| s.text_color(rgb(TEXT)))
                    .child(svg().path(icon).size(px(16.)).text_color(rgb(MUTED)))
                    .child(label)
                    .on_click(cx.listener(move |page, _, window, cx| page.go_to(section, window, cx)))
                    .into_any_element(),
            );
            results.extend(cards);
        }
        if results.is_empty() {
            results.push(div().pl(px(2.)).child(description("No settings match.")).into_any_element());
        }
        results
    }

    /// Asks WebKit what sites have stored.
    fn load_sites(&mut self, cx: &mut Context<Self>) {
        if self.loading_sites {
            return;
        }
        self.loading_sites = true;
        let (tx, rx) = async_channel::bounded(1);
        self.profile.site_data(move |data| {
            tx.try_send(data).ok();
        });
        cx.spawn(async move |page, cx| {
            if let Ok(data) = rx.recv().await {
                page.update(cx, |page, cx| {
                    page.site_data = Some(data);
                    page.loading_sites = false;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn render_nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let searching = !self.query.read(cx).value().trim().is_empty();
        div()
            .w(px(200.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .pt(px(28.))
            .px(px(12.))
            .border_r_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .child(
                div()
                    .mb(px(10.))
                    .h(px(34.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .rounded(px(7.))
                    .bg(rgb(FIELD))
                    .border_1()
                    .border_color(rgb(FIELD_LINE))
                    .text_size(px(14.))
                    .child(svg().path("icons/search.svg").size(px(14.)).text_color(rgb(MUTED)))
                    .child(div().flex_1().min_w_0().child(Input::new(&self.query).appearance(false))),
            )
            .children(Section::ALL.into_iter().map(|(section, label, icon)| {
                let selected = section == self.section && !searching;
                div()
                    .id(label)
                    .h(px(36.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(7.))
                    .text_size(px(14.))
                    .text_color(rgb(if selected { TEXT_STRONG } else { SOFT }))
                    .when(selected, |item| item.bg(rgb(SELECTED)))
                    .when(!selected, |item| item.hover(|s| s.bg(rgb(FIELD)).text_color(rgb(TEXT))))
                    .child(svg().path(icon).size(px(16.)).text_color(rgb(if selected { TEXT_STRONG } else { MUTED })))
                    .child(label)
                    .on_click(cx.listener(move |page, _, window, cx| page.go_to(section, window, cx)))
            }))
    }

    /// A dropdown showing `current`, which calls `pick` with the chosen key.
    fn select(
        &self,
        id: impl Into<SharedString>,
        options: Options,
        current: SharedString,
        pick: impl Fn(&mut Self, &str, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id: SharedString = id.into();
        let open = self.open.as_ref() == Some(&id);
        let label = options.iter().find(|(key, _)| *key == current).map(|(_, l)| l.clone()).unwrap_or(current.clone());
        let pick = std::rc::Rc::new(pick);
        let button = div()
            .id(id.clone())
            .h(px(34.))
            .min_w(px(150.))
            .pl(px(12.))
            .pr(px(10.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .rounded(px(7.))
            .bg(rgb(FIELD))
            .border_1()
            .border_color(rgb(if open { FIELD_HOVER_LINE } else { FIELD_LINE }))
            .hover(|s| s.border_color(rgb(FIELD_HOVER_LINE)))
            .text_size(px(14.))
            .text_color(rgb(TEXT_STRONG))
            .child(label)
            .child(svg().path("icons/chevron-down.svg").size(px(14.)).text_color(rgb(MUTED)))
            .on_click(cx.listener({
                let id = id.clone();
                move |page, _, _, cx| {
                    page.open = if page.open.as_ref() == Some(&id) { None } else { Some(id.clone()) };
                    cx.notify();
                }
            }));
        let list = open.then(|| {
            let items = options.into_iter().map(|(key, label)| {
                let chosen = key == current;
                let pick = pick.clone();
                div()
                    .id(SharedString::from(format!("{id}-{key}")))
                    .h(px(32.))
                    .pl(px(8.))
                    .pr(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(6.))
                    .hover(|s| s.bg(rgb(SELECTED)))
                    .child(div().size(px(14.)).flex_shrink_0().when(chosen, |slot| {
                        slot.child(svg().path("icons/check.svg").size(px(14.)).text_color(rgb(TEXT_STRONG)))
                    }))
                    .child(label)
                    .on_click(cx.listener(move |page, _: &ClickEvent, _, cx| {
                        pick(page, &key, cx);
                        page.open = None;
                        cx.notify();
                    }))
            });
            let menu = div()
                .id(SharedString::from(format!("{id}-list")))
                .min_w(px(190.))
                .max_h(px(320.))
                .overflow_y_scroll()
                .p(px(4.))
                .flex()
                .flex_col()
                .rounded(px(8.))
                .bg(rgb(POPOVER))
                .border_1()
                .border_color(rgb(POPOVER_LINE))
                .shadow_lg()
                .text_size(px(14.))
                .text_color(rgb(TEXT_STRONG))
                .children(items)
                .on_mouse_down_out(cx.listener(|page, _, _, cx| {
                    page.open = None;
                    cx.notify();
                }));
            div().absolute().top(px(38.)).right_0().child(deferred(
                anchored().anchor(gpui::Anchor::TopRight).snap_to_window_with_margin(px(8.)).child(menu),
            ))
        });
        div().relative().flex_shrink_0().child(button).children(list).into_any_element()
    }

    fn choice<C: Choice>(
        &self,
        id: &'static str,
        get: fn(&settings::Settings) -> C,
        set: fn(&mut settings::Settings, C),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let options =
            C::ALL.iter().map(|(_, key, label)| (SharedString::from(*key), SharedString::from(*label))).collect();
        let current = get(settings::get(cx)).key().into();
        self.select(
            id,
            options,
            current,
            move |_, key, cx| {
                if let Some(value) = C::from_key(key) {
                    settings::update(cx, |s| set(s, value));
                }
            },
            cx,
        )
    }

    fn numbers(
        &self,
        id: &'static str,
        values: &[u32],
        label: fn(u32) -> String,
        get: fn(&settings::Settings) -> u32,
        set: fn(&mut settings::Settings, u32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let options =
            values.iter().map(|v| (SharedString::from(v.to_string()), SharedString::from(label(*v)))).collect();
        let current = get(settings::get(cx)).to_string().into();
        self.select(
            id,
            options,
            current,
            move |_, key, cx| {
                if let Ok(value) = key.parse() {
                    settings::update(cx, |s| set(s, value));
                }
            },
            cx,
        )
    }

    fn render_general(&self, cx: &mut Context<Self>) -> Vec<Block> {
        let s = settings::get(cx).clone();
        let mut search = vec![
            row(
                "Search engine",
                Some("Used for anything typed in the address bar that isn't an address."),
                self.choice("search", |s| s.search, |s, v| s.search = v, cx),
            )
            .keywords("duckduckgo startpage brave kagi ecosia google default"),
        ];
        if s.search == Search::Custom {
            let valid = settings::valid_search(&s.custom_search);
            let note = if s.custom_search.is_empty() || valid {
                "Paste a search results address with %s where the words go."
            } else {
                "This needs to start with https:// and contain %s. DuckDuckGo is used until it does."
            };
            search.push(item(
                "search address another search engine custom",
                div()
                    .px(px(16.))
                    .py(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(title("Search address"))
                    .child(
                        div()
                            .h(px(34.))
                            .px(px(6.))
                            .flex()
                            .items_center()
                            .rounded(px(7.))
                            .bg(rgb(FIELD))
                            .border_1()
                            .border_color(rgb(FIELD_LINE))
                            .text_size(px(14.))
                            .child(Input::new(&self.search_address).appearance(false)),
                    )
                    .child(description(note))
                    .into_any_element(),
            ));
        }
        let downloads_dir = s.downloads_dir.clone();
        let shown = downloads_dir.clone().unwrap_or_else(default_downloads_dir);
        vec![
            group(
                "Default browser",
                vec![
                    row(
                        "Open links with Michi",
                        Some(&format!(
                            "Michi can't make itself the default. In GNOME, choose it under Default Apps. Elsewhere, run: {SET_DEFAULT}"
                        )),
                        button("copy-default", "Copy command")
                            .on_click(|_: &ClickEvent, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(SET_DEFAULT.into()))
                            })
                            .into_any_element(),
                    )
                    .keywords("default browser links xdg-settings"),
                ],
            ),
            group(
                "Startup",
                vec![
                    row(
                        "When Michi starts",
                        Some("Pinned tabs always come back."),
                        self.choice("startup", |s| s.startup, |s, v| s.startup = v, cx),
                    )
                    .keywords("restore tabs session start fresh"),
                ],
            ),
            group(
                "Tabs",
                vec![
                    row(
                        "Move tabs you haven't looked at to History",
                        Some("They wait under Earlier in the tab list, and come back as they were. Pinned tabs stay."),
                        self.choice("settle-after", |s| s.settle_after, |s, v| s.settle_after = v, cx),
                    )
                    .keywords("close old idle tabs earlier tidy settle"),
                ],
            ),
            group("Search", search),
            group(
                "Downloads",
                vec![
                    row(
                        "Save downloads to",
                        Some(&shown.display().to_string()),
                        div()
                            .flex()
                            .gap(px(8.))
                            .flex_shrink_0()
                            .when(downloads_dir.is_some(), |buttons| {
                                buttons.child(
                                    button("downloads-reset", "Use Downloads")
                                        .on_click(|_, _, cx| settings::update(cx, |s| s.downloads_dir = None)),
                                )
                            })
                            .child(button("downloads-change", "Change…").on_click(|_, _, cx| choose_folder(cx)))
                            .into_any_element(),
                    )
                    .keywords("folder location"),
                ],
            ),
            group(
                "Zoom",
                vec![row(
                    "Default zoom",
                    Some("Sites you've zoomed keep their own zoom."),
                    self.select(
                        "zoom",
                        ZOOMS
                            .iter()
                            .map(|z| (SharedString::from(z.to_string()), SharedString::from(percent(*z))))
                            .collect(),
                        s.default_zoom.to_string().into(),
                        |_, key, cx| {
                            if let Ok(zoom) = key.parse() {
                                settings::update(cx, |s| s.default_zoom = zoom);
                            }
                        },
                        cx,
                    ),
                )],
            ),
        ]
    }

    fn render_privacy(&self, cx: &mut Context<Self>) -> Vec<Block> {
        let s = settings::get(cx).clone();
        let switch = |id: &'static str, on: bool, flip: fn(&mut settings::Settings)| {
            toggle(id, on, move |cx| settings::update(cx, flip))
        };
        let mut blocking = vec![
            row(
                "Block ads and trackers",
                Some("Uses uBlock Origin Lite's lists. Michi looks for new ones when it starts, at most once a day."),
                switch("ad-blocking", s.ad_blocking, |s| s.ad_blocking = !s.ad_blocking),
            )
            .keywords("adblock ublock filters"),
        ];
        if s.ad_blocking {
            blocking.extend([
                row(
                    "Block malware and scam sites",
                    None,
                    switch("block-malware", s.block_malware, |s| s.block_malware = !s.block_malware),
                ),
                row(
                    "Hide cookie notices",
                    Some("Most sites then use their default, which often means fewer cookies."),
                    switch("block-cookie-notices", s.block_cookie_notices, |s| {
                        s.block_cookie_notices = !s.block_cookie_notices
                    }),
                ),
                row(
                    "Hide other annoyances",
                    Some("Newsletter pop-ups, notification prompts, chat widgets and social media buttons."),
                    switch("block-annoyances", s.block_annoyances, |s| s.block_annoyances = !s.block_annoyances),
                ),
            ]);
        }
        vec![
            group("Ad blocking", blocking),
            group("Cookies and tracking", vec![
                row(
                    "Cookies",
                    Some("Cross-site cookies let companies follow you from site to site. Blocking them rarely breaks anything."),
                    self.choice("cookies", |s| s.cookies, |s, v| s.cookies = v, cx),
                ).keywords("third-party third party"),
                row(
                    "Tracking prevention",
                    Some("Limits what sites recognised as trackers can store and see."),
                    switch("tracking-prevention", s.tracking_prevention, |s| s.tracking_prevention = !s.tracking_prevention),
                ).keywords("itp trackers"),
                row(
                    "Ask sites not to sell or share your data",
                    Some("Tells sites through Global Privacy Control. In some places, sites are required to honour it."),
                    switch("gpc", s.global_privacy_control, |s| s.global_privacy_control = !s.global_privacy_control),
                ).keywords("gpc global privacy control do not track dnt"),
            ]),
            group("Connections", vec![row(
                "Always use secure connections",
                Some("Loads sites over HTTPS. If a site doesn't support it, Michi asks before continuing."),
                switch("https-only", s.https_only, |s| s.https_only = !s.https_only),
            ).keywords("https only http encrypted")]),
            group("Browsing data", self.render_browsing_data(&s, cx)),
        ]
    }

    fn render_browsing_data(&self, s: &settings::Settings, cx: &mut Context<Self>) -> Vec<Item> {
        let mut rows = vec![
            row(
                "Delete cookies and site data when Michi closes",
                Some("You'll be signed out of sites each time. Tabs still come back."),
                toggle("forget-on-close", s.forget_on_close, |cx| {
                    settings::update(cx, |s| s.forget_on_close = !s.forget_on_close)
                }),
            )
            .keywords("forget clear on exit quit"),
            row(
                "Clear History when Michi closes",
                Some("Tabs still come back, and bookmarks stay."),
                toggle("forget-history-on-close", s.forget_history_on_close, |cx| {
                    settings::update(cx, |s| s.forget_history_on_close = !s.forget_history_on_close)
                }),
            )
            .keywords("forget clear history on exit quit"),
        ];
        let Some(clearing) = &self.clearing else {
            rows.push(row(
                "Clear browsing data",
                Some("Remove History, cookies, site data and cached files. Bookmarks stay."),
                button("clear-open", "Clear…")
                    .on_click(cx.listener(|page, _, _, cx| {
                        page.clearing = Some(Clearing {
                            range: "hour",
                            history: true,
                            site_data: true,
                            cache: true,
                            state: ClearState::Choosing,
                        });
                        cx.notify();
                    }))
                    .into_any_element(),
            ));
            return rows;
        };
        let state = clearing.state;
        let ranges =
            RANGES.iter().map(|(key, label, _)| (SharedString::from(*key), SharedString::from(*label))).collect();
        let range_select = self.select(
            "clear-range",
            ranges,
            clearing.range.into(),
            |page, key, _| {
                if let Some(clearing) = &mut page.clearing
                    && let Some((range, ..)) = RANGES.iter().find(|(k, ..)| *k == key)
                {
                    clearing.range = range;
                    clearing.state = ClearState::Choosing;
                }
            },
            cx,
        );
        let checkbox =
            |id: &'static str, label: &'static str, about: &'static str, on: bool, flip: fn(&mut Clearing)| {
                div()
                    .id(id)
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .child(checkmark(on))
                    .child(div().flex().flex_col().gap(px(2.)).child(title(label)).child(description(about)))
                    .on_click(cx.listener(move |page, _, _, cx| {
                        if let Some(clearing) = &mut page.clearing {
                            flip(clearing);
                            cx.notify();
                        }
                    }))
            };
        let nothing = !clearing.history && !clearing.site_data && !clearing.cache;
        let status = match state {
            ClearState::Choosing => None,
            ClearState::Working => Some("Clearing…"),
            ClearState::Done => Some("Cleared."),
            ClearState::Failed => Some("Something went wrong. Some data may not have been cleared."),
        };
        rows.push(item(
            "clear browsing data cookies site data cached files",
            div()
                .px(px(16.))
                .py(px(14.))
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(24.))
                        .child(title("Clear browsing data from"))
                        .child(range_select),
                )
                .child(checkbox(
                    "clear-history",
                    "History",
                    "Where your tabs have been. Bookmarks stay.",
                    clearing.history,
                    |c| c.history = !c.history,
                ))
                .child(checkbox(
                    "clear-site-data",
                    "Cookies and site data",
                    "Signs you out of most sites.",
                    clearing.site_data,
                    |c| c.site_data = !c.site_data,
                ))
                .child(checkbox(
                    "clear-cache",
                    "Cached files and images",
                    "Pages may load more slowly the first time.",
                    clearing.cache,
                    |c| c.cache = !c.cache,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(8.))
                        .children(status.map(|text| div().mr_auto().child(description(text))))
                        .child(
                            button("clear-cancel", if state == ClearState::Done { "Close" } else { "Cancel" })
                                .on_click(cx.listener(|page, _, _, cx| {
                                    page.clearing = None;
                                    cx.notify();
                                })),
                        )
                        .when(state != ClearState::Done, |buttons| {
                            buttons.child(
                                primary_button("clear-confirm", "Clear data")
                                    .when(nothing || state == ClearState::Working, |b| b.opacity(0.45))
                                    .when(!nothing && state != ClearState::Working, |b| {
                                        b.on_click(cx.listener(|page, _, _, cx| page.clear(cx)))
                                    }),
                            )
                        }),
                )
                .into_any_element(),
        ));
        rows
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        let Some(clearing) = &mut self.clearing else { return };
        clearing.state = ClearState::Working;
        let within = RANGES
            .iter()
            .find(|(key, ..)| *key == clearing.range)
            .and_then(|(_, _, secs)| *secs)
            .map(Duration::from_secs);
        let mut history_ok = true;
        if clearing.history {
            let since = within.map(|within| crate::history::now() - within.as_secs() as i64);
            history_ok = match self.history.clear(since) {
                Ok(_) => true,
                Err(error) => {
                    log::warn!("couldn't clear History: {error}");
                    false
                }
            };
            // The icon database lists the pages visited, too.
            self.profile.clear_page_icons();
        }
        let (tx, rx) = async_channel::bounded(1);
        if clearing.site_data || clearing.cache {
            self.profile.clear_data(
                ClearData { site_data: clearing.site_data, cache: clearing.cache },
                within,
                move |ok| {
                    tx.try_send(ok && history_ok).ok();
                },
            );
        } else {
            tx.try_send(history_ok).ok();
        }
        cx.spawn(async move |page, cx| {
            let ok = rx.recv().await.unwrap_or(false);
            page.update(cx, |page, cx| {
                if let Some(clearing) = &mut page.clearing {
                    clearing.state = if ok { ClearState::Done } else { ClearState::Failed };
                }
                page.site_data = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_sites(&self, cx: &mut Context<Self>) -> Vec<Block> {
        let Some(data) = &self.site_data else {
            return vec![Block::Note(div().pl(px(2.)).child(description("Loading…")).into_any_element())];
        };
        let all = sites::get(cx).sites(data);
        if let Some(name) = &self.site
            && let Some(site) = all.iter().find(|s| &s.name == name)
        {
            return self.render_site(site, cx);
        }
        let filter = self.site_filter.read(cx).value().trim().to_lowercase();
        let shown: Vec<&Site> = all
            .iter()
            .filter(|s| filter.is_empty() || s.name.contains(&filter) || s.hosts.iter().any(|h| h.contains(&filter)))
            .collect();
        let summaries: Vec<String> = shown.iter().map(|site| summary(sites::get(cx), site)).collect();
        let rows: Vec<Item> = shown
            .iter()
            .zip(summaries)
            .map(|(site, summary)| {
                let name = site.name.clone();
                div()
                    .id(SharedString::from(format!("site-{name}")))
                    .px(px(16.))
                    .py(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .hover(|s| s.bg(rgb(HOVER)))
                    .child(super::site_tile(&format!("https://{name}/"), &name, 24.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(title(&site.name))
                            .child(description(&summary)),
                    )
                    .child(svg().path("icons/chevron-right.svg").size(px(16.)).text_color(rgb(MUTED)))
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.site = Some(name.clone());
                        page.forgetting = false;
                        page.open = None;
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .map(|element| item("", element))
            .collect();
        let search = div()
            .h(px(36.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded(px(8.))
            .bg(rgb(FIELD))
            .border_1()
            .border_color(rgb(FIELD_LINE))
            .text_size(px(14.))
            .child(svg().path("icons/search.svg").size(px(14.)).text_color(rgb(MUTED)))
            .child(div().flex_1().child(Input::new(&self.site_filter).appearance(false)))
            .into_any_element();
        let empty = if all.is_empty() {
            "Sites you visit will show up here once they store something, or once you zoom them or answer a permission question."
        } else {
            "No sites match."
        };
        let list = if rows.is_empty() {
            div().pl(px(2.)).child(description(empty)).into_any_element()
        } else {
            group_without_heading(rows)
        };
        vec![
            Block::Note(
                div()
                    .text_size(px(14.))
                    .text_color(rgb(SOFT))
                    .child("Zoom, permissions and stored data for each site.")
                    .into_any_element(),
            ),
            Block::Note(search),
            Block::Note(list),
        ]
    }

    fn render_site(&self, site: &Site, cx: &mut Context<Self>) -> Vec<Block> {
        let decisions: Vec<_> = Permission::ALL.iter().map(|p| sites::get(cx).site_decision(site, *p)).collect();
        let site_zoom = sites::get(cx).site_zoom(site);
        let mut permissions: Vec<_> = Permission::ALL
            .iter()
            .zip(decisions)
            .map(|(&permission, decision)| {
                let current = match decision {
                    None => "ask",
                    Some(Decision::Allow) => "allow",
                    Some(Decision::Block) => "block",
                };
                let site = site.clone();
                let id: &'static str = match permission {
                    Permission::Camera => "site-camera",
                    Permission::Microphone => "site-microphone",
                    Permission::Location => "site-location",
                    Permission::Notifications => "site-notifications",
                    Permission::Cookies => "site-cookies",
                };
                row(
                    permission_title(permission),
                    None,
                    self.select(
                        id,
                        vec![
                            ("ask".into(), "Ask".into()),
                            ("allow".into(), "Allow".into()),
                            ("block".into(), "Block".into()),
                        ],
                        current.into(),
                        move |_, key, cx| {
                            let decision = match key {
                                "allow" => Some(Decision::Allow),
                                "block" => Some(Decision::Block),
                                _ => None,
                            };
                            sites::update(cx, |store| store.set_site_decision(&site, permission, decision));
                        },
                        cx,
                    ),
                )
            })
            .collect();
        let default_zoom = settings::get(cx).default_zoom;
        let zoom_value = site_zoom.map(|z| z.to_string()).unwrap_or_else(|| "default".into());
        let mut zoom_options: Options = vec![("default".into(), format!("Default ({})", percent(default_zoom)).into())];
        zoom_options.extend(ZOOMS.iter().map(|z| (SharedString::from(z.to_string()), SharedString::from(percent(*z)))));
        let zoom_site = site.clone();
        let zoom = row(
            "Zoom",
            None,
            self.select(
                "site-zoom",
                zoom_options,
                zoom_value.into(),
                move |_, key, cx| {
                    let level = key.parse().ok();
                    sites::update(cx, |store| store.set_site_zoom(&zoom_site, level));
                },
                cx,
            ),
        );
        let blocking_site = site.clone();
        let blocking = row(
            "Ads and trackers",
            None,
            self.select(
                "site-blocking",
                vec![("block".into(), "Block".into()), ("allow".into(), "Allow".into())],
                if sites::get(cx).site_blocks(site) { "block" } else { "allow" }.into(),
                move |_, key, cx| {
                    sites::update(cx, |store| store.set_site_blocking(&blocking_site, key == "block"));
                },
                cx,
            ),
        );
        let reading_site = site.clone();
        let reading = row(
            "Reading view",
            Some("Its articles open in the reading view."),
            self.select(
                "site-reading",
                vec![("off".into(), "Off".into()), ("on".into(), "On".into())],
                if sites::get(cx).site_reads(site) { "on" } else { "off" }.into(),
                move |_, key, cx| {
                    sites::update(cx, |store| store.set_site_reading(&reading_site, key == "on"));
                },
                cx,
            ),
        );
        let browser_site = site.clone();
        let browser = row(
            "Browser",
            Some(
                "Michi tells sites it's Safari, which shares its engine. If this site says your browser isn't supported, try another.",
            ),
            self.select(
                "site-browser",
                BrowserName::ALL.iter().map(|b| (b.name().to_lowercase().into(), b.name().into())).collect(),
                sites::get(cx).site_browser(site).name().to_lowercase().into(),
                move |_, key, cx| {
                    let chosen = BrowserName::ALL.into_iter().find(|b| b.name().to_lowercase() == key);
                    if let Some(chosen) = chosen {
                        sites::update(cx, |store| store.set_site_browser(&browser_site, chosen));
                    }
                },
                cx,
            ),
        );
        let stored = match &site.data {
            Some(data) => stored_summary(data),
            None => "Nothing stored".into(),
        };
        let forget = if self.forgetting {
            let forget = div()
                .px(px(16.))
                .py(px(14.))
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(title(&format!("Forget {}?", site.name)))
                .child(description(
                    "This deletes its cookies and stored data, which signs you out of it, its History, and resets its permissions, zoom, reading view and browser. Bookmarks stay.",
                ))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(button("forget-cancel", "Cancel").on_click(cx.listener(|page, _, _, cx| {
                            page.forgetting = false;
                            cx.notify();
                        })))
                        .child(primary_button("forget-confirm", "Forget").on_click({
                            let site = site.clone();
                            cx.listener(move |page, _, _, cx| page.forget(&site, cx))
                        })),
                )
                .into_any_element();
            item("", forget)
        } else {
            row(
                "Stored data",
                Some(&stored),
                button("forget-open", "Forget this site…")
                    .on_click(cx.listener(|page, _, _, cx| {
                        page.forgetting = true;
                        cx.notify();
                    }))
                    .into_any_element(),
            )
        };
        let mut groups = {
            permissions.push(blocking);
            vec![
                group("Permissions", permissions),
                group("Zoom", vec![zoom]),
                group("Reading view", vec![reading]),
                group("Browser", vec![browser]),
                group("Stored data", vec![forget]),
            ]
        };
        if !site.hosts.is_empty() {
            groups.push(Block::Note(
                div()
                    .pl(px(2.))
                    .child(description(&format!("Also covers {}.", site.hosts.join(", "))))
                    .into_any_element(),
            ));
        }
        groups
    }

    fn forget(&mut self, site: &Site, cx: &mut Context<Self>) {
        sites::update(cx, |store| store.forget(site));
        if let Err(error) = self.history.forget_site(&site.name) {
            crate::store::tell(format!("Michi couldn't remove {}'s History: {error}", site.name));
        }
        self.forgetting = false;
        self.site = None;
        if site.data.is_some() {
            let (tx, rx) = async_channel::bounded(1);
            self.profile.forget_site(&site.name, move |ok| {
                tx.try_send(ok).ok();
            });
            let name = site.name.clone();
            cx.spawn(async move |page, cx| {
                if rx.recv().await != Ok(true) {
                    crate::store::tell(format!("Michi couldn't remove everything {name} stored."));
                }
                page.update(cx, |page, cx| {
                    page.site_data = None;
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    fn render_appearance(&self, cx: &mut Context<Self>) -> Vec<Block> {
        let collapse = settings::get(cx).collapse_when_narrow;
        vec![
            group(
                "Pages",
                vec![
                    row(
                        "Colours",
                        Some("Sites with light and dark versions show the one chosen here."),
                        self.choice("colours", |s| s.page_colors, |s, v| s.page_colors = v, cx),
                    )
                    .keywords("colors dark mode light theme"),
                    row(
                        "Font size",
                        None,
                        self.numbers(
                            "font-size",
                            &FONT_SIZES,
                            |v| format!("{v}"),
                            |s| s.font_size,
                            |s, v| s.font_size = v,
                            cx,
                        ),
                    ),
                    row(
                        "Smallest font size",
                        Some("Text smaller than this is enlarged."),
                        self.numbers(
                            "minimum-font-size",
                            &MINIMUM_FONT_SIZES,
                            |v| if v == 0 { "No limit".into() } else { format!("{v}") },
                            |s| s.minimum_font_size,
                            |s, v| s.minimum_font_size = v,
                            cx,
                        ),
                    ),
                ],
            ),
            group(
                "Reading view",
                vec![
                    row("Font", None, self.choice("reading-font", |s| s.reading_font, |s, v| s.reading_font = v, cx))
                        .keywords("reader typeface"),
                    row(
                        "Width",
                        Some("How wide the column of text is."),
                        self.choice("reading-width", |s| s.reading_width, |s, v| s.reading_width = v, cx),
                    )
                    .keywords("reader column"),
                ],
            ),
            group(
                "Tabs",
                vec![
                    row(
                        "Shrink the tab list on narrow windows",
                        Some("Shows tabs as icons when the page would otherwise get narrower than 600 pixels."),
                        toggle("collapse", collapse, |cx| {
                            settings::update(cx, |s| s.collapse_when_narrow = !s.collapse_when_narrow)
                        }),
                    )
                    .keywords("sidebar collapse"),
                ],
            ),
        ]
    }

    fn render_about(&self) -> Vec<Block> {
        let fact = |label: &'static str, value: String| {
            let element = div()
                .px(px(16.))
                .py(px(12.))
                .flex()
                .justify_between()
                .gap(px(16.))
                .text_size(px(14.))
                .child(div().text_color(rgb(SOFT)).child(label))
                .child(div().text_color(rgb(TEXT_STRONG)).child(value.clone()))
                .into_any_element();
            item(&format!("{label} {value}"), element)
        };
        let blocklists = self
            .about
            .blocklists
            .clone()
            .map(|r| format!("uBlock Origin Lite {r}"))
            .unwrap_or_else(|| "Not downloaded yet".into());
        let note = |text: &'static str| {
            item(
                text,
                div().px(px(16.)).py(px(12.)).text_size(px(14.)).text_color(rgb(SOFT)).child(text).into_any_element(),
            )
        };
        vec![
            group(
                "Michi",
                vec![
                    fact("Version", env!("CARGO_PKG_VERSION").into()),
                    fact("WebKit", self.about.webkit.clone()),
                    fact("Ad blocking lists", blocklists),
                ],
            ),
            group(
                "Licences",
                vec![
                    note("Michi is free software under the MIT licence."),
                    note("Pages are drawn by WPE WebKit, under the LGPL and BSD licences."),
                    note("Icons are from Lucide, under the ISC licence."),
                    note(
                        "Ad blocking uses uBlock Origin Lite's lists (GPL and CC BY-SA), downloaded while Michi runs and never shipped with it.",
                    ),
                ],
            ),
        ]
    }
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.section == Section::Sites && self.site_data.is_none() {
            self.load_sites(cx);
        }
        let query = self.query.read(cx).value().trim().to_lowercase();
        let searching = !query.is_empty();
        let (heading, groups) = if searching {
            ("Search results".to_string(), self.render_search(&query, cx))
        } else {
            let (heading, blocks) = match self.section {
                Section::General => ("General".to_string(), self.render_general(cx)),
                Section::Privacy => ("Privacy and security".into(), self.render_privacy(cx)),
                Section::Sites => match &self.site {
                    Some(name) => (name.clone(), self.render_sites(cx)),
                    None => ("Sites".into(), self.render_sites(cx)),
                },
                Section::Extensions => ("Extensions".into(), self.render_extensions(cx)),
                Section::Appearance => ("Appearance".into(), self.render_appearance(cx)),
                Section::About => ("About".into(), self.render_about()),
            };
            (heading, blocks.into_iter().map(Block::into_element).collect())
        };
        div().size_full().flex().bg(rgb(BG)).text_color(rgb(TEXT)).child(self.render_nav(cx)).child(
            div().id("settings-content").flex_1().min_w_0().h_full().overflow_y_scroll().child(
                div()
                    .w_full()
                    .max_w(px(720.))
                    .mx_auto()
                    .px(px(32.))
                    .pt(px(28.))
                    .pb(px(48.))
                    .flex()
                    .flex_col()
                    .gap(px(28.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .when(!searching && self.section == Section::Sites && self.site.is_some(), |head| {
                                head.child(
                                    div()
                                        .id("sites-back")
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .ml(px(-4.))
                                        .text_size(px(13.))
                                        .text_color(rgb(SOFT))
                                        .hover(|s| s.text_color(rgb(TEXT_STRONG)))
                                        .child(
                                            svg().path("icons/chevron-left.svg").size(px(14.)).text_color(rgb(MUTED)),
                                        )
                                        .child("All sites")
                                        .on_click(cx.listener(|page, _, _, cx| {
                                            page.site = None;
                                            page.forgetting = false;
                                            page.open = None;
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(TEXT_STRONG))
                                    .child(heading),
                            ),
                    )
                    .children(groups),
            ),
        )
    }
}

fn title(text: &str) -> impl IntoElement {
    div().text_size(px(14.)).text_color(rgb(TEXT_STRONG)).child(SharedString::from(text.to_string()))
}

fn description(text: &str) -> impl IntoElement {
    div().text_size(px(13.)).text_color(rgb(SOFT)).child(SharedString::from(text.to_string()))
}

/// One setting, with the words search looks through.
struct Item {
    words: String,
    element: AnyElement,
}

fn item(words: &str, element: AnyElement) -> Item {
    Item { words: words.to_lowercase(), element }
}

impl Item {
    /// More words search should find this setting by.
    fn keywords(mut self, words: &str) -> Self {
        self.words.push(' ');
        self.words.push_str(&words.to_lowercase());
        self
    }
}

/// Part of a section: a card of settings, or anything else.
enum Block {
    Group { heading: SharedString, items: Vec<Item> },
    Note(AnyElement),
}

impl Block {
    fn into_element(self) -> AnyElement {
        match self {
            Block::Group { heading, items } => card(heading, items.into_iter().map(|i| i.element).collect()),
            Block::Note(element) => element,
        }
    }
}

/// Whether every word of `query` appears in `text`.
fn matches(text: &str, query: &str) -> bool {
    query.split_whitespace().all(|word| text.contains(word))
}

fn group(heading: impl Into<SharedString>, items: Vec<Item>) -> Block {
    Block::Group { heading: heading.into(), items }
}

/// A titled card of rows, with a line between each.
fn card(heading: SharedString, rows: Vec<AnyElement>) -> AnyElement {
    let count = rows.len();
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .when(!heading.is_empty(), |card| {
            card.child(
                div()
                    .pl(px(2.))
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(MUTED))
                    .child(heading),
            )
        })
        .child(
            div().flex().flex_col().rounded(px(10.)).bg(rgb(PANEL)).border_1().border_color(rgb(LINE)).children(
                rows.into_iter()
                    .enumerate()
                    .map(move |(i, r)| div().when(i + 1 < count, |d| d.border_b_1().border_color(rgb(LINE))).child(r)),
            ),
        )
        .into_any_element()
}

/// A card of rows with no heading above it.
fn group_without_heading(rows: Vec<Item>) -> AnyElement {
    let rows: Vec<AnyElement> = rows.into_iter().map(|i| i.element).collect();
    let count = rows.len();
    div()
        .flex()
        .flex_col()
        .rounded(px(10.))
        .overflow_hidden()
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
        .children(
            rows.into_iter()
                .enumerate()
                .map(move |(i, r)| div().when(i + 1 < count, |d| d.border_b_1().border_color(rgb(LINE))).child(r)),
        )
        .into_any_element()
}

/// One line about a site for the list: what it stores and what it's allowed.
fn summary(store: &SiteStore, site: &Site) -> String {
    let mut parts = Vec::new();
    if let Some(data) = &site.data {
        parts.push(stored_kinds(data));
    }
    for permission in Permission::ALL {
        match store.site_decision(site, permission) {
            Some(Decision::Allow) => parts.push(format!("{} allowed", permission_title(permission))),
            Some(Decision::Block) => parts.push(format!("{} blocked", permission_title(permission))),
            None => {}
        }
    }
    if !store.site_blocks(site) {
        parts.push("Ads and trackers allowed".into());
    }
    if let Some(zoom) = store.site_zoom(site) {
        parts.push(format!("Zoom {}", percent(zoom)));
    }
    if store.site_reads(site) {
        parts.push("Reading view".into());
    }
    let browser = store.site_browser(site);
    if browser != BrowserName::Safari {
        parts.push(format!("Told it's {}", browser.name()));
    }
    parts.join(" · ")
}

/// What a site stores, in a sentence.
fn stored_summary(data: &SiteData) -> String {
    let mut text = stored_kinds(data);
    if data.bytes > 0 {
        text.push_str(&format!(" ({} cached)", super::downloads::size(data.bytes)));
    }
    text
}

/// The kinds of data a site stores: "Cookies and cached files".
fn stored_kinds(data: &SiteData) -> String {
    let mut kinds = Vec::new();
    if data.cookies {
        kinds.push("cookies");
    }
    if data.storage {
        kinds.push("site storage");
    }
    if data.cache {
        kinds.push("cached files");
    }
    let mut text = match kinds.as_slice() {
        [] => "Some data".to_string(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    if let Some(first) = text.get(..1) {
        text = first.to_uppercase() + &text[1..];
    }
    text
}

/// A setting: its title and description on the left, its control on the right.
fn row(name: &str, about: Option<&str>, control: AnyElement) -> Item {
    let words = format!("{name} {}", about.unwrap_or_default());
    let element = div()
        .px(px(16.))
        .py(px(14.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(24.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(title(name))
                .when_some(about, |text, about| text.child(description(about))),
        )
        .child(control)
        .into_any_element();
    item(&words, element)
}

fn button(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(34.))
        .px(px(14.))
        .flex()
        .items_center()
        .rounded(px(7.))
        .bg(rgb(FIELD))
        .border_1()
        .border_color(rgb(FIELD_LINE))
        .hover(|s| s.border_color(rgb(FIELD_HOVER_LINE)).bg(rgb(FIELD_HOVER)))
        .text_size(px(14.))
        .text_color(rgb(TEXT_STRONG))
        .child(label.into())
}

/// A button for the one thing a form is for.
fn primary_button(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(34.))
        .px(px(14.))
        .flex()
        .items_center()
        .rounded(px(7.))
        .bg(rgb(TEXT))
        .hover(|s| s.bg(rgb(TEXT_STRONG)))
        .text_size(px(14.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(BG))
        .child(label.into())
}

/// A tick box.
fn checkmark(on: bool) -> impl IntoElement {
    div()
        .mt(px(1.))
        .size(px(18.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .border_1()
        .border_color(rgb(if on { TEXT } else { 0x5a5852 }))
        .when(on, |b| b.bg(rgb(TEXT)).child(svg().path("icons/check.svg").size(px(13.)).text_color(rgb(BG))))
}

/// An on/off switch.
fn toggle(id: impl Into<gpui::ElementId>, on: bool, flip: impl Fn(&mut App) + 'static) -> AnyElement {
    div()
        .id(id)
        .w(px(38.))
        .h(px(22.))
        .flex_shrink_0()
        .p(px(3.))
        .flex()
        .items_center()
        .when(on, |track| track.justify_end())
        .rounded_full()
        .bg(rgb(if on { TEXT } else { POPOVER_LINE }))
        .child(div().size(px(16.)).rounded_full().bg(rgb(if on { BG } else { STATUS })))
        .on_click(move |_, _, cx| flip(cx))
        .into_any_element()
}

fn percent(zoom: f64) -> String {
    format!("{:.0}%", zoom * 100.)
}

fn choose_folder(cx: &mut App) {
    let answer = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Choose".into()),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = answer.await
            && let Some(dir) = paths.into_iter().next()
        {
            cx.update(|cx| settings::update(cx, |s| s.downloads_dir = Some(dir)));
        }
    })
    .detach();
}

/// The usual Downloads folder.
pub(super) fn default_downloads_dir() -> std::path::PathBuf {
    glib::user_special_dir(glib::UserDirectory::Downloads).unwrap_or_else(|| glib::home_dir().join("Downloads"))
}
