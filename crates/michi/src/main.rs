//! Michi: a web browser with a GPUI interface and the WPE WebKit engine.

mod assets;
mod base64;
mod blocklists;
mod bookmarks_file;
mod browser;
mod console;
#[cfg(feature = "control")]
mod control;
mod extensions;
mod fetch;
mod history;
mod keys;
mod niri;
mod notice;
mod presenter;
mod pump;
mod settings;
mod sites;
mod store;
mod tabs;
mod theme;

use anyhow::Result;
use gpui::{App, AppContext, Bounds, WindowBounds, WindowDecorations, WindowOptions, px, rgb, size};
use gpui_kit::component::{Root, Theme, ThemeMode};

use browser::Browser;

/// Michi's app ID, as the desktop knows it: the Flatpak's ID and the
/// window's Wayland app ID.
const APP_ID: &str = "io.github.Letdown2491.michi";

fn main() -> Result<()> {
    // First, before any web process starts, as they take Michi's standard
    // error when they do.
    let console = console::watch();
    let mut logger = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    if let Some(log) = console.as_ref().and_then(|c| c.log.try_clone().ok()) {
        logger.target(env_logger::Target::Pipe(Box::new(log)));
    }
    logger.init();
    let blocked = console.map(|c| c.blocked);
    // WebKit names its processes after the program name when it's a valid
    // app ID. Otherwise it makes one up, and inside Flatpak the portal then
    // refuses to start the sandboxed web processes.
    glib::set_prgname(Some(APP_ID));
    // The name media keys and the desktop's media controls show for pages
    // playing sound.
    glib::set_application_name("Michi");
    let uris: Vec<String> = std::env::args().skip(1).collect();

    gpui_platform::application().with_assets(assets::Assets).run(move |cx: &mut App| {
        gpui_kit::component::init(cx);
        style_components(cx);
        cx.bind_keys(browser::key_bindings());

        let bounds = Bounds::centered(None, size(px(1280.), px(844.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some(APP_ID.into()),
            // Michi draws its own controls and hides them while tiled. Asking
            // for server-side decorations doesn't work: niri, for one, agrees
            // and then draws no title bar at all.
            window_decorations: Some(WindowDecorations::Client),
            ..Default::default()
        };
        let (uris, blocked) = (uris.clone(), blocked.clone());
        let opened = cx.open_window(options, move |window, cx| {
            let browser = cx.new(|cx| match Browser::new(uris.clone(), blocked.clone(), window, cx) {
                Ok(browser) => browser,
                Err(error) => {
                    log::error!("couldn't start: {error:#}");
                    std::process::exit(1);
                }
            });
            cx.new(|cx| Root::new(browser, window, cx))
        });
        // The window opens once the app is running.
        cx.spawn(async move |cx| {
            if let Err(error) = opened.await {
                log::error!("couldn't open a window: {error:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.activate(true);
    });
    Ok(())
}

/// Matches gpui-kit's components to Michi's colours.
fn style_components(cx: &mut App) {
    use theme::*;
    Theme::change(ThemeMode::Dark, None, cx);
    let theme = Theme::global_mut(cx);
    theme.font_family = FONT.into();
    theme.font_size = px(13.);
    theme.background = rgb(BG).into();
    theme.foreground = rgb(TEXT).into();
    theme.muted_foreground = rgb(MUTED).into();
    theme.caret = rgb(TEXT).into();
    theme.selection = rgb(0x5a3a2c).into();
    theme.input = rgb(EDGE).into();
    theme.ring = rgb(SEAL).into();
    theme.popover = rgb(POPOVER).into();
    theme.popover_foreground = rgb(TEXT).into();
}
