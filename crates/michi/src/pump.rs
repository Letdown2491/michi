//! Runs GLib's main loop, which WebKit needs, inside GPUI's event loop.
//!
//! GPUI's thread owns GLib's default context and does all the dispatching.
//! Each iteration it asks GLib which file descriptors to wait on and for how
//! long, hands that to a helper thread that blocks in `poll()`, and awaits the
//! result. Nothing runs while nothing happens.
//!
//! The presenter's Wayland queue fills when GPUI reads the shared Wayland
//! socket, which nothing announces. It only matters while a frame waits for
//! the compositor's frame callback, so only then is it checked, every 4 ms.

use std::cell::RefCell;
use std::os::raw::c_int;
use std::pin::pin;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use futures::future::{Either, select};
use glib_sys::{
    GPollFD, g_main_context_acquire, g_main_context_check, g_main_context_default, g_main_context_dispatch,
    g_main_context_prepare, g_main_context_query,
};
use gpui::AsyncApp;

use crate::presenter::Presenter;

struct PollRequest {
    fds: Vec<(c_int, i16)>,
    timeout_ms: c_int,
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
                let polled = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, request.timeout_ms) };
                if polled < 0 {
                    let error = std::io::Error::last_os_error();
                    if error.kind() != std::io::ErrorKind::Interrupted {
                        // Not a busy loop: GLib asks again after a short wait.
                        log::warn!("polling for WebKit failed: {error}");
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                }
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

        let request = PollRequest { fds: fds.iter().map(|fd| (fd.fd, fd.events as i16)).collect(), timeout_ms };
        if request_tx.send(request).is_err() {
            return;
        }

        let revents = loop {
            if !presenters.iter().any(|p| p.borrow().awaiting_compositor()) {
                match result_rx.recv().await {
                    Ok(revents) => break revents,
                    Err(_) => return,
                }
            }
            let tick = cx.background_executor().timer(Duration::from_millis(4));
            match select(pin!(result_rx.recv()), pin!(tick)).await {
                Either::Left((Ok(revents), _)) => break revents,
                Either::Left((Err(_), _)) => return,
                Either::Right(_) => presenters.iter().for_each(|p| p.borrow_mut().dispatch()),
            }
        };

        for (fd, revents) in fds.iter_mut().zip(revents) {
            fd.revents = revents as u16;
        }
        let ready = unsafe { g_main_context_check(context, priority, fds.as_mut_ptr(), fds.len() as c_int) };
        if ready != 0 {
            unsafe { g_main_context_dispatch(context) };
        }
        presenters.iter().for_each(|p| p.borrow_mut().dispatch());
        if !after_dispatch(cx) {
            return;
        }
    }
}
