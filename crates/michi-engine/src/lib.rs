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

mod frame;
mod platform;
mod page;

pub use frame::{DmaBuf, DmaBufPlane, Frame};
pub use page::{Button, Modifiers, Page, ScrollDelta};
pub use platform::Engine;

/// Receives the frames a page renders.
pub trait FrameSink {
    /// Called for each new frame. The sink must call [`Frame::rendered`] once
    /// the frame is on screen, and [`Frame::release`] once the compositor no
    /// longer reads from it; WebKit stalls until it gets both.
    fn frame(&mut self, frame: Frame);
}
