//! "Press Esc to exit full screen", over a page that covers the window.
//!
//! While a page covers the whole window, the compositor asks Michi's own
//! surface for no frames, so GPUI can't draw anything over it. The notice is
//! drawn here instead, into shared memory, and shown on a surface of its own
//! above the page. Its surface is mapped in the frame that hides Michi's
//! controls, and can be taken away at any time, which needs no frame.

use std::io::Write;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};

use anyhow::{Context, Result, bail};
use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache};
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_registry, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

use crate::theme::{FONT, POPOVER, POPOVER_LINE, TEXT_STRONG};

/// The height of the strip the notice sits in, in logical pixels.
pub const STRIP_HEIGHT: f32 = 76.;
const TOP: f32 = 24.;
const TEXT_SIZE: f32 = 14.;
const LINE_HEIGHT: f32 = 20.;
const PAD_X: f32 = 18.;
const PAD_Y: f32 = 10.;
const RADIUS: f32 = 10.;

/// A notice drawn into pixels, ready for a `wl_shm` buffer.
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    /// Premultiplied ARGB, as `wl_shm`'s ARGB8888 wants it in memory.
    pub data: Vec<u8>,
}

/// Draws `text` in a rounded box, centred in a transparent strip as wide as
/// the window. `width` is the window's width in logical pixels.
pub fn draw(text: &str, width: f32, scale: f32) -> Pixels {
    let (w, h) = ((width * scale).round().max(1.) as u32, (STRIP_HEIGHT * scale).round() as u32);
    let mut data = vec![0u8; (w * h * 4) as usize];

    let mut fonts = FontSystem::new();
    let mut cache = SwashCache::new();
    let mut buffer = Buffer::new(&mut fonts, Metrics::new(TEXT_SIZE * scale, LINE_HEIGHT * scale));
    buffer.set_size(None, None);
    buffer.set_text(text, &Attrs::new().family(Family::Name(FONT)), Shaping::Advanced, None);
    buffer.shape_until_scroll(&mut fonts, false);
    let text_width = buffer.layout_runs().map(|run| run.line_w).fold(0., f32::max);

    let box_w = (text_width + 2. * PAD_X * scale).min(w as f32);
    let box_h = (LINE_HEIGHT + 2. * PAD_Y) * scale;
    let box_x = ((w as f32 - box_w) / 2.).floor();
    let box_y = (TOP * scale).round();
    let fill = rgb(POPOVER);
    let line = rgb(POPOVER_LINE);
    let radius = RADIUS * scale;
    for y in 0..h {
        for x in 0..w {
            // How far inside the rounded box the pixel's centre is.
            let inside = rounded_box_depth(x as f32 + 0.5 - box_x, y as f32 + 0.5 - box_y, box_w, box_h, radius);
            let coverage = inside.clamp(0., 1.);
            if coverage <= 0. {
                continue;
            }
            // A border a pixel wide, then the fill.
            let border = (1. - (inside - scale).clamp(0., 1.)).clamp(0., 1.);
            let color = mix(fill, line, border);
            blend(&mut data, w, x, y, color, 0.94 * coverage);
        }
    }

    let (ox, oy) = (box_x + PAD_X * scale, box_y + PAD_Y * scale);
    let ink = rgb(TEXT_STRONG);
    buffer.draw(&mut fonts, &mut cache, Color::rgb(ink.0, ink.1, ink.2), |x, y, gw, gh, color| {
        let alpha = color.a() as f32 / 255.;
        for dy in 0..gh as i32 {
            for dx in 0..gw as i32 {
                let (px, py) = (ox as i32 + x + dx, oy as i32 + y + dy);
                if px >= 0 && py >= 0 && (px as u32) < w && (py as u32) < h {
                    blend(&mut data, w, px as u32, py as u32, (color.r(), color.g(), color.b()), alpha);
                }
            }
        }
    });
    Pixels { width: w, height: h, data }
}

/// How deep a point lies inside a rounded box, in pixels; negative outside.
fn rounded_box_depth(x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let (cx, cy) = (x - w / 2., y - h / 2.);
    let (qx, qy) = (cx.abs() - (w / 2. - r), cy.abs() - (h / 2. - r));
    let outside = (qx.max(0.).powi(2) + qy.max(0.).powi(2)).sqrt() + qx.max(qy).min(0.) - r;
    -outside
}

fn rgb(color: u32) -> (u8, u8, u8) {
    ((color >> 16) as u8, (color >> 8) as u8, color as u8)
}

fn mix(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

/// Paints a colour over a pixel, premultiplied, in BGRA byte order.
fn blend(data: &mut [u8], width: u32, x: u32, y: u32, (r, g, b): (u8, u8, u8), alpha: f32) {
    let i = ((y * width + x) * 4) as usize;
    let keep = 1. - alpha;
    for (offset, channel) in [(0, b), (1, g), (2, r)] {
        data[i + offset] = (channel as f32 * alpha + data[i + offset] as f32 * keep).round() as u8;
    }
    data[i + 3] = (255. * alpha + data[i + 3] as f32 * keep).round() as u8;
}

/// Shows pixels on a `wl_surface` GPUI made for Michi.
pub struct NoticeSurface {
    queue: EventQueue<State>,
    state: State,
}

struct State {
    conn: Connection,
    qh: QueueHandle<State>,
    shm: wl_shm::WlShm,
    surface: wl_surface::WlSurface,
    buffer: Option<wl_buffer::WlBuffer>,
}

impl NoticeSurface {
    /// # Safety
    /// `display` must be GPUI's live `wl_display`, and `surface` a live
    /// `wl_surface` on it.
    pub unsafe fn new(display: *mut std::ffi::c_void, surface: *mut std::ffi::c_void) -> Result<Self> {
        let backend = unsafe { Backend::from_foreign_display(display.cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, queue) = registry_queue_init::<State>(&conn).context("couldn't read Wayland globals")?;
        let qh = queue.handle();
        let shm = globals.bind::<wl_shm::WlShm, _, _>(&qh, 1..=1, ()).context("the compositor has no wl_shm")?;
        let id = unsafe { ObjectId::from_ptr(wl_surface::WlSurface::interface(), surface.cast()) }
            .context("invalid wl_surface")?;
        let surface = wl_surface::WlSurface::from_id(&conn, id)?;
        Ok(Self { queue, state: State { conn, qh, shm, surface, buffer: None } })
    }

    /// Puts the pixels on the surface. It shows them as soon as it's mapped.
    pub fn show(&mut self, pixels: &Pixels) -> Result<()> {
        self.queue.dispatch_pending(&mut self.state).ok();
        let size = pixels.data.len();
        let name = c"michi-notice";
        let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            bail!("couldn't make memory for the notice: {}", std::io::Error::last_os_error());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut file = std::fs::File::from(fd);
        file.write_all(&pixels.data)?;
        let state = &mut self.state;
        let pool = state.shm.create_pool(file.as_fd(), size as i32, &state.qh, ());
        let buffer = pool.create_buffer(
            0,
            pixels.width as i32,
            pixels.height as i32,
            pixels.width as i32 * 4,
            wl_shm::Format::Argb8888,
            &state.qh,
            (),
        );
        pool.destroy();
        state.surface.attach(Some(&buffer), 0, 0);
        state.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        state.surface.commit();
        if let Some(old) = state.buffer.replace(buffer) {
            old.destroy();
        }
        state.conn.flush().ok();
        Ok(())
    }

    /// Takes the pixels away and frees them.
    pub fn clear(&mut self) {
        let state = &mut self.state;
        let Some(buffer) = state.buffer.take() else { return };
        state.surface.attach(None, 0, 0);
        state.surface.commit();
        buffer.destroy();
        state.conn.flush().ok();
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

macro_rules! ignore_events {
    ($($proxy:ty),*) => {$(
        impl Dispatch<$proxy, ()> for State {
            fn event(_: &mut Self, _: &$proxy, _: <$proxy as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_a_box_with_text() {
        let pixels = draw("Press Esc to exit full screen", 800., 2.);
        assert_eq!((pixels.width, pixels.height), (1600, (STRIP_HEIGHT * 2.) as u32));
        let alpha = |x: u32, y: u32| pixels.data[((y * pixels.width + x) * 4 + 3) as usize];
        // The corners of the strip stay clear, the box's middle is filled.
        assert_eq!(alpha(0, 0), 0);
        assert_eq!(alpha(1599, 151), 0);
        let middle_y = ((TOP + PAD_Y + LINE_HEIGHT / 2.) * 2.) as u32;
        assert!(alpha(800, middle_y) > 200);
        // Some pixels in the box are text, lighter than the fill.
        let row = (middle_y * pixels.width * 4) as usize;
        let light = (0..1600).filter(|x| pixels.data[row + x * 4 + 2] > 0xa0).count();
        assert!(light > 10, "no text drawn");
    }
}
