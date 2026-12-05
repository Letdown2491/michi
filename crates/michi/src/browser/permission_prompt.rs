//! Asking whether a site may use the camera, microphone, location or
//! notifications. The question hangs from the address bar, and the answer
//! is remembered for the site.

use gpui::{AnyElement, Context, ParentElement, Styled, anchored, deferred, div, prelude::*, px, rgb, svg};
use michi_engine::{Page, Permission, PermissionRequest};

use super::{Browser, LINE, PageEvent, TEXT, TEXT_STRONG};
use crate::sites::{self, Decision, permission_noun};

/// A question waiting for an answer.
pub(super) struct Prompt {
    tab: u64,
    request: PermissionRequest,
}

/// What a site wants, as the end of a sentence.
fn wants(permissions: &[Permission]) -> String {
    match permissions {
        [Permission::Location] => "wants to know your location".into(),
        [Permission::Notifications] => "wants to show notifications".into(),
        [one] => format!("wants to use your {}", permission_noun(*one)),
        many => {
            let nouns: Vec<_> = many.iter().map(|p| permission_noun(*p)).collect();
            format!("wants to use your {}", nouns.join(" and "))
        }
    }
}

fn icon(permission: Permission) -> &'static str {
    match permission {
        Permission::Camera => "icons/camera.svg",
        Permission::Microphone => "icons/mic.svg",
        Permission::Location => "icons/map-pin.svg",
        Permission::Notifications => "icons/bell.svg",
    }
}

impl Browser {
    pub(super) fn connect_permissions(&self, id: u64, page: &Page) {
        let events = self.events.clone();
        page.on_permission(move |request| events.borrow_mut().push(PageEvent::Permission { tab: id, request }));
        let answers = self.answers.clone();
        page.on_permission_query(move |host, permission| {
            answers.borrow().decision(host, permission).map(|d| d == Decision::Allow)
        });
    }

    /// Answers from what's remembered, or asks.
    pub(super) fn permission_requested(&mut self, tab: u64, request: PermissionRequest, cx: &mut Context<Self>) {
        let store = sites::get(cx);
        let answers: Vec<_> = request.permissions.iter().map(|p| store.decision(&request.site, *p)).collect();
        if answers.contains(&Some(Decision::Block)) {
            return request.deny();
        }
        if answers.iter().all(|a| *a == Some(Decision::Allow)) {
            return request.allow();
        }
        // A newer question from the same tab replaces the old one, which is
        // then denied.
        self.prompts.retain(|p| p.tab != tab);
        self.prompts.push(Prompt { tab, request });
        cx.notify();
    }

    fn answer(&mut self, tab: u64, allow: bool, cx: &mut Context<Self>) {
        let Some(index) = self.prompts.iter().position(|p| p.tab == tab) else { return };
        let prompt = self.prompts.remove(index);
        let decision = if allow { Decision::Allow } else { Decision::Block };
        let site = prompt.request.site.clone();
        let permissions = prompt.request.permissions.clone();
        sites::update(cx, |store| {
            for permission in permissions {
                store.set_decision(&site, permission, Some(decision));
            }
        });
        if allow {
            prompt.request.allow()
        } else {
            prompt.request.deny()
        }
        cx.notify();
    }

    /// Drops questions from closed tabs and from sites the tab has left.
    pub(super) fn drop_stale_prompts(&mut self) {
        let tabs = &self.tabs;
        self.prompts.retain(|prompt| {
            tabs.iter().any(|tab| {
                tab.id == prompt.tab && michi_engine::url::host(&tab.uri).as_ref() == Some(&prompt.request.site)
            })
        });
    }

    /// Applies what's remembered about sites to open pages.
    pub(super) fn apply_sites(&mut self, cx: &mut Context<Self>) {
        self.reapply_zoom(cx);
        *self.answers.borrow_mut() = sites::get(cx).answers();
        let (allowed, blocked) = sites::get(cx).notification_origins();
        self.engine.set_notification_permissions(&allowed, &blocked);
        cx.notify();
    }

    /// The active tab's question, if it has one.
    pub(super) fn render_permission_prompt(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.prompts.iter().find(|p| p.tab == self.active)?;
        let tab = prompt.tab;
        let request = &prompt.request;
        let button = |id: &'static str, label: &'static str, primary: bool| {
            div()
                .id(id)
                .h(px(32.))
                .px(px(14.))
                .flex()
                .items_center()
                .rounded(px(7.))
                .text_size(px(13.))
                .when(primary, |b| {
                    b.bg(rgb(TEXT))
                        .text_color(rgb(0x121211))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .hover(|s| s.bg(rgb(TEXT_STRONG)))
                })
                .when(!primary, |b| {
                    b.border_1().border_color(rgb(0x3a3936)).text_color(rgb(TEXT_STRONG)).hover(|s| s.bg(rgb(0x262522)))
                })
                .child(label)
        };
        let card = div()
            .id("permission-prompt")
            .w(px(340.))
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .rounded(px(10.))
            .bg(rgb(0x1b1a18))
            .border_1()
            .border_color(rgb(0x3a3936))
            .shadow_lg()
            .text_color(rgb(TEXT_STRONG))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .child(div().flex().gap(px(4.)).pt(px(2.)).children(
                        request.permissions.iter().map(|p| svg().path(icon(*p)).size(px(16.)).text_color(rgb(TEXT))),
                    ))
                    .child(
                        div().flex_1().min_w_0().text_size(px(14.)).text_color(rgb(TEXT)).child(
                            gpui::StyledText::new(format!("{} {}", request.site, wants(&request.permissions)))
                                .with_highlights([(
                                    0..request.site.len(),
                                    gpui::HighlightStyle {
                                        color: Some(rgb(TEXT_STRONG).into()),
                                        font_weight: Some(gpui::FontWeight::SEMIBOLD),
                                        ..Default::default()
                                    },
                                )]),
                        ),
                    ),
            )
            .child(div().h(px(1.)).bg(rgb(LINE)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button("permission-block", "Block", false)
                            .on_click(cx.listener(move |b, _, _, cx| b.answer(tab, false, cx))),
                    )
                    .child(
                        button("permission-allow", "Allow", true)
                            .on_click(cx.listener(move |b, _, _, cx| b.answer(tab, true, cx))),
                    ),
            );
        Some(
            div()
                .absolute()
                .top(px(36.))
                .left_0()
                .child(deferred(anchored().snap_to_window_with_margin(px(8.)).child(card)).with_priority(1))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_a_site_wants() {
        assert_eq!(wants(&[Permission::Camera, Permission::Microphone]), "wants to use your camera and microphone");
        assert_eq!(wants(&[Permission::Location]), "wants to know your location");
        assert_eq!(wants(&[Permission::Notifications]), "wants to show notifications");
    }
}
