//! The menu for right-clicks in a page: links, images, video, text fields
//! and selected text each bring their own commands.

use gpui::{
    ClickEvent, Context, ParentElement, Pixels, Point, SharedString, Styled, anchored, deferred, div, prelude::*, px,
    rgb,
};
use michi_engine::{Edit, MenuTarget};

use super::{Back, Browser, Forward, Reload, share_clipboard};
use crate::theme::*;

pub(super) struct PageMenu {
    pub tab: u64,
    pub target: MenuTarget,
    pub position: Point<Pixels>,
}

/// One thing the menu can do.
#[derive(Clone)]
enum Command {
    OpenInNewTab(String),
    Copy(String),
    Save(String),
    /// Bookmarks an address under a title.
    Bookmark(String, String),
    BookmarkPage,
    SavePage,
    Edit(Edit),
    /// Puts a spelling suggestion in place of the misspelled word.
    Replace(String),
    /// Says the spellchecker has no suggestions; does nothing.
    NoSuggestions,
    Back,
    Forward,
    Reload,
}

/// The menu's items for a target, in groups.
fn groups(target: &MenuTarget) -> Vec<Vec<(SharedString, Command)>> {
    let mut groups: Vec<Vec<(SharedString, Command)>> = Vec::new();
    if let Some(guesses) = &target.spelling {
        groups.push(if guesses.is_empty() {
            vec![("No suggestions".into(), Command::NoSuggestions)]
        } else {
            guesses.iter().take(5).map(|guess| (guess.clone().into(), Command::Replace(guess.clone()))).collect()
        });
    }
    groups
        .extend(static_groups(target).into_iter().map(|group| group.into_iter().map(|(l, c)| (l.into(), c)).collect()));
    groups
}

fn static_groups(target: &MenuTarget) -> Vec<Vec<(&'static str, Command)>> {
    let mut groups = Vec::new();
    if let Some(link) = &target.link {
        let mut items = vec![
            ("Open link in new tab", Command::OpenInNewTab(link.clone())),
            ("Copy link", Command::Copy(michi_engine::url::clean_link(link))),
        ];
        if let Some(text) = &target.link_text {
            items.push(("Copy link text", Command::Copy(text.clone())));
        }
        items.push(("Save link", Command::Save(link.clone())));
        if michi_engine::url::is_web(link) {
            let title = target.link_text.clone().unwrap_or_else(|| link.clone());
            items.push(("Bookmark link", Command::Bookmark(link.clone(), title)));
        }
        groups.push(items);
    }
    if let Some(image) = &target.image {
        groups.push(vec![
            ("Open image in new tab", Command::OpenInNewTab(image.clone())),
            ("Save image", Command::Save(image.clone())),
            ("Copy image address", Command::Copy(michi_engine::url::clean_link(image))),
        ]);
    }
    if let Some(media) = &target.media {
        groups.push(vec![
            ("Open video in new tab", Command::OpenInNewTab(media.clone())),
            ("Save video", Command::Save(media.clone())),
            ("Copy video address", Command::Copy(michi_engine::url::clean_link(media))),
        ]);
    }
    if target.editable {
        groups.push(vec![
            ("Cut", Command::Edit(Edit::Cut)),
            ("Copy", Command::Edit(Edit::Copy)),
            ("Paste", Command::Edit(Edit::Paste)),
            ("Select all", Command::Edit(Edit::SelectAll)),
        ]);
    } else if target.selection {
        groups.push(vec![("Copy", Command::Edit(Edit::Copy))]);
    }
    if groups.is_empty() {
        groups.push(vec![("Back", Command::Back), ("Forward", Command::Forward), ("Reload", Command::Reload)]);
        groups.push(vec![("Bookmark page", Command::BookmarkPage), ("Save page", Command::SavePage)]);
        groups.push(vec![("Select all", Command::Edit(Edit::SelectAll))]);
    }
    groups
}

impl Browser {
    fn run(&mut self, command: Command, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(menu) = self.page_menu.take() else { return };
        let page = self.tab(menu.tab).and_then(|tab| tab.page.clone());
        match command {
            Command::OpenInNewTab(uri) => match self.open_tab(Some(&uri), cx) {
                Ok(id) => self.place_next_to(id, menu.tab),
                Err(error) => log::warn!("couldn't open a new tab: {error:#}"),
            },
            Command::Copy(text) => cx.write_to_clipboard(gpui::ClipboardItem::new_string(text)),
            Command::Save(uri) => {
                if let Some(page) = page {
                    page.download(&uri);
                }
            }
            Command::Bookmark(uri, title) => {
                if let Err(error) = self.history.bookmark(&uri, &title, crate::history::now()) {
                    crate::store::tell(format!("Michi couldn't bookmark the link: {error}"));
                }
            }
            Command::BookmarkPage => self.bookmark_page(&super::BookmarkPage, window, cx),
            Command::SavePage => {
                if let Some((page, uri)) = page.zip(self.tab(menu.tab).map(|t| t.uri.clone())) {
                    page.download(&uri);
                }
            }
            Command::Edit(edit) => {
                if let Some(page) = page {
                    if matches!(edit, Edit::Paste) {
                        share_clipboard(&self.engine, cx);
                    }
                    page.edit(edit);
                }
                self.page_focus.focus(window, cx);
            }
            Command::Replace(text) => {
                if let Some(page) = page {
                    page.replace_word(&text);
                }
                self.page_focus.focus(window, cx);
            }
            Command::NoSuggestions => {}
            Command::Back => self.back(&Back, window, cx),
            Command::Forward => self.forward(&Forward, window, cx),
            Command::Reload => self.reload(&Reload, window, cx),
        }
        cx.notify();
    }

    pub(super) fn render_page_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let menu = self.page_menu.as_ref()?;
        let can_back = self.active_page().is_some_and(|p| p.can_go_back());
        let can_forward = self.active_page().is_some_and(|p| p.can_go_forward());
        let web_page = self.tab(menu.tab).is_some_and(|t| michi_engine::url::is_web(&t.uri));
        let mut list = div()
            .id("page-menu")
            .w(px(220.))
            .p(px(4.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(rgb(POPOVER))
            .border_1()
            .border_color(rgb(EDGE))
            .text_color(rgb(TEXT))
            .text_size(px(13.))
            .on_mouse_down_out(cx.listener(|b, _, _, cx| {
                b.page_menu = None;
                cx.notify();
            }));
        for (index, group) in groups(&menu.target).into_iter().enumerate() {
            if index > 0 {
                list = list.child(div().h(px(1.)).my(px(4.)).mx(px(6.)).bg(rgb(LINE)));
            }
            for (position, (label, command)) in group.into_iter().enumerate() {
                let enabled = match command {
                    Command::Back => can_back,
                    Command::Forward => can_forward,
                    Command::BookmarkPage | Command::SavePage => web_page,
                    Command::NoSuggestions => false,
                    _ => true,
                };
                let id = SharedString::from(format!("page-menu-{index}-{position}"));
                list = list.child(
                    div()
                        .id(id)
                        .h(px(30.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .when(enabled, |item| {
                            item.hover(|s| s.bg(rgb(SELECTED))).on_click(
                                cx.listener(move |b, _: &ClickEvent, window, cx| b.run(command.clone(), window, cx)),
                            )
                        })
                        .when(!enabled, |item| item.opacity(0.45))
                        .child(label),
                );
            }
        }
        Some(
            deferred(anchored().position(menu.position).snap_to_window_with_margin(px(8.)).child(list))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(target: &MenuTarget) -> Vec<Vec<String>> {
        groups(target).into_iter().map(|g| g.into_iter().map(|(label, _)| label.to_string()).collect()).collect()
    }

    #[test]
    fn offers_what_was_clicked() {
        assert_eq!(labels(&MenuTarget::default())[0], ["Back", "Forward", "Reload"]);
        assert_eq!(labels(&MenuTarget::default())[1], ["Bookmark page", "Save page"]);
        let link_image =
            MenuTarget { link: Some("https://a.example/".into()), image: Some("b".into()), ..Default::default() };
        assert_eq!(labels(&link_image)[0], ["Open link in new tab", "Copy link", "Save link", "Bookmark link"]);
        assert_eq!(labels(&link_image)[1][1], "Save image");
        let field = MenuTarget { editable: true, selection: true, ..Default::default() };
        assert_eq!(labels(&field), [["Cut", "Copy", "Paste", "Select all"]]);
        let text = MenuTarget { selection: true, ..Default::default() };
        assert_eq!(labels(&text), [["Copy"]]);
        let misspelled = MenuTarget { editable: true, spelling: Some(vec!["their".into()]), ..Default::default() };
        assert_eq!(labels(&misspelled)[0], ["their"]);
        let unknown = MenuTarget { editable: true, spelling: Some(Vec::new()), ..Default::default() };
        assert_eq!(labels(&unknown)[0], ["No suggestions"]);
    }
}
