//! Page-view image right-click context menu (`Copy image` / `Save image…`) driven through the real
//! desktop app (`reader_desktop::build_headless_app` on Rune's headless `Runtime`):
//! - Normal page (upright JPEG + RGB images, overlapping & separate)
//! - Rotated page (`/Rotate 90`)
//! - Cropped page (`CropBox [50 60 450 560]`)
//! across arbitrary zoom levels, fit modes, scrolling, text selection preservation, and menu
//! dispatch with zero panics.
//!
//! `--plant-bug` (`page-image-ctx-miss-rotated`) skips image hit-testing on rotated pages so Tear
//! catches and shrinks the defect.

use crate::common;
use reader_core::{Point, Rect};
use reader_desktop::app::App;
use reader_desktop::own_menu::Open as MenuOpen;
use reader_desktop::reading::images as page_images;
use reader_desktop::rune::{Env, Key, KeyEvent, Mods, Runtime, Tx};
use reader_desktop::tab::Fit;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use tear_host::{Choice, ErasedTest, Failure, Host, HostCtx, Hosts, Sent, Test, TestInfo, World};

const HOST: &str = "page-image-ctx";
const BUG: &str = "page-image-ctx-miss-rotated";
const WINDOW: (f32, f32) = (1180.0, 860.0);
const FRAME: f64 = 1.0 / 60.0;
const MAX_STEPS: u32 = 16;

fn build_fixture_pdf() -> Vec<u8> {
    // 12x12 JPEG image (red) + 8x8 uncompressed RGB image (blue).
    let mut raw = Vec::with_capacity(12 * 12 * 3);
    for _ in 0..(12 * 12) {
        raw.extend_from_slice(&[215u8, 45, 55]);
    }
    let mut jpg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpg, 90).encode(&raw, 12, 12, jpeg_encoder::ColorType::Rgb).unwrap();
    let mut im_jpg = format!(
        "<< /Type /XObject /Subtype /Image /Width 12 /Height 12 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
        jpg.len()
    )
    .into_bytes();
    im_jpg.extend_from_slice(&jpg);
    im_jpg.extend_from_slice(b"\nendstream");

    let mut rgb_data = Vec::with_capacity(8 * 8 * 3);
    for _ in 0..(8 * 8) {
        rgb_data.extend_from_slice(&[35u8, 125, 225]);
    }
    let mut im_rgb = format!(
        "<< /Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
        rgb_data.len()
    )
    .into_bytes();
    im_rgb.extend_from_slice(&rgb_data);
    im_rgb.extend_from_slice(b"\nendstream");

    let stream = |body: &[u8]| {
        let mut v = format!("<< /Length {} >>\nstream\n", body.len()).into_bytes();
        v.extend_from_slice(body);
        v.extend_from_slice(b"\nendstream");
        v
    };

    // Page 0 (400x500): text at top + JPEG at page space [60..240, 140..280] + RGB at [200..340, 320..440].
    let c0 = stream(
        b"BT /F1 18 Tf 40 460 Td (Page view image test) Tj ET\n\
          q 180 0 0 140 60 220 cm /Im1 Do Q\n\
          q 140 0 0 120 200 60 cm /Im2 Do Q\n",
    );
    // Page 1 (400x500, /Rotate 90 -> 500x400): JPEG at PDF [60..200, 220..360] -> page space [220..360, 60..200].
    let c1 = stream(b"q 140 0 0 140 60 220 cm /Im1 Do Q\n");
    // Page 2 (MediaBox [0 0 500 600], CropBox [50 60 450 560] -> 400x500): RGB at PDF [130..290, 260..420] -> page space [80..240, 140..300].
    let c2 = stream(b"q 160 0 0 160 130 260 cm /Im2 Do Q\n");

    let res = "<< /Font << /F1 9 0 R >> /XObject << /Im1 10 0 R /Im2 11 0 R >> >>";
    let objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 500] /Resources {res} /Contents 6 0 R >>").into_bytes(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 500] /Rotate 90 /Resources {res} /Contents 7 0 R >>").into_bytes(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 500 600] /CropBox [50 60 450 560] /Resources {res} /Contents 8 0 R >>").into_bytes(),
        c0,
        c1,
        c2,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        im_jpg,
        im_rgb,
    ];

    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offs = Vec::with_capacity(objs.len());
    for (i, body) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offs {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

/// Known page-space hit centers and miss spots matching `build_fixture_pdf`.
fn image_point(page: usize, which: u8) -> Point {
    match (page, which % 2) {
        (0, 0) => Point::new(150.0, 210.0),
        (0, _) => Point::new(270.0, 380.0),
        (1, _) => Point::new(290.0, 130.0),
        _ => Point::new(160.0, 220.0),
    }
}

fn miss_point(page: usize) -> Point {
    match page {
        0 => Point::new(20.0, 20.0),
        1 => Point::new(40.0, 350.0),
        _ => Point::new(20.0, 20.0),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Action {
    SetZoom { pct: u16 },
    Fit { page: bool },
    RightClickImage { page: u8, which: u8 },
    RightClickMiss { page: u8 },
    TriggerCopyImage,
    TriggerSaveImage,
    SelectAllAndRightClickImage,
    Escape,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snap {
    pub menu_open: bool,
    pub has_copy_image: bool,
    pub has_save_image: bool,
    pub menu_a11y_has_copy: bool,
    pub menu_a11y_has_save: bool,
    pub pill: Option<String>,
    pub has_error: bool,
    pub has_selection: bool,
    pub valid_png: bool,
    pub valid_save_bytes: bool,
}

#[derive(Default, Serialize)]
pub struct Model {
    pub menu_open: bool,
    pub menu_has_image: bool,
    pub has_selection: bool,
}

type Rt = Runtime<App>;
type Job = Box<dyn FnOnce(&mut Rt) -> Result<Snap, String> + Send>;

enum Cmd {
    Run(Job, Sender<Result<Snap, String>>),
    Close(Sender<()>),
}

pub struct CtxApp {
    tx: Sender<Cmd>,
    join: Option<std::thread::JoinHandle<()>>,
    bug: bool,
}

impl CtxApp {
    fn start(dir: PathBuf, bug: bool) -> Result<Self, Failure> {
        let pdf_path = dir.join("images.pdf");
        std::fs::write(&pdf_path, build_fixture_pdf()).map_err(|e| Failure::assert("fixture", e.to_string()))?;
        let (tx, rx) = channel();
        let (ready, built) = channel();
        let join = std::thread::Builder::new()
            .name("page-image-ctx".into())
            .spawn(move || owner(dir, pdf_path, rx, ready))
            .map_err(|e| Failure::assert("page-image-ctx/thread", e.to_string()))?;
        built.recv().map_err(|_| Failure::assert("page-image-ctx/start", "app thread stopped"))??;
        Ok(Self { tx, join: Some(join), bug })
    }

    fn run<F>(&self, f: F) -> Result<Snap, String>
    where
        F: FnOnce(&mut Rt) -> Result<Snap, String> + Send + 'static,
    {
        let (out, reply) = channel();
        self.tx.send(Cmd::Run(Box::new(f), out)).map_err(|_| "app thread gone".to_string())?;
        reply.recv().map_err(|_| "app thread stopped".to_string())?
    }
}

impl Drop for CtxApp {
    fn drop(&mut self) {
        if let Some(join) = self.join.take() {
            let (out, ack) = channel();
            let _ = self.tx.send(Cmd::Close(out));
            let _ = ack.recv();
            let _ = join.join();
        }
    }
}

fn settle(rt: &mut Rt) {
    rt.invalidate();
    for _ in 0..3 {
        rt.frame(FRAME);
    }
}

fn owner(dir: PathBuf, pdf: PathBuf, rx: Receiver<Cmd>, ready: Sender<Result<(), Failure>>) {
    // SAFETY: tear runs one trial at a time in this host process.
    unsafe {
        std::env::set_var("RUNE_DIRS_ROOT", dir.join("dirs"));
        std::env::set_var("READER_GPU", "0");
    }
    reader_desktop::init_headless_process();
    let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let app = reader_desktop::build_headless_app(WINDOW);
        let mut rt = app.headless_runtime(WINDOW, Env::new(false, 1.0));
        rt.frame(FRAME);
        rt.state.open_path(pdf);
        settle(&mut rt);
        rt
    }));
    let mut rt = match built {
        Ok(rt) => rt,
        Err(_) => {
            let _ = ready.send(Err(Failure::assert("page-image-ctx/start", "panic starting app")));
            return;
        }
    };
    if ready.send(Ok(())).is_err() {
        return;
    }
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Run(job, out) => {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&mut rt))).unwrap_or_else(|_| Err("panic in step".into()));
                let _ = out.send(res);
            }
            Cmd::Close(out) => {
                drop(rt);
                let _ = out.send(());
                return;
            }
        }
    }
}

fn snap_of(rt: &Rt, valid_png: bool, valid_save_bytes: bool) -> Snap {
    let menu = rt.state.own_menu.as_ref();
    Snap {
        menu_open: menu.is_some(),
        has_copy_image: menu.is_some_and(|m| m.has_item("copy-image")),
        has_save_image: menu.is_some_and(|m| m.has_item("save-image")),
        menu_a11y_has_copy: rt.find("own-menu-copy-image").is_some(),
        menu_a11y_has_save: rt.find("own-menu-save-image").is_some(),
        pill: page_images::pill(&rt.state),
        has_error: page_images::error_pill(&rt.state, reader_desktop::chrome::kit(false)).is_some(),
        has_selection: reader_desktop::export::has_selection(&rt.state),
        valid_png,
        valid_save_bytes,
    }
}

fn local_for_page_point(rt: &Rt, page: usize, pt: Point) -> Result<(f32, f32), String> {
    let tab = rt.state.tab().ok_or("no active tab")?;
    let v = tab.view.layout.to_view(page, pt);
    Ok((v.x - tab.view.scroll[0], v.y - tab.view.scroll[1]))
}

fn apply(rt: &mut Rt, action: &Action, bug: bool) -> Result<Snap, String> {
    match action {
        Action::SetZoom { pct } => {
            rt.state.own_menu = None;
            rt.state.set_zoom(f32::from(*pct) / 100.0, None);
            settle(rt);
            Ok(snap_of(rt, false, false))
        }
        Action::Fit { page } => {
            rt.state.own_menu = None;
            rt.state.fit(if *page { Fit::Page } else { Fit::Width });
            settle(rt);
            Ok(snap_of(rt, false, false))
        }
        Action::RightClickImage { page, which } => {
            let p = *page as usize;
            rt.state.own_menu = None;
            if let Some(tab) = rt.state.tab_mut() {
                tab.view.selection = None;
            }
            rt.state.go_to_page(p, None);
            settle(rt);
            let pt = image_point(p, *which);
            let local = local_for_page_point(rt, p, pt)?;
            let mut tx = Tx::default();
            if bug && p == 1 {
                // Planted defect: right-click on rotated page misses image bounds.
                let bad = local_for_page_point(rt, p, miss_point(p))?;
                reader_desktop::chrome::page_menu_at(&mut rt.state, bad, 220.0, 220.0, &mut tx);
            } else {
                reader_desktop::chrome::page_menu_at(&mut rt.state, local, 220.0, 220.0, &mut tx);
            }
            settle(rt);
            Ok(snap_of(rt, false, false))
        }
        Action::RightClickMiss { page } => {
            let p = *page as usize;
            rt.state.own_menu = None;
            if let Some(tab) = rt.state.tab_mut() {
                tab.view.selection = None;
            }
            rt.state.go_to_page(p, None);
            settle(rt);
            let local = local_for_page_point(rt, p, miss_point(p))?;
            let mut tx = Tx::default();
            reader_desktop::chrome::page_menu_at(&mut rt.state, local, 160.0, 160.0, &mut tx);
            settle(rt);
            Ok(snap_of(rt, false, false))
        }
        Action::TriggerCopyImage => {
            let mut tx = Tx::default();
            if !MenuOpen::select(&mut rt.state, "copy-image", &mut tx) {
                return Err("copy-image not present in open menu".into());
            }
            settle(rt);
            // Also verify PNG generation directly for page 0 image 0.
            let doc = rt.state.tab().and_then(|t| t.doc.clone()).ok_or("no doc")?;
            let hit = page_images::hit_at(&mut rt.state, 0, [150.0, 210.0]).ok_or("no hit")?;
            let png = page_images::page_image_png(&doc, &hit, 1.0).ok_or("no png")?;
            Ok(snap_of(rt, png.starts_with(b"\x89PNG\r\n\x1a\n"), false))
        }
        Action::TriggerSaveImage => {
            let mut tx = Tx::default();
            if !MenuOpen::select(&mut rt.state, "save-image", &mut tx) {
                return Err("save-image not present in open menu".into());
            }
            settle(rt);
            // Verify save source yields valid original JPEG or PNG bytes cleanly.
            let doc = rt.state.tab().and_then(|t| t.doc.clone()).ok_or("no doc")?;
            let hit = page_images::hit_at(&mut rt.state, 0, [150.0, 210.0]).ok_or("no hit")?;
            let src = page_images::page_image_save_source(&doc, &hit);
            let valid = matches!(src, Some(reader_ops::inspect::PixelData::Encoded { ref bytes, ext: "jpg" }) if bytes.starts_with(&[0xFF, 0xD8]));
            // Verify RGB image produces raw pixels (encoded as PNG on save).
            let hit_rgb = page_images::hit_at(&mut rt.state, 2, [160.0, 220.0]).ok_or("no rgb hit")?;
            let rect = Rect::new(hit_rgb.visible_bbox[0], hit_rgb.visible_bbox[1], hit_rgb.visible_bbox[2], hit_rgb.visible_bbox[3]);
            let png = page_images::page_image_png(&doc, &hit_rgb, 1.0).ok_or("no rgb png")?;
            let _ = rect;
            Ok(snap_of(rt, png.starts_with(b"\x89PNG\r\n\x1a\n"), valid))
        }
        Action::SelectAllAndRightClickImage => {
            rt.state.own_menu = None;
            rt.state.go_to_page(0, None);
            settle(rt);
            rt.state.select_all();
            settle(rt);
            let local = local_for_page_point(rt, 0, image_point(0, 0))?;
            let mut tx = Tx::default();
            reader_desktop::chrome::page_menu_at(&mut rt.state, local, 220.0, 220.0, &mut tx);
            settle(rt);
            Ok(snap_of(rt, false, false))
        }
        Action::Escape => {
            rt.key(KeyEvent { key: Key::Escape, mods: Mods::default() });
            if let Some(tab) = rt.state.tab_mut() {
                tab.view.selection = None;
            }
            settle(rt);
            Ok(snap_of(rt, false, false))
        }
    }
}

pub struct PageImageCtxHost;

impl Host for PageImageCtxHost {
    type App = CtxApp;
    type Action = Action;
    type Reply = Snap;
    type Snap = Snap;

    fn open(&self, ctx: &HostCtx) -> Result<CtxApp, Failure> {
        let dir = common::trial_dir(ctx, HOST)?;
        CtxApp::start(dir, ctx.bug.as_deref() == Some(BUG))
    }

    fn act(&self, app: &mut CtxApp, action: Action, _ctx: &HostCtx) -> Result<Snap, Failure> {
        let bug = app.bug;
        app.run(move |rt| apply(rt, &action, bug)).map_err(|e| Failure::assert(HOST, e))
    }

    fn observe(&self, app: &CtxApp, _ctx: &HostCtx) -> Option<Snap> {
        app.run(|rt| Ok(snap_of(rt, false, false))).ok()
    }
}

pub struct PageImageCtxTest;

impl Test for PageImageCtxTest {
    type State = Model;
    type Action = Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: HOST.into(),
            description: Some("Page-view right-click on embedded PDF images shows Copy image / Save image… across normal, rotated, cropped, and zoomed pages".into()),
            max_steps: Some(MAX_STEPS),
            bug: Some(BUG.into()),
            ..Default::default()
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host(HOST, PageImageCtxHost)
    }

    fn state(&self) -> Model {
        Model::default()
    }

    fn choices(&self, w: &World<'_, Model>) -> Vec<Choice<Action>> {
        let mut out = vec![
            Choice::exact(Action::RightClickImage { page: 0, which: 0 }).weight(3),
            Choice::exact(Action::RightClickImage { page: 0, which: 1 }).weight(2),
            Choice::exact(Action::RightClickImage { page: 1, which: 0 }).weight(3),
            Choice::exact(Action::RightClickImage { page: 2, which: 0 }).weight(3),
            Choice::exact(Action::RightClickMiss { page: 0 }).weight(2),
            Choice::exact(Action::RightClickMiss { page: 1 }).weight(2),
            Choice::exact(Action::RightClickMiss { page: 2 }).weight(2),
            Choice::exact(Action::SetZoom { pct: 75 }).weight(1),
            Choice::exact(Action::SetZoom { pct: 150 }).weight(1),
            Choice::exact(Action::SetZoom { pct: 200 }).weight(1),
            Choice::exact(Action::Fit { page: false }).weight(1),
            Choice::exact(Action::Fit { page: true }).weight(1),
            Choice::exact(Action::SelectAllAndRightClickImage).weight(2),
            Choice::exact(Action::Escape).weight(1),
        ];
        if w.state.menu_open && w.state.menu_has_image {
            out.push(Choice::exact(Action::TriggerCopyImage).weight(5));
            out.push(Choice::exact(Action::TriggerSaveImage).weight(5));
        }
        out
    }

    fn act(&self, w: &mut World<'_, Model>, action: Action) -> Result<(), Failure> {
        match &action {
            Action::RightClickImage { .. } => {
                w.state.menu_open = true;
                w.state.menu_has_image = true;
                w.state.has_selection = false;
            }
            Action::RightClickMiss { .. } => {
                w.state.menu_open = true;
                w.state.menu_has_image = false;
                w.state.has_selection = false;
            }
            Action::TriggerCopyImage | Action::TriggerSaveImage => {
                w.state.menu_open = false;
                w.state.menu_has_image = false;
            }
            Action::SelectAllAndRightClickImage => {
                w.state.menu_open = true;
                w.state.menu_has_image = false;
                w.state.has_selection = true;
            }
            Action::SetZoom { .. } | Action::Fit { .. } => {
                w.state.menu_open = false;
                w.state.menu_has_image = false;
            }
            Action::Escape => {
                w.state.menu_open = false;
                w.state.menu_has_image = false;
                w.state.has_selection = false;
            }
        }
        w.send(HOST, action);
        Ok(())
    }

    fn reply(&self, _w: &mut World<'_, Model>, sent: &Sent, reply: Value) -> Result<(), Failure> {
        let snap: Snap = serde_json::from_value(reply).map_err(|e| Failure::assert("reply", e.to_string()))?;
        if snap.has_error {
            return Err(Failure::assert("no-error-pill", "unexpected page image error pill"));
        }
        match sent.decode::<Action>()? {
            Action::RightClickImage { page, .. } => {
                if !snap.menu_open || !snap.has_copy_image || !snap.has_save_image {
                    return Err(Failure::assert("image-menu-items", format!("page {page}: expected Copy image and Save image… in menu, got {snap:?}")));
                }
                if !snap.menu_a11y_has_copy || !snap.menu_a11y_has_save {
                    return Err(Failure::assert("image-menu-a11y", format!("page {page}: expected own-menu-copy-image and own-menu-save-image in live tree, got {snap:?}")));
                }
            }
            Action::RightClickMiss { page } => {
                if !snap.menu_open || snap.has_copy_image || snap.has_save_image {
                    return Err(Failure::assert("miss-menu-items", format!("page {page}: expected no image actions outside image bounds, got {snap:?}")));
                }
            }
            Action::TriggerCopyImage => {
                if snap.menu_open || !snap.valid_png || snap.pill.is_none() {
                    return Err(Failure::assert("copy-image", format!("expected menu closed, valid PNG, and Copied pill, got {snap:?}")));
                }
            }
            Action::TriggerSaveImage => {
                if snap.menu_open || !snap.valid_png || !snap.valid_save_bytes {
                    return Err(Failure::assert("save-image", format!("expected menu closed and valid JPEG/PNG output, got {snap:?}")));
                }
            }
            Action::SelectAllAndRightClickImage => {
                if !snap.has_selection || !snap.menu_open || snap.has_copy_image || snap.has_save_image {
                    return Err(Failure::assert("selection-preserved", format!("expected text selection menu without overriding selection, got {snap:?}")));
                }
            }
            Action::SetZoom { .. } | Action::Fit { .. } | Action::Escape => {}
        }
        Ok(())
    }

    fn check(&self, w: &World<'_, Model>) -> Result<(), Failure> {
        let snap: Snap = serde_json::from_value(w.snapshot(HOST).cloned().unwrap_or_default()).map_err(|e| Failure::assert("snapshot", e.to_string()))?;
        if snap.menu_open != w.state.menu_open {
            return Err(Failure::assert("menu-open", format!("expected menu_open={}, got {}", w.state.menu_open, snap.menu_open)));
        }
        if snap.has_copy_image != (w.state.menu_open && w.state.menu_has_image) {
            return Err(Failure::assert("menu-copy", format!("expected has_copy_image={}, got {}", w.state.menu_open && w.state.menu_has_image, snap.has_copy_image)));
        }
        if snap.has_save_image != (w.state.menu_open && w.state.menu_has_image) {
            return Err(Failure::assert("menu-save", format!("expected has_save_image={}, got {}", w.state.menu_open && w.state.menu_has_image, snap.has_save_image)));
        }
        Ok(())
    }
}

pub fn tests() -> Vec<Box<dyn ErasedTest>> {
    vec![Box::new(PageImageCtxTest)]
}