//! The address: shown in the strip as a path, the host and the page in
//! bright letters, and edited in a panel over the page (Ctrl+L), which also
//! offers the next steps the page links to. The strip shows those too, as
//! buttons.

use gpui::{
    AnyElement, Context, KeyDownEvent, ParentElement, Styled, Window, anchored, deferred, div, point, prelude::*, px,
    rgb, rgba, svg,
};
use gpui_kit::component::input::Input;

use super::Browser;
use super::privacy::PRIVACY_URI;
use super::settings_page::SETTINGS_URI;
use crate::tabs::{Link, PageLinks};
use crate::theme::*;

/// The panel's width, as in the mockup.
const PANEL_WIDTH: f32 = 760.;

/// The parts of an address, as the strip shows them.
#[derive(Debug, PartialEq)]
struct Path<'a> {
    host: &'a str,
    /// The path's segments, without slashes.
    segments: Vec<&'a str>,
    /// The query and fragment, with their `?` or `#`.
    rest: &'a str,
}

/// Splits an address as people read it into its host, path and the rest.
/// The scheme goes: the padlock in front says what it is.
fn path(shown: &str) -> Path<'_> {
    let without_scheme = shown.split_once("://").map_or(shown, |(_, rest)| rest);
    let (host, after) = without_scheme.find('/').map_or((without_scheme, ""), |at| without_scheme.split_at(at));
    let (path, rest) = after.find(['?', '#']).map_or((after, ""), |at| after.split_at(at));
    Path { host, segments: path.split('/').filter(|s| !s.is_empty()).collect(), rest }
}

/// A language's own name, for the most common ones a page offers itself
/// in, or its code.
fn language(code: &str) -> String {
    let base = code.split(['-', '_']).next().unwrap_or(code).to_ascii_lowercase();
    let name = match base.as_str() {
        "ar" => "Arabic",
        "cs" => "Czech",
        "da" => "Danish",
        "de" => "German",
        "el" => "Greek",
        "en" => "English",
        "es" => "Spanish",
        "fi" => "Finnish",
        "fr" => "French",
        "he" => "Hebrew",
        "hi" => "Hindi",
        "hu" => "Hungarian",
        "id" => "Indonesian",
        "it" => "Italian",
        "ja" => "Japanese",
        "ko" => "Korean",
        "nl" => "Dutch",
        "no" | "nb" => "Norwegian",
        "pl" => "Polish",
        "pt" => "Portuguese",
        "ro" => "Romanian",
        "ru" => "Russian",
        "sv" => "Swedish",
        "th" => "Thai",
        "tr" => "Turkish",
        "uk" => "Ukrainian",
        "vi" => "Vietnamese",
        "zh" => "Chinese",
        _ => return code.to_string(),
    };
    name.to_string()
}

/// What a page link is, in the panel's words: its label and its kind.
fn describe(links: &PageLinks) -> Vec<(String, String, &Link)> {
    let titled = |what: &str, link: &Link| {
        if link.title.is_empty() { what.to_string() } else { format!("{what}: {}", link.title) }
    };
    let mut all = Vec::new();
    if let Some(link) = &links.next {
        all.push((titled("Next", link), "next page".to_string(), link));
    }
    if let Some(link) = &links.prev {
        all.push((titled("Previous", link), "previous page".to_string(), link));
    }
    if let Some(link) = &links.up {
        all.push((titled("Up", link), "page above".to_string(), link));
    }
    for link in &links.feeds {
        let label = if link.title.is_empty() { "Feed".to_string() } else { format!("Feed: {}", link.title) };
        let kind = if link.kind == "atom" { "Atom feed" } else { "RSS feed" };
        all.push((label, kind.to_string(), link));
    }
    for link in &links.languages {
        all.push((format!("Read in {}", language(&link.kind)), link.kind.to_ascii_lowercase(), link));
    }
    all
}

impl Browser {
    /// Goes to a link the page offers, in its tab.
    pub(super) fn follow(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        self.address_open = false;
        if let Some(page) = self.active_page() {
            page.load_uri(&url);
            if let Some(tab) = self.tab_mut(self.active) {
                tab.uri = url;
            }
        }
        self.page_focus.focus(window, cx);
        cx.notify();
    }

    /// Copying the whole address of the page shown gives it without the
    /// parts that only track the click. Gives whether it did; anything else
    /// is the field's own to copy.
    fn copy_clean_address(&self, cx: &mut Context<Self>) -> bool {
        if self.address_shown.is_empty() || !michi_engine::url::is_web(&self.address_shown) {
            return false;
        }
        let field = self.address.read(cx);
        let value = field.value();
        let whole = !value.is_empty() && field.selected_value() == value;
        if !whole || value.trim() != michi_engine::url::display(&self.address_shown) {
            return false;
        }
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(michi_engine::url::clean_link(&self.address_shown)));
        true
    }

    pub(super) fn close_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.address_open {
            return;
        }
        self.address_open = false;
        self.address_for_new_tab = false;
        self.address_private = false;
        let shown = michi_engine::url::display(&self.address_shown);
        self.address.update(cx, |input, cx| input.set_value(shown, window, cx));
        self.page_focus.focus(window, cx);
        cx.notify();
    }

    /// The address in the strip, as a path. A click edits it.
    pub(super) fn render_address_path(&self, cx: &mut Context<Self>) -> AnyElement {
        let shown = michi_engine::url::display(&self.address_shown);
        let mut line = div()
            .id("address-path")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap()
            .font_family(MONO)
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .cursor_text()
            .on_click(cx.listener(|b, _, window, cx| b.focus_address(&super::FocusAddress, window, cx)));
        // While the panel is open its field is the address, so the strip
        // doesn't show a second one.
        if self.address_open {
            return line.into_any_element();
        }
        if shown.is_empty() {
            return line.child("Search or enter address").into_any_element();
        }
        if !michi_engine::url::is_web(&self.address_shown) {
            return line.child(div().text_color(rgb(TEXT)).child(shown)).into_any_element();
        }
        let parts = path(&shown);
        line = line.child(div().flex_shrink_0().text_color(rgb(TEXT)).child(parts.host.to_string()));
        let last = parts.segments.len().saturating_sub(1);
        for (i, segment) in parts.segments.iter().enumerate() {
            line = line.child("/").child(div().when(i == last, |s| s.text_color(rgb(TEXT))).child(segment.to_string()));
        }
        if !parts.rest.is_empty() {
            line = line.child(div().text_color(rgb(MARK)).child(parts.rest.to_string()));
        }
        line.into_any_element()
    }

    /// Buttons for the next steps the page links to: previous, next, its
    /// feed, and itself in another language.
    pub(super) fn render_page_actions(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tab = self.tab(self.active)?;
        let links = &tab.links;
        if links.is_empty() && tab.reading.is_none() {
            return None;
        }
        let reading = tab.reading.is_some();
        let button = |id: &'static str, url: &str, label: String| {
            let url = url.to_string();
            div()
                .id(id)
                .tooltip(super::tooltip::plain(label))
                .h(px(32.))
                .min_w(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .text_color(rgb(STATUS))
                .hover(|s| s.bg(rgb(RAISED)))
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |b, _, window, cx| b.follow(url.clone(), window, cx)))
        };
        let icon = |path: &'static str| svg().path(path).size(px(16.)).text_color(rgb(STATUS));
        let mut row = div().flex().items_center().gap(px(2.));
        if links.article || links.feed || reading {
            let label = match (links.feed, reading) {
                (true, true) => "Show the feed's source (Ctrl+Alt+R)",
                (true, false) => "Show the feed's stories (Ctrl+Alt+R)",
                (false, true) => "Leave reading view (Ctrl+Alt+R)",
                (false, false) => "Reading view (Ctrl+Alt+R)",
            };
            row = row.child(
                div()
                    .id("page-reading")
                    .tooltip(super::tooltip::plain(label))
                    .h(px(32.))
                    .min_w(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .when(reading, |button| button.bg(rgb(RAISED)))
                    .hover(|s| s.bg(rgb(RAISED)))
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|b, _, window, cx| b.toggle_reading(&super::ToggleReading, window, cx)))
                    .child(icon("icons/file-text.svg").when(reading, |icon| icon.text_color(rgb(TEXT_STRONG)))),
            );
        }
        if let Some(link) = &links.prev {
            row =
                row.child(button("page-prev", &link.url, "Previous page".into()).child(icon("icons/chevron-left.svg")));
        }
        if let Some(link) = &links.next {
            row = row.child(button("page-next", &link.url, "Next page".into()).child(icon("icons/chevron-right.svg")));
        }
        if let Some(link) = links.feeds.first() {
            row = row.child(button("page-feed", &link.url, "This site's feed".into()).child(icon("icons/rss.svg")));
        }
        for (i, link) in links.languages.iter().take(2).enumerate() {
            let id = if i == 0 { "page-language-1" } else { "page-language-2" };
            row = row.child(
                button(id, &link.url, format!("Read in {}", language(&link.kind)))
                    .px(px(8.))
                    .font_family(MONO)
                    .text_size(px(12.))
                    .child(link.kind.to_ascii_lowercase()),
            );
        }
        Some(row.into_any_element())
    }

    /// The panel for typing an address, over the page.
    pub(super) fn render_address_panel(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.address_open {
            return None;
        }
        // Over the page and the panel beside it, not the window's shadow.
        let page = self.page_bounds.get();
        let beside = if self.privacy.is_some() { px(super::privacy::WIDTH) } else { px(0.) };
        let (left, top) = (page.origin.x, page.origin.y);
        let (width, height) = (page.size.width + beside, page.size.height);
        self.update_recall(cx);
        let searching = self.recall.typed.as_ref().is_some_and(|typed| !typed.is_empty());
        let links = if searching || self.address_for_new_tab {
            Default::default()
        } else {
            self.tab(self.active).map(|tab| tab.links.clone()).unwrap_or_default()
        };
        let on_web =
            !self.address_for_new_tab && self.tab(self.active).is_some_and(|tab| michi_engine::url::is_web(&tab.uri));

        let field = div().px(px(20.)).py(px(16.)).border_b_1().border_color(rgb(EDGE)).child(
            div()
                .h(px(44.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(SEAL))
                .bg(rgb(BG))
                .font_family(MONO)
                .text_size(px(15.))
                .text_color(rgb(TEXT_STRONG))
                .child(Input::new(&self.address).appearance(false)),
        );
        // What a private tab does and doesn't hide, before it's opened.
        let field = field.when(self.address_private, |field| {
            field.child(
                div()
                    .pt(px(12.))
                    .flex()
                    .gap(px(10.))
                    .text_size(px(13.))
                    .text_color(rgb(STATUS))
                    .child(super::private_mark(16.))
                    .child(div().flex_1().min_w_0().child(super::private_note(cx))),
            )
        });

        let described = describe(&links);
        let links_section = (!described.is_empty()).then(|| {
            let mut list = div().flex().flex_col().gap(px(2.));
            for (i, (label, kind, link)) in described.into_iter().enumerate() {
                let url = link.url.clone();
                list = list.child(
                    div()
                        .id(("page-link", i))
                        .flex()
                        .justify_between()
                        .gap(px(12.))
                        .p(px(10.))
                        .rounded(px(6.))
                        .hover(|s| s.bg(rgb(POPOVER_ROW)))
                        .child(div().min_w_0().truncate().child(label))
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(MONO)
                                .text_size(px(11.))
                                .text_color(rgb(MUTED))
                                .child(kind),
                        )
                        .on_click(cx.listener(move |b, _, window, cx| b.follow(url.clone(), window, cx))),
                );
            }
            div()
                .px(px(20.))
                .py(px(18.))
                .child(
                    div()
                        .mb(px(12.))
                        .text_size(px(12.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(MUTED))
                        .child("LINKS FROM THIS PAGE"),
                )
                .child(list)
        });

        let screen = |id: &'static str, label: &'static str, uri: &'static str| {
            div()
                .id(id)
                .px(px(10.))
                .py(px(6.))
                .rounded(px(6.))
                .bg(rgb(POPOVER_ROW))
                .hover(|s| s.bg(rgb(SELECTED)))
                .tooltip(super::tooltip::plain(uri))
                .child(label)
                .on_click(cx.listener(move |b, _, window, cx| {
                    b.address.update(cx, |input, cx| input.set_value(uri, window, cx));
                    b.go_to_typed_address(window, cx);
                }))
        };
        let footer = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .px(px(20.))
            .py(px(14.))
            .border_t_1()
            .border_color(rgb(EDGE))
            .text_size(px(12.))
            .child(screen("screen-history", "History", super::history_page::HISTORY_URI))
            .child(screen("screen-bookmarks", "Bookmarks", super::history_page::BOOKMARKS_URI))
            .child(screen("screen-settings", "Settings", SETTINGS_URI))
            .when(on_web, |footer| footer.child(screen("screen-privacy", "This site's privacy", PRIVACY_URI)))
            .when(on_web, |footer| {
                footer.child(
                    div()
                        .ml_auto()
                        .py(px(6.))
                        .font_family(MONO)
                        .text_color(rgb(MUTED))
                        .child("Ctrl+D bookmarks this page"),
                )
            });

        let panel = div()
            .id("address-panel")
            .w_full()
            .max_w(px(PANEL_WIDTH))
            .flex()
            .flex_col()
            .rounded(px(12.))
            .overflow_hidden()
            .bg(rgb(POPOVER))
            .border_1()
            .border_color(rgb(EDGE))
            .text_color(rgb(TEXT))
            .text_size(px(13.))
            // Clicks inside stay inside.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(field)
            .children(self.render_recall(cx))
            .children(links_section)
            .child(footer);

        Some(
            deferred(
                anchored().position(point(left, top)).child(
                    div()
                        .id("address-scrim")
                        .w(width)
                        .h(height)
                        .flex()
                        .justify_center()
                        .items_start()
                        .px(px(24.))
                        .py(px(56.))
                        .bg(rgba(SCRIM))
                        // The wheel scrolls the panel, never the page under it.
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        // The field's Copy, on its way there.
                        .capture_action(cx.listener(|b, _: &gpui_kit::component::input::Copy, _, cx| {
                            if b.copy_clean_address(cx) {
                                cx.stop_propagation();
                            }
                        }))
                        .capture_key_down(cx.listener(|b, event: &KeyDownEvent, window, cx| {
                            let key = event.keystroke.key.as_str();
                            if key == "escape" {
                                b.close_address(window, cx);
                                cx.stop_propagation();
                            } else if (key == "up" || key == "down")
                                && !event.keystroke.modifiers.modified()
                                && b.choose_with_key(key, cx)
                            {
                                cx.stop_propagation();
                            }
                        }))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|b, _, window, cx| b.close_address(window, cx)),
                        )
                        .child(panel),
                ),
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_addresses_into_paths() {
        assert_eq!(
            path("https://slowweb.example/essays/emptiness"),
            Path { host: "slowweb.example", segments: vec!["essays", "emptiness"], rest: "" }
        );
        assert_eq!(path("https://example.org/"), Path { host: "example.org", segments: vec![], rest: "" });
        assert_eq!(path("http://example.org"), Path { host: "example.org", segments: vec![], rest: "" });
        assert_eq!(
            path("https://example.org/search/?q=a/b#top"),
            Path { host: "example.org", segments: vec!["search"], rest: "?q=a/b#top" }
        );
    }

    #[test]
    fn names_languages() {
        assert_eq!(language("ja"), "Japanese");
        assert_eq!(language("pt-BR"), "Portuguese");
        assert_eq!(language("tlh"), "tlh");
    }

    #[test]
    fn describes_page_links() {
        let link =
            |url: &str, title: &str, kind: &str| Link { url: url.into(), title: title.into(), kind: kind.into() };
        let links = PageLinks {
            next: Some(link("https://a.org/2", "The soft overcomes the hard", "")),
            up: Some(link("https://a.org/", "", "")),
            feeds: vec![link("https://a.org/feed", "", "atom")],
            languages: vec![link("https://a.org/ja", "", "ja")],
            ..Default::default()
        };
        let described: Vec<(String, String)> = describe(&links).into_iter().map(|(l, k, _)| (l, k)).collect();
        assert_eq!(
            described,
            [
                ("Next: The soft overcomes the hard".to_string(), "next page".to_string()),
                ("Up".to_string(), "page above".to_string()),
                ("Feed".to_string(), "Atom feed".to_string()),
                ("Read in Japanese".to_string(), "ja".to_string()),
            ]
        );
    }
}
