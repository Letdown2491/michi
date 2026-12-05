//! Page zoom, remembered for each site.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::{Context, Window};

use super::{Browser, ZoomIn, ZoomOut, ZoomReset};
use crate::tabs::host;

/// The zoom levels Ctrl+plus and Ctrl+minus step through.
const LEVELS: [f64; 13] = [0.3, 0.5, 0.67, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

/// Zoom levels by site, kept in the profile as `zoom.json`.
pub(super) struct ZoomStore {
    path: PathBuf,
    levels: HashMap<String, f64>,
}

impl ZoomStore {
    pub fn load(profile_dir: &Path) -> Self {
        let path = profile_dir.join("zoom.json");
        let levels = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Self { path, levels }
    }

    /// The site's own zoom, if it has one.
    pub fn level(&self, site: &str) -> Option<f64> {
        self.levels.get(site).copied()
    }

    /// Sets a site's zoom; at `default` it no longer needs its own.
    fn set(&mut self, site: &str, level: f64, default: f64) {
        if (level - default).abs() < 1e-6 {
            self.levels.remove(site);
        } else {
            self.levels.insert(site.to_string(), level);
        }
        match serde_json::to_string_pretty(&self.levels) {
            Ok(text) => {
                if let Err(error) = std::fs::write(&self.path, text) {
                    log::warn!("couldn't save zoom levels: {error}");
                }
            }
            Err(error) => log::warn!("couldn't save zoom levels: {error}"),
        }
    }
}

/// The next level up or down from `level`.
fn step(level: f64, up: bool) -> f64 {
    if up {
        LEVELS.iter().copied().find(|&l| l > level + 1e-6).unwrap_or(LEVELS[LEVELS.len() - 1])
    } else {
        LEVELS.iter().rev().copied().find(|&l| l < level - 1e-6).unwrap_or(LEVELS[0])
    }
}

impl Browser {
    /// Gives each page its site's zoom when it moves to a new site.
    pub(super) fn apply_zoom(&mut self, cx: &gpui::App) {
        let default = crate::settings::get(cx).default_zoom;
        for tab in &mut self.tabs {
            let Some(page) = &tab.page else { continue };
            let site = host(&tab.uri).unwrap_or_default();
            if site != tab.zoom_site {
                tab.zoom_site = site.to_string();
                page.set_zoom(self.zoom.level(site).unwrap_or(default));
            }
        }
    }

    /// The active site's own zoom, if it has one.
    pub(super) fn active_zoom(&self) -> Option<f64> {
        self.zoom.level(host(&self.tab(self.active)?.uri)?)
    }

    /// Gives every page its zoom again, after the default changed.
    pub(super) fn reapply_zoom(&mut self, cx: &gpui::App) {
        for tab in &mut self.tabs {
            tab.zoom_site.clear();
        }
        self.apply_zoom(cx);
    }

    fn set_active_zoom(&mut self, change: impl Fn(f64) -> f64, cx: &mut Context<Self>) {
        let Some(site) = self.tab(self.active).and_then(|tab| host(&tab.uri)).map(str::to_string) else { return };
        let default = crate::settings::get(cx).default_zoom;
        let level = change(self.zoom.level(&site).unwrap_or(default));
        self.zoom.set(&site, level, default);
        for tab in self.tabs.iter().filter(|tab| tab.zoom_site == site) {
            if let Some(page) = &tab.page {
                page.set_zoom(level);
            }
        }
        cx.notify();
    }

    pub(super) fn zoom_in(&mut self, _: &ZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        self.set_active_zoom(|level| step(level, true), cx);
    }

    pub(super) fn zoom_out(&mut self, _: &ZoomOut, _: &mut Window, cx: &mut Context<Self>) {
        self.set_active_zoom(|level| step(level, false), cx);
    }

    pub(super) fn zoom_reset(&mut self, _: &ZoomReset, _: &mut Window, cx: &mut Context<Self>) {
        let default = crate::settings::get(cx).default_zoom;
        self.set_active_zoom(move |_| default, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::step;

    #[test]
    fn steps_through_levels() {
        assert_eq!(step(1.0, true), 1.1);
        assert_eq!(step(1.0, false), 0.9);
        assert_eq!(step(1.05, true), 1.1);
        assert_eq!(step(3.0, true), 3.0);
        assert_eq!(step(0.3, false), 0.3);
    }
}
