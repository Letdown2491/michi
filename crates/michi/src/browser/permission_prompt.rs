//! Asking whether a site may use the camera, microphone, location or
//! notifications, or whether something embedded may use its own cookies.
//! The question hangs from the address bar. The answer is remembered for the
//! site, or for an embed, by WebKit for that embed on that site.

use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, ParentElement, Styled, anchored, deferred, div, prelude::*, px, rgb, svg};
use michi_engine::{Page, Permission, PermissionRequest};

use super::{Browser, PageEvent};
use crate::sites::{self, Decision, permission_noun};
use crate::theme::*;

/// A question waiting for an answer.
pub(super) struct Prompt {
    tab: u64,
    request: PermissionRequest,
    /// When it appeared: Allow takes no click in the first moment, so a
    /// page can't have it clicked by asking for a double-click.
    asked: Instant,
}

/// How long Allow waits before it takes a click.
const SETTLE: Duration = Duration::from_millis(500);

/// What a site wants, as the end of a sentence.
fn wants(permissions: &[Permission]) -> String {
    match permissions {
        [Permission::Location] => "wants to know your location".into(),
        [Permission::Notifications] => "wants to show notifications".into(),
        [Permission::Cookies] => "wants to use its cookies and data here".into(),
        [one] => format!("wants to use your {}", permission_noun(*one)),
        many => {
            let nouns: Vec<_> = many.iter().map(|p| permission_noun(*p)).collect();
            format!("wants to use your {}", nouns.join(" and "))
        }
    }
}

/// What allowing an embed its cookies means, under the question.
fn embed_note(embed: &str, site: &str) -> String {
    format!("It's part of the page on {site}. Allowing it lets {embed} recognise you here, as it does on its own site.")
}

fn icon(permission: Permission) -> &'static str {
    match permission {
        Permission::Camera => "icons/camera.svg",
        Permission::Microphone => "icons/mic.svg",
        Permission::Location => "icons/map-pin.svg",
        Permission::Notifications => "icons/bell.svg",
        Permission::Cookies => "icons/globe.svg",
    }
}

impl Browser {
    pub(super) fn connect_permissions(&self, id: u64, page: &Page, private: bool) {
        let events = self.events.clone();
        page.on_permission(move |request| events.borrow_mut().push(PageEvent::Permission { tab: id, request }));
        // A private tab's page isn't told what the site was answered before.
        if private {
            return;
        }
        let answers = self.answers.clone();
        page.on_permission_query(move |host, permission| {
            answers.borrow().decision(host, permission).map(|d| d == Decision::Allow)
        });
    }

    /// Answers from what's remembered, or asks.
    pub(super) fn permission_requested(&mut self, tab: u64, request: PermissionRequest, cx: &mut Context<Self>) {
        let private = self.tab(tab).is_some_and(|tab| tab.is_private());
        // The desktop may keep notifications, which would outlive the tab.
        if private && request.permissions.contains(&Permission::Notifications) {
            return request.deny();
        }
        let store = sites::get(cx);
        // WebKit has the answers for embeds, and asks only when it has none.
        // A private tab is asked each time, whatever the site was answered.
        if request.embedded.is_some() || private {
            self.prompts.retain(|p| p.tab != tab);
            self.prompts.push(Prompt { tab, request, asked: Instant::now() });
            cx.notify();
            return;
        }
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
        self.prompts.push(Prompt { tab, request, asked: Instant::now() });
        cx.notify();
    }

    fn answer(&mut self, tab: u64, allow: bool, cx: &mut Context<Self>) {
        let Some(index) = self.prompts.iter().position(|p| p.tab == tab) else { return };
        if allow && self.prompts[index].asked.elapsed() < SETTLE {
            return;
        }
        let prompt = self.prompts.remove(index);
        let decision = if allow { Decision::Allow } else { Decision::Block };
        let site = prompt.request.site.clone();
        let permissions = prompt.request.permissions.clone();
        let embed = prompt.request.embedded.is_some();
        let private = self.tab(tab).is_some_and(|tab| tab.is_private());
        sites::update(cx, |store| {
            if embed || private {
                return;
            }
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
    /// Whether the tab has a permission prompt waiting.
    pub(super) fn has_prompt(&self, tab: u64) -> bool {
        self.prompts.iter().any(|p| p.tab == tab)
    }

    pub(super) fn drop_stale_prompts(&mut self) {
        let tabs = &self.tabs;
        self.prompts.retain(|prompt| {
            tabs.iter().any(|tab| {
                let host = michi_engine::url::host(&tab.uri).unwrap_or_default();
                // An embed's question names the page's registrable domain.
                let here = if prompt.request.embedded.is_some() {
                    michi_engine::url::within(&host, &prompt.request.site)
                } else {
                    host == prompt.request.site
                };
                tab.id == prompt.tab && here
            })
        });
    }

    /// Applies what's remembered about sites to open pages.
    pub(super) fn apply_sites(&mut self, cx: &mut Context<Self>) {
        self.reapply_zoom(cx);
        *self.answers.borrow_mut() = sites::get(cx).answers();
        let (allowed, blocked) = sites::get(cx).notification_origins();
        self.engine.set_notification_permissions(&allowed, &blocked);
        self.profile.set_unblocked_sites(sites::get(cx).unblocked());
        self.profile.set_site_browsers(sites::get(cx).browsers());
        cx.notify();
    }

    /// The active tab's question, if it has one.
    pub(super) fn render_permission_prompt(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.prompts.iter().find(|p| p.tab == self.active)?;
        let tab = prompt.tab;
        let request = &prompt.request;
        // An embed asks for itself, on the site it's embedded in.
        let asker = request.embedded.as_deref().unwrap_or(&request.site);
        let button = crate::theme::popover_button;
        let card = div()
            .id("permission-prompt")
            .w(px(340.))
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .rounded(px(10.))
            .bg(rgb(POPOVER))
            .border_1()
            .border_color(rgb(POPOVER_LINE))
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
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .text_size(px(14.))
                            .text_color(rgb(TEXT))
                            .child(
                                gpui::StyledText::new(format!("{asker} {}", wants(&request.permissions)))
                                    .with_highlights([(
                                        0..asker.len(),
                                        gpui::HighlightStyle {
                                            color: Some(rgb(TEXT_STRONG).into()),
                                            font_weight: Some(gpui::FontWeight::SEMIBOLD),
                                            ..Default::default()
                                        },
                                    )]),
                            )
                            .children(request.embedded.as_ref().map(|embed| {
                                div().text_size(px(13.)).text_color(rgb(SOFT)).child(embed_note(embed, &request.site))
                            })),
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
        assert_eq!(wants(&[Permission::Cookies]), "wants to use its cookies and data here");
    }
}
