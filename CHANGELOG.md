# Changelog

Each release's section becomes its notes on GitHub, so write it before tagging. The header must read `## vX.Y.Z (YYYY-MM-DD)`.

## v0.5.0 (2026-12-28)

Michi now has private tabs that leave nothing behind, and History keeps every page you read.

- **Private tabs.** Ctrl+Shift+P opens one, marked with a small mask. Each starts with no cookies or sign-ins and shares its own only with the tabs it opens. Michi writes nothing about it to disk, and closing it deletes everything but files you downloaded and pages you bookmarked. Sites and your network can still see your IP address, and your system may move some of what's in memory to disk.
- **Harder to recognise.** Private tabs hide which fonts you have installed, beyond the common ones, and don't send the click reports some links ask for. A site can still go by details such as your screen size, language and time zone.
- **Extensions stay out of private tabs** unless you let one in: each has an "Allow in private tabs" switch in Settings, under Extensions. One you allow may keep what it sees.
- **History misses fewer pages.** Pages you left before they finished loading, pages opened quickly one after another, and older pages from a tab you'd used for hours could all go missing. They're now kept, and addresses that never answered no longer show up.
- **History by day.** Each page is listed under the day you read it, rather than the day you last used its tab. Show more, at the end of the list, goes further back.
- **No more crash loops.** If Michi crashes soon after opening a page, the next start lists your tabs without opening any, so one bad page can't keep Michi from starting.

## v0.4.0 (2026-12-26)

Michi can now be your default browser, and extensions can open a side panel.

- **Set it as your default.** Only one Michi runs at a time: a link from another app opens as a tab in the window you already have, and brings it forward. Settings, under General, says how to set it as the default.
- **Extensions can open a side panel.** An extension built around Firefox's sidebar, such as the Sidecar signer for Nostr, now opens beside the page from its toolbar button, and stays as you change tabs.
- **Extensions' approval windows close themselves.** A small window an extension opens, which Michi shows as a tab, now closes when the extension is done with it, and takes you back where you were.
- **Local development sites open.** Typing `localhost:5173` or another address on your own computer now uses `http://` rather than `https://`.
- **No more blank window.** With no tab open, Michi shows the keys that open one.
- **A graphics mismatch says so.** If your desktop can't take the frames pages are drawn in, Michi now explains and keeps running, rather than being disconnected. This may help with crashes on opening a page.
- **Up to date.** Michi ships with WebKit 2.54.6, which fixes several crashes and drawing problems.

## v0.3.0 (2026-12-16)

Michi now shows articles and feeds cleanly, searches the site you're on, and gets turned away by fewer sites.

- **A reading view.** Ctrl+Alt+R, or the button beside the page's other actions, shows an article alone in clean type and carries on to the next page when the site links one. Michi remembers it for each site, and Appearance in Settings lets you choose its type and column width.
- **Feeds you can read.** A site's feed, opened from the feed button or a link, shows its stories with their pictures, dates and a few lines of each, rather than raw XML or JSON. RSS, Atom and JSON Feed all work, and Ctrl+Alt+R shows the feed's source.
- **Search the site you're on** from the address bar, using the site's own search.
- **Clean links.** Copying an address leaves out the parts that only track the click, such as `utm_` and `fbclid`.
- **Fewer "unsupported browser" pages.** Michi now presents itself as Safari on a Mac, whose engine it shares, so sites that check for a browser they know recognise it. For any that still refuse, the site's panel (the padlock) or its page in Settings lets you tell that site Michi is Chrome or Firefox instead.
- **Embedded sign-ins work.** When something embedded in a page needs its own cookies, Michi asks you, as Safari does. Allow waits a moment before it takes a click, so a page can't rush you into it.
- **Better fullscreen.** A "Press Esc to exit full screen" notice appears, and a page's dialog brings you out of full screen at once, instead of staying hidden until you press Esc.
- **Dialogs say when they may come from something embedded,** such as an ad, rather than taking the site's name.
- **Find counts correctly** when text is selected, and starts over on the site's next page. On another site, it waits for Enter, so the new site can't read what you searched for.
- **Malware protection stays on** for sites you let off the ad blocker.
- **No more crash on local addresses.** Allowing notifications for a site reached by its IP address, such as a router's page, made Michi quit on every start.
- **Smaller and up to date.** Michi's own program is almost a quarter smaller (30 MB, down from 39 MB) with no cost in speed, and it ships with WebKit 2.54.5.
- **Smaller fixes.** Each Ctrl+scroll zoom on a touchpad starts afresh, notifications are forgotten when the desktop's notification service restarts, and the log no longer records where you browse and download.

## v0.2.0 (2026-12-08)

Michi now handles the parts of the web that used to quietly fail: dialogs, fullscreen video, date fields, notifications and PDFs.

- **Pages' dialogs are shown.** Alerts, confirmations, prompts and "Leave this page?" appear over the page they came from, named after the site. A site that keeps opening them can be told to stop.
- **Fullscreen video, and F11.** Videos and games can fill the screen, and Escape brings Michi back. F11 hides the tab list and address bar for any page.
- **Notifications for chat and mail sites.** Sites you allow can send desktop notifications, and clicking one brings its tab forward.
- **A calendar on date fields,** in Michi's own colours.
- **PDFs open in the tab,** named after their file, and save with their real names.
- **Media keys and the desktop's player controls** pause and play what a tab is playing.
- **Turn blocking off for one site** from the padlock, for the rare site that breaks without its ads or trackers. Settings lists the sites you've done this for.
- **Fuller right-click menus,** for links, images, video, selected text and the page itself, including Save link, Bookmark link and Save page.
- **The shortcuts you expect:** Ctrl+N, Ctrl+J for downloads, Ctrl+S to save, Ctrl+Shift+R to reload without the cache, Ctrl+M to mute, Ctrl+Shift+Page Up and Page Down to move a tab, Ctrl+wheel to zoom, and the mouse's back and forward buttons.
- **A clearer address panel.** It says what Enter will do, search or go, and Ctrl+T opens a tab only once you go somewhere.
- **Find says where you are,** as in "3 of 10", and wraps around at the end.
- **Remove a page from History** from its right-click menu.
- **Safer with tricky pages.** A page's dialog can't catch what you type in the address bar, hidden text-direction characters are stripped from names and messages, and the calendar only opens for a real click.

## v0.1.2 (2026-12-07)

Michi installed from Orchard opens again.

- **Opens when installed from Orchard.** Michi 0.1.0 and 0.1.1 from Orchard couldn't start: while packing the app, Orchard's publisher broke the links Michi uses to find WebKit. This release is packed with the fixed publisher, so update from Orchard. The bundles on GitHub were never affected.

## v0.1.1 (2026-12-06)

Forms and copying on web pages work as they should.

- **Tab moves between a form's fields.** Tab and Shift+Tab never reached the page before, so moving through a form meant clicking each field.
- **Ctrl+C copies from pages.** Selected text on a page now goes to the clipboard, ready to paste in other apps.

## v0.1.0 (2026-12-06)

The first release of Michi, a light web browser for Linux built on WPE WebKit.

- **Install from Orchard or a bundle.** Michi is listed on Orchard, and each release carries a Flatpak bundle you can install with `flatpak install --user michi-0.1.0-x86_64.flatpak`. It needs a Wayland desktop and a GPU with Vulkan drivers, and runs on x86_64 only for now.
- **Light on resources.** Tabs you haven't looked at in a while are put away and reload when you return, hidden tabs slow their timers, and extensions sleep when they have nothing to do.
- **Ad and tracker blocking built in,** with the lists uBlock Origin Lite uses, plus optional lists for malware, cookie notices and annoyances.
- **Extensions from Firefox Add-ons,** each allowed only on the sites you choose.
- **Tabs on the left,** with pinned tabs, drag to reorder, and a list that folds away. Tabs left alone for a day move to History, ready to come back as they were.
- **History that follows your tabs,** searchable by title, address and the text of pages you read, kept on your device and gone after 90 days.
- **Bookmarks with tags** rather than folders, with import and export of bookmarks files from other browsers.
- **Privacy and site data beside the page,** from the padlock: the connection, what was blocked, and what the site stores.
