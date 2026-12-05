# Packaging

Michi ships as a Flatpak with the app ID `io.github.Letdown2491.michi`. The manifest builds on the freedesktop 26.08 runtime, which has no WPE WebKit, so it builds WPE WebKit itself, along with Ruby (only to run WebKit's code generators) and WOFF2.

## What the build needs

One time, on the host:

```
flatpak install -y flathub \
  org.freedesktop.Platform//26.08 \
  org.freedesktop.Sdk//26.08 \
  org.freedesktop.Sdk.Extension.rust-stable//26.08 \
  org.freedesktop.Sdk.Extension.llvm23//26.08 \
  org.flatpak.Builder
```

The build has no network, so the crates come from `vendor/` at the repo root (gitignored, about 1.3 GB). Run `packaging/vendor.sh` once, and again whenever `Cargo.lock` changes.

## Build, install and run

From the repo root:

```
flatpak run --command=flatpak-builder org.flatpak.Builder \
  --user --install --force-clean --jobs=6 \
  --state-dir=.flatpak-builder packaging/build \
  packaging/io.github.Letdown2491.michi.yml

flatpak run io.github.Letdown2491.michi
```

The first build compiles WebKit and takes two to three hours. flatpak-builder keeps finished modules in `.flatpak-builder/`, so later builds only rebuild Michi. With 16 GB of memory or less, keep `--jobs` around 6: each WebKit compile job can take 1 to 2 GB.

Inside the Flatpak, Michi keeps its profile in `~/.var/app/io.github.Letdown2491.michi/data/michi/` rather than `~/.local/share/michi/`.

## Permissions

- `--socket=wayland`, `--device=dri`, `--share=ipc`: Michi's window, drawn with Vulkan.
- `--share=network`: the web.
- `--socket=pulseaudio`: sound from pages.
- `--filesystem=xdg-download`: downloads. A downloads folder set elsewhere in settings can't be reached from the sandbox.
- `--talk-name=org.freedesktop.Notifications`: notifications from sites.

WebKit's sandbox for web processes stays on. Inside Flatpak it works through the Flatpak portal, which needs no extra permission.

## WebKit updates

WPE WebKit is LGPL 2.1, and the Flatpak ships it. Every WebKit security release means updating the `wpewebkit` source's URL and checksum in the manifest and rebuilding.
