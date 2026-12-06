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
  --force-clean --jobs=6 --repo=packaging/repo \
  --state-dir=.flatpak-builder packaging/build \
  packaging/io.github.Letdown2491.michi.yml
flatpak --user remote-add --if-not-exists --no-gpg-verify michi-local packaging/repo
flatpak --user install -y --reinstall michi-local io.github.Letdown2491.michi

flatpak run io.github.Letdown2491.michi
```

Install with your own `flatpak`, as above, rather than flatpak-builder's `--install`: flatpak-builder runs inside its own Flatpak, and the launcher entry it installs points at a `flatpak` that only exists in there, so Michi won't start from the app menu.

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

## Releasing

Releases are built on the developer's machine, because a GitHub runner can't compile WebKit within its six-hour limit, and signed in CI, so the Orchard publisher key never leaves GitHub's secrets.

1. Write the release's section in `CHANGELOG.md` (header `## vX.Y.Z (YYYY-MM-DD)`), add its `<release>` to the metainfo with the same version and date, and update `notes` in `io.github.Letdown2491.michi.publish.toml`. Commit, tag with `git tag -a vX.Y.Z -m "Michi X.Y.Z"`, and push `main` and the tag.
2. Run `packaging/release.sh vX.Y.Z`. It builds the Flatpak from the tagged commit, pushes the image to `ghcr.io/letdown2491/michi`, and leaves a draft release with the notes, a `.flatpak` bundle and the image's `.asset.json`. It needs `gh` to be able to push packages, once: `gh auth refresh -s write:packages`.
3. Run the Sign workflow: `gh workflow run sign.yml -f tag=vX.Y.Z`. It checks the hosted image against the `.asset.json`, signs the listing with the `ORCHARD_NSEC` secret, writes `orchard.txt` to `main`, and publishes the release.

The ghcr package has to be public, because after pushing, `orchard-publish` reads the image back anonymously, as Orchard will. A new package starts private, so the first time, step 2 fails after the push: make the package public at https://github.com/users/Letdown2491/packages/container/michi/settings and run step 2 again.
