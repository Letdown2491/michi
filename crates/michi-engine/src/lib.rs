//! Michi's integration with WPE WebKit.
//!
//! WPE's WPEPlatform API lets an embedder supply the "display" that web pages
//! render to. This crate registers Michi's own display, toplevel and view
//! classes. WebKit renders each page in its web process and hands every
//! finished frame to the view as a buffer, usually a DMA-BUF; the view passes
//! it to a [`FrameSink`], which presents it (for example, on a Wayland
//! subsurface) and reports back when it is shown and when it can be reused.
//!
//! Everything here runs on the thread that owns GLib's default main context,
//! which must be iterated for WebKit to make progress.

mod appearance;
mod clipboard;
mod content;
mod crash;
mod desktop;
mod context_menu;
mod downloads;
mod frame;
mod platform;
mod favicon;
mod find;
mod https;
mod privacy;
mod filters;
mod page;
mod permissions;
mod profile;
mod site_data;
pub mod rules;

pub use frame::{DmaBuf, DmaBufPlane, Frame, take_destroyed_buffers};
pub use page::{Button, Modifiers, NewPage, Page, ScrollDelta, Security};
pub use platform::Engine;
pub use appearance::webkit_version;
pub use content::{PageScript, Reply, Served};
pub use context_menu::{Edit, MenuTarget};
pub use downloads::DownloadEvent;
pub use favicon::Icon;
pub use filters::{ContentFilter, FilterStore};
pub use privacy::{ClearData, CookiePolicy, forget_site_data};
pub use permissions::{Permission, PermissionRequest};
pub use profile::Profile;
pub use site_data::SiteData;

pub(crate) use https::host as host_of;


/// Wakes GLib's main context.
///
/// Michi polls GLib's file descriptors on a helper thread while GPUI's thread
/// owns the context. Work queued on the owning thread outside a dispatch (by
/// calling into WebKit from an input handler, say) doesn't wake that poll by
/// itself, so every such call ends with this.
pub fn wake() {
    unsafe { glib_sys::g_main_context_wakeup(std::ptr::null_mut()) }
}

/// Receives the frames a page renders.
pub trait FrameSink {
    /// Called for each new frame. The sink must call [`Frame::rendered`] once
    /// the frame is on screen, and [`Frame::release`] once the compositor no
    /// longer reads from it; WebKit stalls until it gets both.
    fn frame(&mut self, frame: Frame);
}
