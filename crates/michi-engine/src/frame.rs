//! A frame WebKit has rendered, and the buffer that holds it.

use std::cell::RefCell;
use std::os::fd::{BorrowedFd, RawFd};
use std::sync::atomic::{AtomicU64, Ordering};

use glib_sys::{GQuark, gpointer};
use gobject_sys::{
    g_object_get_qdata, g_object_ref, g_object_set_qdata_full, g_object_unref,
    g_type_check_instance_is_a, GTypeInstance,
};
use wpe_platform_sys as ffi;

/// One rendered frame of a page.
///
/// Holds a reference to the buffer and its view until dropped. Call
/// [`Frame::rendered`] when the frame is on screen and [`Frame::release`] when
/// the buffer may be reused.
pub struct Frame {
    view: *mut ffi::WPEView,
    buffer: *mut ffi::WPEBuffer,
}

/// A DMA-BUF frame's layout, as needed to import it elsewhere.
#[derive(Debug)]
pub struct DmaBuf<'a> {
    pub width: u32,
    pub height: u32,
    /// DRM fourcc code.
    pub format: u32,
    pub modifier: u64,
    pub planes: Vec<DmaBufPlane<'a>>,
}

#[derive(Debug)]
pub struct DmaBufPlane<'a> {
    pub fd: BorrowedFd<'a>,
    pub offset: u32,
    pub stride: u32,
}

impl Frame {
    /// Wraps a buffer WebKit passed to `render_buffer`, taking new references.
    pub(crate) unsafe fn new(view: *mut ffi::WPEView, buffer: *mut ffi::WPEBuffer) -> Self {
        unsafe {
            g_object_ref(view.cast());
            g_object_ref(buffer.cast());
        }
        Self { view, buffer }
    }

    /// The buffer's identity: a serial number unique to this buffer for the
    /// life of the process, so sinks can key caches (such as imported
    /// `wl_buffer`s) on it. Memory addresses don't work for that, because a new
    /// buffer can be allocated where an old one was.
    ///
    /// When WebKit destroys the buffer, its id is queued for
    /// [`take_destroyed_buffers`].
    pub fn buffer_id(&self) -> u64 {
        unsafe { buffer_serial(self.buffer) }
    }

    pub fn width(&self) -> u32 {
        unsafe { ffi::wpe_buffer_get_width(self.buffer) as u32 }
    }

    pub fn height(&self) -> u32 {
        unsafe { ffi::wpe_buffer_get_height(self.buffer) as u32 }
    }

    /// The frame's DMA-BUF layout, or `None` if WebKit rendered into shared
    /// memory instead (which happens when GPU rendering is unavailable).
    pub fn dmabuf(&self) -> Option<DmaBuf<'_>> {
        let is_dmabuf = unsafe {
            g_type_check_instance_is_a(
                self.buffer as *mut GTypeInstance,
                ffi::wpe_buffer_dma_buf_get_type(),
            ) != 0
        };
        if !is_dmabuf {
            return None;
        }
        let buffer = self.buffer as *mut ffi::WPEBufferDMABuf;
        unsafe {
            let n_planes = ffi::wpe_buffer_dma_buf_get_n_planes(buffer);
            let planes = (0..n_planes)
                .map(|plane| {
                    let fd: RawFd = ffi::wpe_buffer_dma_buf_get_fd(buffer, plane);
                    DmaBufPlane {
                        // The buffer owns the fd and outlives this borrow.
                        fd: BorrowedFd::borrow_raw(fd),
                        offset: ffi::wpe_buffer_dma_buf_get_offset(buffer, plane),
                        stride: ffi::wpe_buffer_dma_buf_get_stride(buffer, plane),
                    }
                })
                .collect();
            Some(DmaBuf {
                width: self.width(),
                height: self.height(),
                format: ffi::wpe_buffer_dma_buf_get_format(buffer),
                modifier: ffi::wpe_buffer_dma_buf_get_modifier(buffer),
                planes,
            })
        }
    }

    /// Tells WebKit the frame is on screen, so it can start the next one.
    pub fn rendered(&self) {
        unsafe { ffi::wpe_view_buffer_rendered(self.view, self.buffer) }
        crate::wake();
    }

    /// Tells WebKit nothing reads from the buffer any more, so it can reuse it.
    pub fn release(self) {
        unsafe { ffi::wpe_view_buffer_released(self.view, self.buffer) }
        crate::wake();
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe {
            g_object_unref(self.buffer.cast());
            g_object_unref(self.view.cast());
        }
    }
}

thread_local! {
    static DESTROYED: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// Ids of buffers WebKit has destroyed since the last call. Sinks free
/// whatever they cached for them.
pub fn take_destroyed_buffers() -> Vec<u64> {
    DESTROYED.with(|destroyed| std::mem::take(&mut *destroyed.borrow_mut()))
}

fn serial_quark() -> GQuark {
    unsafe { glib_sys::g_quark_from_static_string(c"michi-buffer-serial".as_ptr()) }
}

unsafe fn buffer_serial(buffer: *mut ffi::WPEBuffer) -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    unsafe extern "C" fn destroyed(data: gpointer) {
        let serial = data as u64;
        DESTROYED.with(|destroyed| destroyed.borrow_mut().push(serial));
    }
    unsafe {
        let existing = g_object_get_qdata(buffer.cast(), serial_quark()) as u64;
        if existing != 0 {
            return existing;
        }
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        g_object_set_qdata_full(buffer.cast(), serial_quark(), serial as gpointer, Some(destroyed));
        serial
    }
}
