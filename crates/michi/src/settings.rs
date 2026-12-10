//! Michi's settings, kept in the profile as `settings.json`.
//!
//! They live in a GPUI global, so the settings page reads and changes them
//! directly, and the browser applies each change as it happens.

use std::path::{Path, PathBuf};

use gpui::{App, BorrowAppContext, Global};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub startup: Startup,
    pub search: Search,
    /// A search address with `%s` where the words go, for [`Search::Custom`].
    pub custom_search: String,
    /// Where downloads go; `None` for the usual Downloads folder.
    pub downloads_dir: Option<PathBuf>,
    /// The zoom for sites without one of their own, where 1 is normal size.
    pub default_zoom: f64,
    pub page_colors: PageColors,
    /// Pages' normal font size, in CSS pixels.
    pub font_size: u32,
    /// The smallest text pages may use, in CSS pixels; 0 for no limit.
    pub minimum_font_size: u32,
    pub reading_font: ReadingFont,
    pub reading_width: ReadingWidth,
    /// When tabs nobody looks at move to History.
    pub settle_after: SettleAfter,
    /// Whether the tab list shrinks to icons when the page would get narrow.
    pub collapse_when_narrow: bool,
    pub ad_blocking: bool,
    pub block_cookie_notices: bool,
    pub block_annoyances: bool,
    pub block_malware: bool,
    pub cookies: Cookies,
    pub tracking_prevention: bool,
    pub global_privacy_control: bool,
    pub https_only: bool,
    /// Whether cookies and site data are deleted when Michi closes.
    pub forget_on_close: bool,
    /// Whether History is cleared when Michi closes. Bookmarks stay.
    pub forget_history_on_close: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            startup: Startup::Restore,
            search: Search::DuckDuckGo,
            custom_search: String::new(),
            downloads_dir: None,
            default_zoom: 1.0,
            page_colors: PageColors::System,
            font_size: 16,
            minimum_font_size: 0,
            reading_font: ReadingFont::Serif,
            reading_width: ReadingWidth::Medium,
            settle_after: SettleAfter::Day,
            collapse_when_narrow: true,
            ad_blocking: true,
            block_cookie_notices: false,
            block_annoyances: false,
            block_malware: true,
            cookies: Cookies::BlockCrossSite,
            tracking_prevention: true,
            global_privacy_control: true,
            https_only: true,
            forget_on_close: false,
            forget_history_on_close: false,
        }
    }
}

/// A setting with a fixed set of choices, shown as a dropdown.
pub trait Choice: Sized + Copy + PartialEq + 'static {
    /// Each choice with its key, for storing, and its label, for showing.
    const ALL: &'static [(Self, &'static str, &'static str)];

    fn key(self) -> &'static str {
        Self::ALL.iter().find(|(c, ..)| *c == self).map(|(_, key, _)| *key).unwrap_or_default()
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().find(|(_, k, _)| *k == key).map(|(c, ..)| *c)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Startup {
    Restore,
    Fresh,
}

impl Choice for Startup {
    const ALL: &'static [(Self, &'static str, &'static str)] = &[
        (Startup::Restore, "restore", "Open the tabs from last time"),
        (Startup::Fresh, "fresh", "Start with a new tab"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettleAfter {
    Never,
    Day,
    Week,
}

impl SettleAfter {
    /// How long a tab goes unseen before it moves to History.
    pub fn after(self) -> Option<std::time::Duration> {
        const DAY: u64 = 24 * 60 * 60;
        match self {
            SettleAfter::Never => None,
            SettleAfter::Day => Some(std::time::Duration::from_secs(DAY)),
            SettleAfter::Week => Some(std::time::Duration::from_secs(7 * DAY)),
        }
    }
}

impl Choice for SettleAfter {
    const ALL: &'static [(Self, &'static str, &'static str)] = &[
        (SettleAfter::Day, "day", "After a day"),
        (SettleAfter::Week, "week", "After a week"),
        (SettleAfter::Never, "never", "Never"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Search {
    DuckDuckGo,
    Startpage,
    Brave,
    Kagi,
    Ecosia,
    Custom,
}

impl Choice for Search {
    const ALL: &'static [(Self, &'static str, &'static str)] = &[
        (Search::DuckDuckGo, "duckduckgo", "DuckDuckGo"),
        (Search::Startpage, "startpage", "Startpage"),
        (Search::Brave, "brave", "Brave Search"),
        (Search::Kagi, "kagi", "Kagi"),
        (Search::Ecosia, "ecosia", "Ecosia"),
        (Search::Custom, "custom", "Another search engine"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageColors {
    System,
    Dark,
    Light,
}

impl Choice for PageColors {
    const ALL: &'static [(Self, &'static str, &'static str)] = &[
        (PageColors::System, "system", "Same as the system"),
        (PageColors::Dark, "dark", "Dark"),
        (PageColors::Light, "light", "Light"),
    ];
}

/// The reading view's type.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReadingFont {
    Serif,
    Sans,
}

impl ReadingFont {
    pub fn css(self) -> &'static str {
        match self {
            ReadingFont::Serif => r#""Noto Serif", "Source Serif 4", Georgia, serif"#,
            ReadingFont::Sans => r#""Noto Sans", "Source Sans 3", system-ui, sans-serif"#,
        }
    }
}

impl Choice for ReadingFont {
    const ALL: &'static [(Self, &'static str, &'static str)] =
        &[(ReadingFont::Serif, "serif", "Serif"), (ReadingFont::Sans, "sans", "Sans serif")];
}

/// How wide the reading view's column is.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReadingWidth {
    Narrow,
    Medium,
    Wide,
}

impl ReadingWidth {
    /// The column's width, in ems.
    pub fn ems(self) -> u32 {
        match self {
            ReadingWidth::Narrow => 30,
            ReadingWidth::Medium => 36,
            ReadingWidth::Wide => 46,
        }
    }
}

impl Choice for ReadingWidth {
    const ALL: &'static [(Self, &'static str, &'static str)] = &[
        (ReadingWidth::Narrow, "narrow", "Narrow"),
        (ReadingWidth::Medium, "medium", "Medium"),
        (ReadingWidth::Wide, "wide", "Wide"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Cookies {
    BlockCrossSite,
    AllowAll,
    BlockAll,
}

impl Choice for Cookies {
    const ALL: &'static [(Self, &'static str, &'static str)] = &[
        (Cookies::BlockCrossSite, "block-cross-site", "Block cross-site cookies"),
        (Cookies::AllowAll, "allow-all", "Allow all cookies"),
        (Cookies::BlockAll, "block-all", "Block all cookies"),
    ];
}

impl Settings {
    /// The ad blocking lists to use, or `None` when blocking is off.
    pub fn blocklists(&self) -> Option<Vec<&'static str>> {
        use crate::blocklists::{ADS, ANNOYANCES, COOKIE_NOTICES, MALWARE};
        if !self.ad_blocking {
            return None;
        }
        let mut lists = ADS.to_vec();
        if self.block_cookie_notices {
            lists.extend(COOKIE_NOTICES);
        }
        if self.block_annoyances {
            lists.extend(ANNOYANCES);
        }
        if self.block_malware {
            lists.extend(MALWARE);
        }
        Some(lists)
    }

    /// The search engine's name, for "Search DuckDuckGo for …". Another
    /// engine goes by its host.
    pub fn search_name(&self) -> String {
        let template = self.search_template();
        match self.search {
            Search::Custom => michi_engine::url::site_of(template)
                .or_else(|| template.split("://").nth(1).and_then(|rest| rest.split('/').next()).map(String::from))
                .unwrap_or_else(|| "the web".into()),
            search => Search::ALL.iter().find(|(s, _, _)| *s == search).map_or("the web", |(_, _, label)| label).into(),
        }
    }

    /// The search address, with `%s` where the words go.
    pub fn search_template(&self) -> &str {
        match self.search {
            Search::DuckDuckGo => "https://duckduckgo.com/?q=%s",
            Search::Startpage => "https://www.startpage.com/do/search?q=%s",
            Search::Brave => "https://search.brave.com/search?q=%s",
            Search::Kagi => "https://kagi.com/search?q=%s",
            Search::Ecosia => "https://www.ecosia.org/search?q=%s",
            Search::Custom if valid_search(&self.custom_search) => &self.custom_search,
            Search::Custom => "https://duckduckgo.com/?q=%s",
        }
    }
}

/// Whether a custom search address can be used: a web address with `%s`.
pub fn valid_search(template: &str) -> bool {
    (template.starts_with("https://") || template.starts_with("http://")) && template.contains("%s")
}

/// The settings, with where they're saved.
pub struct SettingsStore {
    path: PathBuf,
    pub settings: Settings,
}

impl Global for SettingsStore {}

impl SettingsStore {
    pub fn load(profile_dir: &Path) -> Self {
        let path = profile_dir.join("settings.json");
        let settings = crate::store::load(&path);
        Self { path, settings }
    }

    fn save(&self) {
        let _ = crate::store::save(&self.path, &self.settings, "your settings");
    }
}

/// The current settings.
pub fn get(cx: &App) -> &Settings {
    &cx.global::<SettingsStore>().settings
}

/// Changes the settings and saves them. Anything observing the store, such
/// as the browser, hears about it.
pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    cx.update_global::<SettingsStore, _>(|store, _| {
        let before = store.settings.clone();
        change(&mut store.settings);
        if store.settings != before {
            store.save();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_partial_and_old_files() {
        let settings: Settings = serde_json::from_str(r#"{"search": "kagi", "font_size": 18}"#).unwrap();
        assert_eq!(settings.search, Search::Kagi);
        assert_eq!(settings.font_size, 18);
        assert_eq!(settings.startup, Startup::Restore);
    }

    #[test]
    fn picks_a_search_address() {
        let mut settings = Settings { search: Search::Custom, custom_search: "nonsense".into(), ..Default::default() };
        assert_eq!(settings.search_template(), "https://duckduckgo.com/?q=%s");
        settings.custom_search = "https://example.org/find?q=%s".into();
        assert_eq!(settings.search_template(), "https://example.org/find?q=%s");
    }

    #[test]
    fn maps_choices_to_keys() {
        assert_eq!(Search::Brave.key(), "brave");
        assert_eq!(PageColors::from_key("dark"), Some(PageColors::Dark));
        assert_eq!(Startup::from_key("nope"), None);
    }
}
