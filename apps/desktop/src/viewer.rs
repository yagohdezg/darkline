//! The page view: pages laid out in a continuous scroll, drawn from previews and sharp tiles,
//! with selection and search highlights, and the scroll, pinch and selection gestures.

use reader_i18n::t;
use crate::app::App;
use crate::tab::{BAR_REVEAL, BAR_STRIP, BAR_W, BAR_W_HOT, Tab, View};
use crate::tiles::Shown;
use reader_core::{Granularity, Point, Rect, Selection, TileKey, TileKind};
use rune::{Color, Cursor, Drag, El, GesturePhase, MagnifyEvent, Phase, PointerButton, PointerEvent, Spring, WheelEvent, el};
use rune_kit::Kit;
use std::sync::OnceLock;

/// The ground the pages sit on: a light grey under white paper in light, the frame's own dark
/// around it in dark.
fn canvas(k: &Kit, dark: bool) -> Color {
    if dark { k.c.bg_base } else { k.c.layer_02 }
}

/// Highlights paint on the paper, which is white in both appearances, so they take the theme's
/// light colours whatever the mode: hits in amber, the current hit in ember, the selection in
/// the accent (`selection`).
struct Ink {
    hit: Color,
    current: Color,
    /// A page the engine couldn't draw says so.
    failed: Color,
}

fn ink() -> &'static Ink {
    static INK: OnceLock<Ink> = OnceLock::new();
    INK.get_or_init(|| Ink {
        hit: rune_theme_opencode::scale("amber", false, 9).alpha(0.40),
        current: rune_theme_opencode::ember(false, 9).alpha(0.45),
        failed: crate::chrome::kit(false).c.text_muted,
    })
}

/// The selection on paper: the light accent at 28%, read each time (the theme colour's, when it
/// drives meaning, can change).
fn selection() -> Color {
    crate::chrome::kit(false).c.bg_accent.alpha(0.28)
}

fn place(e: El, r: Rect) -> El {
    e.absolute(r.x0, r.y0).size(r.width(), r.height())
}

/// One bitmap placed on its page at the current zoom.
fn bitmap(key: &TileKey, s: &Shown, zoom: f32) -> El {
    let k = zoom / key.scale();
    // The layer generation is part of the name: a toggle's new tiles are drawn over the old
    // ones for the moment both exist.
    let name = match key.kind {
        TileKind::Tile { col, row } => format!("t{}-{col}-{row}-{}", key.scale_q, key.layers),
        TileKind::Preview => "preview".into(),
    };
    show(el().key(name).absolute(s.x as f32 * k, s.y as f32 * k).size(s.w as f32 * k, s.h as f32 * k), s)
}

fn show(e: El, s: &Shown) -> El {
    match &s.px {
        Some(px) => e.pixels(px),
        None => e.fill(s.solid),
    }
}

/// Page `i` of `tab` as view `v` shows it; `focused`: the pane that takes markup and crop.
fn page(app: &App, tab: &Tab, v: &View, i: usize, k: &Kit, focused: bool) -> El {
    let l = &v.layout;
    let r = l.page_rect(i);
    let z = l.zoom;
    let grid = l.arrange.grid();
    let mut e = k.elevate(el().key(format!("page-{i}")).absolute(r.x0, r.y0 - v.origin_y).size(r.width(), r.height()).fill(Color::WHITE), &k.elevation.raised);
    // Moving to a new layout: from where it was drawn, on the render thread.
    if let Some(f) = v.flip(i) {
        e = e.origin(0.0, 0.0).live_offset(f.offset.smooth(f.spring)).live_scale(f.scale.smooth(f.spring)).live_opacity(f.opacity.smooth(f.spring));
    }
    let Some(doc) = &tab.doc else { return e };
    let id = doc.id();
    let generation = doc.layer_generation();
    // This layout's preview at the layers now, or the one the page had: another layout's while
    // it moves to this one (stretched), or the generation before a layer change until the new
    // one lands (a toggle never flashes a placeholder).
    let pk = crate::tiles::preview_key(l, id, i, generation);
    let preview = app.tiles.get(&pk).or_else(|| {
        app.tiles
            .iter()
            .filter(|(k, _)| k.doc == id && k.page as usize == i && k.kind == TileKind::Preview)
            .max_by_key(|(k, _)| (k.layers, k.scale_q))
            .map(|(_, s)| s)
    });
    if let Some(s) = preview {
        e = e.child(show(el().absolute(0.0, 0.0).size(r.width(), r.height()), s));
    } else if app.renderer.failed(&pk) {
        e = e.child(el().key("failed").absolute(0.0, 0.0).size(r.width(), r.height()).center().child(rune::text(t::page_failed()).font(k.ty.ui).color(ink().failed)));
    }
    // A page leaving the view goes on its preview: no tiles or GPU scene for its way off.
    if v.flip(i).is_some_and(|f| f.leaving) {
        return e;
    }
    // Older layers' tiles first, then older zooms', the current ones over them (the grid has
    // none). A layer change's new tiles paint over the old generation's as they land.
    let current_q = TileKey::quantize(z * app.scale);
    let mut tiles: Vec<(&TileKey, &Shown)> =
        if grid { Vec::new() } else { app.tiles.iter().filter(|(k, _)| k.doc == id && k.page as usize == i && matches!(k.kind, TileKind::Tile { .. })).collect() };
    tiles.sort_by_key(|(k, _)| (k.layers == generation, k.scale_q == current_q, match k.kind {
        TileKind::Tile { col, row } => (row, col),
        TileKind::Preview => (0, 0),
    }));
    for (k, s) in tiles {
        e = e.child(bitmap(k, s, z));
    }
    // The GPU draws the page here once its scene is ready (over the preview); not in the grid.
    if !grid
        && let Some(g) = &app.gpu
        && g.has(id, i)
    {
        e = e.child(crate::gpu::effect(id, i).key("gpu").absolute(0.0, 0.0).size(r.width(), r.height()));
    }
    // A playing video's picture over its poster, and a card where the PDF has none: page
    // content, so the page's flips and pinch carry them (only the focused pane draws them; a
    // player's frames can show in one place at a time).
    if focused && !grid {
        e = crate::media::page_content(app, doc, i, z, (r.width(), r.height()), e);
    }
    // Search hits, then the selection.
    for (n, h) in tab.search.hits_on(i).iter().enumerate() {
        let color = if tab.search.current == Some((i, n)) { ink().current } else { ink().hit };
        for r in &h.rects {
            e = e.child(place(el(), scale_rect(r, z).inflate(1.0, 1.0)).fill(color).radius(2.0));
        }
    }
    if let Some(sel) = &v.selection
        && let Some(tp) = doc.text_page(i).ok()
        && let Some(range) = sel.page_range(i, tp.chars.len())
    {
        for r in tp.range_rects(range) {
            e = e.child(place(el(), scale_rect(&r, z)).fill(selection()));
        }
    }
    if grid {
        e = grid_marks(tab, v, i, r, k, e);
    }
    // Comparing: what changed (compare.rs).
    e = crate::compare::marks(app, tab, i, z, (r.width(), r.height()), k, e);
    // A pointed-at comment's words; its marker is drawn over the page (`notes::layer`).
    if !grid {
        e = crate::edit::notes::outlines(app, doc, i, z, k, e);
    }
    if !focused {
        return e;
    }
    // 3D models: each one's badge at rest, the open one in its place (nothing on a page without).
    if !grid {
        let top = v.scroll[1] - r.y0;
        e = crate::scene3d::view::page(tab, i, z, r.width(), [top, top + app.viewport[1] / v.pinch.min(1.0)], k, e);
    }
    let e = crate::edit::markup::overlay(app, i, z, k, e);
    crate::edit::crop::overlay(app, i, z, k, e)
}

/// A grid page's number under it, and its ring: the page holding the current search hit in the
/// accent, the current page in the focus colour (the thumbnails' look).
fn grid_marks(tab: &Tab, v: &View, i: usize, r: Rect, k: &Kit, e: El) -> El {
    let c = &k.c;
    let current = v.vis.current == i;
    let hit = tab.search.current.is_some_and(|(p, _)| p == i);
    let label = rune::row().absolute(-6.0, r.height() + 3.0).w(r.width() + 12.0).justify_center().child(
        rune::text((i + 1).to_string()).font(k.ty.small.features(crate::chrome::TNUM)).color(if current { c.text_base } else { c.text_muted }),
    );
    let mut e = e.child(label);
    if hit || current {
        e = e.child(el().absolute(-4.0, -4.0).size(r.width() + 8.0, r.height() + 8.0).radius(4.0).border(2.0, if hit { c.bg_accent } else { c.border_focus }));
    }
    e
}

/// Pages selected in the grid (shared with the thumbnails), behind them.
fn grid_selection(tab: &Tab, v: &View, i: usize, k: &Kit) -> Option<El> {
    if !tab.edit.selected.contains(&i) {
        return None;
    }
    let r = v.layout.page_rect(i);
    Some(el().key(format!("sel-{i}")).absolute(r.x0 - 8.0, r.y0 - v.origin_y - 8.0).size(r.width() + 16.0, r.height() + crate::layout::LABEL + 12.0).radius(6.0).fill(k.c.pressed))
}

fn scale_rect(r: &Rect, z: f32) -> Rect {
    Rect::new(r.x0 * z, r.y0 * z, r.x1 * z, r.y1 * z)
}

/// Where a view point lands: page and page-space point.
fn hit(tab: &Tab, x: f32, y: f32) -> (usize, Point) {
    tab.view.layout.to_page(Point::new(tab.view.scroll[0] + x, tab.view.scroll[1] + y))
}

fn on_drag(s: &mut App, d: &mut Drag, tx: &mut rune::Tx) {
    // A press on the pages outside the model open in its place: back to reading.
    if d.phase == Phase::Down {
        crate::scene3d::press_outside(s);
    }
    let mods = tx.mods();
    s.edit.sp.free = mods.shift;
    if crate::edit::crop::on_drag(s, d) || crate::edit::markup::on_drag(s, d, mods.alt) {
        return;
    }
    let Some(tab) = s.tab() else { return };
    let Some(doc) = tab.doc.clone() else { return };
    if tab.view.layout.is_empty() || tab.view.pinch != 1.0 {
        return;
    }
    let (p, pt) = hit(tab, d.x, d.y);
    let grid = tab.view.layout.arrange.grid();
    // A press on the pages lets go of the pages selected in the sidebar (and their strip).
    if !grid
        && d.phase == Phase::Down
        && let Some(t) = s.tab_mut()
    {
        t.edit.selected.clear();
    }
    // In the grid a press picks the page, as in the thumbnails, and a double click opens it;
    // a drag still selects text.
    if grid && d.phase == Phase::Down {
        if d.clicks == 2 {
            crate::arrange::open(s, p);
            return;
        }
        crate::nav::jump(s, |s| crate::edit::pages::pick(s, p, mods));
    }
    let Ok(tp) = doc.text_page(p) else { return };
    let caret = tp.caret_at(pt);
    if s.trace {
        eprintln!("trace: drag {:?} clicks {} at {:.1},{:.1} -> page {p} ({:.1},{:.1}) caret {caret}", d.phase, d.clicks, d.x, d.y, pt.x, pt.y);
    }
    let Some(tab) = s.tab_mut() else { return };
    match d.phase {
        Phase::Down => {
            let g = match d.clicks {
                0 | 1 => Granularity::Char,
                2 => Granularity::Word,
                _ => Granularity::Line,
            };
            // A double or triple click takes the word or line of the character under it; a
            // single press starts an empty selection at the caret that a drag grows.
            let at = if g == Granularity::Char { Some(caret) } else { tp.char_near(pt) };
            tab.view.selection = at.map(|i| Selection::start(&tp, i, g));
        }
        Phase::Move => {
            if let Some(sel) = &mut tab.view.selection {
                sel.extend(&tp, caret);
            }
        }
        Phase::Up => {
            let click = tab.view.selection.is_none_or(|sel| sel.is_empty());
            if tab.view.selection.is_some_and(|sel| sel.is_empty()) {
                tab.view.selection = None;
            }
            // A click opens the 3D model there, else plays a video or sound, else picks
            // the annotation there (a highlight is pressed through to the text, so dragging
            // on it selects), else follows a link.
            if click && d.clicks <= 1 && crate::scene3d::click(s, p, [pt.x, pt.y]) {
                tx.focus_when_shown(crate::scene3d::view::VIEW, false);
                return;
            }
            if click && d.clicks <= 1 && (crate::media::click(s, p, [pt.x, pt.y]) || crate::edit::markup::click(s, p, [pt.x as f64, pt.y as f64]) || crate::nav::follow(s, tx, d.x, d.y)) {
                return;
            }
            offer_primary(s, tx);
        }
    }
    crate::edit::markup::after_select(s, d.phase);
}

/// The text a drag, double or triple click selected goes on Linux's primary selection, for a
/// middle click in another app to paste, as Rune puts its own text there (Read mode, fields).
/// It's read only when something asks for it: a whole-book selection reads every page.
fn offer_primary(s: &App, tx: &mut rune::Tx) {
    let Some(tab) = s.tab() else { return };
    let (Some(doc), Some(sel)) = (tab.doc.clone(), tab.view.selection) else { return };
    if sel.is_empty() {
        return;
    }
    tx.offer_primary_selection(move |_: &App| doc.selection_text(&sel).unwrap_or_default());
}

/// Hold Space and drag, or drag with the middle button: the pages follow the hand, as in
/// PDF editors and design tools. A markup drawing tool keeps Space-drag for drawing.
fn pan_drag(s: &mut App, d: &Drag, button: PointerButton, tx: &mut rune::Tx) -> bool {
    if d.phase == Phase::Down {
        let space = s.space.is_some() && crate::edit::markup::cursor(s).is_none() && !s.edit.cr.on;
        if button != PointerButton::Middle && !space {
            return false;
        }
        if let Some(used) = &mut s.space {
            *used = true;
        }
        s.panning = Some([d.x, d.y]);
        return true;
    }
    let Some(from) = s.panning else { return false };
    let moved = s.pan(from[0] - d.x, from[1] - d.y);
    if d.phase == Phase::Up {
        s.panning = None;
    } else {
        s.panning = Some([d.x, d.y]);
        if !moved {
            tx.live_only();
        }
    }
    true
}

/// The overlay scroll bars: thumbs only, dark with a light edge like the system's so they read
/// over any page, placed through live values (`Tab::place_bars`), so
/// scrolling moves them without a rebuild. Shown while scrolling, while the pointer is near
/// their edge or holds one, or, under the system's "always", whenever the content overflows.
/// The pane's own handlers take the pointer for them (`bar_hover`, `bar_drag`), so they never
/// stand between the pages and the wheel.
fn scroll_bars(tab: &Tab, v: &View, k: &Kit) -> Option<El> {
    tab.doc.as_ref()?;
    let always = !rune::system_scroll_bars().is_overlay(rune::system_scroller_overlay());
    let thumb = |i: usize| {
        // On its strip or held, the thumb is wider and darker (the bars' order is down, across).
        let a = 1 - i;
        let hot = v.bar_hover == Some(a) || v.bar_press.is_some_and(|(p, _)| p == a);
        let (w, fill) = if hot { (BAR_W_HOT, k.c.text_muted) } else { (BAR_W, k.c.text_faint.alpha(0.8)) };
        let e = el().key(if i == 0 { "bar-y" } else { "bar-x" }).absolute(0.0, 0.0).live_rect(&v.bars[i]).radius(w * 0.5).fill(fill).border(1.0, k.c.bg_base.alpha(0.5));
        // Approved exception to DESIGN.md's "nothing fades in": overlay scroll bars fade in and
        // out as the system's own do.
        if always { e } else { e.live_opacity(v.bars_shown.smooth(Spring::new(0.2, 0.0))) }
    };
    Some(el().key("bars").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(thumb(0)).child(thumb(1)))
}

/// Whether a pane's pages have scroll bars to take the pointer: a document's, but not the new
/// side of a comparison, whose change map is its scroll indicator.
fn bars_on(app: &App, tab: &Tab) -> bool {
    tab.doc.is_some() && !crate::compare::is_new(app, tab.id)
}

/// The scroll bar whose edge the view point (x, y) is within `reach` of: the vertical one's,
/// along the right, before the horizontal one's, along the bottom; none for an axis the pages
/// fit or while a pinch is in progress.
fn bar_at(v: &View, viewport: [f32; 2], x: f32, y: f32, reach: f32) -> Option<usize> {
    let [vw, vh] = viewport;
    if v.pinch != 1.0 || !(0.0..=vw).contains(&x) || !(0.0..=vh).contains(&y) {
        return None;
    }
    if x >= vw - reach && v.bar_track(1, viewport).is_some() {
        return Some(1);
    }
    (y >= vh - reach && v.bar_track(0, viewport).is_some()).then_some(0)
}

/// The pointer over a pane, before `nav::hover`: near a scroll bar's edge it brings an overlay
/// bar up; on the bar's strip the thumb widens, the pointer is an arrow, and a press takes the
/// bar rather than the pages (`bar_drag`). True when the move is the bar's.
fn bar_hover(s: &mut App, p: &PointerEvent, tx: &mut rune::Tx) -> bool {
    let viewport = s.viewport;
    let Some(tab) = s.tab() else { return false };
    if tab.view.bar_press.is_some() {
        tx.live_only();
        return true;
    }
    // Not while another drag (a selection) passes the edge.
    let on = bars_on(s, tab) && !p.pressing;
    let near = on && bar_at(&tab.view, viewport, p.x, p.y, BAR_REVEAL).is_some();
    let hover = if on { bar_at(&tab.view, viewport, p.x, p.y, BAR_STRIP) } else { None };
    let Some(tab) = s.tab_mut() else { return false };
    let v = &mut tab.view;
    if near != v.bar_near {
        v.bar_near = near;
        v.show_bars();
    }
    if hover == v.bar_hover {
        if hover.is_some() {
            tx.live_only();
        }
        return hover.is_some();
    }
    // The view is built again for the thumb's colour and the cursor.
    v.bar_hover = hover;
    v.place_bars(viewport);
    if hover.is_some() {
        v.nav.over_link = None;
    }
    true
}

/// The pointer left the pane: a bar it held up fades, its thumb narrows.
fn bar_leave(s: &mut App, tx: &mut rune::Tx) {
    let viewport = s.viewport;
    let Some(v) = s.tab_mut().map(|t| &mut t.view) else { return };
    if v.bar_press.is_some() || (!v.bar_near && v.bar_hover.is_none()) {
        tx.live_only();
        return;
    }
    let hot = v.bar_hover.take().is_some();
    v.bar_near = false;
    v.place_bars(viewport);
    v.show_bars();
    if !hot {
        tx.live_only();
    }
}

/// A press on a scroll bar's strip: on the thumb it drags the thumb, the pages following it 1:1
/// in proportion; on the track the thumb jumps to put its middle under the pointer, and drags
/// on from there. The bar keeps the pointer until the button goes up, wherever it goes
/// meanwhile. True when the drag is the bar's.
fn bar_drag(s: &mut App, d: &Drag, tx: &mut rune::Tx) -> bool {
    let viewport = s.viewport;
    if d.phase == Phase::Down {
        let Some(tab) = s.tab() else { return false };
        if tx.button() != PointerButton::Primary || !bars_on(s, tab) {
            return false;
        }
        let Some((a, t)) = bar_at(&tab.view, viewport, d.x, d.y, BAR_STRIP).and_then(|a| Some((a, tab.view.bar_track(a, viewport)?))) else { return false };
        let along = [d.x, d.y][a] - t.start;
        let grab = if (t.at..=t.at + t.thumb).contains(&along) { along - t.at } else { t.thumb * 0.5 };
        let Some(tab) = s.tab_mut() else { return false };
        let v = &mut tab.view;
        (v.bar_press, v.bar_hover, v.bar_near) = (Some((a, grab)), Some(a), true);
        v.place_bars(viewport);
        v.show_bars();
    }
    let Some(v) = s.tab().map(|t| &t.view) else { return false };
    let Some((a, grab)) = v.bar_press else { return false };
    let mut moved = false;
    if let Some(t) = v.bar_track(a, viewport) {
        let mut by = [0.0; 2];
        by[a] = t.scroll_at([d.x, d.y][a] - grab) - v.scroll[a];
        if by[a] != 0.0 {
            moved = s.pan(by[0], by[1]);
        }
    }
    match d.phase {
        Phase::Up => {
            let Some(v) = s.tab_mut().map(|t| &mut t.view) else { return true };
            v.bar_press = None;
            v.bar_hover = bar_at(v, viewport, d.x, d.y, BAR_STRIP);
            v.bar_near = bar_at(v, viewport, d.x, d.y, BAR_REVEAL).is_some();
            v.place_bars(viewport);
            v.show_bars();
        }
        Phase::Move if !moved => tx.live_only(),
        _ => {}
    }
    true
}
/// The pages, with the find bar and the status pill floating over them; split, two panes
/// (split.rs).
pub fn viewer(app: &App, k: &Kit, dark: bool) -> El {
    if crate::split::shown(app) {
        return crate::split::view(app, k, dark);
    }
    pane(app, k, dark, None)
}

/// The focused pane (`side` in a split; `None`, the only one): its pages, with the find bar
/// and the status pill floating over them.
pub fn pane(app: &App, k: &Kit, dark: bool, side: Option<usize>) -> El {
    let mut over = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    // Comparing, the new pane's change map is its scroll indicator.
    match app.tab().filter(|t| crate::compare::is_new(app, t.id)) {
        Some(t) => {
            over.extend(crate::compare::change_map(app, k, dark, &t.view));
            over.extend(crate::compare::change_card(app, k, &t.view));
        }
        None => over.extend(app.tab().and_then(|t| scroll_bars(t, &t.view, k))),
    }
    over.extend(crate::tools::grid_el(app, k));
    // Where the action happens: the pages selected in the sidebar get their strip; Drawing and
    // redaction their pill.
    over.extend(crate::edit::pages::strip(app, k));
    let drawing = crate::edit::markup::pill(app, k);
    // An agent's pill and the status pills stack over Drawing's or redaction's pill.
    let foot = if drawing.is_some() { 76.0 } else { 12.0 };
    over.extend(drawing);
    over.extend(crate::chrome::find_bar(app, k));
    over.extend(crate::edit::replace::toast(app, k));
    // The browser's text recognition asking, working or failed: its pill alone says so.
    let web_ocr = crate::ocr::web_prompt(app);
    if web_ocr.is_none()
        && let Some(tab) = app.tab()
        && let Some(doc) = &tab.doc
    {
        // While a page in view has its text recognised.
        let vis = tab.view.layout.range(tab.view.scroll[1], tab.view.scroll[1] + app.viewport[1]);
        // Until every page in view is recognised (or has nothing to recognise, or failed).
        use crate::ocr::State;
        let states: Vec<Option<State>> = vis.clone().map(|i| app.ocr.state(doc.id(), i)).collect();
        // A queued page counts only once it is known to need OCR (a scan): a text page waits in
        // the queue only to be told apart, and shows nothing.
        let will_run = |i: usize, s: &Option<State>| match s {
            Some(State::Running) => true,
            Some(State::Queued) => doc.ocr_regions_known(i).is_some_and(|r| !r.is_empty()),
            _ => false,
        };
        if vis.clone().zip(&states).any(|(i, s)| will_run(i, s)) {
            notes.push(if app.ocr.preparing() { t::ocr_preparing() } else { t::ocr_running() }.to_string());
        } else if states.contains(&Some(State::Failed)) {
            notes.push(t::ocr_failed().to_string());
        }
    }
    // Stacked, the link under the pointer on top.
    notes.extend(crate::print::pill(app));
    notes.extend(crate::edit::picture::pill(app));
    notes.extend(crate::edit::crop::pill(app));
    notes.extend(crate::edit::sign::hint(app));
    notes.extend(crate::edit::stamping::hint(app));
    notes.extend(crate::edit::text_edit::hint(app));
    notes.extend(crate::nav::pill(app));
    notes.extend(crate::compare::pill(app));
    notes.extend(crate::edit::forms::pill(app));
    notes.extend(crate::scan::pill(app));
    notes.extend(crate::reading::images::pill(app));
    #[cfg(windows)]
    notes.extend(crate::ocr_models::pill());
    // An agent's pill is the lowest, an overlay of its own (it leaves fading: `agents::view::pill`).
    let agent = crate::agents::view::pill(app, k, foot);
    let foot = if agent.is_some() { foot + crate::agents::view::H + 6.0 } else { foot };
    // A sound playing: its capsule in the lane, the pills above it so none overlaps another;
    // the floating panel in the pages' corner above them all.
    let capsule = crate::media::capsule(app, k, foot);
    let foot = foot + crate::media::capsule_room(app);
    let panel = crate::media::panel(app, k, foot);
    // Under them, actions that failed, each in an error pill that stays until it's closed
    // (DESIGN.md: errors), then a scan's notice.
    let below: Vec<El> = [crate::print::notice(app, k), crate::edit::replace::error_pill(app, k), crate::repair::error_pill(app, k), crate::edit::crop::error_pill(app, k), crate::media::error_pill(app, k), crate::reading::images::error_pill(app, k), crate::chrome::gotor_pill(app, k), crate::scan::notice(app, k), crate::js::pill(app, k), web_ocr.and_then(|p| crate::ocr_view::pill(p, k))].into_iter().flatten().collect();
    over.extend(crate::chrome::pills(&notes, below, foot, k));
    over.extend(capsule);
    over.extend(panel);
    // A notice about the document under the top bar, as the phones' banner: repaired, else its
    // scripts not running, else its asking to open full screen (one at a time: the next shows
    // once the one before is closed).
    over.extend(crate::repair::notice(app, k).or_else(|| crate::js::notice(app, k)).or_else(|| crate::chrome::fullscreen_notice(app, k)));
    over.extend(agent);
    if side.is_none() {
        over.extend(crate::split::drop_tint(app, k));
    }
    let shown = app.tab().map(|t| (t, &t.view));
    let key = side.map_or_else(|| "canvas".to_string(), |side| format!("pane-body-{side}"));
    // Reading mode: the column where the pages were (the page view stays up while the first
    // window is read, HOLD).
    let content = if app.tab().is_some_and(|t| t.reading.shows()) && side.is_none() { crate::reading::view::column(app, k, dark) } else { pages(app, k, dark, side, shown, true).dir(rune::Direction::Ltr) };
    rune::col().key(key).grow(1.0).w_full().min_h(0.0).child(content).children(over)
}

/// The other pane of a split, on `side`: its pages and scroll bars; a scroll or a pinch there
/// moves it without focusing it, a click focuses it.
pub fn other_pane(app: &App, k: &Kit, dark: bool, side: usize) -> El {
    let shown = crate::split::other_view(app);
    let bars: Vec<El> = match shown {
        Some((t, v)) if crate::compare::is_new(app, t.id) => crate::compare::change_map(app, k, dark, v).into_iter().chain(crate::compare::change_card(app, k, v)).collect(),
        _ => shown.and_then(|(t, v)| scroll_bars(t, v, k)).into_iter().collect(),
    };
    rune::col().key(format!("pane-body-{side}")).grow(1.0).w_full().min_h(0.0).child(pages(app, k, dark, Some(side), shown, false).dir(rune::Direction::Ltr)).children(bars)
}

/// The wheel over a pane: ⌘ zooms, else it scrolls.
fn wheel(s: &mut App, e: WheelEvent, tx: &mut rune::Tx) -> bool {
    if e.mods.cmd {
                s.pinch(-e.dy / 200.0, [e.x, e.y]);
                tx.wake_after(std::time::Duration::from_millis(60));
                tx.live_only();
                return true;
            }
    // Shift turns a mouse wheel sideways (macOS has already made it dx itself); a tilt or
    // horizontal wheel and a trackpad bring dx. A trackpad's gestures go as `Tab::wheel`
    // has them; a mouse wheel stops at the ends.
    let (dx, dy) = if e.mods.shift && e.dx == 0.0 { (e.dy, 0.0) } else { (e.dx, e.dy) };
    let moved = if e.precise && !e.notch && !e.touch { s.wheel(&e, -dx, -dy) } else { s.pan(-dx, -dy) };
    if !moved {
        tx.live_only();
    }
    true
}

fn magnify(s: &mut App, e: MagnifyEvent, tx: &mut rune::Tx) -> bool {
    s.pinch(e.delta, [e.x, e.y]);
    if e.phase == GesturePhase::Ended && !e.wheel {
        s.commit_pinch();
    } else {
        tx.wake_after(std::time::Duration::from_millis(60));
        tx.live_only();
    }
    true
}

/// A pane's pages: `shown` is its tab and view, `side` its place in a split (`None`: the only
/// pane), `focused` whether it's the focused one.
fn pages(app: &App, k: &Kit, dark: bool, side: Option<usize>, shown: Option<(&Tab, &View)>, focused: bool) -> El {
    // The tab is in the world's key. A page moving to a new layout is a live element (`page`),
    // and a page keyed by its index alone is the same element in the next tab's view: switching
    // tabs while one's pages still move handed the newcomer's page the scale they moved from.
    // Its own subtree per tab keeps that (and the notes' markers) with the tab that made it.
    let world_key = shown.map_or_else(|| "world".to_string(), |(t, _)| format!("world-{}", t.id));
    let mut world = el().key(world_key).absolute(0.0, 0.0).origin(0.0, 0.0);
    let mut body = el()
        .key(side.map_or_else(|| "viewport".to_string(), |side| format!("viewport-{side}")))
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .clip_soft(0.0)
        .fill(if shown.is_some_and(|(t, _)| t.doc.is_some()) { canvas(k, dark) } else { k.c.bg_base });
    // The only pane sizes the views; a split's panes have theirs from the canvas (split.rs).
    if side.is_none() {
        body = body.on_layout_tx(|s: &mut App, r: [f32; 4], tx: &mut rune::Tx| {
            if (r[2] - s.viewport[0]).abs() > 0.5 || (r[3] - s.viewport[1]).abs() > 0.5 {
                if s.viewport[0] == 0.0 {
                    crate::launch::mark("app.viewport");
                    crate::app::mark(s, "viewport laid out");
                }
                s.viewport = [r[2], r[3]];
                s.canvas = s.viewport;
                s.relayout();
            } else {
                tx.live_only();
            }
            s.canvas_at = [r[0], r[1]];
        });
    }
    body = body
        .on_wheel(move |s: &mut App, e: WheelEvent, tx: &mut rune::Tx| {
            crate::split::alt(s, e.mods.alt);
            crate::split::route(s, side, |s| wheel(s, e, tx))
        })
        .on_magnify(move |s: &mut App, e: MagnifyEvent, tx: &mut rune::Tx| crate::split::route(s, side, |s| magnify(s, e, tx)))
        .pointer_buttons([PointerButton::Primary, PointerButton::Middle])
        .on_drag(move |s: &mut App, d: &mut Drag, tx: &mut rune::Tx| {
            // A press in the other pane focuses it, and still acts there.
            if d.phase == Phase::Down {
                crate::split::pressed(s, side);
            }
            if bar_drag(s, d, tx) {
                return;
            }
            let button = tx.button();
            if !pan_drag(s, d, button, tx) && button == PointerButton::Primary {
                on_drag(s, d, tx);
            }
        })
        .on_secondary_press_local(move |s: &mut App, p: rune::PointerEvent, tx: &mut rune::Tx| {
            crate::split::pressed(s, side);
            // On a stamp placed here: its own menu.
            if crate::edit::stamping::context_menu(s, p.x, p.y, crate::own_menu::At::Point(p.window_x, p.window_y)) {
                return;
            }
            // On another annotation (a highlight, a shape, a text box): its menu, not the page's.
            if crate::edit::markup::context_menu(s, p.x, p.y, crate::own_menu::At::Point(p.window_x, p.window_y)) {
                return;
            }
            crate::chrome::page_menu_at(s, (p.x, p.y), p.window_x, p.window_y, tx)
        })
        .on_pointer_move_local(move |s: &mut App, p: PointerEvent, tx: &mut rune::Tx| {
            crate::split::route(s, side, |s| {
                if !bar_hover(s, &p, tx) {
                    crate::nav::hover(s, p, tx);
                }
            })
        })
        .on_hover_change(move |s: &mut App, inside: bool, tx: &mut rune::Tx| {
            if inside {
                tx.live_only();
            } else {
                crate::split::route(s, side, |s| bar_leave(s, tx));
            }
        });
    let Some((tab, v)) = shown else {
        return body.child(crate::start::view(app, k, None));
    };
    if let Some(err) = &tab.error {
        // A locked file: its password dialog says so, over nothing.
        if crate::edit::document::needs_password(err) {
            return body;
        }
        return body.child(crate::chrome::failed(tab, err, k));
    }
    if tab.doc.is_none() {
        return body;
    }
    let cursor = match () {
        _ if v.bar_press.is_some() || v.bar_hover.is_some() => Cursor::Default,
        _ if !focused => if v.nav.over_link.is_some() && app.space.is_none() { Cursor::Pointer } else { Cursor::Text },
        _ if app.panning.is_some() => Cursor::Grabbing,
        _ if v.nav.over_link.is_some() && app.space.is_none() && crate::edit::crop::cursor(app).is_none() => Cursor::Pointer,
        _ if crate::media::hovering(app) && app.space.is_none() && crate::edit::markup::cursor(app).is_none() => Cursor::Pointer,
        _ => crate::edit::crop::cursor(app).or_else(|| crate::edit::markup::cursor(app)).unwrap_or(if app.space.is_some() { Cursor::Grab } else { Cursor::Text }),
    };
    body = body.cursor(cursor);
    let l = &v.layout;
    // The offset lands at once (`Live::snap`) but for a trackpad's pull past the ends, which
    // springs back on the render thread (`Tab::wheel`).
    world = world.size(l.width, (l.height - v.origin_y).max(1.0)).live_offset(v.offset.smooth(crate::tab::RETURN)).live_scale(&v.scale);
    let height = if focused { app.viewport[1] } else { v.viewport[1] };
    let vis = l.range(v.scroll[1] - 1.0, v.scroll[1] + height / v.pinch.min(1.0) + 1.0);
    if l.arrange.grid() {
        world = world.children(vis.clone().filter_map(|i| grid_selection(tab, v, i, k)));
    }
    // Pages coming into the view or leaving it pass under those that stay.
    let pages = v.with_flips(vis);
    let passing = |i: &usize| v.flip(*i).is_some_and(|f| f.passing);
    let mut media = Vec::new();
    for i in pages.clone().filter(passing).chain(pages.filter(|i| !passing(i))) {
        world = world.child(page(app, tab, v, i, k, focused));
        // Notes, as markers of one size in every frame, whatever the zoom (the pages leave
        // them out): over the page, not in it, so its scale doesn't stretch them. Media's
        // controls the same, over every page (nothing for a page without media).
        if !l.arrange.grid()
            && !v.flip(i).is_some_and(|f| f.leaving)
            && let Some(doc) = &tab.doc
        {
            world = world.children(crate::edit::notes::layer(app, v, doc, i, k, focused));
            crate::media::layer(app, v, doc, i, focused, &mut media);
        }
    }
    if !media.is_empty() {
        world = world.child(el().key("media").absolute(0.0, 0.0).size(l.width, (l.height - v.origin_y).max(1.0)).children(media));
    }
    body = body.child(world);
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document of `n` letter pages.
    fn pdf(n: usize) -> Vec<u8> {
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut at = Vec::new();
        let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", i + 3)).collect();
        let mut objs = vec!["<< /Type /Catalog /Pages 2 0 R >>".to_string(), format!("<< /Type /Pages /Kids [{}] /Count {n} >>", kids.join(" "))];
        objs.extend((0..n).map(|_| "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>".to_string()));
        for (i, o) in objs.iter().enumerate() {
            at.push(out.len());
            out.extend_from_slice(format!("{} 0 obj {o} endobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1).as_bytes());
        for off in at {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer << /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        out
    }

    fn app(viewport: [f32; 2]) -> App {
        let doc = reader_core::Document::from_bytes(pdf(20), None).expect("open the 20-page pdf");
        let sizes = std::sync::Arc::new(doc.page_sizes_quick(&[]).0);
        let mut app = crate::app::init();
        (app.viewport, app.canvas, app.scale) = (viewport, viewport, 1.0);
        let mut tab = Tab::new(1, std::path::PathBuf::from("test.pdf"));
        tab.doc = Some(doc);
        tab.view.layout = crate::layout::Layout::new(sizes, 1.0, viewport, 1.0);
        (tab.view.placed, tab.view.viewport) = (true, viewport);
        tab.view.apply_scroll(viewport, 1.0);
        app.tabs = vec![tab];
        app.active = 0;
        app
    }

    fn view(s: &App) -> &View {
        &s.tab().expect("a tab").view
    }

    /// Launch users found the browser build's scroll bar couldn't be seen with the pointer over
    /// it, nor grabbed and dragged: it was drawn but took no pointer. On its edge it now shows
    /// and widens, its thumb drags the pages 1:1 even with the pointer off the strip, a press on
    /// the track jumps there, and none of it reaches the pages (no text selection).
    #[test]
    fn the_scroll_bar_shows_on_hover_and_drags_the_pages() {
        let mut rt = rune::Runtime::new(app([800.0, 600.0]), |s: &App, _: &mut rune::Cx<App>| rune::col().w_full().h_full().child(pane(s, crate::chrome::kit(false), false, None)), (800.0, 600.0), rune::Env::new(false, 1.0));
        rt.frame(0.0);
        let [vw, vh] = rt.state.viewport;
        let max = view(&rt.state).bar_track(1, rt.state.viewport).expect("20 pages overflow").max;
        let step = |rt: &mut rune::Runtime<App>| rt.frame(1.0 / 60.0);

        // Near the edge the bar shows; on its strip it widens and the pointer is an arrow.
        rt.pointer_move(vw / 2.0, vh / 2.0);
        step(&mut rt);
        rt.pointer_move(vw - 18.0, vh / 2.0);
        step(&mut rt);
        assert!(view(&rt.state).bar_near && view(&rt.state).bar_hover.is_none());
        assert_eq!(view(&rt.state).bars_shown.get(), 1.0, "near the edge the overlay bar shows");
        rt.pointer_move(vw - 4.0, vh / 2.0);
        step(&mut rt);
        assert_eq!(view(&rt.state).bar_hover, Some(1));
        assert_eq!(view(&rt.state).bars[0].get()[2], BAR_W_HOT);
        assert_eq!(rt.cursor(), Cursor::Default);

        // The thumb dragged down, the pointer wandering off the strip: the pages follow, to the end.
        let [_, y, _, h] = view(&rt.state).bars[0].get();
        let grab = y + h / 2.0;
        rt.pointer_down(vw - 4.0, grab);
        step(&mut rt);
        rt.pointer_move(vw / 2.0, grab + 100.0);
        step(&mut rt);
        let t = view(&rt.state).bar_track(1, rt.state.viewport).unwrap();
        let s = view(&rt.state).scroll[1];
        assert!((s - 100.0 / (t.len - t.thumb) * max).abs() < 1.0, "{s}: 1:1 with the thumb");
        rt.pointer_move(vw / 2.0, vh + 300.0);
        step(&mut rt);
        assert_eq!(view(&rt.state).scroll[1], max);
        assert_eq!(view(&rt.state).current_page(rt.state.viewport), 19);
        rt.pointer_up(vw / 2.0, vh + 300.0);
        step(&mut rt);
        assert_eq!((view(&rt.state).bar_press, view(&rt.state).bar_hover), (None, None));

        // And back up to the first page.
        rt.pointer_move(vw - 4.0, vh - 20.0);
        step(&mut rt);
        let [_, y, _, h] = view(&rt.state).bars[0].get();
        rt.pointer_down(vw - 4.0, y + h / 2.0);
        step(&mut rt);
        rt.pointer_move(vw - 4.0, -200.0);
        step(&mut rt);
        rt.pointer_up(vw - 4.0, -200.0);
        step(&mut rt);
        assert_eq!(view(&rt.state).scroll[1], 0.0);

        // A press on the track below the thumb jumps to put its middle there.
        rt.pointer_move(vw - 4.0, vh / 2.0);
        step(&mut rt);
        rt.pointer_down(vw - 4.0, vh / 2.0);
        step(&mut rt);
        rt.pointer_up(vw - 4.0, vh / 2.0);
        step(&mut rt);
        let t = view(&rt.state).bar_track(1, rt.state.viewport).unwrap();
        let s = view(&rt.state).scroll[1];
        assert!((s - t.scroll_at(vh / 2.0 - t.thumb / 2.0)).abs() < 1.0 && s > 0.4 * max && s < 0.6 * max, "{s} of {max}");
        assert!(view(&rt.state).selection.is_none(), "the bar's presses never reach the pages");

        // Off the edge the bar lets go.
        rt.pointer_move(vw / 2.0, vh / 2.0);
        step(&mut rt);
        assert!(!view(&rt.state).bar_near && view(&rt.state).bar_hover.is_none());
        assert_eq!(rt.cursor(), Cursor::Text);
    }
}