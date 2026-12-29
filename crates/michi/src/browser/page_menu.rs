//! The menu for right-clicks in a page: links, images, video, text fields
//! and selected text each bring their own commands.

use gpui::{
    ClickEvent, Context, ParentElement, Pixels, Point, SharedString, Styled, anchored, deferred, div, prelude::*, px,
    rgb,
};
use michi_engine::{Edit, MenuTarget};

use super::{Back, Browser, Forward, Reload, share_clipboard};
use crate::theme::*;

/// Notes where the misspelled word is: the right-click put the caret in it,
/// or selected it. A suggestion then replaces that word, wherever the caret
/// goes meanwhile.
const MARK_WORD_SCRIPT: &str = r#"
const letter = (c) => c !== undefined && /[\p{L}\p{M}\p{N}'’_-]/u.test(c);
// The word around a caret in `text`, or what is selected.
const word = (text, start, end) => {
  if (start === end) {
    while (start > 0 && letter(text[start - 1])) start--;
    while (end < text.length && letter(text[end])) end++;
  }
  return [start, end];
};
const field = document.activeElement;
globalThis.michiWord = null;
if (field instanceof HTMLTextAreaElement || field instanceof HTMLInputElement) {
  const [start, end] = word(field.value, field.selectionStart, field.selectionEnd);
  globalThis.michiWord = { field, start, end, word: field.value.slice(start, end) };
} else {
  const selection = getSelection();
  if (selection && selection.rangeCount) {
    const range = selection.getRangeAt(0).cloneRange();
    const node = range.startContainer;
    if (range.collapsed && node.nodeType === Node.TEXT_NODE) {
      const [start, end] = word(node.data, range.startOffset, range.startOffset);
      range.setStart(node, start);
      range.setEnd(node, end);
    }
    globalThis.michiWord = { range, word: range.toString() };
  }
}
"#;

/// Puts `GUESS` in place of the noted word, if it's still there as it was,
/// the way typing would, so it can be undone.
const REPLACE_WORD_SCRIPT: &str = r#"
const spot = globalThis.michiWord;
globalThis.michiWord = null;
if (!spot || !spot.word) return false;
if (spot.field) {
  const { field, start, end, word } = spot;
  if (!field.isConnected || field.value.slice(start, end) !== word) return false;
  field.focus();
  field.setSelectionRange(start, end);
} else {
  const { range, word } = spot;
  if (range.toString() !== word) return false;
  const selection = getSelection();
  selection.removeAllRanges();
  selection.addRange(range);
}
return document.execCommand("insertText", false, GUESS);
"#;

/// The world the spelling scripts keep the noted word in. WebKit keeps a
/// world only while something uses it, and the date fields' script keeps
/// this one for every page.
const SPELLING_WORLD: &str = michi_engine::FORMS_WORLD;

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
    /// Opens the menu for a right-click in the active tab's page.
    pub(super) fn open_page_menu(&mut self, tab: u64, target: MenuTarget, cx: &mut Context<Self>) {
        if target.spelling.is_some()
            && let Some(page) = self.tab(tab).and_then(|t| t.page.as_ref())
        {
            page.evaluate(MARK_WORD_SCRIPT, Some(SPELLING_WORLD), true, |_| {});
        }
        self.menu = None;
        self.page_menu = Some(PageMenu { tab, target, position: self.right_click_at.get() });
        cx.notify();
    }

    fn run(&mut self, command: Command, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(menu) = self.page_menu.take() else { return };
        let page = self.tab(menu.tab).and_then(|tab| tab.page.clone());
        match command {
            Command::OpenInNewTab(uri) => match self.open_tab(Some(&uri), self.private_of(menu.tab), cx) {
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
                    let guess = serde_json::Value::String(text).to_string();
                    page.evaluate(&REPLACE_WORD_SCRIPT.replace("GUESS", &guess), Some(SPELLING_WORLD), true, |_| {});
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
