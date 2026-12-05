//! The settings page, shown in its own tab at `michi:settings`.
//!
//! It's drawn with Michi's own controls rather than gpui-kit's settings
//! component, so its type and controls match the rest of the browser.

use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, IntoElement, ParentElement, PathPromptOptions, Render, SharedString,
    Styled, Window, anchored, deferred, div, prelude::*, px, rgb, svg,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};

use super::{LINE, MUTED, PANEL, SELECTED, TEXT, TEXT_STRONG};
use std::rc::Rc;
use std::time::Duration;

use michi_engine::{ClearData, Profile};

use crate::settings::{self, Choice, Search, SettingsStore};

/// The address of the settings tab.
pub(super) const SETTINGS_URI: &str = "michi:settings";

/// Descriptions: softer than titles, but easy to read.
const SOFT: u32 = 0xb8b3a7;
/// Controls' fill and border.
const FIELD: u32 = 0x201f1d;
const FIELD_LINE: u32 = 0x34332f;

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
    Appearance,
    About,
}

impl Section {
    const ALL: [(Section, &'static str, &'static str); 4] = [
        (Section::General, "General", "icons/sliders-horizontal.svg"),
        (Section::Privacy, "Privacy and security", "icons/shield.svg"),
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
    open: Option<&'static str>,
    search_address: Entity<InputState>,
    about: About,
    profile: Rc<Profile>,
    /// The Clear browsing data form, while it's open.
    clearing: Option<Clearing>,
}

/// The choices in the Clear browsing data form.
struct Clearing {
    range: &'static str,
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
    pub(super) fn new(about: About, profile: Rc<Profile>, window: &mut Window, cx: &mut Context<Self>) -> Self {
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
        Self { section: Section::General, open: None, search_address, about, profile, clearing: None }
    }

    fn render_nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
            .children(Section::ALL.into_iter().map(|(section, label, icon)| {
                let selected = section == self.section;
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
                    .when(!selected, |item| item.hover(|s| s.bg(rgb(0x201f1d)).text_color(rgb(TEXT))))
                    .child(svg().path(icon).size(px(16.)).text_color(rgb(if selected { TEXT_STRONG } else { MUTED })))
                    .child(label)
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.section = section;
                        page.open = None;
                        cx.notify();
                    }))
            }))
    }

    /// A dropdown showing `current`, which calls `pick` with the chosen key.
    fn select(
        &self,
        id: &'static str,
        options: Options,
        current: SharedString,
        pick: impl Fn(&mut Self, &str, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.open == Some(id);
        let label = options.iter().find(|(key, _)| *key == current).map(|(_, l)| l.clone()).unwrap_or(current.clone());
        let pick = std::rc::Rc::new(pick);
        let button = div()
            .id(id)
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
            .border_color(rgb(if open { 0x4a4843 } else { FIELD_LINE }))
            .hover(|s| s.border_color(rgb(0x4a4843)))
            .text_size(px(14.))
            .text_color(rgb(TEXT_STRONG))
            .child(label)
            .child(svg().path("icons/chevron-down.svg").size(px(14.)).text_color(rgb(MUTED)))
            .on_click(cx.listener(move |page, _, _, cx| {
                page.open = if page.open == Some(id) { None } else { Some(id) };
                cx.notify();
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
                    .child(
                        div().size(px(14.)).flex_shrink_0().when(chosen, |slot| {
                            slot.child(svg().path("icons/check.svg").size(px(14.)).text_color(rgb(TEXT_STRONG)))
                        }),
                    )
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
                .bg(rgb(0x1b1a18))
                .border_1()
                .border_color(rgb(0x3a3936))
                .shadow_lg()
                .text_size(px(14.))
                .text_color(rgb(TEXT_STRONG))
                .children(items)
                .on_mouse_down_out(cx.listener(|page, _, _, cx| {
                    page.open = None;
                    cx.notify();
                }));
            div()
                .absolute()
                .top(px(38.))
                .right_0()
                .child(deferred(anchored().anchor(gpui::Anchor::TopRight).snap_to_window_with_margin(px(8.)).child(menu)))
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
        let options = C::ALL.iter().map(|(_, key, label)| (SharedString::from(*key), SharedString::from(*label))).collect();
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
        let options = values.iter().map(|v| (SharedString::from(v.to_string()), SharedString::from(label(*v)))).collect();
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

    fn render_general(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = settings::get(cx).clone();
        let mut search = vec![row(
            "Search engine",
            Some("Used for anything typed in the address bar that isn't an address."),
            self.choice("search", |s| s.search, |s, v| s.search = v, cx),
        )];
        if s.search == Search::Custom {
            let valid = settings::valid_search(&s.custom_search);
            let note = if s.custom_search.is_empty() || valid {
                "Paste a search results address with %s where the words go."
            } else {
                "This needs to start with https:// and contain %s. DuckDuckGo is used until it does."
            };
            search.push(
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
            );
        }
        let downloads_dir = s.downloads_dir.clone();
        let shown = downloads_dir.clone().unwrap_or_else(default_downloads_dir);
        vec![
            group("Startup", vec![row(
                "When Michi starts",
                Some("Pinned tabs always come back."),
                self.choice("startup", |s| s.startup, |s, v| s.startup = v, cx),
            )]),
            group("Search", search),
            group("Downloads", vec![row(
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
            )]),
            group("Zoom", vec![row(
                "Default zoom",
                Some("Sites you've zoomed keep their own zoom."),
                self.select(
                    "zoom",
                    ZOOMS.iter().map(|z| (SharedString::from(z.to_string()), SharedString::from(percent(*z)))).collect(),
                    s.default_zoom.to_string().into(),
                    |_, key, cx| {
                        if let Ok(zoom) = key.parse() {
                            settings::update(cx, |s| s.default_zoom = zoom);
                        }
                    },
                    cx,
                ),
            )]),
        ]
    }

    fn render_privacy(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = settings::get(cx).clone();
        let switch = |id: &'static str, on: bool, flip: fn(&mut settings::Settings)| {
            toggle(id, on, move |cx| settings::update(cx, flip))
        };
        let mut blocking = vec![row(
            "Block ads and trackers",
            Some("Uses uBlock Origin Lite's lists, which are updated daily."),
            switch("ad-blocking", s.ad_blocking, |s| s.ad_blocking = !s.ad_blocking),
        )];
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
                    switch("block-cookie-notices", s.block_cookie_notices, |s| s.block_cookie_notices = !s.block_cookie_notices),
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
                ),
                row(
                    "Tracking prevention",
                    Some("Limits what sites recognised as trackers can store and see."),
                    switch("tracking-prevention", s.tracking_prevention, |s| s.tracking_prevention = !s.tracking_prevention),
                ),
                row(
                    "Ask sites not to sell or share your data",
                    Some("Tells sites through Global Privacy Control. In some places, sites are required to honour it."),
                    switch("gpc", s.global_privacy_control, |s| s.global_privacy_control = !s.global_privacy_control),
                ),
            ]),
            group("Connections", vec![row(
                "Always use secure connections",
                Some("Loads sites over HTTPS. If a site doesn't support it, Michi asks before continuing."),
                switch("https-only", s.https_only, |s| s.https_only = !s.https_only),
            )]),
            group("Browsing data", self.render_browsing_data(&s, cx)),
        ]
    }

    fn render_browsing_data(&self, s: &settings::Settings, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows = vec![row(
            "Delete cookies and site data when Michi closes",
            Some("You'll be signed out of sites each time. Tabs still come back."),
            toggle("forget-on-close", s.forget_on_close, |cx| settings::update(cx, |s| s.forget_on_close = !s.forget_on_close)),
        )];
        let Some(clearing) = &self.clearing else {
            rows.push(row(
                "Clear browsing data",
                Some("Remove cookies, site data and cached files."),
                button("clear-open", "Clear…")
                    .on_click(cx.listener(|page, _, _, cx| {
                        page.clearing =
                            Some(Clearing { range: "hour", site_data: true, cache: true, state: ClearState::Choosing });
                        cx.notify();
                    }))
                    .into_any_element(),
            ));
            return rows;
        };
        let state = clearing.state;
        let ranges = RANGES.iter().map(|(key, label, _)| (SharedString::from(*key), SharedString::from(*label))).collect();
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
        let checkbox = |id: &'static str, label: &'static str, about: &'static str, on: bool, flip: fn(&mut Clearing)| {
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
        let nothing = !clearing.site_data && !clearing.cache;
        let status = match state {
            ClearState::Choosing => None,
            ClearState::Working => Some("Clearing…"),
            ClearState::Done => Some("Cleared."),
            ClearState::Failed => Some("Something went wrong. Some data may not have been cleared."),
        };
        rows.push(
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
                    "clear-site-data",
                    "Cookies and site data",
                    "Signs you out of most sites.",
                    clearing.site_data,
                    |c| c.site_data = !c.site_data,
                ))
                .child(checkbox("clear-cache", "Cached files and images", "Pages may load more slowly the first time.", clearing.cache, |c| {
                    c.cache = !c.cache
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(8.))
                        .children(status.map(|text| div().mr_auto().child(description(text))))
                        .child(button("clear-cancel", if state == ClearState::Done { "Close" } else { "Cancel" }).on_click(
                            cx.listener(|page, _, _, cx| {
                                page.clearing = None;
                                cx.notify();
                            }),
                        ))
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
        );
        rows
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        let Some(clearing) = &mut self.clearing else { return };
        clearing.state = ClearState::Working;
        let within = RANGES.iter().find(|(key, ..)| *key == clearing.range).and_then(|(_, _, secs)| *secs).map(Duration::from_secs);
        let (tx, rx) = async_channel::bounded(1);
        self.profile.clear_data(ClearData { site_data: clearing.site_data, cache: clearing.cache }, within, move |ok| {
            tx.try_send(ok).ok();
        });
        cx.spawn(async move |page, cx| {
            let ok = rx.recv().await.unwrap_or(false);
            page.update(cx, |page, cx| {
                if let Some(clearing) = &mut page.clearing {
                    clearing.state = if ok { ClearState::Done } else { ClearState::Failed };
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_appearance(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let collapse = settings::get(cx).collapse_when_narrow;
        vec![
            group("Pages", vec![
                row(
                    "Colours",
                    Some("Sites with light and dark versions show the one chosen here."),
                    self.choice("colours", |s| s.page_colors, |s, v| s.page_colors = v, cx),
                ),
                row(
                    "Font size",
                    None,
                    self.numbers("font-size", &FONT_SIZES, |v| format!("{v}"), |s| s.font_size, |s, v| s.font_size = v, cx),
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
            ]),
            group("Tabs", vec![row(
                "Shrink the tab list on narrow windows",
                Some("Shows tabs as icons when the page would otherwise get narrower than 600 pixels."),
                toggle("collapse", collapse, |cx| settings::update(cx, |s| s.collapse_when_narrow = !s.collapse_when_narrow)),
            )]),
        ]
    }

    fn render_about(&self) -> Vec<AnyElement> {
        let fact = |label: &'static str, value: String| {
            div()
                .px(px(16.))
                .py(px(12.))
                .flex()
                .justify_between()
                .gap(px(16.))
                .text_size(px(14.))
                .child(div().text_color(rgb(SOFT)).child(label))
                .child(div().text_color(rgb(TEXT_STRONG)).child(value))
                .into_any_element()
        };
        let blocklists =
            self.about.blocklists.clone().map(|r| format!("uBlock Origin Lite {r}")).unwrap_or_else(|| "Not downloaded yet".into());
        let note = |text: &'static str| {
            div().px(px(16.)).py(px(12.)).text_size(px(14.)).text_color(rgb(SOFT)).child(text).into_any_element()
        };
        vec![
            group("Michi", vec![
                fact("Version", env!("CARGO_PKG_VERSION").into()),
                fact("WebKit", self.about.webkit.clone()),
                fact("Ad blocking lists", blocklists),
            ]),
            group("Licences", vec![
                note("Michi is free software under the MIT licence."),
                note("Pages are drawn by WPE WebKit, under the LGPL and BSD licences."),
                note("Icons are from Lucide, under the ISC licence."),
                note("Ad blocking uses uBlock Origin Lite's lists (GPL and CC BY-SA), downloaded while Michi runs and never shipped with it."),
            ]),
        ]
    }
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (heading, groups) = match self.section {
            Section::General => ("General", self.render_general(cx)),
            Section::Privacy => ("Privacy and security", self.render_privacy(cx)),
            Section::Appearance => ("Appearance", self.render_appearance(cx)),
            Section::About => ("About", self.render_about()),
        };
        div()
            .size_full()
            .flex()
            .bg(rgb(0x121211))
            .text_color(rgb(TEXT))
            .child(self.render_nav(cx))
            .child(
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
                        .child(div().text_size(px(22.)).font_weight(gpui::FontWeight::SEMIBOLD).text_color(rgb(TEXT_STRONG)).child(heading))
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

/// A titled card of rows, with a line between each.
fn group(heading: &'static str, rows: Vec<AnyElement>) -> AnyElement {
    let count = rows.len();
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(div().pl(px(2.)).text_size(px(13.)).font_weight(gpui::FontWeight::MEDIUM).text_color(rgb(MUTED)).child(heading))
        .child(
            div()
                .flex()
                .flex_col()
                .rounded(px(10.))
                .bg(rgb(PANEL))
                .border_1()
                .border_color(rgb(LINE))
                .children(rows.into_iter().enumerate().map(move |(i, r)| {
                    div().when(i + 1 < count, |d| d.border_b_1().border_color(rgb(LINE))).child(r)
                })),
        )
        .into_any_element()
}

/// A setting: its title and description on the left, its control on the right.
fn row(name: &str, about: Option<&str>, control: AnyElement) -> AnyElement {
    div()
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
        .into_any_element()
}

fn button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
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
        .hover(|s| s.border_color(rgb(0x4a4843)).bg(rgb(0x262522)))
        .text_size(px(14.))
        .text_color(rgb(TEXT_STRONG))
        .child(label)
}

/// A button for the one thing a form is for.
fn primary_button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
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
        .text_color(rgb(0x121211))
        .child(label)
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
        .when(on, |b| b.bg(rgb(TEXT)).child(svg().path("icons/check.svg").size(px(13.)).text_color(rgb(0x121211))))
}

/// An on/off switch.
fn toggle(id: &'static str, on: bool, flip: impl Fn(&mut App) + 'static) -> AnyElement {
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
        .bg(rgb(if on { TEXT } else { 0x3a3936 }))
        .child(div().size(px(16.)).rounded_full().bg(rgb(if on { 0x121211 } else { 0xc9c4b8 })))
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
