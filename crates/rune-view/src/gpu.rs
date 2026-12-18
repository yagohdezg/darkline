//! Optional GPU page drawing (cargo feature `gpu`; enabled unless `READER_GPU=0`), plus the
//! generic [`Overlays`] and [`PdfCompositor`] hooks shared by [`crate::PdfView`] and host apps.
//!
//! When `feature = "gpu"` is off (for example on `wasm32`) or when a host does not attach a GPU
//! compositor, pages render automatically via CPU tiles with no GPU overhead.

use rune::render::EffectSite;
use rune::wgpu;
use std::ops::Range;
use std::path::PathBuf;

/// What a part of the frame besides GPU pages paints (for example 3D viewports in a host app).
pub trait Overlays<S> {
    /// Do offscreen work into `f.encoder` before Rune's own pass opens, and report whether any
    /// slot paints. Returning `None` lets the caller draw Rune's default frame.
    fn prepare(&mut self, f: &mut rune::Frame<'_, S>) -> Option<Overlay>;

    /// Paint slot `site` inside Rune's pass. Returns `true` when it painted.
    fn draw(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, pass: &mut wgpu::RenderPass<'_>, site: &EffectSite<'_>) -> bool;
}

/// What [`Overlays::prepare`] found in the frame.
#[derive(Clone, Copy, Debug)]
pub struct Overlay {
    /// Some slot paints: the frame needs Rune's pass even when the pages draw nothing.
    pub draws: bool,
    /// A slot's picture is new or changed: the frame is not the last one.
    #[cfg_attr(not(feature = "gpu"), allow(dead_code))]
    pub fresh: bool,
}

/// Empty overlay handler for hosts that only composite PDF pages.
#[derive(Default)]
pub struct NoOverlays;

impl<S> Overlays<S> for NoOverlays {
    fn prepare(&mut self, _f: &mut rune::Frame<'_, S>) -> Option<Overlay> {
        None
    }

    fn draw(&mut self, _device: &wgpu::Device, _queue: &wgpu::Queue, _pass: &mut wgpu::RenderPass<'_>, _site: &EffectSite<'_>) -> bool {
        false
    }
}

/// Rune's default frame with overlays in it, for frames where GPU pages draw nothing.
pub fn draw_ui<S>(f: &mut rune::Frame<'_, S>, overlays: &mut dyn Overlays<S>) {
    let Some(overlay) = overlays.prepare(f) else {
        f.draw_ui();
        return;
    };
    if !overlay.draws {
        f.draw_ui();
        return;
    }
    let clear = f.rt.clear_color();
    f.prepare_ui();
    let (device, queue) = (f.device, f.queue);
    f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {
        overlays.draw(device, queue, pass, site);
    });
}

/// How the GPU compositor handles initial pipeline compilation latency.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpuHeadlessMode {
    /// Interactive window: never blocks on shaders; CPU tiles draw first until pipelines land.
    #[default]
    Window,
    /// Headless benchmark: waits briefly (`FIRST_WAIT`) for cached pipelines, else CPU tiles.
    Bench,
    /// Headless snapshot: waits for shaders to compile so the single captured frame uses the GPU.
    Snapshot,
}

/// Configuration for [`PageCompositor`].
#[derive(Clone, Debug, Default)]
pub struct GpuConfig {
    /// Optional directory where verified GPU pipeline caches and slow-adapter verdicts are stored.
    /// When `None`, pipelines compile in memory with no disk I/O.
    pub cache_dir: Option<PathBuf>,
    /// Print GPU render and timing diagnostics to stderr.
    pub trace: bool,
}

/// Host application state exposed to [`PageCompositor`].
pub trait GpuHost {
    fn gpu_scenes(&self) -> Option<&Scenes>;
    fn gpu_waker(&self) -> Option<rune::Waker>;
    fn gpu_has_documents(&self) -> bool;
    fn gpu_document(&self, doc_id: u64) -> Option<reader_core::Document>;

    /// Visible pages of the primary view, used to transition from CPU tiles to GPU once every
    /// visible page has its scene ready.
    fn gpu_settle_target(&self) -> Option<(reader_core::Document, Range<usize>)> {
        None
    }

    /// Called once visible pages settle onto the GPU so the host can release CPU tiles/lists.
    fn gpu_on_settled(&self, _doc: &reader_core::Document, _pages: Range<usize>) {}

    fn gpu_headless_mode(&self) -> GpuHeadlessMode {
        GpuHeadlessMode::Window
    }

    /// Active `(zoom, display_scale)` for sharpness reporting.
    fn gpu_active_zoom_scale(&self) -> Option<(f32, f32)> {
        None
    }

    /// Called when every visible GPU page matches the active zoom's scene scale.
    fn gpu_on_sharp(&mut self, _doc_id: u64, _scale_q: u32, _zoom: f32, _pages: usize) {}
}

/// Internal adapter so [`PageCompositor`] works both with `S: GpuHost` and with
/// [`PdfCompositor<S, F>`] (which only provides `Fn(&S) -> &PdfView`).
#[cfg(feature = "gpu")]
pub(crate) trait GpuHostAccess<S> {
    fn scenes<'a>(&self, s: &'a S) -> Option<&'a Scenes>;
    fn waker(&self, s: &S) -> Option<rune::Waker>;
    fn has_documents(&self, s: &S) -> bool;
    fn document(&self, s: &S, doc_id: u64) -> Option<reader_core::Document>;
    fn settle_target(&self, s: &S) -> Option<(reader_core::Document, Range<usize>)>;
    fn on_settled(&self, s: &S, doc: &reader_core::Document, pages: Range<usize>);
    fn headless_mode(&self, s: &S) -> GpuHeadlessMode;
    fn active_zoom_scale(&self, s: &S) -> Option<(f32, f32)>;
    fn on_sharp(&self, s: &mut S, doc_id: u64, scale_q: u32, zoom: f32, pages: usize);
}

#[cfg(feature = "gpu")]
struct DirectHost;

#[cfg(feature = "gpu")]
impl<S: GpuHost> GpuHostAccess<S> for DirectHost {
    fn scenes<'a>(&self, s: &'a S) -> Option<&'a Scenes> { s.gpu_scenes() }
    fn waker(&self, s: &S) -> Option<rune::Waker> { s.gpu_waker() }
    fn has_documents(&self, s: &S) -> bool { s.gpu_has_documents() }
    fn document(&self, s: &S, doc_id: u64) -> Option<reader_core::Document> { s.gpu_document(doc_id) }
    fn settle_target(&self, s: &S) -> Option<(reader_core::Document, Range<usize>)> { s.gpu_settle_target() }
    fn on_settled(&self, s: &S, doc: &reader_core::Document, pages: Range<usize>) { s.gpu_on_settled(doc, pages); }
    fn headless_mode(&self, s: &S) -> GpuHeadlessMode { s.gpu_headless_mode() }
    fn active_zoom_scale(&self, s: &S) -> Option<(f32, f32)> { s.gpu_active_zoom_scale() }
    fn on_sharp(&self, s: &mut S, doc_id: u64, scale_q: u32, zoom: f32, pages: usize) { s.gpu_on_sharp(doc_id, scale_q, zoom, pages); }
}

#[cfg(feature = "gpu")]
struct PdfViewHost<'a, F>(&'a F);

#[cfg(feature = "gpu")]
impl<S, F: Fn(&S) -> &crate::PdfView> GpuHostAccess<S> for PdfViewHost<'_, F> {
    fn scenes<'a>(&self, s: &'a S) -> Option<&'a Scenes> { (self.0)(s).gpu_scenes() }
    fn waker(&self, s: &S) -> Option<rune::Waker> { (self.0)(s).waker() }
    fn has_documents(&self, s: &S) -> bool { (self.0)(s).document().is_some() }
    fn document(&self, s: &S, doc_id: u64) -> Option<reader_core::Document> { (self.0)(s).document().filter(|d| d.id() == doc_id).cloned() }
    fn settle_target(&self, s: &S) -> Option<(reader_core::Document, Range<usize>)> { (self.0)(s).gpu_settle_target() }
    fn on_settled(&self, s: &S, doc: &reader_core::Document, pages: Range<usize>) { (self.0)(s).gpu_on_settled(doc, pages); }
    fn headless_mode(&self, _s: &S) -> GpuHeadlessMode { GpuHeadlessMode::Window }
    fn active_zoom_scale(&self, s: &S) -> Option<(f32, f32)> { let p = (self.0)(s); Some((p.zoom(), p.display_scale())) }
    fn on_sharp(&self, _s: &mut S, _doc_id: u64, _scale_q: u32, _zoom: f32, _pages: usize) {}
}

pub use imp::*;

#[cfg(feature = "gpu")]
mod gate;

#[cfg(feature = "gpu")]
mod imp {
    use super::{DirectHost, GpuConfig, GpuHeadlessMode, GpuHost, GpuHostAccess, Overlays, draw_ui, gate};
    use reader_core::display::ListOptions;
    use reader_core::display::vello_cpu::kurbo::Affine;
    use reader_core::display::vello_cpu::peniko::Color;
    use reader_core::{CancelToken, Document, PixelRect, RenderRequest, TileKey};
    use reader_render_gpu::{Clip, Gpu, PageScene, Placement, Presenter, Renderer, target_texture, wgpu};
    use rune::{El, Waker};
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};

    /// Effect slot tag prefix: `MARK | page`.
    pub const MARK: u32 = 0x7000_0000;
    /// Scenes record at most at this scale: vectors stay sharp past it, images stop gaining
    /// detail (and a page past 65 k pixels can't be recorded).
    const MAX_SCALE: f32 = 8.0;
    /// Scenes kept, most recently wanted first.
    const KEEP: usize = 24;
    const WORKERS: usize = 2;

    /// The GPU path failed (no adapter, shaders that don't build): pages fall back to tiles.
    static FAILED: AtomicBool = AtomicBool::new(false);

    fn trace_ms() -> f64 {
        static START: OnceLock<rune::time::Instant> = OnceLock::new();
        START.get_or_init(rune::time::now).elapsed().as_secs_f64() * 1e3
    }

    pub fn enabled() -> bool {
        std::env::var("READER_GPU").map_or(true, |v| v != "0")
    }

    /// The saved cache's first bytes: what it is and which build wrote it.
    const MAGIC: &[u8; 8] = b"DRGPUPC1";

    /// The build a cache belongs to: another version or architecture starts afresh.
    fn build_id() -> String {
        format!("{} {}", env!("CARGO_PKG_VERSION"), std::env::consts::ARCH)
    }

    /// The saved pipeline cache's bytes, for the device (`create_pipeline_cache` is unsafe:
    /// drivers don't promise to parse damaged data safely). Only a file this build wrote, intact:
    /// `MAGIC`, the build's id (length-prefixed), the BLAKE3 hash of both and the data, the data.
    /// Anything else is ignored, and the pipelines compiled afresh.
    pub fn load_cache(file: &Path) -> Option<Vec<u8>> {
        let b = std::fs::read(file).ok()?;
        let rest = b.strip_prefix(MAGIC.as_slice())?;
        let (len, rest) = rest.split_first_chunk::<2>()?;
        let (id, rest) = rest.split_at_checked(u16::from_le_bytes(*len) as usize)?;
        let (sum, data) = rest.split_first_chunk::<32>()?;
        if id != build_id().as_bytes() {
            return None;
        }
        let mut h = blake3::Hasher::new();
        h.update(&b[..MAGIC.len() + 2 + id.len()]);
        h.update(data);
        (h.finalize() == blake3::Hash::from(*sum)).then(|| data.to_vec())
    }

    /// Save a pipeline cache's bytes for the next run, as [`load_cache`] reads them: in a folder
    /// of this user's own, a new 0600 file renamed into place (`reader_core::private`).
    pub fn save_cache(file: &Path, data: &[u8]) {
        let id = build_id();
        let mut out = Vec::with_capacity(MAGIC.len() + 2 + id.len() + 32 + data.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(id.len() as u16).to_le_bytes());
        out.extend_from_slice(id.as_bytes());
        let mut h = blake3::Hasher::new();
        h.update(&out);
        h.update(data);
        out.extend_from_slice(h.finalize().as_bytes());
        out.extend_from_slice(data);
        if let Some(dir) = file.parent()
            && reader_core::private::dir(dir).is_ok()
        {
            let _ = reader_core::private::write(file, &out);
        }
    }

    fn now_secs() -> u64 {
        rune::time::system_now().duration_since(rune::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
    }

    fn remembered(p: &Path) -> Option<gate::Memory> {
        std::fs::read_to_string(p).ok().and_then(|s| gate::Memory::parse(&s))
    }

    fn remember(p: &Path, m: &gate::Memory) {
        if p.parent().is_some_and(|d| reader_core::private::dir(d).is_ok()) {
            let _ = reader_core::private::write(p, m.write().as_bytes());
        }
    }

    fn skip_at_launch(slow_file: Option<&Path>, id: &str) -> bool {
        let Some(p) = slow_file.filter(|_| gate::ENABLED) else { return false };
        let (skip, write) = gate::Memory::at_launch(remembered(p).as_ref(), id, now_secs());
        if let Some(m) = write {
            remember(p, &m);
        }
        skip
    }

    fn adapter_id<S>(f: &rune::Frame<'_, S>) -> Option<String> {
        let i = f.adapter()?.get_info();
        Some(format!("{} {:?} {} {}", i.name, i.backend, i.driver, i.driver_info).trim().to_string())
    }

    const FIRST_WAIT: std::time::Duration = std::time::Duration::from_millis(50);

    /// The scale a page's scene records at for render scale `rs`.
    pub fn scene_scale(rs: f32) -> f32 {
        TileKey::quantize(rs.min(MAX_SCALE)) as f32 / 256.0
    }

    const UNDECIDED: u8 = 0;
    const CPU_FOR_NOW: u8 = 1;
    const READY: u8 = 2;
    const RACING: u8 = 3;

    #[derive(Clone, Default)]
    struct Entry {
        scene: Option<Arc<PageScene>>,
        wanted: f32,
        layers: u64,
        cpu_only: bool,
        tick: u64,
        stale: bool,
    }

    struct Job {
        doc: Document,
        page: usize,
        scale: f32,
        layers: u64,
    }

    #[derive(Default)]
    struct State {
        map: HashMap<(u64, usize), Entry>,
        queue: Vec<Job>,
        building: HashSet<(u64, usize, u32)>,
        tick: u64,
        waker: Option<Waker>,
        failed: HashSet<u64>,
    }

    /// Page scenes for the GPU, built on background threads.
    ///
    /// Starts in `CPU_FOR_NOW` in interactive windows (and in embedded widgets without a GPU
    /// compositor), so pages render seamlessly via CPU tiles until a [`PageCompositor`] attaches
    /// and compiles pipelines.
    pub struct Scenes {
        shared: Arc<(Mutex<State>, Condvar)>,
        landed: Arc<AtomicBool>,
        trace: bool,
        ready: std::sync::atomic::AtomicU8,
        started: AtomicBool,
    }

    impl Scenes {
        /// `None` unless the GPU path is switched on.
        pub fn new(trace: bool) -> Option<Self> {
            Self::new_with_headless(trace, rune::is_headless())
        }

        /// Explicit headless control: embedded widgets that may not have a GPU compositor pass
        /// `headless_gpu = false` so they fall back to CPU tiles cleanly when headless.
        pub fn new_with_headless(trace: bool, headless_gpu: bool) -> Option<Self> {
            if !enabled() {
                return None;
            }
            let shared: Arc<(Mutex<State>, Condvar)> = Default::default();
            let landed = Arc::new(AtomicBool::new(false));
            let ready = if headless_gpu { UNDECIDED } else { CPU_FOR_NOW };
            Some(Self { shared, landed, trace, ready: std::sync::atomic::AtomicU8::new(ready), started: AtomicBool::new(false) })
        }

        fn start(&self) {
            if self.started.swap(true, Ordering::AcqRel) {
                return;
            }
            for n in 0..WORKERS {
                let (shared, landed, trace) = (self.shared.clone(), self.landed.clone(), self.trace);
                std::thread::Builder::new()
                    .name(format!("gpu-scenes-{n}"))
                    .spawn(move || worker(shared, landed, trace))
                    .expect("spawn gpu scene worker");
            }
        }

        fn clear(&self) {
            let (lock, cv) = &*self.shared;
            let mut st = lock.lock().unwrap();
            if st.map.is_empty() && st.queue.is_empty() {
                return;
            }
            st.map.clear();
            st.queue.clear();
            drop(st);
            cv.notify_all();
        }

        /// Pages draw on the GPU (a window has settled on it).
        pub fn on_gpu(&self) -> bool {
            self.ready.load(Ordering::Acquire) == READY
        }

        /// The compositor has installed pipelines (either racing with CPU tiles or settled).
        pub fn active(&self) -> bool {
            matches!(self.ready.load(Ordering::Acquire), RACING | READY | UNDECIDED)
        }

        fn has_all(&self, doc: u64, pages: std::ops::Range<usize>) -> bool {
            let st = self.shared.0.lock().unwrap();
            st.failed.contains(&doc) || pages.into_iter().all(|p| st.map.get(&(doc, p)).is_some_and(|e| e.cpu_only || e.scene.is_some()))
        }

        fn set_ready(&self, state: u8) {
            self.ready.store(state, Ordering::Release);
            self.landed.store(true, Ordering::Release);
            if let Some(w) = self.shared.0.lock().unwrap().waker.clone() {
                w();
            }
        }

        pub fn set_waker(&self, w: Waker) {
            self.shared.0.lock().unwrap().waker = Some(w);
        }

        pub fn landed_waker(&self) -> Option<Waker> {
            let w = self.shared.0.lock().unwrap().waker.clone()?;
            let landed = self.landed.clone();
            Some(std::sync::Arc::new(move || {
                landed.store(true, Ordering::Release);
                w();
            }))
        }

        pub fn take_landed(&self) -> bool {
            self.landed.swap(false, Ordering::AcqRel)
        }

        pub fn want(&self, doc: &Document, pages: impl IntoIterator<Item = usize>, scale: f32) {
            self.want_in(doc, pages, scale, true);
        }

        pub fn want_more(&self, doc: &Document, pages: impl IntoIterator<Item = usize>, scale: f32) {
            self.want_in(doc, pages, scale, false);
        }

        fn want_in(&self, doc: &Document, pages: impl IntoIterator<Item = usize>, scale: f32, fresh: bool) {
            if FAILED.load(Ordering::Relaxed) {
                self.clear();
                return;
            }
            self.start();
            let scale = scene_scale(scale);
            let (lock, cv) = &*self.shared;
            let mut st = lock.lock().unwrap();
            if fresh {
                st.tick += 1;
            }
            let tick = st.tick;
            let (id, layers) = (doc.id(), doc.layer_generation());
            let mut planned = if fresh { 0 } else { st.map.values().filter(|e| e.tick == tick).count() };
            let mut queue = Vec::new();
            for page in pages {
                if planned >= KEEP {
                    break;
                }
                let building = st.building.contains(&(id, page, scale.to_bits()));
                let e = st.map.entry((id, page)).or_default();
                if e.tick == tick {
                    continue;
                }
                e.tick = tick;
                planned += 1;
                if e.cpu_only
                    || building
                    || (!e.stale && e.layers == layers && e.wanted == scale && e.scene.as_ref().is_some_and(|s| s.scale() == scale))
                {
                    continue;
                }
                e.wanted = scale;
                queue.push(Job { doc: doc.clone(), page, scale, layers });
            }
            if fresh {
                st.queue = queue;
            } else {
                st.queue.extend(queue);
            }
            if st.map.len() > KEEP {
                let mut ticks: Vec<((u64, usize), u64)> = st.map.iter().map(|(k, e)| (*k, e.tick)).collect();
                ticks.sort_by_key(|(_, t)| std::cmp::Reverse(*t));
                for (k, _) in ticks.into_iter().skip(KEEP) {
                    st.map.remove(&k);
                }
            }
            if self.trace && !st.queue.is_empty() {
                eprintln!("trace: gpu: want {} page scene(s) at {scale}", st.queue.len());
            }
            cv.notify_all();
        }

        pub fn replace_doc(&self, old: u64, new: u64, pairs: &[(usize, usize)], redrawn: &HashSet<usize>) {
            let (lock, cv) = &*self.shared;
            let mut st = lock.lock().unwrap();
            let olds: HashMap<usize, Entry> = st.map.iter().filter(|((d, _), _)| *d == old).map(|((_, p), e)| (*p, e.clone())).collect();
            for &(p, j) in pairs {
                if let Some(e) = olds.get(&p) {
                    st.map.insert((new, j), e.clone());
                }
            }
            for &j in redrawn {
                match olds.get(&j) {
                    Some(e) if e.cpu_only => {
                        st.map.entry((new, j)).or_insert(Entry { scene: None, ..e.clone() });
                    }
                    Some(e) if e.scene.is_some() => {
                        st.map.entry((new, j)).or_insert(Entry { stale: true, ..e.clone() });
                    }
                    _ => {}
                }
            }
            st.queue.retain(|j| j.doc.id() != old);
            if st.failed.remove(&old) {
                st.failed.insert(new);
            }
            drop(st);
            cv.notify_all();
        }

        pub fn forget(&self, doc: u64) {
            let (lock, cv) = &*self.shared;
            let mut st = lock.lock().unwrap();
            st.map.retain(|(d, _), _| *d != doc);
            st.queue.retain(|j| j.doc.id() != doc);
            drop(st);
            cv.notify_all();
        }

        pub fn invalidate_doc_layers(&self, doc: u64) {
            let (lock, cv) = &*self.shared;
            let mut st = lock.lock().unwrap();
            for ((d, _), e) in st.map.iter_mut() {
                if *d == doc && e.scene.is_some() {
                    e.stale = true;
                }
            }
            st.queue.retain(|j| j.doc.id() != doc);
            drop(st);
            cv.notify_all();
        }

        pub fn get(&self, doc: u64, page: usize) -> Option<Arc<PageScene>> {
            if FAILED.load(Ordering::Relaxed) || self.ready.load(Ordering::Acquire) == CPU_FOR_NOW {
                return None;
            }
            let st = self.shared.0.lock().unwrap();
            if st.failed.contains(&doc) {
                return None;
            }
            st.map.get(&(doc, page)).and_then(|e| e.scene.clone())
        }

        pub fn draws(&self, doc: u64, page: usize) -> bool {
            if FAILED.load(Ordering::Relaxed) || matches!(self.ready.load(Ordering::Acquire), CPU_FOR_NOW | RACING) {
                return false;
            }
            let st = self.shared.0.lock().unwrap();
            !st.failed.contains(&doc) && !st.map.get(&(doc, page)).is_some_and(|e| e.cpu_only)
        }

        pub fn fail(&self, docs: &[u64], why: &str) {
            let waker = {
                let mut st = self.shared.0.lock().unwrap();
                st.failed.extend(docs.iter().copied());
                st.waker.clone()
            };
            tracing::warn!("GPU pages failed ({why}); drawing {} document(s) with the CPU", docs.len());
            self.landed.store(true, Ordering::Release);
            if let Some(w) = waker {
                w();
            }
        }

        pub fn fail_pages(&self, pages: &[(u64, usize)], why: &str) {
            let waker = {
                let mut st = self.shared.0.lock().unwrap();
                for &p in pages {
                    let e = st.map.entry(p).or_default();
                    (e.cpu_only, e.scene) = (true, None);
                }
                st.waker.clone()
            };
            tracing::warn!("GPU pages failed ({why}); drawing {} page(s) with the CPU", pages.len());
            self.landed.store(true, Ordering::Release);
            if let Some(w) = waker {
                w();
            }
        }

        pub fn has(&self, doc: u64, page: usize) -> bool {
            self.get(doc, page).is_some()
        }

        pub fn current(&self, doc: &Document, page: usize) -> Option<bool> {
            if FAILED.load(Ordering::Relaxed) || self.ready.load(Ordering::Acquire) == CPU_FOR_NOW {
                return None;
            }
            let st = self.shared.0.lock().unwrap();
            if st.failed.contains(&doc.id()) {
                return None;
            }
            match st.map.get(&(doc.id(), page)) {
                Some(e) if e.cpu_only => None,
                Some(e) => Some(!e.stale && e.scene.is_some() && e.layers == doc.layer_generation()),
                None => Some(false),
            }
        }

        pub fn idle(&self) -> bool {
            let st = self.shared.0.lock().unwrap();
            st.queue.is_empty() && st.building.is_empty() && !self.landed.load(Ordering::Acquire)
        }

        pub fn wait_idle(&self, timeout: std::time::Duration) {
            let t = rune::time::now();
            while t.elapsed() < timeout {
                let st = self.shared.0.lock().unwrap();
                if st.queue.is_empty() && st.building.is_empty() {
                    return;
                }
                drop(st);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
    }

    fn worker(shared: Arc<(Mutex<State>, Condvar)>, landed: Arc<AtomicBool>, trace: bool) {
        reader_core::memtag::set(reader_core::memtag::Tag::Scene);
        let (lock, cv) = &*shared;
        loop {
            let job = {
                let mut st = lock.lock().unwrap();
                loop {
                    if !st.queue.is_empty() {
                        let job = st.queue.remove(0);
                        st.building.insert((job.doc.id(), job.page, job.scale.to_bits()));
                        break job;
                    }
                    drop(st);
                    reader_core::trim_thread_caches();
                    st = lock.lock().unwrap();
                    if !st.queue.is_empty() {
                        continue;
                    }
                    st = cv.wait(st).unwrap();
                }
            };
            let id = job.doc.id();
            let key = (id, job.page, job.scale.to_bits());
            let t = rune::time::now();
            let size = job.doc.page_size(job.page).map(|s| (s.w, s.h)).unwrap_or((1.0, 1.0));
            let list = job.doc.display_list(job.page, job.scale, ListOptions { no_zoom: false, ..ListOptions::default() });
            let scene = list.as_ref().map(|l| Arc::new(PageScene::from_list(l, job.page, size)));
            drop(list);
            job.doc.forget_lists(job.page..job.page + 1, true);
            if trace {
                eprintln!(
                    "trace: gpu: page {} scene at {} in {:.1} ms{}",
                    job.page + 1,
                    job.scale,
                    t.elapsed().as_secs_f64() * 1e3,
                    if scene.is_none() { " (no display list: CPU tiles)" } else { "" }
                );
            }
            let waker = {
                let mut st = lock.lock().unwrap();
                st.building.remove(&key);
                if let Some(e) = st.map.get_mut(&(id, job.page))
                    && job.layers >= e.layers
                {
                    match scene {
                        Some(s) => e.scene = Some(s),
                        None if e.stale => (e.cpu_only, e.scene) = (true, None),
                        None => e.cpu_only = true,
                    }
                    e.stale = job.layers != job.doc.layer_generation();
                    e.layers = job.layers;
                }
                st.waker.clone()
            };
            landed.store(true, Ordering::Release);
            if let Some(w) = waker {
                w();
            }
        }
    }

    /// The effect slot a page's GPU drawing goes in; size it to the page.
    pub fn effect(doc: u64, page: usize) -> El {
        rune::effect(MARK | page as u32).effect_data([doc as f32, page as f32, 0.0, 0.0])
    }

    struct Engine {
        gpu: Gpu,
        renderer: Renderer,
        presenter: Presenter,
        target: Option<(wgpu::Texture, wgpu::TextureView)>,
        /// What the target shows: `(scene_ptr, device_rect, clip_rect)` per page slot.
        /// Including `clip_rect` ensures sub-rect widget moves or resizes re-render cleanly.
        drawn: Vec<(usize, [f32; 4], [f32; 4])>,
        unchecked: bool,
        stalls: u32,
        busy: bool,
    }

    type Check = (std::time::Duration, f64, std::sync::mpsc::Receiver<Option<(std::time::Duration, f64)>>);

    fn moved_only(drawn: &[(usize, [f32; 4], [f32; 4])], now: &[(usize, [f32; 4], [f32; 4])], (w, h): (u32, u32)) -> Option<[f32; 2]> {
        let (first_then, first_now) = (drawn.first()?.1, now.first()?.1);
        let d = [first_now[0] - first_then[0], first_now[1] - first_then[1]];
        if drawn.len() != now.len() {
            return None;
        }
        let inside = |r: [f32; 4], c: [f32; 4]| {
            [
                r[0].max(c[0]).max(0.0),
                r[1].max(c[1]).max(0.0),
                (r[0] + r[2]).min(c[2]).min(w as f32),
                (r[1] + r[3]).min(c[3]).min(h as f32),
            ]
        };
        for ((p, a, ca), (q, b, cb)) in drawn.iter().zip(now) {
            if p != q
                || (a[2] - b[2]).abs() > 1.0
                || (a[3] - b[3]).abs() > 1.0
                || (b[0] - a[0] - d[0]).abs() > 1.0
                || (b[1] - a[1] - d[1]).abs() > 1.0
                || (0..4).any(|i| (ca[i] - cb[i]).abs() > 1.0)
            {
                return None;
            }
            let (then, shown) = (inside(*a, *ca), inside(*b, *cb));
            if shown[2] <= shown[0] || shown[3] <= shown[1] {
                continue;
            }
            if shown[0] - d[0] < then[0] - 1.0 || shown[1] - d[1] < then[1] - 1.0 || shown[2] - d[0] > then[2] + 1.0 || shown[3] - d[1] > then[3] + 1.0 {
                return None;
            }
        }
        Some(d)
    }

    fn reference<S, H: GpuHostAccess<S>>(host: &S, access: &H, sites: &[(u32, [f32; 4], Arc<PageScene>, u64)], w: u32, h: u32) -> std::sync::mpsc::Receiver<Option<(std::time::Duration, f64)>> {
        let jobs: Vec<(Document, usize, f32, PixelRect)> = sites
            .iter()
            .filter_map(|(_, r, s, doc)| {
                let d = access.document(host, *doc)?;
                let page = s.page();
                let scale = r[2] / d.page_size(page).ok()?.w;
                let (x0, y0, x1, y1) = (r[0].max(0.0), r[1].max(0.0), (r[0] + r[2]).min(w as f32), (r[1] + r[3]).min(h as f32));
                (x1 > x0 && y1 > y0).then(|| (d, page, scale, PixelRect::new((x0 - r[0]) as u32, (y0 - r[1]) as u32, (x1 - x0).ceil() as u32, (y1 - y0).ceil() as u32)))
            })
            .collect();
        let threads = std::thread::available_parallelism().map(|n| n.get().saturating_sub(2)).unwrap_or(4).clamp(2, 8) as u16;
        let waker = access.waker(host);
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new().name("gpu-reference".into()).spawn(move || {
            let c0 = gate::Clock::now();
            let t = rune::time::now();
            let ok = !jobs.is_empty()
                && jobs.iter().all(|(d, page, scale, region)| {
                    let mut req = RenderRequest::page(*page, *scale).region(*region);
                    req.threads = threads;
                    req.no_zoom = false;
                    d.render(&req, &CancelToken::new()).is_ok()
                });
            let took = t.elapsed();
            let others = c0.and_then(|c| Some(gate::Clock::now()?.since(&c).1));
            for (d, page, ..) in &jobs {
                d.forget_lists(*page..*page + 1, false);
            }
            let _ = tx.send(others.filter(|_| ok).map(|o| (took, o)));
            if let Some(w) = waker {
                w();
            }
        });
        rx
    }

    impl Engine {
        fn failed(&mut self, scenes: Option<&Scenes>, sites: &[(u32, [f32; 4], Arc<PageScene>, u64)], why: &str) {
            self.stalls += 1;
            let Some(scenes) = scenes else { return };
            if self.stalls == 1 {
                let pages: Vec<(u64, usize)> = sites.iter().map(|s| (s.3, s.2.page())).collect();
                scenes.fail_pages(&pages, why);
            } else {
                let docs: Vec<u64> = sites.iter().map(|s| s.3).collect();
                scenes.fail(&docs, why);
            }
        }
    }

    /// Draws GPU PDF pages into Rune's frame at their effect slots, clipped strictly to each
    /// widget's allocated Rune rect and rounded clip.
    #[derive(Default)]
    pub struct PageCompositor {
        config: GpuConfig,
        key: Option<rune::compose::DeviceKey>,
        eng: Option<Engine>,
        losses: u32,
        pending: Option<Compiling>,
        settle: bool,
        gate: gate::Gate,
        clock: Option<(rune::time::Instant, gate::Clock)>,
        check: Option<Check>,
        references: usize,
        frames: gate::Frames,
        slow: bool,
        drew: bool,
    }

    type Compiling = std::sync::mpsc::Receiver<reader_core::Result<(Renderer, Presenter)>>;

    static BUILDS: Mutex<Vec<std::thread::JoinHandle<()>>> = Mutex::new(Vec::new());
    const SETTLE: std::time::Duration = std::time::Duration::from_secs(10);

    /// Wait for any in-flight GPU pipeline builds before process exit so driver exit handlers
    /// never tear down state while a build thread is inside the driver.
    pub fn settle() {
        let builds = std::mem::take(&mut *BUILDS.lock().unwrap_or_else(|e| e.into_inner()));
        let t = rune::time::now();
        let n = builds.len();
        for b in builds {
            while !b.is_finished() && t.elapsed() < SETTLE {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            if !b.is_finished() {
                tracing::warn!("GPU pipelines still building after {SETTLE:?} at exit: leaving without exit handlers");
                use std::io::Write;
                let _ = std::io::stdout().flush();
                #[cfg(unix)]
                // SAFETY: _exit takes no pointers and ends the process at once.
                unsafe {
                    libc::_exit(0)
                };
            }
            let _ = b.join();
        }
        if n > 0 && std::env::var_os("READER_TRACE").is_some() {
            eprintln!("trace: {:>7.1} ms gpu: {n} pipeline builds settled before exit in {:.1} ms", trace_ms(), t.elapsed().as_secs_f64() * 1e3);
        }
    }

    fn build(handle: rune::compose::GpuHandle, cache_file: Option<PathBuf>, trace: bool, wake: Option<Waker>) -> Compiling {
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("gpu-pipelines".into())
            .spawn(move || {
                let bytes = cache_file.as_deref().and_then(load_cache);
                let t = rune::time::now();
                let Some((built, cache)) = handle.with(|device, _| {
                    let cache = reader_render_gpu::pipeline_cache(device, bytes.as_deref());
                    let errors = device.error_gen();
                    let built = Renderer::with_cache(device, cache.clone()).and_then(|r| {
                        let presenter = Presenter::new(device);
                        if device.error_gen() != errors {
                            return Err(reader_core::Error::new(reader_core::ErrorKind::Render, "GPU page pipeline rejected"));
                        }
                        Ok((r, presenter))
                    });
                    (built, cache)
                }) else {
                    return;
                };
                let ms = t.elapsed().as_secs_f64() * 1e3;
                let ok = built.is_ok();
                if trace {
                    eprintln!("trace: {:>7.1} ms gpu: pipelines built in {ms:.0} ms ({} cache)", trace_ms(), if bytes.is_some() { "saved" } else { "no" });
                }
                let built = built.map(|(mut renderer, presenter)| {
                    warm_up(&handle, &mut renderer, trace);
                    (renderer, presenter)
                });
                let _ = tx.send(built);
                if let Some(w) = wake {
                    w();
                }
                if ok
                    && (bytes.is_none() || ms > 50.0)
                    && let (Some(cache), Some(file)) = (cache, cache_file)
                    && let Some(data) = cache.get_data()
                {
                    save_cache(&file, &data);
                }
            })
            .expect("spawn gpu pipelines");
        BUILDS.lock().unwrap_or_else(|e| e.into_inner()).push(thread);
        rx
    }

    fn warm_up(handle: &rune::compose::GpuHandle, renderer: &mut Renderer, trace: bool) {
        let t = rune::time::now();
        let done = handle.with(|device, queue| {
            let gpu = Gpu { device: device.clone(), queue: queue.clone(), adapter: String::new() };
            let target = reader_render_gpu::target_texture(device, 256, 256);
            let view = target.create_view(&Default::default());
            renderer.render_complete(&gpu, &view, 256, 256, Color::TRANSPARENT, &[])
        });
        if trace {
            eprintln!("trace: {:>7.1} ms gpu: warmed up in {:.0} ms ({})", trace_ms(), t.elapsed().as_secs_f64() * 1e3, match done {
                Some(Ok(())) => "ok".to_string(),
                Some(Err(e)) => e.to_string(),
                None => "device lost".to_string(),
            });
        }
    }

    impl PageCompositor {
        pub fn new(config: GpuConfig) -> Self {
            Self { config, ..Default::default() }
        }

        fn cache_file(&self) -> Option<PathBuf> {
            self.config.cache_dir.as_ref().map(|d| d.join("gpu-pipelines.bin"))
        }

        fn slow_file(&self) -> Option<PathBuf> {
            self.config.cache_dir.as_ref().map(|d| d.join("gpu-slow.txt"))
        }

        fn install(&mut self, gpu: Gpu, built: reader_core::Result<(Renderer, Presenter)>, scenes: Option<&Scenes>) {
            match built {
                Ok((renderer, presenter)) => {
                    tracing::info!("pages drawn on the GPU: {}", gpu.adapter);
                    self.eng = Some(Engine { gpu, renderer, presenter, target: None, drawn: Vec::new(), unchecked: false, stalls: 0, busy: false });
                    if let Some(s) = scenes {
                        if s.ready.load(Ordering::Acquire) != READY && !rune::is_headless() {
                            self.settle = true;
                            s.set_ready(RACING);
                        } else {
                            s.set_ready(READY);
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!("GPU page renderer unavailable, using the CPU: {e}");
                    FAILED.store(true, Ordering::Relaxed);
                    if let Some(s) = scenes {
                        s.landed.store(true, Ordering::Release);
                    }
                }
            }
        }

        /// Render one frame: GPU pages where available, plus host `overlays` in the same pass.
        pub fn render_frame<S: GpuHost>(&mut self, f: &mut rune::Frame<'_, S>, overlays: &mut dyn Overlays<S>) {
            self.render_frame_access(f, overlays, &DirectHost);
        }

        pub(crate) fn render_frame_access<S, H: GpuHostAccess<S>>(&mut self, f: &mut rune::Frame<'_, S>, overlays: &mut dyn Overlays<S>, host: &H) {
            self.drew = false;
            let trace = self.config.trace;
            let now = rune::time::now();
            if let Some((v, gpu, tiles)) = self.frames.begin(now).filter(|_| gate::ENABLED) {
                if trace {
                    eprintln!("trace: {:>7.1} ms gpu: moving frames {:.1} ms on the GPU, {:.1} ms on tiles: {v:?}", trace_ms(), gpu.as_secs_f64() * 1e3, tiles.as_secs_f64() * 1e3);
                }
                self.slow |= gate::ENABLED && self.gate.record(&v, now);
            }
            let gpu = || Gpu { device: f.device.clone(), queue: f.queue.clone(), adapter: f.adapter().map(|a| a.get_info().name).unwrap_or_default() };
            if self.key != Some(f.device_key()) && !FAILED.load(Ordering::Relaxed) && host.has_documents(&f.rt.state) {
                self.key = Some(f.device_key());
                self.eng = None;
                let slow_path = self.slow_file();
                if std::env::var_os("READER_GPU").is_none()
                    && let Some(id) = adapter_id(f)
                    && skip_at_launch(slow_path.as_deref(), &id)
                {
                    if trace {
                        eprintln!("trace: {:>7.1} ms gpu: slower than CPU tiles on this GPU before; CPU tiles", trace_ms());
                    }
                    FAILED.store(true, Ordering::Relaxed);
                    draw_ui(f, overlays);
                    return;
                }
                let cache_path = self.cache_file();
                let start = |f: &rune::Frame<'_, S>| {
                    if trace {
                        eprintln!("trace: {:>7.1} ms gpu: pipeline build starts in the frame", trace_ms());
                    }
                    let wake = host.scenes(&f.rt.state).and_then(|s| s.landed_waker()).or_else(|| host.waker(&f.rt.state));
                    f.gpu_handle().map(|h| build(h, cache_path.clone(), trace, wake))
                };
                let mut rx = start(f);
                let mode = host.headless_mode(&f.rt.state);
                let wait = match mode {
                    GpuHeadlessMode::Window => std::time::Duration::ZERO,
                    GpuHeadlessMode::Bench => FIRST_WAIT,
                    GpuHeadlessMode::Snapshot => std::time::Duration::from_secs(30),
                };
                let mut first = rx.as_ref().map(|rx| rx.recv_timeout(wait));
                if matches!(first, Some(Err(std::sync::mpsc::RecvTimeoutError::Disconnected))) {
                    rx = start(f);
                    first = rx.as_ref().map(|rx| rx.recv_timeout(wait));
                }
                match (rx, first) {
                    (Some(rx), Some(first)) => match first {
                        Ok(built) => self.install(gpu(), built, host.scenes(&f.rt.state)),
                        Err(_) => {
                            if trace && mode != GpuHeadlessMode::Window {
                                eprintln!("trace: {:>7.1} ms gpu: pipelines not ready; CPU tiles until they are", trace_ms());
                            }
                            if let Some(s) = host.scenes(&f.rt.state)
                                && mode != GpuHeadlessMode::Window
                            {
                                s.set_ready(CPU_FOR_NOW);
                            }
                            self.pending = Some(rx);
                        }
                    },
                    _ => self.install(gpu(), Err(reader_core::Error::new(reader_core::ErrorKind::Unsupported, "no GPU handle")), host.scenes(&f.rt.state)),
                }
                f.restore_device_callbacks();
            }
            if let Some(rx) = &self.pending
                && let Ok(built) = rx.try_recv()
            {
                if trace {
                    eprintln!("trace: {:>7.1} ms gpu: pipelines in", trace_ms());
                }
                self.pending = None;
                self.install(gpu(), built, host.scenes(&f.rt.state));
            }
            if self.settle
                && let Some(s) = host.scenes(&f.rt.state)
            {
                let target = host.settle_target(&f.rt.state);
                if target.as_ref().is_none_or(|(doc, pages)| s.has_all(doc.id(), pages.clone())) {
                    if trace {
                        eprintln!("trace: {:>7.1} ms gpu: pages on screen have their scenes; the GPU draws them", trace_ms());
                    }
                    self.settle = false;
                    s.set_ready(READY);
                    if let Some((doc, pages)) = target {
                        host.on_settled(&f.rt.state, &doc, pages);
                    }
                }
            }
            let Some(eng) = self.eng.as_mut() else {
                draw_ui(f, overlays);
                return;
            };
            let mut sites: Vec<(u32, [f32; 4], Arc<PageScene>, u64)> = Vec::new();
            if let Some(scenes) = host.scenes(&f.rt.state) {
                for (i, inst) in f.rt.instances.iter().enumerate() {
                    if inst.params[1] != rune::render::KIND_EFFECT {
                        continue;
                    }
                    let mark = inst.border[0] as u32 | ((inst.border[1] as u32) << 16);
                    if mark & 0xFFFF_0000 != MARK {
                        continue;
                    }
                    if let Some(scene) = scenes.get(inst.uv[0] as u64, inst.uv[1] as usize) {
                        sites.push((i as u32, inst.rect, scene, inst.uv[0] as u64));
                    }
                }
            }
            if sites.is_empty() {
                draw_ui(f, overlays);
                return;
            }
            let (w, h) = (f.size.0.max(1), f.size.1.max(1));
            if eng.target.as_ref().is_none_or(|(t, _)| t.width() != w || t.height() != h) {
                let t = target_texture(&eng.gpu.device, w, h);
                let v = t.create_view(&Default::default());
                eng.target = Some((t, v));
                eng.drawn.clear();
            }
            if eng.unchecked && eng.renderer.stalled() {
                eng.failed(host.scenes(&f.rt.state), &sites, "a frame didn't finish in time");
                eng.unchecked = false;
                eng.drawn.clear();
                draw_ui(f, overlays);
                return;
            }
            let mut again = false;
            if eng.unchecked
                && let Some(ok) = eng.renderer.last_frame_ok(&eng.gpu, false)
            {
                eng.unchecked = false;
                again = !ok;
            }
            let drawn: Vec<(usize, [f32; 4], [f32; 4])> = sites
                .iter()
                .map(|(idx, r, s, _)| (Arc::as_ptr(s) as usize, *r, f.rt.instances[*idx as usize].clip))
                .collect();
            let view = &eng.target.as_ref().unwrap().1;
            if self.clock.is_none_or(|(at, _)| at.elapsed() > std::time::Duration::from_millis(500)) {
                self.clock = gate::Clock::now().map(|c| (rune::time::now(), c));
            }
            self.frames.set(gate::Kind::Other);
            let shift = if again || drawn == eng.drawn { None } else { moved_only(&eng.drawn, &drawn, (w, h)) };
            let rendered = drawn != eng.drawn && shift.is_none() || again;
            if rendered {
                let t = rune::time::now();
                let placements: Vec<Placement<'_>> = sites
                    .iter()
                    .map(|(_, r, s, _)| Placement { scene: s, transform: Affine::translate((r[0] as f64, r[1] as f64)) * Affine::scale(r[2] as f64 / s.size().0 as f64) })
                    .collect();
                let new_scene = drawn.iter().any(|(p, _, _)| !eng.drawn.iter().any(|(q, _, _)| q == p));
                let res = if new_scene {
                    eng.renderer.render_complete(&eng.gpu, view, w, h, Color::TRANSPARENT, &placements).map(|_| false)
                } else {
                    eng.renderer.render(&eng.gpu, view, w, h, Color::TRANSPARENT, &placements).map(|_| true)
                };
                match res {
                    Ok(unchecked) => {
                        eng.unchecked = unchecked;
                        if let Some((zoom, scale)) = host.active_zoom_scale(&f.rt.state) {
                            let rs = zoom * scale;
                            let scale_q = TileKey::quantize(rs);
                            if sites.iter().all(|s| s.2.scale() == scene_scale(rs)) {
                                host.on_sharp(&mut f.rt.state, sites[0].3, scale_q, zoom, sites.len());
                            }
                        }
                    }
                    Err(e) => {
                        eng.failed(host.scenes(&f.rt.state), &sites, &e.to_string());
                        eng.unchecked = false;
                        eng.drawn.clear();
                        draw_ui(f, overlays);
                        return;
                    }
                }
                if trace {
                    eprintln!("trace: {:>7.1} ms gpu: {} page(s) at {}x{} in {:.1} ms{}", trace_ms(), sites.len(), w, h, t.elapsed().as_secs_f64() * 1e3, if new_scene { " (waited)" } else { "" });
                }
                eng.drawn = drawn;
                eng.busy = true;
                self.frames.set(if new_scene { gate::Kind::Other } else { gate::Kind::Moving });
                let took = t.elapsed();
                if gate::ENABLED && took > gate::WORTH_CHECKING {
                    let busy = self.clock.and_then(|(_, c)| Some(gate::Clock::now()?.since(&c).0)).unwrap_or(1.0);
                    if gate::stalled(took, busy) {
                        if trace {
                            eprintln!("trace: {:>7.1} ms gpu: a frame held the window {:.1} ms with the CPUs {:.0}% busy: slower", trace_ms(), took.as_secs_f64() * 1e3, busy * 100.0);
                        }
                        self.slow |= self.gate.record(&gate::Verdict::Slower, rune::time::now());
                    } else if !new_scene {
                    } else if self.check.is_none() && self.references < gate::REFERENCES && gate::candidate(took, busy) {
                        self.references += 1;
                        self.check = Some((took, busy, reference(&f.rt.state, host, &sites, w, h)));
                    } else if trace {
                        eprintln!("trace: {:>7.1} ms gpu: a new view in {:.1} ms with the CPUs {:.0}% busy: not counted", trace_ms(), took.as_secs_f64() * 1e3, busy * 100.0);
                    }
                }
            } else if eng.busy && !eng.unchecked && shift.is_none() {
                eng.renderer.free_work();
                eng.busy = false;
            }
            let mut too_slow = std::mem::take(&mut self.slow);
            if let Some((took, busy, rx)) = &self.check
                && let Ok(cpu) = rx.try_recv()
            {
                let v = match cpu {
                    Some((cpu, others)) => {
                        let v = gate::judge(*took, *busy, cpu, others);
                        if trace {
                            eprintln!(
                                "trace: {:>7.1} ms gpu: a new view in {:.1} ms (CPUs {:.0}% busy), the CPU {:.1} ms (others {:.0}%): {v:?}",
                                trace_ms(),
                                took.as_secs_f64() * 1e3,
                                busy * 100.0,
                                cpu.as_secs_f64() * 1e3,
                                others * 100.0
                            );
                        }
                        v
                    }
                    None => gate::Verdict::Unsure("no CPU reference"),
                };
                too_slow = self.gate.record(&v, rune::time::now());
                self.check = None;
            }
            if too_slow {
                tracing::info!("the GPU draws pages slower than the CPU here ({}): CPU tiles from now on", eng.gpu.adapter);
                if trace {
                    eprintln!("trace: {:>7.1} ms gpu: slower than CPU tiles; pages go to them", trace_ms());
                }
                FAILED.store(true, Ordering::Relaxed);
                self.eng = None;
                if let (Some(id), Some(p)) = (adapter_id(f), self.slow_file()) {
                    remember(&p, &gate::Memory::tripped(remembered(&p).as_ref(), &id, now_secs()));
                }
                if let Some(s) = host.scenes(&f.rt.state) {
                    s.landed.store(true, Ordering::Release);
                }
                if let Some(w) = host.waker(&f.rt.state) {
                    w();
                }
                draw_ui(f, overlays);
                return;
            }
            let rects: Vec<([f32; 4], Clip)> = sites
                .iter()
                .map(|(i, r, _, _)| {
                    let inst = &f.rt.instances[*i as usize];
                    let clip = Clip { rect: inst.clip, radii: rune::render::unpack_clip_radii(inst.fade[3]) };
                    ([r[0], r[1], r[0] + r[2], r[1] + r[3]], clip)
                })
                .collect();
            let origin = shift.map_or([0.0, 0.0], |d| [-d[0], -d[1]]);
            eng.presenter.prepare(&eng.gpu.device, &eng.gpu.queue, view, &rects, (w, h), origin, !f.srgb_blend());
            let index: HashMap<u32, usize> = sites.iter().enumerate().map(|(n, (i, _, _, _))| (*i, n)).collect();
            let extra = overlays.prepare(f);
            let clear = f.rt.clear_color();
            f.prepare_ui();
            if !rendered && shift.is_none() && extra.is_none_or(|e| !e.fresh) {
                f.effects_unchanged();
            }
            let device = &eng.gpu.device;
            let presenter = &mut eng.presenter;
            self.drew = true;
            f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {
                if let Some(&n) = index.get(&site.index) {
                    if !site.in_layer {
                        presenter.draw(device, pass, site.format, n);
                    }
                    return;
                }
                overlays.draw(device, &eng.gpu.queue, pass, site);
            });
        }

        pub fn drew(&self) -> bool {
            self.drew
        }

        pub fn release_gpu(&mut self) {
            self.eng = None;
            self.key = None;
            self.losses += 1;
            tracing::warn!("GPU device lost ({} time(s) this session)", self.losses);
            if self.losses >= 2 {
                tracing::warn!("GPU device lost again: drawing pages with the CPU");
                FAILED.store(true, Ordering::Relaxed);
            }
        }

        pub fn animating(&self) -> bool {
            (self.pending.is_some() && rune::is_headless()) || self.eng.as_ref().is_some_and(|e| e.unchecked || e.busy)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{load_cache, save_cache};

        fn dir(name: &str) -> std::path::PathBuf {
            let d = std::env::temp_dir().join(format!("reader-rune-view-gpu-cache-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            d
        }

        fn a_damaged_or_foreign_pipeline_cache_is_never_used() {
            let d = dir("foreign");
            std::fs::create_dir_all(&d).unwrap();
            let file = d.join("gpu-pipelines.bin");
            std::fs::write(&file, b"not a pipeline cache this build wrote").unwrap();
            assert_eq!(load_cache(&file), None, "a foreign file would go to the driver");
            save_cache(&file, b"pipelines");
            assert_eq!(load_cache(&file).as_deref(), Some(b"pipelines".as_slice()));
            let mut b = std::fs::read(&file).unwrap();
            let last = b.len() - 1;
            b[last] ^= 1;
            std::fs::write(&file, &b).unwrap();
            assert_eq!(load_cache(&file), None, "a damaged file would go to the driver");
            let _ = std::fs::remove_dir_all(&d);
        }

        #[cfg(unix)]
        fn the_pipeline_cache_is_this_users_only() {
            use std::os::unix::fs::PermissionsExt;
            let d = dir("private");
            let file = d.join("cache").join("gpu-pipelines.bin");
            save_cache(&file, b"pipelines");
            let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&file), 0o600, "the cache file");
            assert_eq!(mode(file.parent().unwrap()), 0o700, "the cache folder");
            let victim = d.join("victim");
            std::fs::write(&victim, b"the victim's file").unwrap();
            std::os::unix::fs::symlink(&victim, file.with_extension("tmp")).unwrap();
            save_cache(&file, b"pipelines again");
            assert!(std::fs::read(&victim).unwrap() == b"the victim's file", "wrote through a planted symlink");
            let _ = std::fs::remove_dir_all(&d);
        }

        #[test]
        fn the_pipeline_cache_is_checked_and_private() {
            #[allow(unused_mut)]
            let mut cases: Vec<(&str, fn())> = vec![("a_damaged_or_foreign_pipeline_cache_is_never_used", a_damaged_or_foreign_pipeline_cache_is_never_used)];
            #[cfg(unix)]
            cases.push(("the_pipeline_cache_is_this_users_only", the_pipeline_cache_is_this_users_only));
            for (name, case) in cases {
                eprintln!("case: {name}");
                case();
            }
        }
    }
}

#[cfg(not(feature = "gpu"))]
mod imp {
    use super::{GpuConfig, GpuHost, Overlays, draw_ui};
    use reader_core::Document;
    use rune::{El, Waker};

    pub const MARK: u32 = 0x7000_0000;

    pub fn enabled() -> bool {
        false
    }

    pub fn scene_scale(rs: f32) -> f32 {
        rs
    }

    pub struct Scenes;

    impl Scenes {
        pub fn new(_trace: bool) -> Option<Self> {
            None
        }
        pub fn new_with_headless(_trace: bool, _headless_gpu: bool) -> Option<Self> {
            None
        }
        pub fn set_waker(&self, _w: Waker) {}
        pub fn take_landed(&self) -> bool {
            false
        }
        pub fn want(&self, _doc: &Document, _pages: impl IntoIterator<Item = usize>, _scale: f32) {}
        pub fn want_more(&self, _doc: &Document, _pages: impl IntoIterator<Item = usize>, _scale: f32) {}
        pub fn forget(&self, _doc: u64) {}
        pub fn invalidate_doc_layers(&self, _doc: u64) {}
        pub fn replace_doc(&self, _old: u64, _new: u64, _pairs: &[(usize, usize)], _redrawn: &std::collections::HashSet<usize>) {}
        pub fn draws(&self, _doc: u64, _page: usize) -> bool {
            false
        }
        pub fn has(&self, _doc: u64, _page: usize) -> bool {
            false
        }
        pub fn active(&self) -> bool {
            false
        }
        pub fn current(&self, _doc: &Document, _page: usize) -> Option<bool> {
            None
        }
        pub fn wait_idle(&self, _timeout: std::time::Duration) {}
        pub fn idle(&self) -> bool {
            true
        }
        pub fn on_gpu(&self) -> bool {
            false
        }
    }

    #[derive(Default)]
    pub struct PageCompositor;

    impl PageCompositor {
        pub fn new(_config: GpuConfig) -> Self {
            Self
        }
        pub fn render_frame<S: GpuHost>(&mut self, f: &mut rune::Frame<'_, S>, overlays: &mut dyn Overlays<S>) {
            draw_ui(f, overlays);
        }
        pub fn drew(&self) -> bool {
            false
        }
        pub fn release_gpu(&mut self) {}
        pub fn animating(&self) -> bool {
            false
        }
    }

    pub fn settle() {}

    pub fn effect(_doc: u64, _page: usize) -> El {
        rune::el()
    }
}

/// Ready-to-attach `rune::Compositor<S>` for any Rune host app embedding a [`crate::PdfView`].
///
/// Attach with `rune::App::new(spec).compositor(PdfCompositor::new(|s: &MyApp| &s.pdf))`.
/// When the `gpu` feature is disabled or unavailable at runtime, this transparently delegates to
/// Rune's standard CPU-tile UI pass.
pub struct PdfCompositor<S, F> {
    get: F,
    pages: Option<PageCompositor>,
    _marker: std::marker::PhantomData<fn(&S)>,
}

impl<S, F> PdfCompositor<S, F>
where
    F: Fn(&S) -> &crate::PdfView + 'static,
{
    pub fn new(get: F) -> Self {
        Self::with_config(get, GpuConfig::default())
    }

    pub fn with_config(get: F, config: GpuConfig) -> Self {
        let pages = enabled().then(|| PageCompositor::new(config));
        Self { get, pages, _marker: std::marker::PhantomData }
    }
}

impl<S: 'static, F: Fn(&S) -> &crate::PdfView + 'static> rune::Compositor<S> for PdfCompositor<S, F> {
    fn supports_cpu(&self) -> bool {
        true
    }

    fn render(&mut self, f: &mut rune::Frame<'_, S>) {
        let Some(pages) = self.pages.as_mut() else {
            f.draw_ui();
            return;
        };
        pages.render_for_view(f, &self.get);
    }

    fn release_gpu(&mut self) {
        if let Some(pages) = self.pages.as_mut() {
            pages.release_gpu();
        }
    }

    fn draws_own(&self) -> bool {
        self.pages.as_ref().is_some_and(|p| p.drew())
    }

    fn animating(&self) -> bool {
        self.pages.as_ref().is_some_and(|p| p.animating())
    }

    fn partial_frames(&self) -> bool {
        true
    }
}

impl PageCompositor {
    /// Render GPU pages for a host state `S` that exposes a [`crate::PdfView`] via `get`, without
    /// requiring `S` to implement [`GpuHost`].
    pub fn render_for_view<S, F>(&mut self, f: &mut rune::Frame<'_, S>, get: &F)
    where
        F: Fn(&S) -> &crate::PdfView,
    {
        #[cfg(not(feature = "gpu"))]
        {
            let _ = get;
            f.draw_ui();
        }
        #[cfg(feature = "gpu")]
        {
            let mut none = NoOverlays;
            self.render_frame_access(f, &mut none, &PdfViewHost(get));
        }
    }
}