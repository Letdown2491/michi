//! The downloads button beside the address, and its list.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{
    Anchor, Bounds, ClickEvent, Context, MouseButton, ParentElement, PathBuilder, Pixels, SharedString, Styled, Window,
    anchored, canvas, deferred, div, point, prelude::*, px, rgb, svg,
};
use michi_engine::DownloadEvent;

use super::Browser;
use crate::theme::*;

#[derive(Clone, Debug, PartialEq)]
enum State {
    /// How far it has got, from 0 to 1.
    Running(f64),
    Done,
    Failed,
    Cancelled,
}

struct Item {
    id: u64,
    path: PathBuf,
    state: State,
    /// Bytes received so far, or the file's size once it's done.
    bytes: u64,
    /// Why it failed, as WebKit says.
    reason: String,
}

#[derive(Default)]
pub(super) struct Downloads {
    /// Newest first.
    items: Vec<Item>,
    open: bool,
    /// A download finished since the list was last looked at.
    unseen: bool,
    /// When a click outside last closed the list, so the same click on the
    /// button doesn't open it again.
    closed_at: Option<Instant>,
}

impl Downloads {
    pub fn apply(&mut self, event: DownloadEvent) {
        match event {
            DownloadEvent::Started { id, path } => {
                self.items.insert(0, Item { id, path, state: State::Running(0.), bytes: 0, reason: String::new() })
            }
            DownloadEvent::Progress { id, fraction, received } => {
                self.set(id, State::Running(fraction));
                if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
                    item.bytes = received;
                }
            }
            DownloadEvent::Finished { id } => {
                self.set(id, State::Done);
                if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
                    item.bytes = std::fs::metadata(&item.path).map(|m| m.len()).unwrap_or(item.bytes);
                }
                self.unseen = !self.open;
            }
            DownloadEvent::Failed { id, cancelled, message } => {
                self.set(id, if cancelled { State::Cancelled } else { State::Failed });
                if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
                    item.reason = message;
                }
                self.unseen = !self.open && !cancelled;
            }
        }
    }

    fn set(&mut self, id: u64, state: State) {
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
            item.state = state;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn close(&mut self) {
        if self.open {
            self.open = false;
            self.closed_at = Some(Instant::now());
        }
    }

    /// How far the running downloads have got together, if any are running.
    fn progress(&self) -> Option<f64> {
        let running: Vec<f64> = self
            .items
            .iter()
            .filter_map(|item| if let State::Running(f) = item.state { Some(f) } else { None })
            .collect();
        (!running.is_empty()).then(|| running.iter().sum::<f64>() / running.len() as f64)
    }
}

impl Browser {
    pub(super) fn toggle_downloads(&mut self, cx: &mut Context<Self>) {
        let just_closed = self.downloads.closed_at.is_some_and(|at| at.elapsed() < Duration::from_millis(300));
        if !self.downloads.open && !just_closed {
            self.downloads.open = true;
            self.downloads.unseen = false;
        } else {
            self.downloads.close();
        }
        cx.notify();
    }

    /// The button, while there are downloads to show. A ring around it fills
    /// as downloads progress, and stays full until the list is opened.
    pub(super) fn render_downloads_button(&self, window: &Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.downloads.items.is_empty() {
            return None;
        }
        let ring = match self.downloads.progress() {
            Some(fraction) => Some(fraction.clamp(0.02, 1.)),
            None if self.downloads.unseen => Some(1.),
            None => None,
        };
        let list = self.render_downloads_list(window, cx);
        Some(
            div()
                .relative()
                .flex_shrink_0()
                .child(
                    div()
                        .id("downloads")
                        .when(!self.downloads.open, |b| b.tooltip(super::tooltip::tip("Downloads")))
                        .size(px(32.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .hover(|s| s.bg(rgb(RAISED)))
                        .when(self.downloads.open, |b| b.bg(rgb(RAISED)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|b, _: &ClickEvent, _, cx| b.toggle_downloads(cx)))
                        .child(
                            div()
                                .relative()
                                .size(px(24.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when_some(ring, |icon, fraction| icon.child(progress_ring(fraction as f32)))
                                .child(svg().path("icons/download.svg").size(px(14.)).text_color(rgb(TEXT))),
                        ),
                )
                // The list hangs from the button's bottom right corner.
                .when_some(list, |wrap, list| wrap.child(div().absolute().top(px(36.)).right_0().child(list)))
                .into_any_element(),
        )
    }

    /// The list of this session's downloads, under the button. Clicking a
    /// download opens it; the button at its end shows it in its folder, or
    /// cancels it while it runs.
    fn render_downloads_list(&self, _: &Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.downloads.open {
            return None;
        }
        let any_finished = self.downloads.items.iter().any(|item| !matches!(item.state, State::Running(_)));
        let header = div()
            .h(px(32.))
            .px(px(10.))
            .flex()
            .items_center()
            .justify_between()
            .child(div().text_size(px(12.)).text_color(rgb(STATUS)).child("Downloads"))
            .when(any_finished, |header| {
                header.child(
                    div()
                        .id("clear-downloads")
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .text_size(px(12.))
                        .text_color(rgb(STATUS))
                        .hover(|s| s.bg(rgb(SELECTED)).text_color(rgb(TEXT_STRONG)))
                        .on_click(cx.listener(|b, _: &ClickEvent, _, cx| {
                            b.downloads.items.retain(|item| matches!(item.state, State::Running(_)));
                            if b.downloads.items.is_empty() {
                                b.downloads.open = false;
                            }
                            cx.notify();
                        }))
                        .child("Clear"),
                )
            });
        let mut list = div()
            .id("downloads-list")
            .w(px(340.))
            .p(px(4.))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .bg(rgb(POPOVER))
            .border_1()
            .border_color(rgb(POPOVER_LINE))
            .text_color(rgb(TEXT_STRONG))
            .text_size(px(13.))
            .on_mouse_down_out(cx.listener(|b, _, _, cx| {
                b.downloads.close();
                cx.notify();
            }))
            .child(header);
        // Previews are kept only while the list is open, then freed.
        let mut rows = div()
            .image_cache(gpui::retain_all("download-previews"))
            .id("downloads-rows")
            .max_h(px(400.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.));
        for item in &self.downloads.items {
            rows = rows.child(self.render_download(item, cx));
        }
        list = list.child(rows);
        Some(
            deferred(anchored().anchor(Anchor::TopRight).snap_to_window_with_margin(px(8.)).child(list))
                .into_any_element(),
        )
    }

    fn render_download(&self, item: &Item, cx: &mut Context<Self>) -> impl IntoElement {
        let id = item.id;
        let name = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let status = match item.state {
            State::Running(fraction) if fraction > 0. => {
                let total = (item.bytes as f64 / fraction) as u64;
                format!("{:.0}% of {}", fraction * 100., size(total))
            }
            State::Running(_) => "Starting".into(),
            State::Done => size(item.bytes),
            State::Failed if item.reason.is_empty() => "Failed".into(),
            State::Failed => {
                let reason: String = item.reason.chars().take(60).collect();
                let more = if item.reason.chars().count() > 60 { "…" } else { "" };
                format!("Failed: {reason}{more}")
            }
            State::Cancelled => "Cancelled".into(),
        };
        let done = item.state == State::Done;
        let path = item.path.clone();
        let folder = item.path.clone();
        let preview = match kind(&item.path) {
            Kind::Image if done => gpui::img(item.path.clone())
                .size(px(32.))
                .rounded(px(4.))
                .object_fit(gpui::ObjectFit::Cover)
                .into_any_element(),
            kind => div()
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .bg(rgb(RAISED))
                .child(svg().path(kind.icon()).size(px(16.)).text_color(rgb(STATUS)))
                .into_any_element(),
        };
        let end = match item.state {
            State::Running(_) => Some(
                end_button(format!("cancel-{id}").into(), "icons/close.svg")
                    .on_click(cx.listener(move |b, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        b.profile.cancel_download(id)
                    }))
                    .into_any_element(),
            ),
            State::Done => Some(
                end_button(format!("show-{id}").into(), "icons/folder.svg")
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        cx.reveal_path(&folder)
                    }))
                    .into_any_element(),
            ),
            State::Failed | State::Cancelled => None,
        };
        div()
            .id(("download", id))
            .h(px(48.))
            .px(px(6.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(6.))
            .when(done, |row| {
                row.hover(|s| s.bg(rgb(SELECTED)))
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_url(&file_uri(&path))))
            })
            .when(!done, |row| row.opacity(if item.state == State::Cancelled { 0.6 } else { 1. }))
            .child(preview)
            .child(
                div().flex_1().min_w_0().flex().flex_col().gap(px(1.)).child(div().truncate().child(name)).child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(if item.state == State::Failed { WARNING } else { STATUS }))
                        .child(status),
                ),
            )
            .children(end)
    }
}

/// The small button at the end of a download's row.
fn end_button(id: SharedString, icon: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(28.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .hover(|s| s.bg(rgb(RAISED)))
        .child(svg().path(icon).size(px(15.)).text_color(rgb(STATUS)))
}

enum Kind {
    Image,
    Archive,
    Audio,
    Text,
    Other,
}

impl Kind {
    fn icon(&self) -> &'static str {
        match self {
            Kind::Image => "icons/file-image.svg",
            Kind::Archive => "icons/file-archive.svg",
            Kind::Audio => "icons/file-music.svg",
            Kind::Text => "icons/file-text.svg",
            Kind::Other => "icons/file.svg",
        }
    }
}

/// What sort of file a download is, from its extension.
fn kind(path: &std::path::Path) -> Kind {
    let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match extension.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "tif" | "tiff" => Kind::Image,
        "zip" | "gz" | "tgz" | "xz" | "zst" | "bz2" | "7z" | "rar" | "tar" => Kind::Archive,
        "mp3" | "ogg" | "opus" | "flac" | "wav" | "m4a" => Kind::Audio,
        "txt" | "md" | "pdf" | "doc" | "docx" | "odt" | "csv" => Kind::Text,
        _ => Kind::Other,
    }
}

/// A size as people read it: "820 KB", "1.2 MB".
pub(super) fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1000.;
    let mut unit = 0;
    while value >= 1000. && unit < UNITS.len() - 1 {
        value /= 1000.;
        unit += 1;
    }
    if value < 10. { format!("{value:.1} {}", UNITS[unit]) } else { format!("{value:.0} {}", UNITS[unit]) }
}

/// A thin ring around the download icon, filled clockwise from the top.
fn progress_ring(fraction: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window, _| {
            let stroke = px(1.5);
            let center = bounds.center();
            let radius = bounds.size.width.min(bounds.size.height) / 2. - stroke;
            let at = |turn: f32| {
                let angle = (turn * 360. - 90.).to_radians();
                point(center.x + radius * angle.cos(), center.y + radius * angle.sin())
            };
            let arc = |turns: f32| {
                let mut path = PathBuilder::stroke(stroke);
                path.move_to(at(0.));
                if turns >= 0.999 {
                    path.arc_to(point(radius, radius), px(0.), false, true, at(0.5));
                    path.arc_to(point(radius, radius), px(0.), false, true, at(0.));
                } else {
                    path.arc_to(point(radius, radius), px(0.), turns > 0.5, true, at(turns));
                }
                path.build().ok()
            };
            // A faint track, then the part that's done.
            if fraction < 0.999
                && let Some(track) = arc(1.)
            {
                window.paint_path(track, gpui::rgba(0xe8e4da33));
            }
            if let Some(done) = arc(fraction) {
                window.paint_path(done, rgb(TEXT));
            }
        },
    )
    .absolute()
    .size_full()
}

/// A `file://` address for `path`. Opening it goes through the desktop
/// portal, which works the same on the host, in a container and in Flatpak.
fn file_uri(path: &std::path::Path) -> String {
    let mut uri = String::from("file://");
    for byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(byte) {
            uri.push(*byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_downloads() {
        let mut downloads = Downloads::default();
        downloads.apply(DownloadEvent::Started { id: 1, path: "/d/a.png".into() });
        downloads.apply(DownloadEvent::Started { id: 2, path: "/d/b.zip".into() });
        downloads.apply(DownloadEvent::Progress { id: 2, fraction: 0.5, received: 10 });
        assert_eq!(downloads.progress(), Some(0.25));
        downloads.apply(DownloadEvent::Finished { id: 1 });
        assert!(downloads.unseen);
        downloads.apply(DownloadEvent::Failed { id: 2, cancelled: true, message: String::new() });
        assert_eq!(downloads.progress(), None);
        assert_eq!(downloads.items[0].state, State::Cancelled);
        assert_eq!(downloads.items[1].state, State::Done);
    }

    #[test]
    fn writes_sizes() {
        assert_eq!(size(512), "512 bytes");
        assert_eq!(size(1_234), "1.2 KB");
        assert_eq!(size(820_000), "820 KB");
        assert_eq!(size(7_100_000), "7.1 MB");
        assert_eq!(size(2_500_000_000), "2.5 GB");
    }

    #[test]
    fn makes_file_uris() {
        assert_eq!(file_uri(std::path::Path::new("/d/My file (1).png")), "file:///d/My%20file%20%281%29.png");
    }
}
