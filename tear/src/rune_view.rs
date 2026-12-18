//! Standalone embeddable `reader-rune-view::PdfView` property test driven through Rune's real
//! headless runtime: mounts `PdfView` inside a host app's sub-rect beside a focusable sibling
//! control, then runs seeded shrinkable sequences of scroll, wheel, zoom, fit, arrange, page jump,
//! Back/Forward, text selection, search, sub-rect resize, theme swap, focus/keymap isolation, and
//! document reload/clear.
//!
//! `--plant-bug` skips updating `PdfView` layout on sub-rect resize (`rune-view-bounds-drift`);
//! the bounds and fit invariants catch it immediately.

use reader_rune_view::rune::{Color, Env, Key, KeyEvent, Mods, Runtime, Tx, col, el, row};
use reader_rune_view::{Arrange, Fit, PdfView, PdfViewEvent, PdfViewTheme};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;
use tear_host::{Choice, ErasedTest, Failure, Host, HostCtx, Hosts, Sent, Test, TestInfo, World};

const HOST: &str = "rune-view";
const BUG: &str = "rune-view-bounds-drift";
const MAX_STEPS: usize = 25;
const FRAME: f64 = 1.0 / 60.0;

// ---- Self-contained PDF fixtures ---------------------------------------------------------------

fn make_pdf(pages: &[(f64, f64, &str)]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut objs: Vec<Vec<u8>> = Vec::new();
    let font_obj = 3 + pages.len() * 2;
    let kids: Vec<String> = (0..pages.len()).map(|i| format!("{} 0 R", 3 + i)).collect();
    objs.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()).into_bytes());
    for (i, &(w, h, _)) in pages.iter().enumerate() {
        let content_obj = 3 + pages.len() + i;
        objs.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Resources << /Font << /F1 {font_obj} 0 R >> >> /Contents {content_obj} 0 R >>"
            )
            .into_bytes(),
        );
    }
    for &(_, _, text) in pages {
        let body = format!("0.1 0.1 0.1 rg BT /F1 24 Tf 50 650 Td ({text}) Tj ET");
        objs.push(format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()).into_bytes());
    }
    objs.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec());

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
    out.extend_from_slice(format!("trailer << /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

fn fixture_bytes(kind: u8) -> (Vec<u8>, usize, usize) {
    match kind % 2 {
        0 => {
            // 6 pages; "Alpha" appears on pages 0, 2, 4 (3 matches).
            let pages = [
                (612.0, 792.0, "Alpha Chapter One Hello World"),
                (612.0, 792.0, "Beta Chapter Two Summary"),
                (792.0, 612.0, "Alpha Chapter Three Landscape"),
                (612.0, 792.0, "Gamma Chapter Four Details"),
                (612.0, 792.0, "Alpha Chapter Five Conclusion"),
                (612.0, 792.0, "Delta Appendix Six"),
            ];
            (make_pdf(&pages), 6, 3)
        }
        _ => {
            // 3 pages; "Alpha" appears on page 1 (1 match).
            let pages = [
                (500.0, 700.0, "Intro Page One"),
                (500.0, 700.0, "Alpha Middle Page Two"),
                (500.0, 700.0, "Closing Page Three"),
            ];
            (make_pdf(&pages), 3, 1)
        }
    }
}

// ---- Host Rune app embedding PdfView in a sub-rect ---------------------------------------------

struct HostApp {
    pdf: PdfView,
    theme_id: u8,
    header_h: f32,
    sidebar_w: f32,
    sibling_keys: usize,
    host_cmd_k: usize,
    event_count: usize,
    last_page_ev: Option<(usize, usize)>,
    last_zoom_ev: Option<f32>,
    last_sel_some: Option<bool>,
    context_menus: usize,
    plant_bug: bool,
}

fn theme_for(id: u8) -> PdfViewTheme {
    match id % 3 {
        0 => PdfViewTheme::light(),
        1 => PdfViewTheme::dark(),
        _ => PdfViewTheme::light().with_accent(Color::srgb(0xe11d48)).with_canvas_bg(Color::srgb(0xdfe3e8)),
    }
}

fn host_view(app: &HostApp, _cx: &mut reader_rune_view::rune::Cx<HostApp>) -> reader_rune_view::rune::El {
    let theme = theme_for(app.theme_id);
    let sibling = el()
        .key("host-sibling")
        .w(app.sidebar_w)
        .h_full()
        .focusable(true)
        .fill(theme.empty_bg)
        .on_key(|s: &mut HostApp, e: &KeyEvent, _tx: &mut Tx| {
            if matches!(e.key, Key::Down | Key::Up | Key::Home | Key::End) {
                s.sibling_keys += 1;
                return true;
            }
            false
        });

    let viewer = reader_rune_view::view(app, |s: &HostApp| &s.pdf, |s: &mut HostApp| &mut s.pdf)
        .key("embedded")
        .theme(&theme)
        .on_event(|s: &mut HostApp, ev: PdfViewEvent, _tx: &mut Tx| {
            s.event_count += 1;
            match ev {
                PdfViewEvent::PageChanged { page, page_count } => s.last_page_ev = Some((page, page_count)),
                PdfViewEvent::ZoomChanged { zoom, .. } => s.last_zoom_ev = Some(zoom),
                PdfViewEvent::SelectionChanged { selection } => s.last_sel_some = Some(selection.is_some()),
                PdfViewEvent::ContextMenu { .. } => s.context_menus += 1,
                _ => {}
            }
        })
        .build();

    let header = el().key("host-header").w_full().h(app.header_h).fill(theme.empty_bg);
    let body = row().key("host-body").grow(1.0).w_full().min_h(0.0).child(sibling).child(viewer);
    col()
        .key("host-root")
        .w_full()
        .h_full()
        .on_key(|s: &mut HostApp, e: &KeyEvent, _tx: &mut Tx| {
            if e.mods.cmd && matches!(&e.key, Key::Text(t) if t == "k") {
                s.host_cmd_k += 1;
                return true;
            }
            false
        })
        .child(header)
        .child(body)
}

// ---- Actions & Snapshots -----------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Action {
    Open { fixture: u8 },
    Clear,
    Scroll { dx: f32, dy: f32 },
    Wheel { dy: f32 },
    Zoom { up: bool },
    SetZoom { zoom: f32 },
    SetFit { page: bool },
    SetArrange { per_row: u8 },
    GoToPage { page: usize },
    Back,
    Forward,
    SelectAll,
    ClearSelection,
    Search { query: String },
    NextMatch,
    PrevMatch,
    ClearSearch,
    ResizeSubRect { win_w: f32, win_h: f32, header_h: f32, sidebar_w: f32 },
    SwapTheme { theme_id: u8 },
    FocusIsolationCheck,
    ContextMenuAtCenter,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Snap {
    has_doc: bool,
    page_count: usize,
    current_page: usize,
    zoom: f32,
    fit: String,
    per_row: u8,
    scroll: [f32; 2],
    layout_size: [f32; 2],
    bounds: [f32; 4],
    expected_sub_rect: [f32; 4],
    has_selection: bool,
    selected_non_empty: bool,
    search_query: String,
    search_matches: usize,
    search_done: bool,
    search_current_page: Option<usize>,
    can_back: bool,
    can_forward: bool,
    tiles_shown: usize,
    gpu_placements: usize,
    gpu_placements_clipped: bool,
    sibling_keys: usize,
    host_cmd_k: usize,
    focused_after_click: bool,
    context_menus: usize,
    theme_id: u8,
}

fn snapshot(rt: &Runtime<HostApp>, win_size: [f32; 2]) -> Snap {
    let s = &rt.state;
    let p = &s.pdf;
    let placements = p.visible_gpu_placements();
    let b = p.bounds();
    let clipped = placements.iter().all(|g| g.clip == b);
    Snap {
        has_doc: p.document().is_some(),
        page_count: p.page_count(),
        current_page: p.current_page(),
        zoom: p.zoom(),
        fit: p.fit().as_str().into(),
        per_row: p.arrange().per_row,
        scroll: p.scroll(),
        layout_size: [p.layout().width, p.layout().height],
        bounds: b,
        expected_sub_rect: [s.sidebar_w, s.header_h, (win_size[0] - s.sidebar_w).max(0.0), (win_size[1] - s.header_h).max(0.0)],
        has_selection: p.selection().is_some(),
        selected_non_empty: p.selected_text().is_some_and(|t| !t.trim().is_empty()),
        search_query: p.search_query().into(),
        search_matches: p.search_matches(),
        search_done: p.search_done(),
        search_current_page: p.search_current().map(|(pg, _)| pg),
        can_back: p.can_back(),
        can_forward: p.can_forward(),
        tiles_shown: p.tiles().len(),
        gpu_placements: placements.len(),
        gpu_placements_clipped: clipped,
        sibling_keys: s.sibling_keys,
        host_cmd_k: s.host_cmd_k,
        focused_after_click: p.is_focused(),
        context_menus: s.context_menus,
        theme_id: s.theme_id,
    }
}

struct Worker {
    tx: Sender<Action>,
    rx: std::sync::Mutex<Receiver<Snap>>,
}

impl Worker {
    fn step(&self, action: Action) -> Result<Snap, Failure> {
        self.tx.send(action).map_err(|_| Failure::assert(HOST, "rune-view thread stopped"))?;
        self.rx.lock().unwrap().recv().map_err(|_| Failure::assert(HOST, "rune-view thread panicked"))
    }
}

fn spawn_worker(plant_bug: bool) -> Worker {
    let (atx, arx) = channel::<Action>();
    let (stx, srx) = channel::<Snap>();
    std::thread::Builder::new()
        .name("tear-rune-view".into())
        .spawn(move || {
            let mut win_size = [960.0f32, 720.0f32];
            let init = HostApp {
                pdf: PdfView::new(),
                theme_id: 0,
                header_h: 40.0,
                sidebar_w: 160.0,
                sibling_keys: 0,
                host_cmd_k: 0,
                event_count: 0,
                last_page_ev: None,
                last_zoom_ev: None,
                last_sel_some: None,
                context_menus: 0,
                plant_bug,
            };
            let mut rt = Runtime::new(init, host_view, (win_size[0], win_size[1]), Env::new(false, 1.0));
            rt.frame(0.0);
            let step_frames = |rt: &mut Runtime<HostApp>| {
                for _ in 0..3 {
                    rt.frame(FRAME);
                    let mut tx = Tx::default();
                    rt.state.pdf.poll(&mut tx);
                }
            };
            while let Ok(action) = arx.recv() {
                match action {
                    Action::Open { fixture } => {
                        let (bytes, _, _) = fixture_bytes(fixture);
                        rt.state.pdf.open_bytes(&bytes, None).expect("open valid fixture");
                        rt.state.pdf.wait_idle(Duration::from_secs(2));
                        step_frames(&mut rt);
                    }
                    Action::Clear => {
                        rt.state.pdf.clear();
                        step_frames(&mut rt);
                    }
                    Action::Scroll { dx, dy } => {
                        rt.state.pdf.scroll_by(dx, dy);
                        rt.state.pdf.wait_idle(Duration::from_secs(2));
                        step_frames(&mut rt);
                    }
                    Action::Wheel { dy } => {
                        let b = rt.state.pdf.bounds();
                        rt.wheel(b[0] + b[2] * 0.5, b[1] + b[3] * 0.5, dy);
                        rt.wheel_ended();
                        rt.state.pdf.wait_idle(Duration::from_secs(2));
                        step_frames(&mut rt);
                    }
                    Action::Zoom { up } => {
                        if up {
                            rt.state.pdf.zoom_in();
                        } else {
                            rt.state.pdf.zoom_out();
                        }
                        rt.state.pdf.wait_idle(Duration::from_secs(2));
                        step_frames(&mut rt);
                    }
                    Action::SetZoom { zoom } => {
                        rt.state.pdf.set_zoom(zoom);
                        rt.state.pdf.wait_idle(Duration::from_secs(2));
                        step_frames(&mut rt);
                    }
                    Action::SetFit { page } => {
                        rt.state.pdf.set_fit(if page { Fit::Page } else { Fit::Width });
                        rt.state.pdf.wait_idle(Duration::from_secs(2));
                        step_frames(&mut rt);
                    }
                    Action::SetArrange { per_row } => {
                        rt.state.pdf.set_arrange(Arrange { per_row, cover: false, r2l: false });
                        rt.state.pdf.wait_idle(Duration::from_secs(2));
                        step_frames(&mut rt);
                    }
                    Action::GoToPage { page } => {
                        rt.state.pdf.go_to_page(page);
                        rt.state.pdf.wait_idle(Duration::from_secs(2));
                        step_frames(&mut rt);
                    }
                    Action::Back => {
                        rt.state.pdf.back();
                        step_frames(&mut rt);
                    }
                    Action::Forward => {
                        rt.state.pdf.forward();
                        step_frames(&mut rt);
                    }
                    Action::SelectAll => {
                        rt.state.pdf.select_all();
                        step_frames(&mut rt);
                    }
                    Action::ClearSelection => {
                        rt.state.pdf.clear_selection();
                        step_frames(&mut rt);
                    }
                    Action::Search { query } => {
                        rt.state.pdf.search(query);
                        let start = std::time::Instant::now();
                        while !rt.state.pdf.search_done() && start.elapsed() < Duration::from_secs(2) {
                            let mut tx = Tx::default();
                            rt.state.pdf.poll(&mut tx);
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        step_frames(&mut rt);
                    }
                    Action::NextMatch => {
                        rt.state.pdf.next_match();
                        step_frames(&mut rt);
                    }
                    Action::PrevMatch => {
                        rt.state.pdf.prev_match();
                        step_frames(&mut rt);
                    }
                    Action::ClearSearch => {
                        rt.state.pdf.clear_search();
                        step_frames(&mut rt);
                    }
                    Action::ResizeSubRect { win_w, win_h, header_h, sidebar_w } => {
                        win_size = [win_w, win_h];
                        rt.state.header_h = header_h;
                        rt.state.sidebar_w = sidebar_w;
                        let saved_bounds = rt.state.pdf.bounds();
                        rt.set_viewport((win_w, win_h), 1.0);
                        step_frames(&mut rt);
                        if rt.state.plant_bug {
                            // Planted bug: revert widget bounds so resize fails to update sub-rect!
                            rt.state.pdf.set_bounds(saved_bounds);
                        }
                    }
                    Action::SwapTheme { theme_id } => {
                        rt.state.theme_id = theme_id;
                        rt.state.pdf.set_theme(theme_for(theme_id));
                        step_frames(&mut rt);
                    }
                    Action::FocusIsolationCheck => {
                        // 1. Focus the sibling control (left panel) and press Down: sibling must
                        //    consume it and PdfView scroll must NOT move.
                        let sw = rt.state.sidebar_w;
                        let hh = rt.state.header_h;
                        rt.pointer_down(sw * 0.5, hh + 30.0);
                        rt.pointer_up(sw * 0.5, hh + 30.0);
                        step_frames(&mut rt);
                        let scroll_before = rt.state.pdf.scroll();
                        rt.key(KeyEvent { key: Key::Down, mods: Mods::default() });
                        step_frames(&mut rt);
                        let scroll_after_sibling = rt.state.pdf.scroll();
                        assert_eq!(scroll_before, scroll_after_sibling, "PdfView stole Down key while sibling had focus");

                        // 2. Click inside PdfView to focus it, then send Cmd+K: PdfView must not
                        //    swallow host's global shortcut.
                        let b = rt.state.pdf.bounds();
                        rt.pointer_down(b[0] + b[2] * 0.5, b[1] + b[3] * 0.5);
                        rt.pointer_up(b[0] + b[2] * 0.5, b[1] + b[3] * 0.5);
                        step_frames(&mut rt);
                        rt.key(KeyEvent { key: Key::Text("k".into()), mods: Mods { cmd: true, ..Mods::default() } });
                        step_frames(&mut rt);
                    }
                    Action::ContextMenuAtCenter => {
                        let b = rt.state.pdf.bounds();
                        let (cx, cy) = (b[0] + b[2] * 0.5, b[1] + b[3] * 0.5);
                        rt.secondary_down(cx, cy);
                        rt.secondary_up(cx, cy);
                        step_frames(&mut rt);
                    }
                }
                if stx.send(snapshot(&rt, win_size)).is_err() {
                    break;
                }
            }
        })
        .expect("spawn tear rune-view thread");
    Worker { tx: atx, rx: std::sync::Mutex::new(srx) }
}

// ---- Model & Test ------------------------------------------------------------------------------

#[derive(Default, Serialize)]
struct Model {
    step: usize,
    fixture: Option<u8>,
    expected_pages: usize,
    expected_alpha_matches: usize,
    last: Snap,
    sibling_keys: usize,
    host_cmd_k: usize,
    context_menus: usize,
}

struct RuneViewHost;

impl Host for RuneViewHost {
    type App = Worker;
    type Action = Action;
    type Reply = Snap;
    type Snap = ();

    fn open(&self, ctx: &HostCtx) -> Result<Worker, Failure> {
        Ok(spawn_worker(ctx.bug.as_deref() == Some(BUG)))
    }

    fn act(&self, app: &mut Worker, action: Action, _ctx: &HostCtx) -> Result<Snap, Failure> {
        app.step(action)
    }
}

struct RuneViewTest;

impl Test for RuneViewTest {
    type State = Model;
    type Action = Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: HOST.into(),
            description: Some("Standalone embeddable reader-rune-view PdfView inside a host Rune sub-rect: scroll, wheel, zoom, fit, arrange, page jump, history, selection, search, resize, theme swap, and focus/keymap isolation".into()),
            max_steps: Some(MAX_STEPS as u32),
            bug: Some(BUG.into()),
            ..Default::default()
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host(HOST, RuneViewHost)
    }

    fn state(&self) -> Model {
        Model::default()
    }

    fn choices(&self, w: &World<'_, Model>) -> Vec<Choice<Action>> {
        let m = &*w.state;
        if m.step >= MAX_STEPS {
            return Vec::new();
        }
        if m.fixture.is_none() {
            return vec![Choice::exact(Action::Open { fixture: (w.seed % 2) as u8 })];
        }
        let n = m.expected_pages.max(1);
        let mut c = vec![
            Choice::exact(Action::Scroll { dx: 0.0, dy: 260.0 }).weight(4),
            Choice::exact(Action::Scroll { dx: 0.0, dy: -220.0 }).weight(3),
            Choice::exact(Action::Wheel { dy: -160.0 }).weight(3),
            Choice::exact(Action::Wheel { dy: 160.0 }).weight(2),
            Choice::exact(Action::Zoom { up: true }).weight(3),
            Choice::exact(Action::Zoom { up: false }).weight(3),
            Choice::exact(Action::SetZoom { zoom: 1.5 }).weight(2),
            Choice::exact(Action::SetFit { page: false }).weight(3),
            Choice::exact(Action::SetFit { page: true }).weight(3),
            Choice::exact(Action::SetArrange { per_row: 1 }).weight(2),
            Choice::exact(Action::SetArrange { per_row: 2 }).weight(2),
            Choice::exact(Action::SetArrange { per_row: 4 }).weight(2),
            Choice::exact(Action::GoToPage { page: 0 }).weight(2),
            Choice::exact(Action::GoToPage { page: n - 1 }).weight(3),
            Choice::exact(Action::GoToPage { page: n / 2 }).weight(3),
            Choice::exact(Action::SelectAll).weight(3),
            Choice::exact(Action::ClearSelection).weight(2),
            Choice::exact(Action::Search { query: "Alpha".into() }).weight(4),
            Choice::exact(Action::ClearSearch).weight(2),
            Choice::exact(Action::ResizeSubRect { win_w: 1120.0, win_h: 820.0, header_h: 48.0, sidebar_w: 220.0 }).weight(4),
            Choice::exact(Action::ResizeSubRect { win_w: 760.0, win_h: 540.0, header_h: 32.0, sidebar_w: 100.0 }).weight(4),
            Choice::exact(Action::SwapTheme { theme_id: ((m.step as u8) + 1) % 3 }).weight(3),
            Choice::exact(Action::FocusIsolationCheck).weight(4),
            Choice::exact(Action::ContextMenuAtCenter).weight(2),
            Choice::exact(Action::Open { fixture: (m.fixture.unwrap_or(0) + 1) % 2 }).weight(2),
            Choice::exact(Action::Clear).weight(1),
        ];
        if m.last.can_back {
            c.push(Choice::exact(Action::Back).weight(3));
        }
        if m.last.can_forward {
            c.push(Choice::exact(Action::Forward).weight(2));
        }
        if m.last.search_matches > 0 {
            c.push(Choice::exact(Action::NextMatch).weight(3));
            c.push(Choice::exact(Action::PrevMatch).weight(2));
        }
        c
    }

    fn act(&self, w: &mut World<'_, Model>, action: Action) -> Result<(), Failure> {
        w.state.step += 1;
        w.send(HOST, action);
        Ok(())
    }

    fn reply(&self, w: &mut World<'_, Model>, sent: &Sent, reply: Value) -> Result<(), Failure> {
        let action: Action = sent.decode()?;
        let snap: Snap = serde_json::from_value(reply).map_err(|e| Failure::assert("decode-snap", e.to_string()))?;
        let m = &mut *w.state;

        // 1. Sub-rect bounds must ALWAYS match the host's allocated Rune rect within 1 pt.
        for i in 0..4 {
            if (snap.bounds[i] - snap.expected_sub_rect[i]).abs() > 1.5 {
                return Err(Failure::assert(
                    "sub-rect-bounds",
                    format!("PdfView bounds {:?} != expected sub-rect {:?}", snap.bounds, snap.expected_sub_rect),
                ));
            }
        }

        // 2. GPU placements must always carry the exact sub-rect clip.
        if !snap.gpu_placements_clipped {
            return Err(Failure::assert("gpu-clip", "visible GPU placements did not match widget bounds"));
        }

        match action {
            Action::Open { fixture } => {
                let (_, pages, alpha) = fixture_bytes(fixture);
                m.fixture = Some(fixture);
                m.expected_pages = pages;
                m.expected_alpha_matches = alpha;
                if !snap.has_doc || snap.page_count != pages {
                    return Err(Failure::assert("open-pages", format!("expected {pages} pages, got has_doc={} count={}", snap.has_doc, snap.page_count)));
                }
            }
            Action::Clear => {
                m.fixture = None;
                m.expected_pages = 0;
                m.expected_alpha_matches = 0;
                if snap.has_doc || snap.page_count != 0 || snap.has_selection {
                    return Err(Failure::assert("clear", "PdfView retained document or selection after clear"));
                }
            }
            Action::SelectAll => {
                if !snap.has_selection || !snap.selected_non_empty {
                    return Err(Failure::assert("select-all", "select_all did not select document text"));
                }
            }
            Action::ClearSelection => {
                if snap.has_selection {
                    return Err(Failure::assert("clear-selection", "selection remained after clear_selection"));
                }
            }
            Action::Search { ref query } if query == "Alpha" => {
                if !snap.search_done || snap.search_matches != m.expected_alpha_matches {
                    return Err(Failure::assert(
                        "search-alpha",
                        format!("expected {} matches for Alpha (done=true), got {} (done={})", m.expected_alpha_matches, snap.search_matches, snap.search_done),
                    ));
                }
            }
            Action::ClearSearch => {
                if !snap.search_query.is_empty() || snap.search_matches != 0 {
                    return Err(Failure::assert("clear-search", "search state remained after clear_search"));
                }
            }
            Action::SetFit { page } => {
                let want = if page { "page" } else { "width" };
                if snap.fit != want {
                    return Err(Failure::assert("set-fit", format!("expected fit={want}, got {}", snap.fit)));
                }
            }
            Action::SetArrange { per_row } => {
                if snap.per_row != per_row {
                    return Err(Failure::assert("set-arrange", format!("expected per_row={per_row}, got {}", snap.per_row)));
                }
            }
            Action::SwapTheme { theme_id } => {
                if snap.theme_id != theme_id {
                    return Err(Failure::assert("swap-theme", format!("expected theme_id={theme_id}, got {}", snap.theme_id)));
                }
            }
            Action::FocusIsolationCheck => {
                if snap.sibling_keys <= m.sibling_keys {
                    return Err(Failure::assert("focus-sibling", "sibling control did not receive Down key when focused"));
                }
                if snap.host_cmd_k <= m.host_cmd_k {
                    return Err(Failure::assert("focus-host-shortcut", "host global Cmd+K was swallowed by focused PdfView"));
                }
                if !snap.focused_after_click {
                    return Err(Failure::assert("focus-click", "clicking inside PdfView did not focus it"));
                }
            }
            Action::ContextMenuAtCenter => {
                if snap.context_menus <= m.context_menus {
                    return Err(Failure::assert("context-menu", "secondary click inside PdfView did not emit ContextMenu event"));
                }
            }
            _ => {}
        }

        // 3. Universal camera invariants whenever a document is open.
        if snap.has_doc {
            if snap.current_page >= snap.page_count {
                return Err(Failure::assert("page-bounds", format!("current_page {} >= page_count {}", snap.current_page, snap.page_count)));
            }
            if !snap.zoom.is_finite() || snap.zoom <= 0.0 || snap.zoom > 16.5 {
                return Err(Failure::assert("zoom-bounds", format!("invalid zoom {}", snap.zoom)));
            }
            let max_x = (snap.layout_size[0] - snap.bounds[2]).max(0.0) + 2.0;
            let max_y = (snap.layout_size[1] - snap.bounds[3]).max(0.0) + 2.0;
            if snap.scroll[0] < -1.0 || snap.scroll[0] > max_x || snap.scroll[1] < -1.0 || snap.scroll[1] > max_y {
                return Err(Failure::assert("scroll-bounds", format!("scroll {:?} outside [0..{max_x}, 0..{max_y}]", snap.scroll)));
            }
        }

        m.sibling_keys = snap.sibling_keys;
        m.host_cmd_k = snap.host_cmd_k;
        m.context_menus = snap.context_menus;
        m.last = snap;
        Ok(())
    }
}

pub fn tests() -> Vec<Box<dyn ErasedTest>> {
    vec![Box::new(RuneViewTest)]
}