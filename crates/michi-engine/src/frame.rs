//! A frame WebKit has rendered, and the buffer that holds it.

use std::os::fd::{BorrowedFd, RawFd};

use gobject_sys::{g_object_ref, g_object_unref, g_type_check_instance_is_a, GTypeInstance};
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

    /// The buffer's identity, stable for as long as WebKit reuses it. Sinks
    /// can key caches (such as imported `wl_buffer`s) on this.
    pub fn buffer_id(&self) -> usize {
        self.buffer as usize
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
    }

    /// Tells WebKit nothing reads from the buffer any more, so it can reuse it.
    pub fn release(self) {
        unsafe { ffi::wpe_view_buffer_released(self.view, self.buffer) }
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
