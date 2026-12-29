//! The Extensions section: adding extensions from Firefox Add-ons, choosing
//! where each may work, and removing them.

use super::*;
use crate::extensions::{self, ExtensionStore};
use crate::theme::*;

pub(in crate::browser) struct ExtensionsState {
    address: Entity<InputState>,
    installing: bool,
    /// The last install's outcome: whether it failed, and what to say.
    outcome: Option<(bool, String)>,
    /// The extension whose Remove button is waiting for a second click.
    removing: Option<String>,
    /// What each extension can do, by host, for the version it was read at.
    abilities: std::cell::RefCell<std::collections::HashMap<String, (String, Vec<String>)>>,
}

impl ExtensionsState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsPage>) -> Self {
        cx.observe_global::<ExtensionStore>(|_, cx| cx.notify()).detach();
        let address = cx
            .new(|cx| InputState::new(window, cx).placeholder("https://addons.mozilla.org/firefox/addon/proton-pass/"));
        cx.subscribe(&address, |page: &mut SettingsPage, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => page.install_extension(cx),
            InputEvent::Change => {
                page.extensions.outcome = None;
                cx.notify();
            }
            _ => {}
        })
        .detach();
        Self { address, installing: false, outcome: None, removing: None, abilities: Default::default() }
    }
}

impl SettingsPage {
    fn install_extension(&mut self, cx: &mut Context<Self>) {
        let input = self.extensions.address.read(cx).value().trim().to_string();
        if input.is_empty() || self.extensions.installing {
            return;
        }
        self.extensions.installing = true;
        self.extensions.outcome = None;
        cx.notify();
        let into = extensions::get(cx).files_dir();
        let download = cx.background_spawn(async move { extensions::download(&input, &into) });
        cx.spawn(async move |page, cx| {
            let result = download.await;
            page.update(cx, |page, cx| {
                page.extensions.installing = false;
                page.extensions.outcome = Some(match result {
                    Ok(downloaded) => {
                        let name = downloaded.name.clone();
                        match cx.update_global::<ExtensionStore, _>(|store, _| store.add(downloaded)) {
                            Ok(()) => (false, format!("Added {name}. Choose where it works below.")),
                            Err(error) => (true, format!("Couldn't add {name}: {error}")),
                        }
                    }
                    Err(error) => (true, format!("{error:#}")),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn render_extensions(&self, cx: &mut Context<Self>) -> Vec<Block> {
        let state = &self.extensions;
        let install = primary_button("install-extension", if state.installing { "Adding…" } else { "Add" })
            .flex_shrink_0()
            .when(state.installing, |b| b.opacity(0.6))
            .on_click(cx.listener(|page, _, _, cx| page.install_extension(cx)));
        let field = div()
            .px(px(16.))
            .py(px(14.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(title("Add from Firefox Add-ons"))
            .child(description("Paste the address of an extension's page on addons.mozilla.org, or its short name."))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(34.))
                            .px(px(6.))
                            .flex()
                            .items_center()
                            .rounded(px(7.))
                            .bg(rgb(FIELD))
                            .border_1()
                            .border_color(rgb(FIELD_LINE))
                            .text_size(px(14.))
                            .child(Input::new(&state.address).appearance(false)),
                    )
                    .child(install),
            )
            .when_some(state.outcome.clone(), |field, (failed, text)| {
                field.child(div().text_size(px(13.)).text_color(rgb(if failed { 0xe5a59a } else { SOFT })).child(text))
            })
            .into_any_element();
        let mut blocks = vec![group("", vec![item("add install extensions add-ons firefox", field)])];

        let list = extensions::get(cx).list.clone();
        if list.is_empty() {
            blocks.push(Block::Note(
                div().pl(px(2.)).child(description("Extensions you add will show up here.")).into_any_element(),
            ));
        }
        for installed in list {
            let host = installed.host.clone();
            let removing = state.removing.as_deref() == Some(host.as_str());
            let remove = button(
                SharedString::from(format!("remove-{host}")),
                if removing { "Click again to remove" } else { "Remove" },
            )
            .on_click(cx.listener({
                let host = host.clone();
                move |page, _, _, cx| {
                    if page.extensions.removing.as_deref() == Some(host.as_str()) {
                        page.extensions.removing = None;
                        extensions::update(cx, |store| store.remove(&host));
                    } else {
                        page.extensions.removing = Some(host.clone());
                    }
                    cx.notify();
                }
            }))
            .into_any_element();
            let about = format!("Version {}", installed.version);
            let mut items = vec![row(&installed.name, Some(&about), remove).keywords("extension remove version")];
            let abilities = {
                let mut cache = state.abilities.borrow_mut();
                let entry = cache.entry(host.clone()).or_default();
                if entry.0 != installed.version || entry.1.is_empty() {
                    *entry = (installed.version.clone(), extensions::abilities(extensions::get(cx), &installed));
                }
                entry.1.clone()
            };
            let can_do = div()
                .px(px(16.))
                .py(px(12.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(title("What it can do"))
                .children(abilities.iter().map(|text| description(text)))
                .into_any_element();
            items.push(item("extension permissions what it can do", can_do));
            let all = installed.all_sites;
            let access_about = if all {
                "It can read and change every site you visit."
            } else {
                "It works only on sites you allow. Use its button in the toolbar to allow the site you're on."
            };
            let flip_host = host.clone();
            items.push(
                row(
                    "Allow on all sites",
                    Some(access_about),
                    toggle(SharedString::from(format!("all-sites-{host}")), all, move |cx| {
                        extensions::update(cx, |store| store.change(&flip_host, |e| e.all_sites = !e.all_sites));
                    }),
                )
                .keywords("site access permissions extension"),
            );
            if !all {
                for site in &installed.sites {
                    let (site_host, site_name) = (host.clone(), site.clone());
                    let forget = button(SharedString::from(format!("site-{host}-{site}")), "Remove")
                        .on_click(move |_, _, cx| {
                            extensions::update(cx, |store| {
                                store.change(&site_host, |e| e.sites.retain(|s| s != &site_name));
                            });
                        })
                        .into_any_element();
                    items.push(row(site, Some("Allowed"), forget).keywords("site access"));
                }
            }
            let private_host = host.clone();
            let private_about = if installed.private_tabs {
                format!(
                    "{} can see your private tabs, works there on the sites it's allowed on, and may keep what it sees.",
                    installed.name
                )
            } else {
                format!("{} can't see your private tabs.", installed.name)
            };
            items.push(
                row(
                    "Allow in private tabs",
                    Some(&private_about),
                    toggle(SharedString::from(format!("private-tabs-{host}")), installed.private_tabs, move |cx| {
                        extensions::update(cx, |store| {
                            store.change(&private_host, |e| e.private_tabs = !e.private_tabs);
                        });
                    }),
                )
                .keywords("private incognito permissions extension"),
            );
            blocks.push(group("", items));
        }
        blocks
    }
}
