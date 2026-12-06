//! The site info panel the padlock in the address bar opens: how the page
//! reached us, and the site's permissions, zoom and stored data, each
//! changeable in place.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, ClickEvent, Context, FocusHandle, KeyDownEvent, ParentElement, Pixels, Point, SharedString, Styled,
    Window, anchored, deferred, div, point, prelude::*, px, rgb, svg,
};
use michi_engine::{Certificate, CertificateProblem, Permission, Security, SiteData};

use super::{Browser, OpenSettings};
use crate::sites::{self, Decision, Site, SiteStore, permission_title};
use crate::theme::*;

pub(super) struct SiteInfo {
    tab: u64,
    /// The host it's about, as the page's address has it.
    host: String,
    security: Security,
    certificate: Option<Certificate>,
    /// What sites have stored, once WebKit has said.
    data: Option<Vec<SiteData>>,
    /// Whether "Forget this site" is waiting for a second click.
    forgetting: bool,
    position: Point<Pixels>,
    focus: FocusHandle,
}

/// The panel's width.
const WIDTH: f32 = 320.;

impl Browser {
    /// Opens the panel for the page shown, or closes it if it's open.
    pub(super) fn toggle_site_info(&mut self, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A click on the padlock while the panel is open closes it as the
        // pointer goes down; the click mustn't open it again.
        if self.site_info.take().is_some()
            || self.site_info_closed.is_some_and(|at| at.elapsed() < Duration::from_millis(400))
        {
            self.site_info_closed = None;
            cx.notify();
            return;
        }
        let Some(tab) = self.tab(self.active) else { return };
        let Some(host) = michi_engine::url::host(&tab.uri) else { return };
        let certificate = tab.page.as_ref().and_then(|page| page.certificate());
        let focus = cx.focus_handle();
        let x = (event.position().x - px(16.)).max(px(8.));
        let y = self.page_bounds.get().origin.y + px(4.);
        self.site_info = Some(SiteInfo {
            tab: tab.id,
            host,
            security: tab.security,
            certificate,
            data: None,
            forgetting: false,
            position: point(x, y),
            focus: focus.clone(),
        });
        focus.focus(window, cx);
        self.load_site_info_data(cx);
        cx.notify();
    }

    fn load_site_info_data(&mut self, cx: &mut Context<Self>) {
        let (tx, rx) = async_channel::bounded(1);
        self.profile.site_data(move |data| {
            tx.try_send(data).ok();
        });
        cx.spawn(async move |browser, cx| {
            let Ok(data) = rx.recv().await else { return };
            browser
                .update(cx, |browser, cx| {
                    if let Some(info) = &mut browser.site_info {
                        info.data = Some(data);
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
    }

    fn close_site_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.site_info.take().is_some() {
            self.page_focus.focus(window, cx);
            cx.notify();
        }
    }

    /// Forgets the site, as the settings do, and reloads its page, which
    /// no longer has its cookies.
    fn forget_from_site_info(&mut self, site: Site, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = self.site_info.take() else { return };
        sites::update(cx, |store| store.forget(&site));
        let page = self.tab(info.tab).and_then(|tab| tab.page.clone());
        let (tx, rx) = async_channel::bounded(1);
        self.profile.forget_site(&site.name, move |ok| {
            tx.try_send(ok).ok();
        });
        let name = site.name.clone();
        cx.spawn(async move |_, _| {
            if rx.recv().await != Ok(true) {
                crate::store::tell(format!("Michi couldn't remove everything {name} stored."));
            }
            if let Some(page) = page {
                page.reload();
            }
        })
        .detach();
        self.page_focus.focus(window, cx);
        cx.notify();
    }

    fn open_site_settings(&mut self, site: String, window: &mut Window, cx: &mut Context<Self>) {
        self.close_site_info(window, cx);
        self.open_settings(&OpenSettings, window, cx);
        self.settings_page.update(cx, |page, cx| page.show_site(site, cx));
    }

    pub(super) fn render_site_info(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // It's about one page: it goes when another is shown.
        let current = self.tab(self.active).and_then(|tab| michi_engine::url::host(&tab.uri));
        if self.site_info.as_ref().is_some_and(|info| info.tab != self.active || current.as_ref() != Some(&info.host)) {
            self.site_info = None;
        }
        let info = self.site_info.as_ref()?;
        let store = sites::get(cx);
        let site = site_for(store, info.data.as_deref(), &info.host);
        let answered: Vec<(Permission, Decision)> =
            Permission::ALL.iter().filter_map(|&p| Some((p, store.site_decision(&site, p)?))).collect();
        let site_zoom = store.site_zoom(&site);
        let readable = michi_engine::url::display(&format!("https://{}/", info.host));
        let shown_host = readable.trim_start_matches("https://").trim_end_matches('/').to_string();

        let header = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(super::site_tile(&format!("https://{}/", info.host), &info.host, 28.))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_size(px(14.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(TEXT_STRONG))
                    .truncate()
                    .child(shown_host),
            );

        let mut panel = div()
            .id("site-info")
            .track_focus(&info.focus)
            .w(px(WIDTH))
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .rounded(px(10.))
            .bg(rgb(POPOVER))
            .border_1()
            .border_color(rgb(EDGE))
            .text_color(rgb(TEXT))
            .text_size(px(13.))
            .on_mouse_down_out(cx.listener(|b, _, _, cx| {
                if b.site_info.take().is_some() {
                    b.site_info_closed = Some(Instant::now());
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|b, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    b.close_site_info(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(header)
            .child(connection(info.security, info.certificate.as_ref()))
            .child(divider())
            .child(self.permissions(answered, &site, cx));

        if let Some(zoom) = site_zoom {
            let zoom_site = site.clone();
            panel = panel.child(divider()).child(line(
                "Zoom",
                format!("{:.0}%", zoom * 100.),
                small_button("site-info-zoom", "Reset").on_click(move |_, _, cx| {
                    sites::update(cx, |store| store.set_site_zoom(&zoom_site, None));
                }),
            ));
        }

        panel = panel.child(divider()).child(self.stored(info, &site, cx));

        let settings_site = site.name.clone();
        panel = panel.child(
            div()
                .id("site-info-settings")
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(rgb(SOFT))
                .hover(|s| s.text_color(rgb(TEXT_STRONG)))
                .child("Site settings")
                .child(svg().path("icons/chevron-right.svg").size(px(14.)).text_color(rgb(MUTED)))
                .on_click(cx.listener(move |b, _, window, cx| b.open_site_settings(settings_site.clone(), window, cx))),
        );

        Some(
            deferred(anchored().position(info.position).snap_to_window_with_margin(px(8.)).child(panel))
                .with_priority(2)
                .into_any_element(),
        )
    }

    /// The permissions the site has been given or refused, each changeable.
    fn permissions(&self, answered: Vec<(Permission, Decision)>, site: &Site, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().flex().flex_col().gap(px(8.)).child(heading("Permissions"));
        if answered.is_empty() {
            return list.child(note("This site hasn't asked for any.")).into_any_element();
        }
        for (permission, decision) in answered {
            let choices = [("Allow", Some(Decision::Allow)), ("Block", Some(Decision::Block)), ("Ask", None)];
            let mut control = div().flex().gap(px(2.)).p(px(2.)).rounded(px(7.)).bg(rgb(FIELD));
            for (label, choice) in choices {
                let chosen = choice == Some(decision);
                let site = site.clone();
                let id = SharedString::from(format!("site-info-{}-{label}", crate::sites::permission_key(permission)));
                control = control.child(
                    div()
                        .id(id)
                        .h(px(24.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .rounded(px(5.))
                        .text_size(px(12.))
                        .when(chosen, |c| c.bg(rgb(SELECTED)).text_color(rgb(TEXT_STRONG)))
                        .when(!chosen, |c| c.text_color(rgb(MUTED)).hover(|s| s.text_color(rgb(TEXT))))
                        .child(label)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            sites::update(cx, |store| store.set_site_decision(&site, permission, choice));
                        })),
                );
            }
            list = list.child(
                div().flex().items_center().justify_between().child(permission_title(permission)).child(control),
            );
        }
        list.into_any_element()
    }

    /// What the site stores, and forgetting it.
    fn stored(&self, info: &SiteInfo, site: &Site, cx: &mut Context<Self>) -> AnyElement {
        let block = div().flex().flex_col().gap(px(8.)).child(heading("Cookies and site data"));
        if info.forgetting {
            let site = site.clone();
            return block
                .child(note(&format!(
                    "Forget {}? This deletes its cookies and stored data, which signs you out of it, and resets its permissions and zoom.",
                    site.name
                )))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(small_button("site-info-cancel", "Cancel").on_click(cx.listener(|b, _, _, cx| {
                            if let Some(info) = &mut b.site_info {
                                info.forgetting = false;
                            }
                            cx.notify();
                        })))
                        .child(popover_button("site-info-forget-confirm", "Forget", true).on_click(cx.listener(
                            move |b, _, window, cx| b.forget_from_site_info(site.clone(), window, cx),
                        ))),
                )
                .into_any_element();
        }
        let stored = match (&info.data, &site.data) {
            (None, _) => "Looking…".to_string(),
            (Some(_), None) => "Nothing stored".to_string(),
            (Some(_), Some(data)) => super::settings_page::stored_summary(data),
        };
        block
            .child(line(
                "",
                stored,
                small_button("site-info-forget", "Forget this site…").on_click(cx.listener(|b, _, _, cx| {
                    if let Some(info) = &mut b.site_info {
                        info.forgetting = true;
                    }
                    cx.notify();
                })),
            ))
            .into_any_element()
    }
}

/// The site the settings would show for `host`: the one WebKit keeps its
/// data under, or the one its zoom and answers are kept under.
fn site_for(store: &SiteStore, data: Option<&[SiteData]>, host: &str) -> Site {
    let key = sites::site_key(host);
    store
        .sites(data.unwrap_or_default())
        .into_iter()
        .filter(|site| {
            site.name == key
                || site.hosts.iter().any(|h| h == host || h == key)
                || michi_engine::url::within(key, &site.name)
        })
        .max_by_key(|site| site.name.len())
        .unwrap_or_else(|| Site { name: key.to_string(), hosts: Vec::new(), data: None })
}

/// How the page reached us, in a line or two.
fn connection(security: Security, certificate: Option<&Certificate>) -> AnyElement {
    let (icon, color, title) = match security {
        Security::Secure => ("icons/lock.svg", TEXT, "Connection is secure"),
        _ => ("icons/lock-open.svg", WARNING, "Connection is not secure"),
    };
    let detail = match (security, certificate) {
        (Security::Secure, Some(certificate)) => {
            let mut text = match &certificate.issuer {
                Some(issuer) => format!("Certificate from {issuer}"),
                None => "Valid certificate".to_string(),
            };
            if let Some(until) = certificate.valid_until {
                text.push_str(&format!(", valid until {}", date(until)));
            }
            text.push('.');
            text
        }
        (Security::Secure, None) => "The page came over HTTPS.".to_string(),
        (_, Some(certificate)) if !certificate.problems.is_empty() => {
            let problems: Vec<&str> = certificate.problems.iter().map(|p| problem(*p)).collect();
            format!("Its certificate {}.", sentence(&problems))
        }
        _ => {
            "This site doesn't use HTTPS, so what you see and type here can be read or changed on the way.".to_string()
        }
    };
    div()
        .flex()
        .gap(px(10.))
        .child(svg().path(icon).size(px(15.)).mt(px(1.)).flex_shrink_0().text_color(rgb(color)))
        .child(
            div().flex().flex_col().gap(px(3.)).child(div().text_color(rgb(color)).child(title)).child(note(&detail)),
        )
        .into_any_element()
}

fn problem(problem: CertificateProblem) -> &'static str {
    match problem {
        CertificateProblem::UntrustedIssuer => "isn't from an authority your system trusts",
        CertificateProblem::WrongSite => "is for a different site",
        CertificateProblem::NotYetValid => "isn't valid yet",
        CertificateProblem::Expired => "has expired",
        CertificateProblem::Revoked => "has been revoked",
        CertificateProblem::Weak => "uses weak encryption",
        CertificateProblem::Other => "has a problem",
    }
}

/// Joins phrases with commas and a final "and".
fn sentence(parts: &[&str]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// A day, from seconds since 1970, as "5 March 2027" in UTC.
fn date(seconds: i64) -> String {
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
    // Howard Hinnant's days-to-civil algorithm.
    let days = seconds.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{day} {} {year}", MONTHS[(month - 1) as usize])
}

fn heading(text: &str) -> impl IntoElement {
    div().text_size(px(12.)).text_color(rgb(MUTED)).child(text.to_string())
}

fn note(text: &str) -> impl IntoElement {
    div().text_size(px(12.)).text_color(rgb(SOFT)).child(text.to_string())
}

fn divider() -> impl IntoElement {
    div().h(px(1.)).bg(rgb(LINE))
}

/// A label, a value, and a button at the end.
fn line(label: &str, value: String, button: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .when(!label.is_empty(), |line| line.child(label.to_string()))
        .child(div().flex_1().min_w_0().text_color(rgb(SOFT)).child(value))
        .child(button)
}

fn small_button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(26.))
        .px(px(10.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(POPOVER_LINE))
        .text_size(px(12.))
        .text_color(rgb(TEXT_STRONG))
        .hover(|s| s.bg(rgb(FIELD_HOVER)))
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_dates() {
        assert_eq!(date(0), "1 January 1970");
        assert_eq!(date(951_782_400), "29 February 2000");
        assert_eq!(date(1_804_204_800), "5 March 2027");
    }

    #[test]
    fn finds_the_site_for_a_host() {
        let store = SiteStore::empty();
        let data = [SiteData { domain: "example.org".into(), cookies: true, storage: false, cache: false, bytes: 0 }];
        assert_eq!(site_for(&store, Some(&data), "mail.example.org").name, "example.org");
        assert_eq!(site_for(&store, Some(&data), "www.example.org").name, "example.org");
        assert!(site_for(&store, Some(&data), "mail.example.org").data.is_some());
        assert_eq!(site_for(&store, Some(&data), "other.net").name, "other.net");
        assert_eq!(site_for(&store, None, "www.other.net").name, "other.net");
    }
}
