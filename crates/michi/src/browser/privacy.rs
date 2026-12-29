//! Privacy and site data: a panel beside the page, opened from the padlock
//! in the address bar or as `michi:privacy`. It shows how the page reached
//! us, what the content blocker stopped on it, and what the site stores,
//! with its permissions and whether its data goes when its tab closes.

use std::time::SystemTime;

use gpui::{
    AnyElement, Context, FocusHandle, KeyDownEvent, ParentElement, SharedString, Styled, Window, div, prelude::*, px,
    rgb, svg,
};
use michi_engine::{BrowserName, Certificate, CertificateProblem, Permission, Security, SiteData};

use super::Browser;
use crate::settings::{self, Cookies};
use crate::sites::{self, Decision, Site, SiteStore, permission_title};
use crate::theme::*;

/// The panel's address.
pub(super) const PRIVACY_URI: &str = "michi:privacy";

/// The panel's width, as in the mockup.
pub(super) const WIDTH: f32 = 400.;

pub(super) struct Privacy {
    /// The host it shows: the page shown's.
    host: String,
    /// What sites have stored, once WebKit has said.
    data: Option<Vec<SiteData>>,
    /// How many cookies the site has, once WebKit has said.
    cookies: Option<usize>,
    /// The page's certificate, and the address it was read for.
    certificate: Option<Certificate>,
    certificate_for: String,
    /// Whether "Forget this site" is waiting for a second click.
    forgetting: bool,
    focus: FocusHandle,
}

impl Browser {
    /// Opens the panel for the page shown, or closes it if it's open.
    pub(super) fn toggle_privacy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.privacy.is_some() {
            self.close_privacy(window, cx);
        } else {
            self.open_privacy(window, cx);
        }
    }

    pub(super) fn open_privacy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = cx.focus_handle();
        self.privacy = Some(Privacy {
            host: String::new(),
            data: None,
            cookies: None,
            certificate: None,
            certificate_for: String::new(),
            forgetting: false,
            focus: focus.clone(),
        });
        focus.focus(window, cx);
        cx.notify();
    }

    fn close_privacy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.privacy.take().is_some() {
            self.page_focus.focus(window, cx);
            cx.notify();
        }
    }

    /// Keeps the panel on the page shown, reading again what the site
    /// stores when the site changes. It closes when no web page shows.
    fn follow_page(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tab(self.active).filter(|tab| michi_engine::url::is_web(&tab.uri)) else {
            self.privacy = None;
            return;
        };
        let Some(host) = michi_engine::url::host(&tab.uri) else { return };
        let uri = tab.uri.clone();
        let certificate = (self.privacy.as_ref().is_some_and(|p| p.certificate_for != uri))
            .then(|| tab.page.as_ref().and_then(|page| page.certificate()));
        let Some(panel) = &mut self.privacy else { return };
        if let Some(certificate) = certificate {
            // A page still loading may not have one yet: ask again later.
            if certificate.is_some() {
                panel.certificate_for = uri.clone();
            }
            panel.certificate = certificate;
        }
        if panel.host == host {
            return;
        }
        panel.host = host.clone();
        panel.data = None;
        panel.cookies = None;
        panel.forgetting = false;
        self.read_site_data(host, uri, cx);
    }

    fn read_site_data(&mut self, host: String, uri: String, cx: &mut Context<Self>) {
        let profile = self.private_of(self.active).unwrap_or_else(|| self.profile.clone());
        let (data_tx, data_rx) = async_channel::bounded(1);
        profile.site_data(move |data| {
            data_tx.try_send(data).ok();
        });
        let (cookies_tx, cookies_rx) = async_channel::bounded(1);
        profile.cookie_count(&uri, move |count| {
            cookies_tx.try_send(count).ok();
        });
        cx.spawn(async move |browser, cx| {
            let data = data_rx.recv().await.ok();
            let cookies = cookies_rx.recv().await.ok();
            browser
                .update(cx, |browser, cx| {
                    if let Some(panel) = browser.privacy.as_mut().filter(|p| p.host == host) {
                        panel.data = data;
                        panel.cookies = cookies;
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Forgets the site, as the settings do, and reloads its page, which
    /// no longer has its cookies.
    fn forget_from_privacy(&mut self, site: Site, cx: &mut Context<Self>) {
        sites::update(cx, |store| store.forget(&site));
        if let Err(error) = self.history.forget_site(&site.name) {
            crate::store::tell(format!("Michi couldn't remove {}'s History: {error}", site.name));
        }
        // The tab shown, and its page then, so a tab that moved on isn't
        // reloaded.
        let shown = self.tab(self.active).map(|tab| (tab.id, tab.uri.clone()));
        let (tx, rx) = async_channel::bounded(1);
        self.profile.forget_site(&site.name, move |ok| {
            tx.try_send(ok).ok();
        });
        let name = site.name.clone();
        cx.spawn(async move |browser, cx| {
            if rx.recv().await != Ok(true) {
                crate::store::tell(format!("Michi couldn't remove everything {name} stored."));
            }
            browser
                .update(cx, |browser, cx| {
                    if let Some((id, uri)) = &shown
                        && let Some(tab) = browser.tab(*id).filter(|tab| &tab.uri == uri)
                        && let Some(page) = &tab.page
                    {
                        page.reload();
                    }
                    browser.count_earlier();
                    // Read again what's left.
                    if let Some(panel) = &mut browser.privacy {
                        panel.host.clear();
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
        if let Some(panel) = &mut self.privacy {
            panel.forgetting = false;
        }
        cx.notify();
    }

    /// Deletes what the site of `host` stores, when its last tab closes or
    /// at startup when it had no tab left open. WebKit keeps data by
    /// registrable domain, which a tab still open may share: that data
    /// stays, for the tab still uses it.
    pub(super) fn delete_site_data(&self, host: &str) {
        let host = michi_engine::url::site(host).to_string();
        let open: Vec<String> = self
            .tabs
            .iter()
            .filter(|tab| !tab.is_private())
            .filter_map(|tab| michi_engine::url::host(&tab.uri))
            .collect();
        // Its History goes too, once none of its pages are open.
        if !open.iter().any(|h| michi_engine::url::within(h, &host) || michi_engine::url::within(&host, h))
            && let Err(error) = self.history.forget_site(&host)
        {
            crate::store::tell(format!("Michi couldn't delete {host}'s History: {error}"));
        }
        let profile = self.profile.clone();
        self.profile.site_data(move |data| {
            let unused = |d: &&SiteData| {
                (michi_engine::url::within(&host, &d.domain) || michi_engine::url::within(&d.domain, &host))
                    && !open.iter().any(|h| michi_engine::url::within(h, &d.domain))
            };
            for site in data.iter().filter(unused) {
                // The log doesn't say which site: it would record where you browse.
                profile.forget_site(&site.domain, move |ok| {
                    if !ok {
                        log::warn!("couldn't delete what a closed tab's site stored");
                    }
                });
            }
        });
    }

    pub(super) fn render_privacy(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.privacy.as_ref()?;
        self.follow_page(cx);
        let panel = self.privacy.as_ref()?;
        let tab = self.tab(self.active)?;
        let private = tab.is_private();
        let host = panel.host.clone();
        let store = sites::get(cx);
        let site = site_for(store, panel.data.as_deref(), &host);
        let answered: Vec<(Permission, Decision)> =
            Permission::ALL.iter().filter_map(|&p| Some((p, store.site_decision(&site, p)?))).collect();
        let delete_on_close = store.deletes_on_close(&host);
        let blocks_here = store.blocks(&host);
        let cookies_policy = settings::get(cx).cookies;
        let shown_host = michi_engine::url::display(&format!("https://{host}/"))
            .trim_start_matches("https://")
            .trim_end_matches('/')
            .to_string();
        let since = tab
            .site_since
            .as_ref()
            .and_then(|(_, at)| SystemTime::now().duration_since(*at).ok())
            .map(|elapsed| ago(elapsed.as_secs()));
        let intro = match since {
            Some(ago) if ago != "just now" => format!("{shown_host}, since you opened it {ago}."),
            _ => format!("{shown_host}, opened just now."),
        };
        let blocked = (tab.blocked.page == tab.uri.split('#').next().unwrap_or_default()).then_some(&tab.blocked);

        let header = div()
            .flex()
            .items_start()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT_STRONG))
                            .child("Privacy and site data"),
                    )
                    .child(div().text_color(rgb(MUTED)).child(intro)),
            )
            .child(
                div()
                    .id("privacy-close")
                    .size(px(28.))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .hover(|s| s.bg(rgb(SELECTED)))
                    .child(svg().path("icons/close.svg").size(px(14.)).text_color(rgb(SOFT)))
                    .on_click(cx.listener(|b, _, window, cx| b.close_privacy(window, cx))),
            );

        let mut connection = section("Connection");
        connection = match (tab.security, &panel.certificate) {
            (Security::Secure, certificate) => {
                connection = connection.child(row("Encrypted", value("HTTPS")));
                if let Some(certificate) = certificate {
                    let validity = match certificate.valid_until {
                        Some(until) => format!("valid · {}", days_left(until)),
                        None => "valid".to_string(),
                    };
                    connection = connection.child(row("Certificate", value(&validity)));
                    if let Some(issuer) = &certificate.issuer {
                        connection = connection.child(row("Issued by", value(issuer)));
                    }
                }
                connection
            }
            (_, Some(certificate)) if !certificate.problems.is_empty() => {
                let problems: Vec<&str> = certificate.problems.iter().map(|p| problem(*p)).collect();
                connection
                    .child(row("Encrypted", value("HTTPS")))
                    .child(row("Certificate", warning(&problems.join(", "))))
            }
            _ => connection.child(row("Not encrypted", warning("HTTP"))),
        };

        let mut blocked_section = section("Blocked").child(row(
            "Requests blocked",
            div()
                .font_family(MONO)
                .text_size(px(12.))
                .text_color(rgb(BLOCKED))
                .child(blocked.map_or(0, |b| b.total()).to_string())
                .into_any_element(),
        ));
        if let Some(blocked) = blocked.filter(|b| !b.hosts.is_empty()) {
            const SHOWN: usize = 8;
            let mut list = div()
                .py(px(10.))
                .px(px(12.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .rounded(px(8.))
                .bg(rgb(BG))
                .font_family(MONO)
                .text_size(px(12.))
                .text_color(rgb(STATUS));
            for (host, count) in blocked.hosts.iter().take(SHOWN) {
                list = list.child(div().truncate().child(format!("{host} ×{count}")));
            }
            if blocked.hosts.len() > SHOWN {
                let more = blocked.hosts.len() - SHOWN;
                list = list.child(
                    div()
                        .text_color(rgb(MUTED))
                        .child(format!("and {more} more {}", if more == 1 { "site" } else { "sites" })),
                );
            }
            blocked_section = blocked_section.child(list);
        }
        let third_party = match cookies_policy {
            Cookies::BlockCrossSite | Cookies::BlockAll => "never allowed",
            Cookies::AllowAll if private => "never allowed",
            Cookies::AllowAll => "allowed",
        };
        blocked_section = blocked_section.child(row("Third-party cookies", value(third_party)));

        let mut stored = section(if private { "Kept until you close this tab" } else { "Stored on this device" });
        let cookies = match panel.cookies {
            None => "…".to_string(),
            Some(0) => "none".to_string(),
            Some(n) => format!("{n} first-party"),
        };
        stored = stored.child(row("Cookies", value(&cookies)));
        let storage = match (&panel.data, &site.data) {
            (None, _) => "…",
            (Some(_), Some(data)) if data.storage => "in use",
            _ => "none",
        };
        stored = stored.child(row("Site storage", value(storage)));
        if let Some(data) = site.data.as_ref().filter(|d| d.cache && d.bytes > 0) {
            stored = stored.child(row("Cached files", value(&super::downloads::size(data.bytes))));
        }
        // What's remembered about a site is for ordinary tabs: a private
        // one neither uses it nor adds to it.
        let answered = if private { Vec::new() } else { answered };
        if answered.is_empty() && !private {
            stored = stored.child(row("Camera, microphone, location", value("not asked")));
        }
        for (permission, decision) in answered {
            let toggle_site = site.clone();
            let reset_site = site.clone();
            let key = crate::sites::permission_key(permission);
            let flipped = match decision {
                Decision::Allow => Decision::Block,
                Decision::Block => Decision::Allow,
            };
            let control = div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .id(SharedString::from(format!("privacy-{key}")))
                        .px(px(6.))
                        .rounded(px(4.))
                        .font_family(MONO)
                        .text_size(px(12.))
                        .hover(|s| s.bg(rgb(SELECTED)))
                        .child(match decision {
                            Decision::Allow => "allowed",
                            Decision::Block => "blocked",
                        })
                        .on_click(move |_, _, cx| {
                            sites::update(cx, |store| store.set_site_decision(&toggle_site, permission, Some(flipped)));
                        }),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("privacy-{key}-reset")))
                        .size(px(18.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .hover(|s| s.bg(rgb(SELECTED)))
                        .child(svg().path("icons/close.svg").size(px(10.)).text_color(rgb(MUTED)))
                        .on_click(move |_, _, cx| {
                            sites::update(cx, |store| store.set_site_decision(&reset_site, permission, None));
                        }),
                )
                .into_any_element();
            stored = stored.child(row(permission_title(permission), control));
        }
        if !private {
            stored = stored.child(self.forget_control(panel, &site, cx));
        }

        let delete_host = host.clone();
        let keep_host = host.clone();
        let choice = |id: &'static str, label: &'static str, chosen: bool| {
            div()
                .id(id)
                .flex_1()
                .h(px(44.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .text_color(rgb(TEXT_STRONG))
                .when(chosen, |c| c.border_1().border_color(rgb(SEAL)))
                .when(!chosen, |c| c.bg(rgb(SELECTED)).hover(|s| s.bg(rgb(FIELD_HOVER_LINE))))
                .child(label)
        };
        let on_close = section("When you close the tab")
            .child(
                div()
                    .text_color(rgb(STATUS))
                    .child("Keep this site's cookies and data, or delete them when you close its tab."),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(choice("privacy-keep", "Keep", !delete_on_close).on_click(move |_, _, cx| {
                        sites::update(cx, |store| store.set_delete_on_close(&keep_host, false));
                    }))
                    .child(choice("privacy-delete", "Delete on close", delete_on_close).on_click(move |_, _, cx| {
                        sites::update(cx, |store| store.set_delete_on_close(&delete_host, true));
                    })),
            );

        // The browser Michi says it is here. Most sites take Safari's name;
        // a few turn it away, and may take another's. A reload shows it.
        let told = sites::get(cx).browser(&host);
        let mut choices = div().flex().gap(px(8.));
        for browser in BrowserName::ALL {
            let name = browser.name();
            let id = match browser {
                BrowserName::Safari => "privacy-safari",
                BrowserName::Chrome => "privacy-chrome",
                BrowserName::Firefox => "privacy-firefox",
            };
            let browser_host = host.clone();
            choices =
                choices.child(choice(id, name, told == browser).on_click(
                    cx.listener(move |b, _, window, cx| b.set_site_browser(&browser_host, browser, window, cx)),
                ));
        }
        let browser_section = section("Browser")
            .child(div().text_color(rgb(STATUS)).child(
                "Michi tells sites it's Safari, which shares its engine. If this site says your browser isn't supported, try another.",
            ))
            .child(choices);

        // Ads and trackers: blocked here, or allowed when blocking breaks
        // the site. A reload shows the change.
        let blocking_on = settings::get(cx).ad_blocking;
        blocked_section = if private && blocking_on {
            blocked_section
        } else if blocking_on {
            let block_host = host.clone();
            let allow_host = host.clone();
            blocked_section
                .child(div().text_color(rgb(STATUS)).child(if blocks_here {
                    "If this site doesn't work as it should, try allowing its ads and trackers."
                } else {
                    "Ads and trackers are allowed on this site."
                }))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(choice("privacy-block", "Block", blocks_here).on_click(
                            cx.listener(move |b, _, window, cx| b.set_site_blocking(&block_host, true, window, cx)),
                        ))
                        .child(choice("privacy-allow", "Allow on this site", !blocks_here).on_click(
                            cx.listener(move |b, _, window, cx| b.set_site_blocking(&allow_host, false, window, cx)),
                        )),
                )
        } else {
            blocked_section.child(div().text_color(rgb(STATUS)).child("Ad and tracker blocking is off in Settings."))
        };

        let footer = div()
            .pt(px(16.))
            .border_t_1()
            .border_color(rgb(EDGE))
            .font_family(MONO)
            .text_size(px(11.))
            .text_color(rgb(MUTED))
            .child(format!(
                "No accounts, telemetry or sync. This panel has its own address: {PRIVACY_URI}?site={}",
                michi_engine::url::site(&shown_host)
            ));

        Some(
            div()
                .id("privacy")
                .track_focus(&panel.focus)
                .w(px(WIDTH))
                .h_full()
                .flex_shrink_0()
                .overflow_y_scroll()
                .bg(rgb(POPOVER))
                .border_l_1()
                .border_color(rgb(EDGE))
                .text_color(rgb(TEXT))
                .text_size(px(13.))
                .on_key_down(cx.listener(|b, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        b.close_privacy(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(
                    div()
                        .pt(px(24.))
                        .px(px(24.))
                        .pb(px(32.))
                        .flex()
                        .flex_col()
                        .gap(px(22.))
                        .child(header)
                        .when(private, |panel| {
                            panel.child(
                                section("Private tab")
                                    .child(div().text_color(rgb(STATUS)).child(super::private_note(cx))),
                            )
                        })
                        .child(connection)
                        .child(blocked_section)
                        .child(stored)
                        .when(!private, |panel| panel.child(on_close).child(browser_section))
                        .child(footer),
                )
                .into_any_element(),
        )
    }

    /// Blocks ads and trackers on `host`'s site, or allows them, and reloads
    /// the page so the change shows.
    fn set_site_blocking(&mut self, host: &str, block: bool, window: &mut Window, cx: &mut Context<Self>) {
        if sites::get(cx).blocks(host) == block {
            return;
        }
        sites::update(cx, |store| store.set_blocking(host, block));
        self.profile.set_unblocked_sites(sites::get(cx).unblocked());
        // The count starts again with the reload.
        let active = self.active;
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == active) {
            tab.blocked = Default::default();
        }
        self.reload(&super::Reload, window, cx);
    }

    /// Sets the browser Michi says it is on `host`'s site, and reloads the
    /// page so the site sees it.
    fn set_site_browser(&mut self, host: &str, browser: BrowserName, window: &mut Window, cx: &mut Context<Self>) {
        if sites::get(cx).browser(host) == browser {
            return;
        }
        sites::update(cx, |store| store.set_browser(host, browser));
        self.profile.set_site_browsers(sites::get(cx).browsers());
        self.reload(&super::Reload, window, cx);
    }

    /// "Forget this site…", and its confirmation.
    fn forget_control(&self, panel: &Privacy, site: &Site, cx: &mut Context<Self>) -> AnyElement {
        if !panel.forgetting {
            return div()
                .flex()
                .justify_end()
                .child(small_button("privacy-forget", "Forget this site…").on_click(cx.listener(|b, _, _, cx| {
                    if let Some(panel) = &mut b.privacy {
                        panel.forgetting = true;
                    }
                    cx.notify();
                })))
                .into_any_element();
        }
        let site = site.clone();
        div()
            .mt(px(4.))
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(8.))
            .bg(rgb(BG))
            .child(div().text_color(rgb(STATUS)).child(format!(
                "Forget {}? This deletes its cookies and stored data, which signs you out of it, its History, and resets its permissions and zoom. Bookmarks stay.",
                site.name
            )))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(small_button("privacy-forget-cancel", "Cancel").on_click(cx.listener(|b, _, _, cx| {
                        if let Some(panel) = &mut b.privacy {
                            panel.forgetting = false;
                        }
                        cx.notify();
                    })))
                    .child(
                        popover_button("privacy-forget-confirm", "Forget", true)
                            .on_click(cx.listener(move |b, _, _, cx| b.forget_from_privacy(site.clone(), cx))),
                    ),
            )
            .into_any_element()
    }
}

/// The site the settings would show for `host`: the one WebKit keeps its
/// data under, or the one its zoom and answers are kept under.
fn site_for(store: &SiteStore, data: Option<&[SiteData]>, host: &str) -> Site {
    let key = michi_engine::url::site(host);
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

fn problem(problem: CertificateProblem) -> &'static str {
    match problem {
        CertificateProblem::UntrustedIssuer => "untrusted",
        CertificateProblem::WrongSite => "for another site",
        CertificateProblem::NotYetValid => "not yet valid",
        CertificateProblem::Expired => "expired",
        CertificateProblem::Revoked => "revoked",
        CertificateProblem::Weak => "weak",
        CertificateProblem::Other => "invalid",
    }
}

/// How long until a certificate runs out: "61 days", or "expired".
fn days_left(until: i64) -> String {
    let now = crate::history::now();
    match (until - now).div_euclid(86_400) {
        days if days < 0 => "expired".into(),
        0 => "less than a day".into(),
        1 => "1 day".into(),
        days => format!("{days} days"),
    }
}

/// A time gone by, in words: "4 minutes ago".
pub(super) fn ago(seconds: u64) -> String {
    let (count, unit) = match seconds {
        0..60 => return "just now".into(),
        60..3600 => (seconds / 60, "minute"),
        3600..86_400 => (seconds / 3600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

/// A section with its heading, in the mockup's style.
fn section(heading: &str) -> gpui::Div {
    div().flex().flex_col().gap(px(8.)).child(
        div()
            .text_size(px(12.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(rgb(MUTED))
            .child(heading.to_uppercase()),
    )
}

/// A label on the left and its value on the right.
fn row(label: &str, value: AnyElement) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .child(div().min_w_0().child(label.to_string()))
        .child(div().flex_shrink_0().child(value))
}

fn value(text: &str) -> AnyElement {
    div().font_family(MONO).text_size(px(12.)).child(text.to_string()).into_any_element()
}

fn warning(text: &str) -> AnyElement {
    div().font_family(MONO).text_size(px(12.)).text_color(rgb(WARNING)).child(text.to_string()).into_any_element()
}

fn small_button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(28.))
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
    fn says_how_long_ago() {
        assert_eq!(ago(10), "just now");
        assert_eq!(ago(60), "1 minute ago");
        assert_eq!(ago(4 * 60 + 30), "4 minutes ago");
        assert_eq!(ago(2 * 3600), "2 hours ago");
        assert_eq!(ago(86_400), "1 day ago");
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
