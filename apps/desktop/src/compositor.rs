//! The frame's compositor, on every build: the GPU page renderer where it is on, and the 3D
//! viewports the pages show (src/scene3d).
//!
//! It is compiled and attached on every target, the browser's included. With `feature = "gpu"`
//! off (and in the browser) `gpu::Compositor` doesn't exist and pages are Rune's own, but a
//! `0x3D00_0000` effect slot still draws its model; a frame with neither costs one look at the
//! instances and Rune's default drawing.
//!
//! `Scene3DGpu` makes every pipeline, buffer and texture on the device the frame draws with and
//! keeps none of them past it: no `wgpu::Device` or `Queue` is stored, so a lost D3D12 device
//! takes all of it along and the replacement device builds its own from nothing. Nothing is
//! built until the first frame that has a 3D slot in it.

use crate::app::App;
use crate::scene3d::{AnnotKey, LoadState, MARK_3D};
use reader_render_3d::{Clip, GpuScene, Presenter, RenderTarget, Renderer3D};
use rune::render::EffectSite;
use rune::wgpu;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub use reader_rune_view::gpu::{Overlay, Overlays, draw_ui};

/// The window's compositor.
pub struct Compositor {
    /// The GPU page engine, when the feature is built in and `READER_GPU` allows it.
    #[cfg(feature = "gpu")]
    pages: Option<crate::gpu::Compositor>,
    /// The 3D half.
    scene: Scene3DGpu,
}

/// The compositor `main` attaches on every build.
pub fn compositor(trace: bool) -> Compositor {
    #[cfg(feature = "gpu")]
    let pages = crate::gpu::enabled().then(|| crate::gpu::compositor(trace));
    Compositor {
        #[cfg(feature = "gpu")]
        pages,
        scene: Scene3DGpu::new(trace),
    }
}

impl rune::Compositor<App> for Compositor {
    // The first page is ordinary tiles. Rune can paint it before the device is ready;
    // draw_ui reports NeedsGpu when a page or 3D viewport actually has an effect slot.
    fn supports_cpu(&self) -> bool {
        true
    }

    fn render(&mut self, f: &mut rune::Frame<'_, App>) {
        #[cfg(feature = "gpu")]
        if let Some(pages) = self.pages.as_mut() {
            pages.render_frame(f, &mut self.scene);
            return;
        }
        draw_ui(f, &mut self.scene);
    }

    fn release_gpu(&mut self) {
        #[cfg(feature = "gpu")]
        if let Some(pages) = self.pages.as_mut() {
            pages.release_gpu();
        }
        self.scene.release();
    }

    /// Only when the pages or a viewport actually painted one: an idle window, or one with a
    /// document and no GPU, is Rune's default frame and goes to rest.
    fn draws_own(&self) -> bool {
        #[cfg(feature = "gpu")]
        if self.pages.as_ref().is_some_and(|p| p.drew()) {
            return true;
        }
        self.scene.drew
    }

    fn animating(&self) -> bool {
        #[cfg(feature = "gpu")]
        if self.pages.as_ref().is_some_and(|p| p.animating()) {
            return true;
        }
        // A viewport redraws in the frame its state changes in and then rests.
        self.scene.animating()
    }

    /// Everything painted goes through `draw_with` and stays inside the slot's scissor.
    fn partial_frames(&self) -> bool {
        true
    }
}

/// One slot of this frame that a 3D viewport is open for.
struct Slot {
    key: AnnotKey,
    /// Page device pixels: position and size (`Instance::rect`).
    rect: [f32; 4],
}

/// A viewport's offscreen picture and the revision it shows.
struct Target3D {
    target: RenderTarget,
    /// The `Viewport3D::rev` the pixels were rendered at; `u64::MAX` forces a render (new
    /// target, new size, a scene uploaded).
    rendered: u64,
    /// The requested size, before the device's own limit clamped it.
    size: (u32, u32),
}

impl Target3D {
    fn new(device: &wgpu::Device, width: u32, height: u32, samples: u32) -> Self {
        Self { target: RenderTarget::new(device, width, height, samples), rendered: u64::MAX, size: (0, 0) }
    }
}

/// The 3D half of the compositor: every device-bound thing a 3D viewport needs, and only for
/// the viewports that are open and on screen.
#[derive(Default)]
pub struct Scene3DGpu {
    /// The device the resources were made on.
    key: Option<rune::compose::DeviceKey>,
    /// Pipelines and layouts: built on the first frame that has a 3D slot.
    renderer: Option<Renderer3D>,
    /// The blitter each viewport lands through.
    presenter: Option<Presenter>,
    /// Each viewport's scene, with the identity of the `Arc<Scene>` it was uploaded from, so an
    /// edit that hands the tab another document uploads again.
    scenes: HashMap<AnnotKey, (u64, GpuScene)>,
    targets: HashMap<AnnotKey, Target3D>,
    /// A viewport's pixels were painted into the frame's pass.
    drew: bool,
    /// Trace the first viewport's pipeline build with `READER_TRACE`.
    trace: bool,
}

impl Scene3DGpu {
    fn new(trace: bool) -> Self {
        Self { trace, ..Default::default() }
    }

    /// A viewport redraws in the frame its revision changes in, so nothing is left moving.
    fn animating(&self) -> bool {
        false
    }

    /// Drop everything made on the device, at once: `release_gpu`, or another device's frame.
    fn release(&mut self) {
        self.renderer = None;
        self.presenter = None;
        self.scenes.clear();
        self.targets.clear();
        self.key = None;
        self.drew = false;
    }

    /// Render the 3D slots of this frame into their targets, inside the frame's encoder, after
    /// which `blit` paints them.
    fn prepare_slots(&mut self, f: &mut rune::Frame<'_, App>) -> Option<Overlay> {
        if self.key != Some(f.device_key()) {
            self.release();
            self.key = Some(f.device_key());
        }
        self.drew = false;

        // The common frame, of a document without 3D: nothing is open and nothing is held. No
        // scan of the instances, no allocation, no GPU call.
        let held = !self.scenes.is_empty() || !self.targets.is_empty();
        if !held && !f.rt.state.tabs.iter().any(|tab| tab.scene3d.active.is_some()) {
            return None;
        }

        // What is open in the app: what a frame may draw and what it keeps. A page turned away,
        // a tab closed or a viewport deactivated leaves this set on the next frame.
        let mut open: HashSet<AnnotKey> = HashSet::new();
        for tab in &f.rt.state.tabs {
            if let Some(vp) = &tab.scene3d.active {
                open.insert(vp.key);
            }
        }
        self.scenes.retain(|key, _| open.contains(key));
        self.targets.retain(|key, _| open.contains(key));

        let mut slots: Vec<Slot> = Vec::new();
        for inst in &f.rt.instances {
            if inst.params[1] != rune::render::KIND_EFFECT {
                continue;
            }
            let mark = inst.border[0] as u32 | ((inst.border[1] as u32) << 16);
            if mark & 0xFFFF_0000 != MARK_3D {
                continue;
            }
            let key = AnnotKey::from_payload(inst.uv);
            if open.contains(&key) && inst.rect[2] > 0.0 && inst.rect[3] > 0.0 {
                slots.push(Slot { key, rect: inst.rect });
            }
        }
        if slots.is_empty() {
            return None;
        }

        if self.renderer.is_none() {
            // The first slot of the session: the poster still covers it while these build.
            let renderer = Renderer3D::new(f.device, 4);
            if self.trace {
                eprintln!("trace: {:>7.1} ms 3D: pipelines built for {} viewport(s)", crate::app::process_ms(), slots.len());
            }
            self.presenter = Some(Presenter::new(f.device));
            self.renderer = Some(renderer);
        }
        let samples = self.renderer.as_ref().map_or(1, |renderer| renderer.samples());

        let (device, queue) = (f.device, f.queue);
        let encoder = &mut *f.encoder;
        // Filling the window, a model whose view names no `/BG` stands on the window's own ground
        // (dark in dark mode) rather than a slab of white; in its place on the page, on the paper's
        // white. An opaque one only: a see-through window's clear is nothing to stand on.
        let window = Some(f.rt.clear_color()).filter(|c| c[3] >= 1.0);
        let state = &mut f.rt.state;
        let mut fresh = false;
        let mut drawable = false;

        for slot in &slots {
            // The viewport showing this slot, when its model is decoded.
            let mut found = None;
            for tab in state.tabs.iter_mut() {
                let Some(vp) = tab.scene3d.active.as_mut() else { continue };
                if vp.key == slot.key
                    && let LoadState::Ready(viewer) = &mut vp.state
                {
                    found = Some((&mut vp.rev, viewer, vp.expanded));
                    break;
                }
            }
            let Some((rev, viewer, expanded)) = found else { continue };
            let ground = window.filter(|_| expanded);
            let Some(renderer) = self.renderer.as_mut() else { break };

            // The scene's identity: a new decode of the same annotation is another `Arc`.
            let generation = Arc::as_ptr(viewer.scene()) as u64;
            let mut upload = true;
            if let Some((generation_then, _)) = self.scenes.get(&slot.key) {
                upload = *generation_then != generation;
            }
            if upload {
                let scene = renderer.upload_scene(device, queue, viewer.scene());
                self.scenes.insert(slot.key, (generation, scene));
            }

            let width = slot.rect[2].round().max(1.0) as u32;
            let height = slot.rect[3].round().max(1.0) as u32;
            let target = self.targets.entry(slot.key).or_insert_with(|| Target3D::new(device, width, height, samples));
            target.target.set_size(width, height);
            target.target.ensure(device, samples);
            let actual = target.target.size();
            if target.size != actual {
                // The device's texture limit cut it down: the presenter stretches it back.
                target.size = actual;
                target.rendered = u64::MAX;
            }
            if upload {
                target.rendered = u64::MAX;
            }
            drawable = true;
            // Expanding, or the theme changing, clears to another ground: render again.
            if target.target.set_ground(ground) {
                target.rendered = u64::MAX;
            }
            if target.rendered == *rev {
                // The camera, view and mode are the ones these pixels show.
                continue;
            }
            let Some((_, scene)) = self.scenes.get_mut(&slot.key) else { continue };
            renderer.render(device, queue, encoder, &mut target.target, scene, viewer);
            target.rendered = *rev;
            fresh = true;
        }

        drawable.then_some(Overlay { draws: true, fresh })
    }

    /// Blit a viewport's rendered target into its slot, cut to the slot's rounded rectangle.
    fn blit(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, pass: &mut wgpu::RenderPass<'_>, site: &EffectSite<'_>) -> bool {
        if site.mark & 0xFFFF_0000 != MARK_3D {
            return false;
        }
        let key = AnnotKey::from_payload(site.data);
        let Some(target) = self.targets.get(&key) else { return false };
        let Some(presenter) = self.presenter.as_mut() else { return false };
        // A slot inside an isolated layer is in the layer's pixels, not the window's.
        let (ox, oy) = (site.origin[0], site.origin[1]);
        let r = site.instance.rect;
        let rect = [r[0] - ox, r[1] - oy, r[0] + r[2] - ox, r[1] + r[3] - oy];
        if rect[2] <= rect[0] || rect[3] <= rect[1] {
            return false;
        }
        let c = site.instance.clip;
        let clip = Clip { rect: [c[0] - ox, c[1] - oy, c[2] - ox, c[3] - oy], radii: rune::render::unpack_clip_radii(site.instance.fade[3]) };
        // The source's pixel 0 sits at the slot's top-left corner of the pass.
        presenter.prepare_for(device, queue, target.target.view(), &[(rect, clip)], (site.size[0], site.size[1]), [-rect[0], -rect[1]], site.format);
        presenter.draw(device, pass, site.format, 0);
        self.drew = true;
        true
    }
}

impl Overlays<App> for Scene3DGpu {
    fn prepare(&mut self, f: &mut rune::Frame<'_, App>) -> Option<Overlay> {
        self.prepare_slots(f)
    }

    fn draw(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, pass: &mut wgpu::RenderPass<'_>, site: &EffectSite<'_>) -> bool {
        self.blit(device, queue, pass, site)
    }
}
