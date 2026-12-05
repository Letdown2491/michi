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
- `dev/`: the development container.
