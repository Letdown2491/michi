# Michi (道)

A Linux browser written in Rust, with a GPUI interface and the WPE WebKit engine. It's meant to replace Zen as the developer's daily browser first, and to be published later. MIT licensed, with no GPL dependencies.

## Decisions

- **Interface:** GPUI through gpui-kit, in one window. Shortcuts use Ctrl. There's no sync.
- **Window controls:** the left tab list and the strip above the page double as the title bar. Michi draws its own minimize, maximize and close buttons and shows them only while the window floats. On niri, the xdg tiled states can't answer that: niri sets them for any window it decorates, or for every window when `prefer-no-csd` is on, floating or not. So on niri Michi follows the IPC event stream and checks `is_floating` for its own process, as the kumaUI apps do. Elsewhere it falls back to the tiled states.
- **Engine:** WPE WebKit 2.54 or newer, using the WPEPlatform API. This replaces the earlier plan of running WebKitGTK in a helper process behind our own nested Wayland compositor. WPEPlatform hands the embedder each frame as a DMA-BUF, so we can draw pages inside GPUI without a compositor or GTK.
- **GPUI:** Michi uses `gpui-fast`, longbridge's fork of GPUI, for its window composition: native Wayland subsurfaces between GPUI's base layer and its overlays, so pages show without copies and menus draw over them. Upstream GPUI declined that change in November 2026 until its retained mode is further along, and gpui 0.3.0 (9 December 2026) doesn't have it. The fork follows upstream closely (0.1.23 took in 146 of its commits), and gpui-kit 1.0 works with either, so moving back is a small change once upstream composes windows. Checked again on 15 December 2026.
- **Idle CPU:** a still page costs about 1% of a core; animated pages cost what WebKit needs to draw them at 60 frames a second, as in any browser. Michi has no WPEScreen yet, so WebKit runs its own 60 Hz timer whatever the display, and holding back frame acknowledgements doesn't slow it. Next, after 0.3: a WPEScreen with the display's real refresh rate, and a slower rate for windows that aren't active.
- **Why not Servo:** it has no isolated worlds and no request interception, and it isn't ready for banking or logins yet. We'll keep watching it.
- **Extensions:** these are essential. We'll build our own WebExtensions layer on WPE's public API. Our manifest handling will use `WebKitWebExtension` (since 2.52), and the layer should be able to switch to WebKit's own extension host if one appears in the GLib ports. Decided in December 2026: the first target is Proton Pass, installs come from Firefox Add-ons first, extensions get site access per site (with "Allow on all sites" in one click), and background scripts run in hidden pages.
- **Rust bindings:** `wpe-platform`, `wpe-webkit` and `wpe-jsc` (2.54.3, MIT or Apache-2.0) from the Kumo browser project. They're young and have one maintainer, so if they stall we'll generate our own with gir. There's no crate for the web process extension library, so we'll generate those bindings ourselves when we need them.
- **Development environment:** a podman container on Debian sid, pinned by digest, as Fedora 45 doesn't package WPE WebKit. The host's Rust toolchain is mounted read-only, and the container gets no session bus and no view of the host's processes, so in development Michi can't show notifications or open downloaded files. It carries no GPL GStreamer plugins, so there's no AAC audio for now. `dev/pre-push` runs fmt, clippy and the tests before a push.
- **Memory:** a tab hidden for 5 minutes, or the longest hidden while more than 5 pages are open, gives up its page and keeps its history; tabs playing sound stay. WebKit keeps closed pages' web processes in a cache, so Michi ends them when a tab closes or is put away. Michi has its own web context with the document browser cache model, and web processes start letting go of caches past about 250 MB. An extension's background page that may sleep (Manifest V3, or V2 with `"persistent": false`) closes after 30 seconds with nothing to do and none of its pages open, as Firefox and Chrome do; its ports close, and its events wait for it and wake it.
- **Distribution:** a Flatpak, `io.github.Letdown2491.michi`, built by `packaging/io.github.Letdown2491.michi.yml`. WPE WebKit is a separate library (about 120 MB, plus helpers) that Michi loads at run time, so it ships alongside Michi rather than inside it. Fedora doesn't package it and the GNOME runtime only has WebKitGTK, so the Flatpak builds WPE itself on the freedesktop runtime, which Zen already uses, and gets H.264 and AAC from that runtime's codecs extension instead of shipping codecs. WebKit is LGPL-2.1 and BSD: loading it as a library keeps Michi MIT, and the Flatpak carries its licences and points at its source. Bundling it means rebuilding Michi for every WebKit security release. Published builds use `cargo build --profile dist` (stripped, fat LTO, one codegen unit, optimized for size): 30 MB, down from 67 MB.

## Prior art to read

- **[Kumo](https://git.sr.ht/~undeadleech/kumo):** a Rust Wayland browser on WPE for mobile, by the author of the bindings. It's the closest existing code to read for WPE integration, and it has a built-in ad blocker.
- **[kde3-webpart](https://github.com/kde3-revival/kde3-webpart) and [viewport](https://github.com/codebam/viewport):** two other projects that draw WPE's DMA-BUF frames inside a host.
- **Orion's Linux code** (kagisearch, read-only, Apache-2.0): a reference for implementing extension APIs on WebKit.

## Milestone 0: the prototype

**Status, 4 December 2026:** done. WebKit pages render inside a GPUI window on Wayland at 60 frames per second, and a GPUI popup draws over the page. Scrolling, clicking and typing (Wikipedia's search box) all work in hands-on use.

How it works:

- `crates/michi-engine` registers Michi's own WPEPlatform display, toplevel and view classes through the raw `-sys` bindings. It borrows the EGL display and DRM device from WPE's headless platform. Each frame WebKit renders arrives as a DMA-BUF.
- `crates/michi` uses `gpui-fast`'s window composition to get a Wayland subsurface between GPUI's base layer and its overlays. It shares GPUI's Wayland connection, imports each DMA-BUF as a `wl_buffer` and attaches it, so the compositor shows the page with no copies. Pointer input over the page goes straight to WebKit, and keys go through GPUI's focus.
- Kumo is GPL-3.0, so it's reference reading only. WPE's headless platform, which our classes follow, is BSD licensed.

Known shortcuts to fix before the MVP:

- Keys are mapped from GPUI's key names to keysyms, then to keycodes through an XKB keymap built from the environment's defaults, not the compositor's real keymap. Non-US layouts may misbehave until GPUI exposes hardware keycodes or the compositor's keymap.
- Every frame tells the compositor the whole page changed. Passing WebKit's damage rectangles through would save the compositor work.
- While a frame waits for the compositor, the presenter checks its Wayland queue every 4 ms, because nothing announces events arriving on the shared socket.
- WebKit's sandbox is disabled inside the development container.

Fixed on 4 December 2026:

- GLib's main loop no longer runs on a 2 ms timer. A helper thread waits on GLib's file descriptors, so an idle page uses no CPU.
- Pages flickered while scrolling after the window was resized. WebKit reallocates its buffers on resize, and a new buffer could reuse an old one's address, which Michi used as a cache key, so a stale buffer got shown. Buffers now carry their own serial numbers.
- The constant 60 frames per second on Wikipedia was real: Wikipedia shows a pulsing onboarding dot, and WebKit redraws for it as any browser would. On that page Michi uses about 12.6% of a core in a release build, of which WebKit's own per-frame work is about 7.4%.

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

Progress:

- **Done:** the persistent profile (cookies in SQLite, site data and cache under `~/.local/share/michi/default` and `~/.cache/michi/default`, with tracking prevention on and third-party cookies refused) and downloads (saved to the XDG downloads folder, never overwriting an existing file; responses WebKit can't display are downloaded instead of ignored).
- **Done:** ad blocking. Michi downloads the three lists uBlock Origin Lite enables by default (uBlock filters, EasyList and EasyPrivacy) from uBOL's latest release, converts them from declarativeNetRequest JSON to WebKit's content blocker format (`crates/michi-engine/src/rules.rs`), and compiles them into WebKit's filter store under `~/.cache/michi/blocklists`. About 116,000 rules compile in 7 to 8 seconds, once per release; startup loads them from disk. Michi checks for a new release at most once a day.
- **Ad blocking gaps:** about 300 regex rules and 400 others are skipped (WebKit's filter syntax has no `|` or `{n,m}`, and it can't serve uBlock's script stand-ins), and cosmetic filtering (hiding page elements) isn't done yet. The lists are GPL and CC BY-SA licensed data, downloaded at runtime and never shipped with Michi.
- **Done:** the address bar, tabs and window controls, to the design agreed after the UX research. Tabs sit on the left: pinned ones in an icon grid, open ones newest first, with the sites' own icons. The list can be collapsed by hand (Ctrl+Alt+Z) and collapses by itself when the page would get narrower than 600 pixels. Tabs can be dragged to reorder, pin or unpin them. The address bar shows a padlock, or "Not secure" for plain HTTP and certificate errors.
- **Done:** links open in new tabs with a middle-click or Ctrl+click; find in page lives in the address field; zoom is remembered per site; right-click menus cover links, images, video, text fields and selected text; the clipboard is bridged between pages and the system; open tabs come back after a restart, loading each page when its tab is first shown.
- **Done:** a downloads button beside the address, with a ring that fills as downloads progress and stays full until you look. Its list shows thumbnails or file-type icons, sizes and progress; a click opens a file, and a folder button shows it, both through the desktop portal.
- **Done:** a settings screen over the page (the gear at the bottom of the tab list, Ctrl+comma or `michi:settings`), drawn with Michi's own controls and saved in `settings.json`. General covers startup, the search engine, the downloads folder and default zoom; Appearance covers page colours, font sizes and the narrow-window tab list; About shows versions and licences.
- **Done:** Privacy and security settings: ad blocking with optional lists (malware, cookie notices, annoyances), the cookie policy, tracking prevention, Global Privacy Control (the JavaScript signal only; the `Sec-GPC` header needs the web process extension), HTTPS-only with a warning page and a 5 second limit for sites that don't answer over HTTPS, deleting site data when Michi closes, and Clear browsing data.
- **Done:** a Sites section listing every site with stored data, zoom or permission answers, each with its own page for permissions, zoom and Forget this site. Sites asking for the camera, microphone, location or notifications get a prompt under the address bar, and the answer is remembered in `permissions.json`. Allowed notifications show on the desktop. Screen sharing waits for the desktop portal.
- **Done:** settings search, across every section.
- **Done:** extensions, phase 1. Settings installs extensions from Firefox Add-ons by address or name, checks the download's hash, and lists them with site access (ask per site, or all sites) and Remove. Each runs a hidden background page; its files load from `michi-extension://<random host>/`. A JavaScript API covers runtime, storage, tabs, windows, alarms, i18n, permissions, scripting, webNavigation, action and commands, with messages and ports between background, popup, extension frames in pages and content scripts. Content scripts run in an isolated world per extension, only on allowed sites. The toolbar button opens the popup on a second page surface, with a bar to allow the current site. Proton Pass starts, opens its onboarding tab and shows its popup. Frames an extension puts in a page show on surfaces over it, so sites' content security policies don't block them, and pages get stand-in passkey functions for extensions like Proton Pass to answer. A page whose process crashes offers to reload.
- **Done, 5 December 2026:** the audit's fixes: extensions are held to their permissions and sites, profile files are written safely, addresses are parsed in one place, the presenter keeps WebKit's frame contract, and memory use is far lower.
- **Done:** History and bookmarks. History follows tabs, searches page text, keeps each page 90 days, and is deleted for good when cleared or a site is forgotten. Bookmarks have tags, and import and export as the usual HTML file. History, Bookmarks and Settings are screens over the page, and Ctrl+L, which a new tab opens, finds tabs, History and bookmarks. Tabs restored after a restart get their back and forward history back.
- **Done, 6 December 2026:** the second audit's fixes: History survives failures and keeps no id twice, privacy deletions reach every page, the content blocker's counts can't be faked by pages, the notices are complete, and GitHub checks every push.
- **Done, 7 December 2026:** Proton Pass fills passwords and passkeys in daily use, which completes the MVP.

## The road to 1.0

Agreed on 7 December 2026. 1.0 means a stranger can install Michi, make it their only browser, and trust it with their accounts: the everyday things work or Michi says plainly why not, security releases land quickly, and a screen reader or someone arriving from another browser isn't left out. Each release has one theme, and a GitHub milestone with its issues; ideas not tied to a release go under Later. Features are weighed by the same tests as everything else: no cost while unused, your data stays yours, nothing destroyed by surprise, actions come from the page, plain words, and nothing an extension or the desktop already does well.

What WPE 2.54 can't do shapes the order. It has no printing API, WebRTC is off until 2.56 (due around March 2027), USB security keys have no WebAuthn support, and there's no Widevine for DRM. Spellchecking is there but turned off in Michi's Flatpak build of WebKit, and GPUI already includes AccessKit.

1. **0.2, no dead ends, part one.** Done on 8 December 2026. A full pass over the interface against what someone coming from Firefox or Chrome would expect, which brought pages' own dialogs, fullscreen and F11, a calendar on date fields, ads and trackers allowed per site, notifications that work for chat sites, fuller right-click menus, the missing shortcuts and mouse buttons, and an address panel that says what Enter will do. PDFs open in WebKit's own viewer, and media keys work through WebKit's MPRIS support. Spellchecking is done in Michi but waits for the Flatpak's WebKit in 0.3. Printing waits for WPE to offer it, and the slowness that builds up over long sessions waits for measurements. Then the site sweep (#22).
2. **0.3, the page tells you what it offers.** Done on 16 December 2026. The reading view (#21), which ends with the page's next page and keeps reading there, is remembered per site, and has its own font and width under Appearance; clean links when copying an address; searching the site you're on from the address bar; the site sweep (#22), whose first run on 10 December 2026 found no site turning Michi away and nothing broken by ad blocking, and which now reads Michi's log and has a test page for what WebKit hands to the browser; and everything the 0.2 audit left: a "Press Esc to exit full screen" notice, a page's dialog that brings Michi out of fullscreen at once rather than staying hidden, a note on dialogs that may come from something embedded, a find counter that follows WebKit's real position, the malware lists kept on for sites let off the ad blocker, since WebKit decides the blocker too late for a page's first request, spelling suggestions that replace the word right-clicked, notifications forgotten when the notification service restarts, download places kept out of the default log, and Ctrl+scroll zoom that starts afresh. Moved later: spellchecking in the Flatpak. Enchant and Hunspell are easy to build, but the permissively licensed dictionaries are English only, which isn't useful enough yet. The Flatpak moves to WebKit 2.54.5 instead, with the cleanup that waited for a WebKit rebuild (#13). Site compatibility: Michi presents itself as Safari on a Mac (#24), and each site can be told Michi is Chrome or Firefox instead, from its panel or its page in Settings. On claude.ai, Firefox's name gets past the browser check, but its artifact pages also need cookies across sites, which only the global settings allow. The sweep runs when a release changes how pages load; WebKit bugs it finds are still to be reported upstream, starting with the black page on scruple.money (#26). A feed opened in a tab shows as a list of its stories, like the reading view; following a site through its feed (#19) is still to be discussed. Also in 0.3, though not planned: prompts for embeds that need their own cookies (Storage Access), a benchmark with budgets, a published build optimised for size, and the move to gpui-fast 0.1.23.
3. **0.4, safe as your default.** Done on 26 December 2026. One Michi at a time, so a link from another app opens as a tab in the running Michi rather than starting a second copy on the same profile, a profile lock, and a note in Settings on how to set the default (#28). Addresses on this computer open over HTTP, a window with no tab open shows the keys that open one, and a desktop that refuses WebKit's frames gets an explanation rather than a crash (#32).
4. **0.5, private.** Built by 28 December 2026. Private tabs with Ctrl+Shift+P (#31), each its own throwaway identity on an ephemeral WebKit network session: nothing written to disk, no extensions unless allowed one by one, and Michi says plainly what it doesn't hide. They resist fingerprinting only where the reader won't notice: installed fonts are hidden, but the time zone and window size stay real. Also a History that keeps every page read, listed by day, and a start that opens no tabs after a crash (#32). Tor through Arti comes later.
5. **0.6, arriving, calls and identities.** Import of History, bookmarks and open tabs from Firefox, Zen and Chrome, and a short first run that helps set Michi as the default browser, both moved from 0.5; WebRTC with WPE 2.56, tested on Meet, Jitsi and Discord, and screen sharing through the desktop portal (#30); separate identities such as Personal, Work and Banking, built on the same per-tab sessions as private tabs; Peek; and whether links from other apps open in a small window rather than as tabs, as they do from 0.4.
6. **0.7 to 0.9, trust.** The rest of the extension runtime, tested against the most used Firefox extensions; input methods (#12), and screen readers: Michi's interface through AccessKit, pages through AT-SPI, and full keyboard use (#29); a third audit; a written promise for how fast WebKit security releases ship; resource budgets (idle memory, twenty tabs, idle CPU, disk) checked every release; an aarch64 build; Flathub as well as Orchard. A second interface pass, with someone who hasn't used Michi before.
7. **1.0** once every item above is done, or Michi explains plainly where it can't be (DRM, security keys, printing until WPE has it).

Left out on purpose: an AI assistant or agent (pages can steer one, and it isn't the browser's job), sync, split view (the compositor tiles windows), and for now a built-in password manager, which extensions such as Proton Pass cover. After 1.0: translation, picture in picture, real printing once WPE allows it, and a Nostr extension store using Orchard's NIP-82 design.

Decided on 10 December 2026: the 1.0 promise stays, a browser a stranger can make their only one. Extensions such as Proton Pass and Bitwarden are enough for passwords. 1.0 can ship without printing if WPE still has no print API, as long as Michi says why. Flathub would be welcome but doesn't block 1.0. Still to decide: whether translation belongs in Michi or in an extension.

## Open questions

- Whether IME and text input need the optional WPEPlatform input method classes from the start.
- Whether full uBlock Origin is reachable, given that `send-request` misses some connections and WebSockets.
