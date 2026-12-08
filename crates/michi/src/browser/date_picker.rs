//! A calendar for date fields, which WPE's WebKit shows as plain text
//! boxes. A script of Michi's asks for it when such a field is clicked (see
//! `michi_engine::forms`), and gets back the date picked, or nothing.

use gpui::{
    AnyElement, Context, KeyDownEvent, MouseButton, ParentElement, Pixels, Point, Styled, Window, anchored, deferred,
    div, point, prelude::*, px, rgb, svg,
};
use michi_engine::Reply;
use serde_json::Value;

use super::Browser;
use crate::theme::*;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAYS: [&str; 7] = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];

/// A day on the calendar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Day {
    year: i32,
    month: u32,
    day: u32,
}

impl Day {
    /// A field's value, as `2026-12-07`.
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.trim().splitn(3, '-');
        let year: i32 = parts.next()?.parse().ok()?;
        let month: u32 = parts.next()?.parse().ok()?;
        let day: u32 = parts.next()?.parse().ok()?;
        ((1..=9999).contains(&year) && (1..=12).contains(&month) && (1..=days_in(year, month)).contains(&day))
            .then_some(Self { year, month, day })
    }

    fn value(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    fn today() -> Self {
        let now = glib::DateTime::now_local().ok();
        now.map(|d| Self { year: d.year(), month: d.month() as u32, day: d.day_of_month() as u32 }).unwrap_or(Self {
            year: 2026,
            month: 1,
            day: 1,
        })
    }
}

fn leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in(year: i32, month: u32) -> u32 {
    match month {
        2 if leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The weekday of a date, from Monday as 0.
fn weekday(year: i32, month: u32, day: u32) -> u32 {
    const OFFSETS: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if month < 3 { year - 1 } else { year };
    let sunday_first = (y + y / 4 - y / 100 + y / 400 + OFFSETS[month as usize - 1] + day as i32).rem_euclid(7);
    ((sunday_first + 6) % 7) as u32
}

/// The month before or after.
fn step(year: i32, month: u32, by: i32) -> (i32, u32) {
    let index = year * 12 + month as i32 - 1 + by;
    (index.div_euclid(12), index.rem_euclid(12) as u32 + 1)
}

pub(super) struct DatePicker {
    tab: u64,
    reply: Reply,
    /// Below the field, in the window.
    at: Point<Pixels>,
    /// The month shown.
    year: i32,
    month: u32,
    picked: Option<Day>,
    min: Option<Day>,
    max: Option<Day>,
    focused: bool,
}

impl Browser {
    /// A date field was clicked: shows the calendar under it.
    pub(super) fn date_asked(&mut self, page: u64, message: String, reply: Reply, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.page.as_ref().is_some_and(|p| p.content_id() == page)) else {
            return;
        };
        // The field's place is in the page's own pixels, which zoom scales.
        let zoom = tab.page.as_ref().map_or(1., |p| p.zoom() as f32);
        if tab.id != self.active {
            return;
        }
        let Ok(message) = serde_json::from_str::<Value>(&message) else { return };
        let number = |key: &str| message[key].as_f64().unwrap_or(0.) as f32;
        let day = |key: &str| message[key].as_str().and_then(Day::parse);
        let origin = self.page_bounds.get().origin;
        let at = point(origin.x + px(number("x") * zoom), origin.y + px((number("y") + number("h")) * zoom + 4.));
        let picked = day("value");
        let shown = picked.unwrap_or_else(Day::today);
        self.date_picker = Some(DatePicker {
            tab: tab.id,
            reply,
            at,
            year: shown.year,
            month: shown.month,
            picked,
            min: day("min"),
            max: day("max"),
            focused: false,
        });
        cx.notify();
    }

    /// Closes the calendar, filling in `value` when given; an empty one
    /// clears the field.
    fn close_date_picker(&mut self, value: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.date_picker.take() else { return };
        match value {
            Some(value) => picker.reply.send(&Value::String(value).to_string()),
            None => drop(picker.reply),
        }
        self.page_focus.focus(window, cx);
        cx.notify();
    }

    /// The calendar goes when its tab isn't shown.
    pub(super) fn drop_stale_date_picker(&mut self) {
        if self.date_picker.as_ref().is_some_and(|p| p.tab != self.active) {
            self.date_picker = None;
        }
    }

    pub(super) fn render_date_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picker = self.date_picker.as_mut()?;
        if !picker.focused && !self.address_open && self.screen.is_none() {
            picker.focused = true;
            self.date_focus.focus(window, cx);
        }
        let picker = self.date_picker.as_ref()?;
        let today = Day::today();
        let (year, month) = (picker.year, picker.month);
        let allowed = |day: Day| picker.min.is_none_or(|min| day >= min) && picker.max.is_none_or(|max| day <= max);
        let lead = weekday(year, month, 1);
        let count = days_in(year, month);

        let arrow = |id: &'static str, icon: &'static str, by: i32| {
            div()
                .id(id)
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .hover(|s| s.bg(rgb(FIELD_HOVER)))
                .child(svg().path(icon).size(px(14.)).text_color(rgb(STATUS)))
                .on_click(cx.listener(move |b, _, _, cx| {
                    if let Some(p) = b.date_picker.as_mut() {
                        (p.year, p.month) = step(p.year, p.month, by);
                    }
                    cx.notify();
                }))
        };
        let header = div()
            .flex()
            .items_center()
            .child(arrow("date-previous", "icons/arrow-left.svg", -1))
            .child(
                div().flex_1().text_center().text_size(px(14.)).font_weight(gpui::FontWeight::SEMIBOLD).child(format!(
                    "{} {}",
                    MONTHS[month as usize - 1],
                    year
                )),
            )
            .child(arrow("date-next", "icons/arrow-right.svg", 1));

        let cell = || div().size(px(32.)).flex().items_center().justify_center().text_size(px(13.));
        let mut grid = div().flex().flex_wrap().w(px(7. * 32.));
        for name in WEEKDAYS {
            grid = grid.child(cell().text_size(px(11.)).text_color(rgb(MUTED)).child(name));
        }
        for _ in 0..lead {
            grid = grid.child(cell());
        }
        for number in 1..=count {
            let day = Day { year, month, day: number };
            let enabled = allowed(day);
            let picked = picker.picked == Some(day);
            let mut button = cell().id(("date-day", number as usize)).rounded(px(6.)).child(number.to_string());
            button = if picked {
                button.bg(rgb(TEXT)).text_color(rgb(BG)).font_weight(gpui::FontWeight::MEDIUM)
            } else if enabled {
                button.text_color(rgb(TEXT_STRONG)).hover(|s| s.bg(rgb(FIELD_HOVER)))
            } else {
                button.text_color(rgb(MARK))
            };
            if day == today && !picked {
                button = button.border_1().border_color(rgb(POPOVER_LINE));
            }
            if enabled {
                button = button.on_click(cx.listener(move |b, _, window, cx| {
                    b.close_date_picker(Some(day.value()), window, cx);
                }));
            }
            grid = grid.child(button);
        }

        let button = crate::theme::popover_button;
        let today_allowed = allowed(today);
        let footer = div()
            .flex()
            .gap(px(8.))
            .child(
                button("date-clear", "Clear", false)
                    .on_click(cx.listener(|b, _, window, cx| b.close_date_picker(Some(String::new()), window, cx))),
            )
            .child(div().flex_1())
            .when(today_allowed, |row| {
                row.child(button("date-today", "Today", false).on_click(
                    cx.listener(move |b, _, window, cx| b.close_date_picker(Some(today.value()), window, cx)),
                ))
            });

        let card = div()
            .id("date-picker")
            .track_focus(&self.date_focus)
            .p(px(10.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(10.))
            .bg(rgb(POPOVER))
            .border_1()
            .border_color(rgb(POPOVER_LINE))
            .shadow_lg()
            .text_color(rgb(TEXT_STRONG))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|b, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    b.close_date_picker(None, window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down_out(cx.listener(|b, _, window, cx| b.close_date_picker(None, window, cx)))
            .child(header)
            .child(grid)
            .child(footer);
        Some(
            deferred(anchored().position(picker.at).snap_to_window_with_margin(px(8.)).child(card))
                .with_priority(2)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_days() {
        assert_eq!(Day::parse("2026-12-07"), Some(Day { year: 2026, month: 12, day: 7 }));
        assert_eq!(Day::parse("2024-02-29").map(Day::value).as_deref(), Some("2024-02-29"));
        assert_eq!(Day::parse("2026-02-29"), None);
        assert_eq!(Day::parse("12/07/2026"), None);
        assert_eq!(Day::parse(""), None);
    }

    #[test]
    fn knows_the_calendar() {
        // 7 December 2026 is a Monday, 1 January 2000 a Saturday.
        assert_eq!(weekday(2026, 12, 7), 0);
        assert_eq!(weekday(2000, 1, 1), 5);
        assert_eq!(days_in(2100, 2), 28);
        assert_eq!(step(2026, 12, 1), (2027, 1));
        assert_eq!(step(2026, 1, -1), (2025, 12));
    }
}
