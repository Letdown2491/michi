//! Michi's icons (from Lucide, ISC licensed; see `assets/icons/LICENSE-LUCIDE`),
//! with gpui-kit's component icons behind them.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        const ICONS: &[(&str, &[u8])] = &[
            $((concat!("icons/", $name, ".svg"), include_bytes!(concat!("../assets/icons/", $name, ".svg")))),*
        ];
    };
}

icons!(
    "arrow-left",
    "arrow-right",
    "refresh-cw",
    "close",
    "plus",
    "window-close",
    "window-maximize",
    "window-minimize",
    "panel-left-close",
    "panel-left-open",
    "lock",
    "lock-open",
    "rss",
    "bookmark",
    "bookmark-filled",
    "history",
    "chevron-up",
    "chevron-down",
    "search",
    "download",
    "file",
    "file-image",
    "file-archive",
    "file-music",
    "file-text",
    "folder",
    "settings",
    "check",
    "sliders-horizontal",
    "palette",
    "info",
    "shield",
    "camera",
    "mic",
    "map-pin",
    "bell",
    "chevron-right",
    "chevron-left",
    "globe",
    "puzzle",
    "venetian-mask",
);

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match ICONS.iter().find(|(name, _)| *name == path) {
            Some((_, bytes)) => Ok(Some(Cow::Borrowed(bytes))),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut names: Vec<SharedString> =
            ICONS.iter().filter(|(name, _)| name.starts_with(path)).map(|(name, _)| (*name).into()).collect();
        names.extend(gpui_kit::assets::Assets.list(path)?);
        names.sort();
        names.dedup();
        Ok(names)
    }
}
