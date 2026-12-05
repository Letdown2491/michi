//! Runs GLib's main loop, which WebKit needs, inside GPUI's event loop.
//!
//! GPUI's thread owns GLib's default context and does all the dispatching.
//! Each iteration it asks GLib which file descriptors to wait on and for how
//! long, hands that to a helper thread that blocks in `poll()`, and awaits the
//! result. Nothing runs while nothing happens.
//!
//! While a frame waits for the compositor's frame callback, the helper
//! thread also waits on the Wayland socket GPUI shares with the presenters,
//! taking part in libwayland's read protocol so it and GPUI can both read.
//! So a page that animates wakes Michi once per frame, not on a timer.

use std::cell::RefCell;
use std::os::fd::AsRawFd;
use std::os::raw::c_int;
use std::rc::Rc;
use std::sync::mpsc;

use glib_sys::{
    GPollFD, g_main_context_acquire, g_main_context_check, g_main_context_default, g_main_context_dispatch,
    g_main_context_prepare, g_main_context_query,
};
use gpui::AsyncApp;
use wayland_client::Connection;

use crate::presenter::Presenter;

struct PollRequest {
    fds: Vec<(c_int, i16)>,
    timeout_ms: c_int,
    /// The connections of presenters waiting for a frame callback.
    wayland: Vec<Connection>,
}

/// Runs forever, calling `after_dispatch` after each GLib dispatch until it
/// returns `false`.
pub async fn run(
    presenters: Vec<Rc<RefCell<Presenter>>>,
    cx: &mut AsyncApp,
    mut after_dispatch: impl FnMut(&mut AsyncApp) -> bool,
) {
    let context = unsafe { g_main_context_default() };
    if unsafe { g_main_context_acquire(context) } == 0 {
        log::error!("couldn't acquire GLib's main context; WebKit won't run");
        return;
    }

    let (request_tx, request_rx) = mpsc::channel::<PollRequest>();
    let (result_tx, result_rx) = async_channel::unbounded::<Vec<i16>>();
    std::thread::Builder::new()
        .name("glib-poll".into())
        .spawn(move || {
            for request in request_rx {
                let mut fds: Vec<libc::pollfd> =
                    request.fds.iter().map(|&(fd, events)| libc::pollfd { fd, events, revents: 0 }).collect();
                // A queue that already holds events can't prepare to read,
                // and means there's work to do now.
                let mut guards = Vec::new();
                let mut queued = false;
                for connection in &request.wayland {
                    match connection.prepare_read() {
                        Some(guard) => guards.push(guard),
                        None => queued = true,
                    }
                }
                if let Some(guard) = guards.first() {
                    let fd = guard.connection_fd().as_raw_fd();
                    fds.push(libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
                }
                let timeout_ms = if queued { 0 } else { request.timeout_ms };
                let polled = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
                if polled < 0 {
                    let error = std::io::Error::last_os_error();
                    if error.kind() != std::io::ErrorKind::Interrupted {
                        // Not a busy loop: GLib asks again after a short wait.
                        log::warn!("polling for WebKit failed: {error}");
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                }
                let readable = fds.get(request.fds.len()).is_some_and(|fd| fd.revents != 0);
                if readable && let Some(last) = guards.pop() {
                    // libwayland reads once every prepared reader has read or
                    // cancelled, so cancel all but one (by dropping them) and
                    // read with that. What's read lands in every queue,
                    // GPUI's too.
                    drop(guards);
                    if let Err(error) = last.read() {
                        log::debug!("reading Wayland events failed: {error}");
                    }
                }
                // Any guards left cancel as they drop.
                fds.truncate(request.fds.len());
                if result_tx.send_blocking(fds.iter().map(|fd| fd.revents).collect()).is_err() {
                    break;
                }
            }
        })
        .expect("couldn't start the GLib poll thread");

    let mut fds: Vec<GPollFD> = Vec::new();
    loop {
        let mut priority = 0;
        unsafe { g_main_context_prepare(context, &mut priority) };
        let mut timeout_ms: c_int = -1;
        loop {
            let capacity = fds.len() as c_int;
            let needed =
                unsafe { g_main_context_query(context, priority, &mut timeout_ms, fds.as_mut_ptr(), capacity) };
            if needed <= capacity {
                fds.truncate(needed as usize);
                break;
            }
            fds.resize(needed as usize, GPollFD { fd: -1, events: 0, revents: 0 });
        }

        let wayland =
            presenters.iter().filter(|p| p.borrow().awaiting_compositor()).map(|p| p.borrow().connection()).collect();
        let request =
            PollRequest { fds: fds.iter().map(|fd| (fd.fd, fd.events as i16)).collect(), timeout_ms, wayland };
        if request_tx.send(request).is_err() {
            return;
        }
        let Ok(revents) = result_rx.recv().await else { return };

        for (fd, revents) in fds.iter_mut().zip(revents) {
            fd.revents = revents as u16;
        }
        let ready = unsafe { g_main_context_check(context, priority, fds.as_mut_ptr(), fds.len() as c_int) };
        if ready != 0 {
            unsafe { g_main_context_dispatch(context) };
        }
        presenters.iter().for_each(|p| p.borrow_mut().dispatch());
        // Waking only for a frame callback changes nothing the browser shows.
        if ready != 0 && !after_dispatch(cx) {
            return;
        }
    }
}
