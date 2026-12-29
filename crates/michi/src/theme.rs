//! Michi's colours, and the pieces of interface drawn the same way in
//! several places. Everything takes its colours from here, so they can't
//! drift apart.

use gpui::{InteractiveElement, ParentElement, Styled, div, px, rgb};

/// The interface's typeface.
pub const FONT: &str = "Noto Sans";
/// For addresses and figures, as in the mockup.
pub const MONO: &str = "Noto Sans Mono";

/// The window and pages Michi draws itself.
pub const BG: u32 = 0x121211;
/// The sidebar and the strip above the page.
pub const PANEL: u32 = 0x181817;
pub const LINE: u32 = 0x262624;
/// Something raised from the panel, such as a hovered tab.
pub const RAISED: u32 = 0x22211f;
pub const SELECTED: u32 = 0x2a2926;
/// Where something dragged would land.
pub const HOVER: u32 = 0x1d1c1a;
pub const TEXT: u32 = 0xe8e4da;
pub const TEXT_STRONG: u32 = 0xf3efe6;
pub const TEXT_SOFT: u32 = 0xd6d1c5;
/// Descriptions and quiet icons: softer than titles, but easy to read.
pub const SOFT: u32 = 0xb9b4a8;
/// Status text, readable but quieter than what it describes.
pub const STATUS: u32 = 0xc9c4b8;
pub const MUTED: u32 = 0xa29d91;
/// The small mark on a pinned tab that has left its page.
pub const MARK: u32 = 0x8f8a7f;
/// Michi's accent.
pub const SEAL: u32 = 0xc8431f;
/// Something to watch out for, such as a page without HTTPS.
pub const WARNING: u32 = 0xe0a24a;
/// The tile under a site's icon too dark to see on the tab list.
pub const ICON_TILE: u32 = 0xd6d1c5;
/// A count of blocked requests.
pub const BLOCKED: u32 = 0xef7a55;
/// A private tab's mark.
pub const PRIVATE: u32 = 0xb3a1dc;
/// Menus, lists and questions shown over everything else.
pub const POPOVER: u32 = 0x1b1a18;
pub const POPOVER_LINE: u32 = 0x3a3936;
/// The edge of menus and text fields.
pub const EDGE: u32 = 0x2e2d2a;
/// Controls' fill and border, and their hover.
pub const FIELD: u32 = 0x201f1d;
pub const FIELD_LINE: u32 = 0x34332f;
pub const FIELD_HOVER: u32 = 0x262522;
pub const FIELD_HOVER_LINE: u32 = 0x4a4843;

/// A chosen row in a popover's list, and one under the pointer.
pub const POPOVER_ROW: u32 = 0x24231f;
/// The shade over the page under a panel in the middle of it.
pub const SCRIM: u32 = 0x0c0c0bb8;
/// The lighter shade under a small popover.
pub const SCRIM_LIGHT: u32 = 0x0c0c0b66;

/// A button in a popover, such as a permission question: the primary one
/// filled, the others outlined.
pub fn popover_button(
    id: &'static str,
    label: impl Into<gpui::SharedString>,
    primary: bool,
) -> gpui::Stateful<gpui::Div> {
    let button = div().id(id).h(px(32.)).px(px(14.)).flex().items_center().rounded(px(7.)).text_size(px(13.));
    let button = if primary {
        button.bg(rgb(TEXT)).text_color(rgb(BG)).font_weight(gpui::FontWeight::MEDIUM).hover(|s| s.bg(rgb(TEXT_STRONG)))
    } else {
        button.border_1().border_color(rgb(POPOVER_LINE)).text_color(rgb(TEXT_STRONG)).hover(|s| s.bg(rgb(FIELD_HOVER)))
    };
    button.child(label.into())
}
