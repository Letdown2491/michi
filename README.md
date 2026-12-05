# Michi

A Linux web browser written in Rust, with a GPUI interface and the WPE WebKit engine. See `PLAN.md` for the goals, decisions and milestones.

## Running it

Development happens in a podman container, because Fedora doesn't package WPE WebKit. The container uses your Rust toolchain from `~/.cargo` and `~/.rustup`, and your Wayland session and GPU.

```sh
dev/michi-dev build                                 # build the container image (once)
dev/michi-dev cargo run -p michi -- https://example.org
dev/michi-dev                                       # a shell inside the container
```

The engine can also be tested on its own, without a window. This loads a page and logs the frames WebKit renders:

```sh
dev/michi-dev cargo run -p michi-engine --example frames -- https://example.org
```

## Layout

- `crates/michi-engine`: the WPE WebKit integration. It registers Michi's WPEPlatform classes and hands rendered frames to the app.
- `crates/michi`: the browser itself, built on GPUI.
- `dev/`: the development container, the pre-push checks, and `notices.py`, which writes the third-party notices.

## Licence

Michi is MIT licensed, and nothing in it may be GPL. The crates it's built with, their licences and their notices are in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md). Where a crate offers a choice, Michi takes the licence named there: self_cell, for one, is offered as Apache-2.0 or GPL-2.0, and Michi takes Apache-2.0. To bring the file up to date after changing dependencies:

```sh
dev/michi-dev cargo metadata --format-version 1 --locked --filter-platform x86_64-unknown-linux-gnu > /tmp/meta.json
python3 -I dev/notices.py /tmp/meta.json > THIRD-PARTY-NOTICES.md
```

The script stops if a crate can only be had under a licence Michi doesn't accept.
