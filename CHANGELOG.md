# Changelog

Each release's section becomes its notes on GitHub, so write it before tagging. The header must read `## vX.Y.Z (YYYY-MM-DD)`.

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
