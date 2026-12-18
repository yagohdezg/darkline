//! GPU page drawing, dogfooded directly from `reader-rune-view::gpu`.

use crate::app::App;
use reader_core::Document;
pub use reader_rune_view::gpu::{GpuConfig, GpuHeadlessMode, GpuHost, PageCompositor as Compositor, Scenes, effect, enabled, scene_scale, settle};
use rune::Waker;
use std::ops::Range;

/// Build the desktop app's GPU page compositor using the app's cache directory.
#[cfg(feature = "gpu")]
pub fn compositor(trace: bool) -> Compositor {
    let cache_dir = crate::app::app_dirs().map(|d| d.cache().to_path_buf());
    Compositor::new(GpuConfig { cache_dir, trace })
}

impl GpuHost for App {
    fn gpu_scenes(&self) -> Option<&Scenes> {
        self.gpu.as_ref()
    }

    fn gpu_waker(&self) -> Option<Waker> {
        self.waker.clone()
    }

    fn gpu_has_documents(&self) -> bool {
        self.tabs.iter().any(|t| t.doc.is_some())
    }

    fn gpu_document(&self, doc_id: u64) -> Option<Document> {
        self.tabs.iter().filter_map(|t| t.doc.as_ref()).find(|d| d.id() == doc_id).cloned()
    }

    fn gpu_settle_target(&self) -> Option<(Document, Range<usize>)> {
        self.tab().filter(|t| !t.view.layout.arrange.grid()).and_then(|t| {
            let y = t.view.scroll[1];
            t.doc.as_ref().map(|d| (d.clone(), t.view.layout.range(y, y + self.viewport[1])))
        })
    }

    fn gpu_on_settled(&self, doc: &Document, pages: Range<usize>) {
        self.renderer.forget_tiles(doc.id(), pages.clone());
        doc.forget_lists(pages, false);
    }

    fn gpu_headless_mode(&self) -> GpuHeadlessMode {
        if !self.headless {
            GpuHeadlessMode::Window
        } else if self.bench {
            GpuHeadlessMode::Bench
        } else {
            GpuHeadlessMode::Snapshot
        }
    }

    fn gpu_active_zoom_scale(&self) -> Option<(f32, f32)> {
        self.tab().map(|t| (t.view.layout.zoom, self.scale))
    }

    fn gpu_on_sharp(&mut self, doc_id: u64, scale_q: u32, zoom: f32, pages: usize) {
        let key = (doc_id, scale_q);
        if self.sharp != Some(key) {
            self.sharp = Some(key);
            if self.trace {
                let ms = self.sharp_since.map_or(0.0, |(_, t)| t.elapsed().as_secs_f64() * 1000.0);
                eprintln!("trace: {:>7.1} ms view sharp at {:.0}% (GPU), {pages} page(s), {ms:.1} ms after the scale changed", crate::app::process_ms(), zoom * 100.0);
            }
            crate::frames::mark("view sharp");
        }
    }
}