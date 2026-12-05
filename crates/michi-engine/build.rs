fn main() {
    // wpe-platform-sys covers the core WPEPlatform library. The headless
    // platform, which Michi borrows its EGL display and DRM device from, is a
    // separate library with no Rust bindings, so link it here.
    pkg_config::probe_library("wpe-platform-headless-2.0").expect("wpe-platform-headless-2.0 not found");
}
