# Changelog

Each release's section becomes its notes on GitHub, so write it before tagging. The header must read `## vX.Y.Z (YYYY-MM-DD)`.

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
