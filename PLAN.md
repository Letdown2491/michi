# Michi (道)

A Linux browser written in Rust, with a GPUI interface and the WPE WebKit engine. It's meant to replace Zen as the developer's daily browser first, and to be published later. MIT licensed, with no GPL dependencies.

## Decisions

- **Interface:** GPUI through gpui-kit, in one window. Shortcuts use Ctrl. There's no sync.
- **Window controls:** the top strip doubles as the title bar. Michi asks the compositor for server-side decorations first, through `xdg-decoration`. If the compositor won't draw them (GNOME, for one), the strip shows minimize, maximize and close buttons and can be dragged to move the window. When the window is tiled (`xdg_toplevel` tiled states), the buttons hide, so a tiling setup like kumaOS stays clean while a floating window still has them.
- **Engine:** WPE WebKit 2.54 or newer, using the WPEPlatform API. This replaces the earlier plan of running WebKitGTK in a helper process behind our own nested Wayland compositor. WPEPlatform hands the embedder each frame as a DMA-BUF, so we can draw pages inside GPUI without a compositor or GTK.
- **Why not Servo:** it has no isolated worlds and no request interception, and it isn't ready for banking or logins yet. We'll keep watching it.
- **Extensions:** these are essential. We'll build our own WebExtensions layer on WPE's public API. Our manifest handling will use `WebKitWebExtension` (since 2.52), and the layer should be able to switch to WebKit's own extension host if one appears in the GLib ports.
- **Rust bindings:** `wpe-platform`, `wpe-webkit` and `wpe-jsc` (2.54.3, MIT or Apache-2.0) from the Kumo browser project. They're young and have one maintainer, so if they stall we'll generate our own with gir. There's no crate for the web process extension library, so we'll generate those bindings ourselves when we need them.
- **Development environment:** a podman container. Fedora 45 doesn't package WPE WebKit at all, but Debian sid and Arch both ship 2.54.4 with WPEPlatform, so the container will be based on one of those.
- **Distribution:** probably Flatpak, bundling WPE. This is undecided and comes after the MVP.

## Prior art to read

- **[Kumo](https://git.sr.ht/~undeadleech/kumo):** a Rust Wayland browser on WPE for mobile, by the author of the bindings. It's the closest existing code to read for WPE integration, and it has a built-in ad blocker.
- **[kde3-webpart](https://github.com/kde3-revival/kde3-webpart) and [viewport](https://github.com/codebam/viewport):** two other projects that draw WPE's DMA-BUF frames inside a host.
- **Orion's Linux code** (kagisearch, read-only, Apache-2.0): a reference for implementing extension APIs on WebKit.

## Milestone 0: the prototype

**Status, 4 December 2026:** working. WebKit pages render inside a GPUI window on Wayland at 60 frames per second, and a GPUI popup draws over the page. Scrolling and clicking work well in hands-on use. Typing still needs a check.

How it works:

- `crates/michi-engine` registers Michi's own WPEPlatform display, toplevel and view classes through the raw `-sys` bindings. It borrows the EGL display and DRM device from WPE's headless platform. Each frame WebKit renders arrives as a DMA-BUF.
- `crates/michi` uses `gpui-fast`'s window composition to get a Wayland subsurface between GPUI's base layer and its overlays. It shares GPUI's Wayland connection, imports each DMA-BUF as a `wl_buffer` and attaches it, so the compositor shows the page with no copies. Pointer input over the page goes straight to WebKit, and keys go through GPUI's focus.
- Kumo is GPL-3.0, so it's reference reading only. WPE's headless platform, which our classes follow, is BSD licensed.

Known shortcuts to fix before the MVP:

- GLib's main loop and the presenter's Wayland queue are polled every 2 ms instead of being woken by their file descriptors, which wastes power.
- Keys are mapped from GPUI's key names to keysyms, with no hardware keycode, so `KeyboardEvent.code` is empty and some non-US layouts may misbehave.
- A static page still produces about 60 frames per second; check whether that's WebKit or our frame callbacks.
- WebKit's sandbox is disabled inside the development container.

The original plan for this milestone:

This answers one question: can WPE pages run inside GPUI on Wayland smoothly enough for daily use?

1. Build a container with WPE 2.54, Rust and the GPUI dependencies, with the Wayland socket passed through.
2. Write a minimal WPEPlatform implementation (`WPEDisplay`, `WPEToplevel`, `WPEView`) backed by GPUI.
3. Import each `WPEBufferDMABuf` into wgpu, draw it as a GPUI element, and release the old buffer once the next one is on screen.
4. Send mouse, scroll and keyboard input to the `WPEView`.
5. Draw a GPUI popup over the page.

It's done when a real site such as a news page scrolls smoothly at the monitor's refresh rate, typing works, and the popup sits correctly over the page. If it isn't, we'll know before building anything else.

## Milestone 1: the MVP

Something you can browse with for an afternoon without reaching for Zen:

- Pages drawn in GPUI on Wayland, with correct HiDPI scaling.
- Mouse, scrolling, keyboard and clipboard working in pages.
- An address bar that takes a URL or a search, plus back, forward, reload, a loading indicator and the page title.
- Window controls when the compositor doesn't provide a title bar, as described above.
- Tabs, with Ctrl+T, Ctrl+W, Ctrl+Tab and Ctrl+L. Links that open new windows open in a new tab.
- A persistent profile, so cookies and site data survive a restart.
- Downloads saved straight to `~/Downloads`.
- Ad blocking with uBlock Origin Lite's rule lists, loaded through `WebKitUserContentFilterStore`.

Not in the MVP: extensions, history and bookmarks, settings, session restore, IME and packaging.

## After that

1. **History, bookmarks, sessions and settings.**
2. **An extension runtime:** isolated worlds, messaging, `storage`, `tabs`, `scripting` and `runtime`, then the rest of the roughly 14-API subset in `research/findings.md`.
3. **Proton Pass**, as the test that the runtime can host a demanding MV3 extension. Until then, use Proton's desktop app.
4. **A Nostr extension store**, using orchard's NIP-82 event design.

## Open questions

- How GPUI's wgpu renderer imports external DMA-BUFs. This may need a patch to gpui-kit or gpui-pre.
- Whether IME and text input need the optional WPEPlatform input method classes from the start.
- Whether full uBlock Origin is reachable, given that `send-request` misses some connections and WebSockets.
