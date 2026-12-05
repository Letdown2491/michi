//! Presents page frames on a Wayland subsurface.
//!
//! GPUI (through gpui-fast's window composition) owns the subsurface and
//! places it between its base layer and its overlays. This module shares
//! GPUI's Wayland connection, imports each DMA-BUF frame as a `wl_buffer`
//! through `zwp_linux_dmabuf_v1`, and attaches it. The compositor then shows
//! the page directly, with no copy through GPUI's renderer.

use std::collections::HashMap;
use std::time::Instant;

use anyhow::{Context, Result};
use michi_engine::Frame;
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{wl_buffer, wl_callback, wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1,
};

pub struct Presenter {
    queue: EventQueue<State>,
    state: State,
}

struct State {
    conn: Connection,
    qh: QueueHandle<State>,
    dmabuf: zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    surface: Option<wl_surface::WlSurface>,
    /// Imported buffers, keyed by WebKit's buffer identity.
    buffers: HashMap<u64, (wl_buffer::WlBuffer, u32, u32)>,
    /// Frames attached to the surface that the compositor may still read.
    in_flight: HashMap<u64, Frame>,
    /// The newest frame, kept until there is a surface to show it on.
    waiting: Option<Frame>,
    /// The frames whose frame callback the compositor hasn't answered yet.
    awaiting: Vec<u64>,
    /// Whether the surface is hidden. A hidden surface gets no frame
    /// callbacks, so frames are taken as shown and the newest kept.
    hidden: bool,
    /// Frames presented since `since`, for the frame-rate log.
    presented: u32,
    since: Instant,
}

impl Presenter {
    /// Connects to the Wayland display GPUI is using.
    ///
    /// # Safety
    /// `display` must be GPUI's live `wl_display` pointer.
    pub unsafe fn new(display: *mut std::ffi::c_void) -> Result<Self> {
        let backend = unsafe { Backend::from_foreign_display(display.cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, queue) =
            registry_queue_init::<State>(&conn).context("couldn't read Wayland globals")?;
        let qh = queue.handle();
        let dmabuf = globals
            .bind::<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, _, _>(&qh, 3..=4, ())
            .context("the compositor doesn't support linux-dmabuf")?;
        Ok(Self {
            queue,
            state: State {
                conn,
                qh,
                dmabuf,
                surface: None,
                buffers: HashMap::new(),
                in_flight: HashMap::new(),
                waiting: None,
                awaiting: Vec::new(),
                hidden: false,
                presented: 0,
                since: Instant::now(),
            },
        })
    }

    /// Starts presenting on the `wl_surface` GPUI created for the page.
    ///
    /// # Safety
    /// `surface` must be a live `wl_surface` proxy on the same display.
    pub unsafe fn set_surface(&mut self, surface: *mut std::ffi::c_void) -> Result<()> {
        let id = unsafe { ObjectId::from_ptr(wl_surface::WlSurface::interface(), surface.cast()) }
            .context("invalid wl_surface")?;
        let surface = wl_surface::WlSurface::from_id(&self.state.conn, id)?;
        self.state.surface = Some(surface);
        if let Some(frame) = self.state.waiting.take() {
            self.state.present(frame);
        }
        Ok(())
    }

    /// Handles buffer releases and frame callbacks. Call after GPUI's event
    /// loop has read from the Wayland socket.
    pub fn dispatch(&mut self) {
        if let Err(error) = self.queue.dispatch_pending(&mut self.state) {
            log::warn!("Wayland dispatch failed: {error}");
        }
    }

    pub fn present(&mut self, frame: Frame) {
        self.state.present(frame);
    }

    /// Shows nothing on the page's surface, for tabs that aren't web pages.
    /// The next frame presented shows again.
    pub fn clear(&mut self) {
        let Some(surface) = &self.state.surface else { return };
        surface.attach(None, 0, 0);
        surface.commit();
        if let Err(error) = self.state.conn.flush() {
            log::warn!("Wayland flush failed: {error}");
        }
    }

    /// Whether a frame is waiting for the compositor's frame callback, which
    /// only arrives through [`Presenter::dispatch`].
    pub fn awaiting_compositor(&self) -> bool {
        !self.state.awaiting.is_empty()
    }

    /// Call as the surface hides or shows. While it's hidden, WebKit is told
    /// each frame is shown, as the compositor won't say so, and the newest
    /// frame shows as the surface does.
    pub fn set_hidden(&mut self, hidden: bool) {
        let state = &mut self.state;
        if state.hidden == hidden {
            return;
        }
        state.hidden = hidden;
        if hidden {
            for id in std::mem::take(&mut state.awaiting) {
                if let Some(frame) = state.in_flight.get(&id) {
                    frame.rendered();
                }
            }
            self.clear();
        } else if let Some(frame) = state.waiting.take() {
            // Already taken as shown; it only needs attaching.
            let Some(surface) = state.surface.clone() else { return };
            let Some(buffer) = state.import(&frame) else {
                frame.release();
                return;
            };
            surface.attach(Some(&buffer), 0, 0);
            surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
            surface.commit();
            if let Err(error) = state.conn.flush() {
                log::warn!("Wayland flush failed: {error}");
            }
            if let Some(stale) = state.in_flight.insert(frame.buffer_id(), frame) {
                drop(stale);
            }
        }
    }
}

impl State {
    pub fn present(&mut self, frame: Frame) {
        if self.hidden {
            frame.rendered();
            if let Some(old) = self.waiting.replace(frame) {
                old.release();
            }
            return;
        }
        let Some(surface) = self.surface.clone() else {
            // Not on screen yet. Keep only the newest frame; acknowledge any
            // older one so WebKit keeps going.
            if let Some(old) = self.waiting.replace(frame) {
                old.rendered();
                old.release();
            }
            return;
        };
        let Some(buffer) = self.import(&frame) else {
            frame.rendered();
            frame.release();
            return;
        };
        let id = frame.buffer_id();
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        surface.frame(&self.qh, id);
        self.awaiting.push(id);
        surface.commit();
        if let Err(error) = self.conn.flush() {
            log::warn!("Wayland flush failed: {error}");
        }
        self.presented += 1;
        let elapsed = self.since.elapsed();
        if elapsed.as_secs() >= 2 {
            log::info!("{:.0} frames/s", self.presented as f64 / elapsed.as_secs_f64());
            self.presented = 0;
            self.since = Instant::now();
        }
        if let Some(stale) = self.in_flight.insert(id, frame) {
            // WebKit reused a buffer we hadn't seen released; drop our hold.
            drop(stale);
        }
    }

    fn import(&mut self, frame: &Frame) -> Option<wl_buffer::WlBuffer> {
        // Free what we imported for buffers WebKit has since destroyed.
        for id in michi_engine::take_destroyed_buffers() {
            if let Some((buffer, ..)) = self.buffers.remove(&id) {
                buffer.destroy();
            }
        }
        let (width, height) = (frame.width(), frame.height());
        if let Some((buffer, w, h)) = self.buffers.get(&frame.buffer_id()) {
            if (*w, *h) == (width, height) {
                return Some(buffer.clone());
            }
        }
        let Some(dmabuf) = frame.dmabuf() else {
            log::error!("WebKit rendered into shared memory, which Michi can't present yet");
            return None;
        };
        log::debug!(
            "importing buffer #{}: {}x{} {} modifier {:#x}, {} plane(s), {} cached",
            frame.buffer_id(),
            width,
            height,
            dmabuf.format.to_le_bytes().iter().map(|&b| b as char).collect::<String>(),
            dmabuf.modifier,
            dmabuf.planes.len(),
            self.buffers.len(),
        );
        let params = self.dmabuf.create_params(&self.qh, ());
        for (index, plane) in dmabuf.planes.iter().enumerate() {
            params.add(
                plane.fd,
                index as u32,
                plane.offset,
                plane.stride,
                (dmabuf.modifier >> 32) as u32,
                dmabuf.modifier as u32,
            );
        }
        let buffer = params.create_immed(
            width as i32,
            height as i32,
            dmabuf.format,
            zwp_linux_buffer_params_v1::Flags::empty(),
            &self.qh,
            frame.buffer_id(),
        );
        params.destroy();
        if let Some((old, ..)) = self.buffers.insert(frame.buffer_id(), (buffer.clone(), width, height)) {
            old.destroy();
        }
        Some(buffer)
    }
}

/// Hands a page's frames to a shared presenter.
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

impl Dispatch<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
        _: zwp_linux_dmabuf_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1,
        event: zwp_linux_buffer_params_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_linux_buffer_params_v1::Event::Failed = event {
            log::error!("the compositor rejected a page buffer");
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, u64> for State {
    fn event(
        state: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            if let Some(frame) = state.in_flight.remove(id) {
                frame.release();
            }
        }
    }
}

impl Dispatch<wl_callback::WlCallback, u64> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            // Not if hiding the surface already counted it as shown.
            let Some(at) = state.awaiting.iter().position(|a| a == id) else { return };
            state.awaiting.remove(at);
            if let Some(frame) = state.in_flight.get(id) {
                frame.rendered();
            }
        }
    }
}
