//! Presents page frames on a Wayland subsurface.
//!
//! GPUI (through gpui-fast's window composition) owns the subsurface and
//! places it between its base layer and its overlays. This module shares
//! GPUI's Wayland connection, imports each DMA-BUF frame as a `wl_buffer`
//! through `zwp_linux_dmabuf_v1`, and attaches it. The compositor then shows
//! the page directly, with no copy through GPUI's renderer.
//!
//! A compositor that can't import a buffer made with `create_immed` may cut
//! the connection, taking Michi with it. So each kind of buffer, a format
//! and modifier, is checked once first: against the list the compositor
//! sends, then with `create`, which can answer no.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::time::Instant;

use anyhow::{Context, Result};
use michi_engine::{DmaBuf, Frame};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_callback, wl_registry, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1};

pub struct Presenter {
    queue: EventQueue<State>,
    state: State,
}

/// The modifier of a buffer whose layout the driver doesn't say.
const IMPLICIT: u64 = 0x00ff_ffff_ffff_ffff;

thread_local! {
    /// Whether the compositor takes each kind of buffer tried, so each is
    /// checked, and a refusal said, only once.
    static CHECKED: RefCell<HashMap<(u32, u64), bool>> = RefCell::default();
    /// Each presenter's list of buffers WebKit has destroyed, which any
    /// presenter may have imported.
    static INBOXES: RefCell<Vec<Weak<RefCell<Vec<u64>>>>> = const { RefCell::new(Vec::new()) };
}

/// Hands the buffers WebKit has destroyed to every presenter, so each frees
/// what it imported for them.
fn share_destroyed_buffers() {
    let destroyed = michi_engine::take_destroyed_buffers();
    if destroyed.is_empty() {
        return;
    }
    INBOXES.with(|inboxes| {
        inboxes.borrow_mut().retain(|inbox| match inbox.upgrade() {
            Some(inbox) => {
                inbox.borrow_mut().extend(&destroyed);
                true
            }
            None => false,
        });
    });
}

struct State {
    conn: Connection,
    qh: QueueHandle<State>,
    dmabuf: zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    /// The formats and modifiers the compositor says it imports.
    formats: HashSet<(u32, u64)>,
    surface: Option<wl_surface::WlSurface>,
    /// Imported buffers, keyed by WebKit's buffer identity.
    buffers: HashMap<u64, (wl_buffer::WlBuffer, u32, u32)>,
    /// Frames attached to the surface that the compositor may still read.
    in_flight: HashMap<u64, Frame>,
    /// The newest frame, kept until there is a surface to show it on.
    waiting: Option<Frame>,
    /// The frames whose frame callback the compositor hasn't answered yet:
    /// the callback's own number, and the frame's buffer.
    awaiting: Vec<(u64, u64)>,
    next_callback: u64,
    /// Buffers WebKit has destroyed, whose imports this presenter frees.
    destroyed: Rc<RefCell<Vec<u64>>>,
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
        let (globals, mut queue) = registry_queue_init::<State>(&conn).context("couldn't read Wayland globals")?;
        let qh = queue.handle();
        let dmabuf = globals
            .bind::<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, _, _>(&qh, 3..=3, ())
            .context("the compositor doesn't support linux-dmabuf")?;
        let destroyed = Rc::new(RefCell::new(Vec::new()));
        INBOXES.with(|inboxes| inboxes.borrow_mut().push(Rc::downgrade(&destroyed)));
        let mut state = State {
            conn,
            qh,
            dmabuf,
            formats: HashSet::new(),
            surface: None,
            buffers: HashMap::new(),
            in_flight: HashMap::new(),
            waiting: None,
            awaiting: Vec::new(),
            next_callback: 0,
            destroyed,
            hidden: false,
            presented: 0,
            since: Instant::now(),
        };
        queue.roundtrip(&mut state).context("couldn't read the compositor's formats")?;
        Ok(Self { queue, state })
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
            // Presented outside a GLib dispatch: have the pump wait for its
            // frame callback.
            michi_engine::wake();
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
        // An empty surface gets no frame callbacks: frames still waiting
        // for one count as shown, or their pages would stop drawing.
        self.state.finish_awaiting();
        let Some(surface) = &self.state.surface else { return };
        surface.attach(None, 0, 0);
        surface.commit();
        if let Err(error) = self.state.conn.flush() {
            log::warn!("Wayland flush failed: {error}");
        }
    }

    /// Applies the surface's new size to the frame already on it, for a page
    /// that can't draw a new frame yet, such as one waiting in `alert()`.
    pub fn apply_size(&mut self) {
        let Some(surface) = &self.state.surface else { return };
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

    /// The Wayland connection, to wait on while a frame callback is due.
    pub fn connection(&self) -> Connection {
        self.state.conn.clone()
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
            self.clear();
        } else if let Some(frame) = state.waiting.take() {
            // Already taken as shown; it only needs attaching.
            let Some(surface) = state.surface.clone() else {
                frame.release();
                return;
            };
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

    /// Lets go of a frame kept while hidden, such as a closed popup's last,
    /// so the next page shown doesn't flash it.
    pub fn forget_waiting(&mut self) {
        if let Some(frame) = self.state.waiting.take() {
            frame.release();
        }
    }
}

impl State {
    /// Counts every frame still waiting for a frame callback as shown.
    fn finish_awaiting(&mut self) {
        for (_, buffer) in std::mem::take(&mut self.awaiting) {
            if let Some(frame) = self.in_flight.get(&buffer) {
                frame.rendered();
            }
        }
    }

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
        self.next_callback += 1;
        surface.frame(&self.qh, self.next_callback);
        self.awaiting.push((self.next_callback, id));
        surface.commit();
        if let Err(error) = self.conn.flush() {
            log::warn!("Wayland flush failed: {error}");
        }
        self.presented += 1;
        let elapsed = self.since.elapsed();
        if elapsed.as_secs() >= 2 {
            log::debug!("{:.0} frames/s", self.presented as f64 / elapsed.as_secs_f64());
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
        share_destroyed_buffers();
        for id in std::mem::take(&mut *self.destroyed.borrow_mut()) {
            if let Some((buffer, ..)) = self.buffers.remove(&id) {
                buffer.destroy();
            }
        }
        let (width, height) = (frame.width(), frame.height());
        if let Some((buffer, w, h)) = self.buffers.get(&frame.buffer_id())
            && (*w, *h) == (width, height)
        {
            return Some(buffer.clone());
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
        if !self.accepts(&dmabuf) {
            return None;
        }
        let params = self.dmabuf.create_params(&self.qh, ());
        add_planes(&params, &dmabuf);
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

impl State {
    /// Whether the compositor takes buffers of this kind, saying so in the
    /// window the first time it doesn't.
    fn accepts(&self, dmabuf: &DmaBuf<'_>) -> bool {
        let kind = (dmabuf.format, dmabuf.modifier);
        if let Some(accepted) = CHECKED.with(|checked| checked.borrow().get(&kind).copied()) {
            return accepted;
        }
        // Not every compositor lists the implicit modifier it takes, so for
        // that one the format will do.
        let listed = self.formats.contains(&kind)
            || dmabuf.modifier == IMPLICIT && self.formats.iter().any(|(format, _)| *format == dmabuf.format);
        let accepted = listed && self.try_import(dmabuf);
        CHECKED.with(|checked| checked.borrow_mut().insert(kind, accepted));
        let format: String = dmabuf.format.to_le_bytes().iter().map(|&b| b as char).collect();
        let kind = format!("{format}, modifier {:#x}", dmabuf.modifier);
        if accepted {
            log::info!("page frames are {kind}");
        } else {
            log::error!("the compositor doesn't take page frames: {kind}, listed: {listed}");
            crate::store::tell(format!(
                "Michi can't show pages: your desktop doesn't accept the frames WebKit draws ({kind}). Please report this at github.com/Letdown2491/michi/issues."
            ));
        }
        accepted
    }

    /// Asks the compositor to import a buffer in a way it can refuse, on a
    /// queue of its own so the answer can be waited for.
    fn try_import(&self, dmabuf: &DmaBuf<'_>) -> bool {
        let mut queue = self.conn.new_event_queue::<Probe>();
        let params = self.dmabuf.create_params(&queue.handle(), ());
        add_planes(&params, dmabuf);
        params.create(
            dmabuf.width as i32,
            dmabuf.height as i32,
            dmabuf.format,
            zwp_linux_buffer_params_v1::Flags::empty(),
        );
        let mut probe = Probe(None);
        if let Err(error) = queue.roundtrip(&mut probe) {
            log::warn!("couldn't check a page buffer: {error}");
        }
        params.destroy();
        let _ = self.conn.flush();
        probe.0 == Some(true)
    }
}

fn add_planes(params: &zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, dmabuf: &DmaBuf<'_>) {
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
}

/// The compositor's answer to one trial import.
struct Probe(Option<bool>);

impl Dispatch<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, ()> for Probe {
    fn event(
        probe: &mut Self,
        _: &zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1,
        event: zwp_linux_buffer_params_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_linux_buffer_params_v1::Event::Created { buffer } => {
                buffer.destroy();
                probe.0 = Some(true);
            }
            zwp_linux_buffer_params_v1::Event::Failed => probe.0 = Some(false),
            _ => {}
        }
    }

    wayland_client::event_created_child!(Probe, zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, [
        zwp_linux_buffer_params_v1::EVT_CREATED_OPCODE => (wl_buffer::WlBuffer, ()),
    ]);
}

impl Dispatch<wl_buffer::WlBuffer, ()> for Probe {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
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

impl Dispatch<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
        event: zwp_linux_dmabuf_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_linux_dmabuf_v1::Event::Modifier { format, modifier_hi, modifier_lo } = event {
            state.formats.insert((format, u64::from(modifier_hi) << 32 | u64::from(modifier_lo)));
        }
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
        if let wl_buffer::Event::Release = event
            && let Some(frame) = state.in_flight.remove(id)
        {
            // Replaced before it was shown, so no frame callback will come
            // for it: WebKit needs to hear it was rendered before released.
            let before = state.awaiting.len();
            state.awaiting.retain(|(_, buffer)| buffer != id);
            if state.awaiting.len() != before {
                frame.rendered();
            }
            frame.release();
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
            // Not if hiding the surface, or a release, already counted it.
            let Some(at) = state.awaiting.iter().position(|(callback, _)| callback == id) else { return };
            let (_, buffer) = state.awaiting.remove(at);
            if let Some(frame) = state.in_flight.get(&buffer) {
                frame.rendered();
            }
        }
    }
}
