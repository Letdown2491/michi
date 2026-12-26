//! Raises Michi's window with the token the app that opened a link was
//! given. GPUI can only ask for a token with Michi's own last click, which
//! a compositor won't honour while another app has focus.

use anyhow::{Context as _, Result};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1;

struct State;

/// # Safety
/// `display` must be GPUI's live `wl_display`, and `surface` a live
/// `wl_surface` on it.
pub unsafe fn activate(display: *mut std::ffi::c_void, surface: *mut std::ffi::c_void, token: String) -> Result<()> {
    let backend = unsafe { Backend::from_foreign_display(display.cast()) };
    let conn = Connection::from_backend(backend);
    let (globals, queue) = registry_queue_init::<State>(&conn).context("couldn't read Wayland globals")?;
    let activation = globals
        .bind::<xdg_activation_v1::XdgActivationV1, _, _>(&queue.handle(), 1..=1, ())
        .context("the compositor has no xdg-activation")?;
    let id = unsafe { ObjectId::from_ptr(wl_surface::WlSurface::interface(), surface.cast()) }
        .context("invalid wl_surface")?;
    activation.activate(token, &wl_surface::WlSurface::from_id(&conn, id)?);
    activation.destroy();
    conn.flush().context("couldn't reach the compositor")
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_activation_v1::XdgActivationV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &xdg_activation_v1::XdgActivationV1,
        _: xdg_activation_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
