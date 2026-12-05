//! Michi: a web browser with a GPUI interface and the WPE WebKit engine.

mod assets;
mod blocklists;
mod browser;
mod extensions;
mod keys;
mod niri;
mod presenter;
mod pump;
mod settings;
mod sites;
mod store;
mod tabs;

use anyhow::Result;
use gpui::{App, AppContext, Bounds, WindowBounds, WindowDecorations, WindowOptions, px, rgb, size};
use gpui_kit::component::{Root, Theme, ThemeMode};

use browser::Browser;

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let uri = std::env::args().nth(1);

    gpui_platform::application().with_assets(assets::Assets).run(move |cx: &mut App| {
        gpui_kit::component::init(cx);
        style_components(cx);
        cx.bind_keys(browser::key_bindings());

        let bounds = Bounds::centered(None, size(px(1280.), px(844.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some("org.michi.Michi".into()),
            // Michi draws its own controls and hides them while tiled. Asking
            // for server-side decorations doesn't work: niri, for one, agrees
            // and then draws no title bar at all.
            window_decorations: Some(WindowDecorations::Client),
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            let browser = cx.new(|cx| match Browser::new(uri.clone(), window, cx) {
                Ok(browser) => browser,
                Err(error) => {
                    log::error!("couldn't start: {error:#}");
                    std::process::exit(1);
                }
            });
            cx.new(|cx| Root::new(browser, window, cx))
        });
        if let Err(error) = opened {
            log::error!("couldn't open a window: {error:#}");
            cx.quit();
        }
        cx.activate(true);
    });
    Ok(())
}

/// Matches gpui-kit's components to Michi's colours.
fn style_components(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    let theme = Theme::global_mut(cx);
    theme.font_family = "Noto Sans".into();
    theme.font_size = px(13.);
    theme.background = rgb(0x121211).into();
    theme.foreground = rgb(0xe8e4da).into();
    theme.muted_foreground = rgb(0xa29d91).into();
    theme.caret = rgb(0xe8e4da).into();
    theme.selection = rgb(0x5a3a2c).into();
    theme.input = rgb(0x2e2d2a).into();
    theme.ring = rgb(0xc8431f).into();
    theme.popover = rgb(0x1b1a18).into();
    theme.popover_foreground = rgb(0xe8e4da).into();
}
