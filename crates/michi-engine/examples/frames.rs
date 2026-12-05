//! Spike: load a page through Michi's WPE display and log the frames WebKit
//! hands over. Proves the engine side works before any GPUI code exists.
//!
//!   dev/michi-dev cargo run -p michi-engine --example frames -- https://example.org

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use michi_engine::{Engine, Frame, FrameSink, Page, Profile};

struct LogSink {
    previous: Option<Frame>,
    count: Rc<Cell<u32>>,
    started: Instant,
}

impl FrameSink for LogSink {
    fn frame(&mut self, frame: Frame) {
        let n = self.count.get() + 1;
        self.count.set(n);
        if n <= 3 || n % 60 == 0 {
            match frame.dmabuf() {
                Some(dmabuf) => log::info!(
                    "frame {n} at {:?}: DMA-BUF {}x{} format {} modifier {:#x}, {} plane(s), stride {}",
                    self.started.elapsed(),
                    dmabuf.width,
                    dmabuf.height,
                    fourcc(dmabuf.format),
                    dmabuf.modifier,
                    dmabuf.planes.len(),
                    dmabuf.planes[0].stride,
                ),
                None => log::info!(
                    "frame {n}: shared memory {}x{} (no GPU rendering)",
                    frame.width(),
                    frame.height()
                ),
            }
        }
        // A real sink acknowledges after the compositor shows the frame and
        // releases once it has moved on; here both happen at once.
        frame.rendered();
        if let Some(previous) = self.previous.replace(frame) {
            previous.release();
        }
    }
}

fn fourcc(code: u32) -> String {
    code.to_le_bytes().iter().map(|&b| b as char).collect()
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let uri = std::env::args().nth(1).unwrap_or_else(|| "https://example.org".into());

    let engine = Engine::new()?;
    let count = Rc::new(Cell::new(0));
    let sink = LogSink { previous: None, count: count.clone(), started: Instant::now() };
    let profile = Profile::ephemeral(&std::env::temp_dir().join("michi-frames-downloads"))?;
    let page = Page::new(&engine, &profile, 1280, 800, Box::new(sink))?;
    page.load_uri(&uri);
    log::info!("loading {uri}");

    let main_loop = glib::MainLoop::new(None, false);
    let quit = main_loop.clone();
    glib::timeout_add_local_once(Duration::from_secs(10), move || quit.quit());
    main_loop.run();

    log::info!("title: {:?}", page.title());
    log::info!("{} frames in 10 seconds", count.get());
    anyhow::ensure!(count.get() > 0, "WebKit rendered no frames");
    Ok(())
}
