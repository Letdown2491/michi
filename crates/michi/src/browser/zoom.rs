//! Page zoom, remembered for each site in the [`crate::sites`] store.

use gpui::{Context, Window};

use super::{Browser, ZoomIn, ZoomOut, ZoomReset};
use michi_engine::url::site_of;

/// The zoom levels Ctrl+plus and Ctrl+minus step through.
const LEVELS: [f64; 13] = [0.3, 0.5, 0.67, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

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
            let site = site_of(&tab.uri).unwrap_or_default();
            if site != tab.zoom_site {
                // Cleared, the zoom is only being applied again.
                let site_changed = !tab.zoom_site.is_empty();
                // A site's own zoom would tell it whose private tab this is.
                let level = if tab.is_private() {
                    tab.own_zoom.take_if(|_| site_changed);
                    tab.own_zoom
                } else {
                    crate::sites::get(cx).zoom(&site)
                };
                page.set_zoom(level.unwrap_or(default));
                tab.zoom_site = site;
            }
        }
    }

    /// The active site's own zoom, if it has one.
    pub(super) fn active_zoom(&self, cx: &gpui::App) -> Option<f64> {
        let tab = self.tab(self.active)?;
        if tab.is_private() {
            return tab.own_zoom;
        }
        crate::sites::get(cx).zoom(&site_of(&tab.uri)?)
    }

    /// Gives every page its zoom again, after the default changed.
    pub(super) fn reapply_zoom(&mut self, cx: &gpui::App) {
        for tab in &mut self.tabs {
            tab.zoom_site.clear();
        }
        self.apply_zoom(cx);
    }

    fn set_active_zoom(&mut self, change: impl Fn(f64) -> f64, cx: &mut Context<Self>) {
        let Some(site) = self.tab(self.active).and_then(|tab| site_of(&tab.uri)) else { return };
        let default = crate::settings::get(cx).default_zoom;
        if let Some(tab) = self.tab_mut(self.active).filter(|tab| tab.is_private()) {
            let level = change(tab.own_zoom.unwrap_or(default));
            tab.own_zoom = (level != default).then_some(level);
            if let Some(page) = &tab.page {
                page.set_zoom(level);
            }
            return cx.notify();
        }
        let level = change(crate::sites::get(cx).zoom(&site).unwrap_or(default));
        crate::sites::update(cx, |sites| sites.set_zoom(&site, level, default));
        for tab in self.tabs.iter().filter(|tab| tab.zoom_site == site && !tab.is_private()) {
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
