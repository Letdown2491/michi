//! Tooltips: a button's name and its key, for buttons that show only an
//! icon.

use gpui::{
    AnyView, App, AppContext, Context, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, px, rgb,
};

use crate::theme::*;

struct Tip {
    text: SharedString,
    key: Option<SharedString>,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().pl(px(8.)).pt(px(6.)).child(
            div()
                .px(px(9.))
                .py(px(5.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(6.))
                .bg(rgb(POPOVER))
                .border_1()
                .border_color(rgb(POPOVER_LINE))
                .font_family(FONT)
                .text_size(px(12.))
                .text_color(rgb(TEXT))
                .child(self.text.clone())
                .children(
                    self.key
                        .clone()
                        .map(|key| div().font_family(MONO).text_size(px(11.)).text_color(rgb(MUTED)).child(key)),
                ),
        )
    }
}

/// A tooltip saying `text`, which a page or an extension named: brackets
/// in it, as in "Inbox (3)", are its own, not a key.
pub(super) fn plain(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |_, cx| cx.new(|_| Tip { text: text.clone(), key: None }).into()
}

/// A tooltip for one of Michi's own buttons, saying `text`. A key in
/// brackets at its end, as in "Back (Alt+Left)", is shown apart, in the
/// key's own type.
pub(super) fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let (text, key) = match text.strip_suffix(')').and_then(|rest| rest.rsplit_once(" (")) {
        Some((name, key)) => (SharedString::from(name.to_string()), Some(SharedString::from(key.to_string()))),
        None => (SharedString::from(text), None),
    };
    move |_, cx| cx.new(|_| Tip { text: text.clone(), key: key.clone() }).into()
}
