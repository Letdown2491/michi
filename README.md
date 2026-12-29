<p align="center"><img src="packaging/io.github.Letdown2491.michi.svg" width="128" alt=""></p>

# Michi

Michi (道, "the way") is a light web browser for Linux. It's built on WPE WebKit, a version of the engine behind Safari, with a native interface written in Rust. It aims to use as little memory, power and disk as it can, without giving up the things you rely on, such as extensions.

Michi is young. It's used every day by its author, but expect rough edges.

![Michi showing a Wikipedia article, with its tabs listed on the left](packaging/screenshots/main.png)

## Features

- **Light on resources.** Tabs you haven't looked at in a while are put away and reload when you return. Hidden tabs slow their timers and pause animations, and extensions sleep when they have nothing to do.
- **Ad and tracker blocking built in,** using the same lists as uBlock Origin Lite, with optional lists for malware, cookie notices and annoyances. For the rare site that breaks without its ads or trackers, blocking can be turned off for that site alone, from the padlock.
- **Extensions** from Firefox Add-ons. Each one gets access only to the sites you allow.
- **Privacy settings** that are easy to find: tracking prevention, third-party cookies blocked, HTTPS-only mode, Global Privacy Control, and clearing site data when Michi closes.
- **Tabs on the left,** with pinned tabs, drag to reorder, and a list that folds away when the window gets narrow. Tabs you haven't looked at in half a day fade and show how long it's been, and after a day they move to History, under Earlier, ready to come back as they were. Pinned tabs show when there's something unread.
- **Privacy and site data** beside the page, from the padlock: how the page reached you, what was blocked on it, what the site stores, and whether its data goes when you close its tab.
- **History that follows your tabs.** Every page you read is listed under its day, with that day's pages from one tab kept together, and Reopen tab brings a tab back with its back and forward history. Search covers titles, addresses and the text of pages you read, kept on your device only. Each page fades as it ages and goes after 90 days, and clearing History or forgetting a site deletes it for good.
- **Private tabs** with Ctrl+Shift+P. Each is an identity of its own, shared only with the tabs it opens. Nothing about it is written to disk, extensions can't see it unless you allow one in Settings, and closing it deletes everything but files you downloaded and pages you bookmarked. Sites and your network can still see your IP address, a site may recognise your computer by details such as its screen size, language and time zone, and your system may move some of what's in memory to disk.
- **Bookmarks with tags** rather than folders. Import a bookmarks file from any browser, and its folders become tags; export them the same way. History, Bookmarks and Settings open in a panel over the page rather than taking a tab.
- **Per-site settings** for zoom, permissions, ads and trackers, the reading view, stored data, and the browser Michi says it is, each with a one-click Forget this site.
- **Links from the page** in the address bar: its next and previous pages, its feed, and the page in other languages, when the page offers them. As you type, it also offers to search the site you're on with the site's own search.
- **A reading view** for articles: the text alone, in clean type that follows light and dark. It ends with the article's next page when it has one, and going there keeps reading, so a series reads as one. The page's own scripts don't run in it.
- **Feeds you can read.** A site's RSS, Atom or JSON feed shows as a list of its stories, with their pictures and dates, rather than raw code.
- **Clean links:** copying a link or the page's address leaves out the parts that only track where a click came from, such as `utm_source` and `fbclid`.
- **The web's own pieces, done Michi's way:** pages' dialogs over the page they came from, named after the site, with a way to stop a site that keeps opening them; fullscreen video, and F11 for any page; a calendar on date fields; PDFs read in the tab and saved with their real names; and right-click menus for links, images, video, text and the page.
- **Fits the desktop:** notifications from the sites you allow, which bring their tab forward when clicked, and media keys and the desktop's player controls for whatever a tab is playing.
- Find in page with a count of matches, downloads with progress, and tabs restored after a restart.

## A closer look

Ctrl+L, which a new tab opens, finds your open tabs, bookmarks and History as you type.

![The address panel searching for "rust", with an open tab, a bookmark and a History entry found](packaging/screenshots/address.png)

History keeps the pages read in one tab together, and Bookmarks use tags.

![The History screen, listing today's and yesterday's pages](packaging/screenshots/history.png)

![The Bookmarks screen, with tags above the list](packaging/screenshots/bookmarks.png)

The padlock opens Privacy and site data beside the page: the connection, what was blocked, and what the site stores.

![The privacy panel beside a news site, listing 22 blocked requests](packaging/screenshots/privacy.png)

## Requirements

- Linux with a Wayland desktop. X11 isn't supported.
- A GPU with Vulkan drivers.

## Install

Michi is packaged as a Flatpak, for x86_64. Install it from [Orchard](https://github.com/Letdown2491/orchard), the Flatpak store built on Nostr, or download the `.flatpak` bundle from the [latest release](https://github.com/Letdown2491/michi/releases/latest) and install it with Flatpak, which fetches the runtime from Flathub:

```sh
flatpak install --user michi-*-x86_64.flatpak
```

### Build it yourself

You'll need [Flatpak](https://flatpak.org/setup/) and the Flathub remote, and the first build takes two to three hours, as it compiles WebKit.

```sh
flatpak install -y flathub org.flatpak.Builder \
  org.freedesktop.Sdk//26.08 \
  org.freedesktop.Sdk.Extension.llvm23//26.08

git clone https://github.com/Letdown2491/michi.git
cd michi
packaging/vendor.sh
flatpak run --command=flatpak-builder org.flatpak.Builder \
  --force-clean --jobs=6 --repo=packaging/repo \
  --state-dir=.flatpak-builder packaging/build \
  packaging/io.github.Letdown2491.michi.yml
flatpak --user remote-add --if-not-exists --no-gpg-verify michi-local packaging/repo
flatpak --user install -y --reinstall michi-local io.github.Letdown2491.michi
```

`packaging/vendor.sh` uses the development container described below. Then start Michi from your app launcher, or run `flatpak run io.github.Letdown2491.michi`. More detail, including what each permission is for, is in [packaging/README.md](packaging/README.md).

## Shortcuts

| Keys | Action |
|---|---|
| Ctrl+T, Ctrl+N | New tab |
| Ctrl+Shift+P | New private tab |
| Ctrl+W | Close tab |
| Ctrl+Tab, Ctrl+Shift+Tab | Next or previous tab (also Ctrl+Page Down and Ctrl+Page Up) |
| Ctrl+Shift+Page Up, Ctrl+Shift+Page Down | Move the tab up or down |
| Ctrl+1 to Ctrl+8 | Go to that tab |
| Ctrl+9 | Go to the last tab |
| Ctrl+Shift+T | Reopen the tab closed last |
| Ctrl+M | Mute or unmute the tab |
| Ctrl+L, Alt+D, F6 | Type an address |
| Alt+Left, Alt+Right | Back or forward (also the mouse's side buttons) |
| Ctrl+R, F5 | Reload |
| Ctrl+Shift+R, Ctrl+F5, Shift+F5 | Reload without the cache |
| Escape | Stop loading, or leave a page's fullscreen |
| F11 | Full screen |
| Ctrl+F | Find in page |
| Ctrl+G, F3 / Ctrl+Shift+G, Shift+F3 | Next or previous match |
| Ctrl+Plus, Ctrl+Minus, Ctrl+0 | Zoom in, out or back to normal (also Ctrl+wheel) |
| Ctrl+S | Save the page |
| Ctrl+J | Downloads |
| Ctrl+Alt+Z | Fold or unfold the tab list |
| Ctrl+Alt+R | Reading view |
| Ctrl+D | Bookmark the page |
| Ctrl+H | History |
| Ctrl+Shift+O | Bookmarks |
| Ctrl+Shift+Delete | Privacy settings, to clear History and site data |
| Ctrl+, | Settings |

## Development

Michi is developed in a podman container, because not every distribution packages WPE WebKit. The container uses the Rust toolchain from your home folder, and your Wayland session and GPU.

```sh
dev/michi-dev build                                  # build the container (once)
dev/michi-dev cargo run -p michi -- https://example.org
dev/michi-dev                                        # a shell inside the container
```

The code is in three crates: `crates/michi-engine` connects to WPE WebKit and hands each rendered page frame to the app, `crates/michi` is the browser itself, built on GPUI, and `crates/michi-private-fonts` is a small library that hides the installed fonts from private tabs. `dev/pre-push` runs formatting, clippy and the tests. The design decisions and roadmap are in [PLAN.md](PLAN.md).

`dev/drive/server.py` is an MCP server that lets a coding agent use Michi: it runs a release build in a headless compositor in the container, on a throwaway profile, and can type, click, scroll, use the clipboard and take screenshots, without touching your desktop. It builds Michi with the `control` feature, which adds a socket for tests: it reports the current page's address, load state, blocked requests and errors as text, loads addresses and runs scripts. Release builds and the Flatpak leave it out. When a release changes how pages load, its `michi_sweep` tool visits the sites in `dev/sites.txt` and reports pages that come out blank, turn Michi away or don't load, checking each against WebKit's own MiniBrowser and with ad blocking off, so the report says whether Michi, the blocklists or WebKit is at fault. With `visible`, it shows Michi in a window so you can watch, while its input still goes only to Michi. `.mcp.json` registers it for Claude Code in this folder.

`dev/bench/bench.py` measures what Michi costs to run (start-up, memory, idle CPU, disk writes, processes, quitting and binary size) against Zen, each in a headless compositor on a throwaway profile. With `--check`, it fails when a build of Michi goes over the budgets in `dev/bench/budgets.json`, or when a measure can't be taken. Its opening comment explains each measure.

## Licence

Michi is MIT licensed, and it uses no GPL code. The crates it's built with and their licences are listed in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md). After changing dependencies, update that file with:

```sh
dev/michi-dev cargo metadata --format-version 1 --locked --filter-platform x86_64-unknown-linux-gnu > /tmp/meta.json
python3 -I dev/notices.py /tmp/meta.json > THIRD-PARTY-NOTICES.md
```

The Flatpak also ships WPE WebKit, which is LGPL 2.1 and BSD licensed.
