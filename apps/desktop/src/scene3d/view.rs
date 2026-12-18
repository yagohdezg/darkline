//! The 3D viewport's interface: the badge on a model's box at rest, the model in its place or
//! filling the window, its floating toolbar and popovers, and the gestures that drive it.
//!
//! At rest a box is its poster, drawn in the page's own pixels: nothing here moves or loads, and
//! the box takes no wheel or drag (the page scrolls and selects through it). The badge shows on
//! hover or focus; a click on the box (`scene3d::click`, ahead of picking an annotation there) or
//! Return on the badge opens the model. Open, the box takes the gestures, 1:1 and with no
//! inertia (DESIGN.md: direct input lands on the next frame): a drag orbits, Shift, the middle or
//! the right button pans, the wheel and a pinch dolly, a double-click frames the model.

use super::{LoadState, Popover3D, Viewport3D};
use crate::app::App;
use crate::tab::Tab;
use reader_core::pdf3d::Model3DInfo;
use reader_i18n::t;
use reader_render_3d::reader_3d::{GoTo3DViewTarget, LightingScheme, RenderMode, Viewer3D};
use rune::{Color, Cursor, Drag, El, Icon, MagnifyEvent, Phase, PointerButton, Tx, WheelEvent, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Placement, Popover, Progress, ScrollBar, SegmentedControl, Slider};
use rune_theme_opencode::icons as ic;

/// The open viewport's key, in its place or filling the window: focus in it is what the 3D keys
/// go by (`keymap::Layer::Scene3D`).
pub const VIEW: &str = "scene3d-view";

/// The badge's inset from the box's bottom-trailing corner.
const BADGE_INSET: f32 = 6.0;

/// The toolbar's inset (DESIGN.md: bars and pills): its items sit this far in from its edge.
const INSET: f32 = 4.0;

/// The toolbar's distance from the foot of the box, or of the window when it fills it.
const FOOT: f32 = 8.0;
const FOOT_EXPANDED: f32 = 16.0;

/// A wheel's dolly per point it scrolls: a notch (about 100 points) moves 28% closer.
const WHEEL_ZOOM: f32 = 0.0025;

/// The longest list the Parts popover draws: an assembly's thousands of nodes would rebuild on
/// every frame it's open.
const MAX_PARTS: usize = 1000;

/// The theme has no sun: Lighting's.
static SUN: Icon = Icon {
    name: "sun",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="2.75" stroke="currentColor"/><path d="M8 1.75V3M8 13V14.25M1.75 8H3M13 8H14.25M3.6 3.6L4.45 4.45M11.55 11.55L12.4 12.4M3.6 12.4L4.45 11.55M11.55 4.45L12.4 3.6" stroke="currentColor" stroke-linecap="round"/>"#,
};

/// Nor a plane through a solid: Cross-section's.
static SECTION: Icon = Icon {
    name: "cross-section",
    view: 16.0,
    body: r#"<path d="M2.5 10.5L6 5.5H13.5L10 10.5Z" stroke="currentColor" stroke-linejoin="round"/><path d="M8 1.75V14.25" stroke="currentColor" stroke-linecap="round" stroke-dasharray="1.5 1.5"/>"#,
};

/// The badge's key for the model at `key` (focus goes back to it when the model closes).
pub fn badge_key(key: super::AnnotKey) -> String {
    format!("scene3d-badge-{}-{}", key.page, key.annot)
}

/// `info.rect` at zoom `z`, in the page's own points (x0, y0, width, height).
fn placed(info: &Model3DInfo, z: f32) -> [f32; 4] {
    let r = super::ordered(info.rect);
    [r[0] * z, r[1] * z, (r[2] - r[0]) * z, (r[3] - r[1]) * z]
}

/// Page `i`'s models over its pixels at zoom `z` (`viewer::page`, the focused pane): each one's
/// badge at rest, or the open one in its place with its toolbar. A page without a model returns
/// `e` as it came, having built nothing. `page_w` is the page's width at `z`; `seen` the part of
/// the page in view, top to bottom in its own points (a box taller than the window keeps its
/// toolbar and notices where they can be seen).
pub fn page(tab: &Tab, i: usize, z: f32, page_w: f32, seen: [f32; 2], k: &Kit, mut e: El) -> El {
    if !super::enabled() {
        return e;
    }
    let models = super::models_on_page(tab, i);
    if models.is_empty() {
        return e;
    }
    let open = tab.scene3d.active.as_ref().filter(|vp| vp.key.page == i);
    for m in models.iter() {
        let r = placed(m, z);
        if r[2] < 1.0 || r[3] < 1.0 {
            continue;
        }
        // The box's part in view, in its own points (all of it when none is).
        let (top, bottom) = ((seen[0] - r[1]).max(0.0), (seen[1] - r[1]).min(r[3]));
        let seen = if bottom > top { [top, bottom] } else { [0.0, r[3]] };
        match open.filter(|vp| vp.key.annot == m.annot_index) {
            // Filling the window: the poster stays in the page under it.
            Some(vp) if vp.expanded => {}
            Some(vp) => {
                e = e.child(inline(tab.id, vp, r, seen, k));
                e = e.children(placed_bar(vp, r, seen, page_w, k));
            }
            None => e = e.child(badge(tab, i, m, r, seen, k)),
        }
    }
    e
}

/// A model at rest: its box lights its badge under the pointer or the keyboard, in the corner of
/// the box's part in view (`seen`). The box itself takes no press, wheel or drag: a click
/// reaches the page (`scene3d::click`), a drag selects.
fn badge(tab: &Tab, page: usize, m: &Model3DInfo, r: [f32; 4], seen: [f32; 2], k: &Kit) -> El {
    let c = &k.c;
    let Some(doc) = tab.doc.as_ref() else { return el() };
    let key = super::AnnotKey { doc: doc.id(), page, annot: m.annot_index };
    let (annot, words) = (m.annot_index, t::scene3d_open());
    let pill = row()
        .key(badge_key(key))
        .pin(None, None, Some(BADGE_INSET), Some(BADGE_INSET))
        .h(20.0)
        .px(8.0)
        .radius(10.0)
        .center()
        .fill(c.bg_base)
        .border(1.0, c.border_base)
        .role("button")
        .label(words)
        .help(words)
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .group_opacity(0.0, 1.0)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            if super::activate(s, page, annot) {
                tx.focus_when_shown(VIEW, tx.by_keys());
            }
        })
        .child(text(t::scene3d_badge()).font(k.ty.small_medium).color(c.text_muted));
    let in_view = el().absolute(0.0, seen[0]).size(r[2], seen[1] - seen[0]).child(pill);
    el().key(format!("scene3d-box-{page}-{annot}")).absolute(r[0], r[1]).size(r[2], r[3]).cursor(Cursor::Pointer).hover_group().child(in_view)
}

/// The gestures on an open viewport `w` by `h` points large.
fn gestures(e: El, w: f32, h: f32) -> El {
    e.pointer_buttons([PointerButton::Primary, PointerButton::Secondary, PointerButton::Middle])
        .on_drag(move |s: &mut App, d: &mut Drag, tx: &mut Tx| drag(s, d, tx, w, h))
        // The page under it doesn't scroll while the model has the wheel.
        .on_wheel(|s: &mut App, e: WheelEvent, _tx: &mut Tx| {
            super::zoom(s, (e.dy * WHEEL_ZOOM).exp());
            true
        })
        .on_magnify(|s: &mut App, e: MagnifyEvent, _tx: &mut Tx| {
            super::zoom(s, (1.0 + e.delta).max(0.1));
            true
        })
        // A right-drag pans: the page's menu stays away.
        .on_secondary_press_local(|_: &mut App, _: rune::PointerEvent, _: &mut Tx| {})
}

/// A drag on the model: orbit, or pan with Shift, the middle or the right button; a double-click
/// frames it (its default view, when the file names one).
fn drag(s: &mut App, d: &mut Drag, tx: &mut Tx, w: f32, h: f32) {
    let Some(vp) = super::viewport_mut(s) else { return };
    match d.phase {
        Phase::Down => {
            vp.grab = None;
            if d.clicks == 2 {
                super::fit_or_reset(s);
                return;
            }
            let pans = tx.mods().shift || tx.button() != PointerButton::Primary;
            vp.grab = Some(([0.0, 0.0], pans));
        }
        Phase::Move => {
            let Some((done, pans)) = vp.grab else { return };
            let (dx, dy) = (d.dx - done[0], d.dy - done[1]);
            vp.grab = Some(([d.dx, d.dy], pans));
            if pans {
                super::pan(s, dx, dy, w, h);
            } else {
                super::orbit(s, dx, dy);
            }
        }
        Phase::Up => vp.grab = None,
    }
}

/// The open model in its box `r`: the 3D slot over the poster, its progress once the decode
/// outlasts the hold, or why it couldn't open (the poster stays under the notice), at the foot of
/// the box's part in view (`seen`, top to bottom in the box's points).
fn inline(tab_id: u64, vp: &Viewport3D, r: [f32; 4], seen: [f32; 2], k: &Kit) -> El {
    let (w, h) = (r[2], r[3]);
    let in_view = |notice: El| el().absolute(0.0, seen[0]).size(w, seen[1] - seen[0]).child(notice);
    let mut frame = el()
        .key(VIEW)
        .absolute(r[0], r[1])
        .size(w, h)
        .clip_soft(0.0)
        .role("group")
        .label(t::scene3d_model())
        .focusable(true)
        .focus_ring(2.0, 1.0, k.c.border_focus);
    frame = match &vp.state {
        LoadState::Ready(_) => gestures(frame.cursor(if vp.grab.is_some() { Cursor::Grabbing } else { Cursor::Grab }), w, h).child(super::effect_el(tab_id, vp.key).absolute(0.0, 0.0).size(w, h)),
        LoadState::Loading => gestures(frame, w, h).children(vp.slow.then(|| in_view(loading(k)))),
        LoadState::Failed(why) => frame.child(in_view(failed(why, k))),
    };
    // The hairline over the model's edge (the keyboard's ring goes outside it).
    frame.child(el().absolute(0.0, 0.0).size(w, h).border(1.0, k.c.border_base))
}

/// The decode is taking a while: a line moving under its words at the foot of the box.
fn loading(k: &Kit) -> El {
    let c = &k.c;
    let card = col().w(200.0).padding(10.0).gap(8.0).radius(10.0).fill(c.bg_base).border(1.0, c.border_base).child(text(t::scene3d_loading()).font(k.ty.small_medium).color(c.text_muted)).child(Progress::new(None).label(t::scene3d_loading()).build(k));
    row().pin(Some(0.0), None, Some(0.0), Some(FOOT)).justify_center().child(k.elevate(card, &k.elevation.floating))
}

/// The model didn't decode (DESIGN.md: errors, where it's about): what happened, the engine's
/// words under it, and Close, over the poster at the box's foot.
fn failed(why: &str, k: &Kit) -> El {
    let c = &k.c;
    let words = col()
        .shrink()
        .min_w(0.0)
        .py(5.0)
        .gap(2.0)
        .child(text(t::scene3d_error()).font(k.ty.small_medium).color(c.text_base).wrap())
        .child(text(why.to_string()).font(k.ty.small).color(c.text_faint).wrap_anywhere().max_lines(3));
    let close = IconButton::new(&ic::XMARK_SMALL).variant(IconButtonVariant::GhostMuted).label(t::close()).help(t::close()).on_press(super::deactivate).build(k).key("scene3d-error-close");
    let notice = row()
        .key("scene3d-error")
        .role("alert")
        .pl(10.0)
        .pr(4.0)
        .gap(6.0)
        .radius(14.0)
        .items_start()
        .shrink()
        .min_w(0.0)
        .fill(c.bg_base)
        .border(1.0, c.border_base)
        .child(icon(&ic::CIRCLE_EXCLAMATION, 16.0).color(c.danger.fg).mt(6.0))
        .child(words)
        .child(close);
    row().pin(Some(0.0), None, Some(0.0), Some(FOOT)).px(FOOT).justify_center().child(k.elevate(notice, &k.elevation.floating))
}

// ---- The toolbar ----

/// The toolbar's item height: 28 in the page, 36 filling the window.
fn item_h(expanded: bool) -> f32 {
    if expanded { 36.0 } else { 28.0 }
}

fn item_size(expanded: bool) -> ControlSize {
    if expanded { ControlSize::ExtraLarge } else { ControlSize::Large }
}

/// What each popover's trigger is: its key, icon and name.
fn trigger_of(which: Popover3D) -> (&'static str, &'static Icon, &'static str) {
    match which {
        Popover3D::Views => ("scene3d-views", &ic::CUBE, t::scene3d_views()),
        Popover3D::Mode => ("scene3d-render-mode", &ic::APPEARANCE, t::scene3d_render_mode()),
        Popover3D::Lighting => ("scene3d-lighting", &SUN, t::scene3d_lighting()),
        Popover3D::Parts => ("scene3d-parts", &ic::FILE_TREE, t::scene3d_parts()),
        Popover3D::Section => ("scene3d-section", &SECTION, t::scene3d_section()),
    }
}

/// Popover `which` over its trigger in the toolbar: the trigger itself, built with the toolbar's
/// kit, and where its contents open (above it: the toolbar sits at the foot).
fn popover(vp: &Viewport3D, which: Popover3D, k: &Kit) -> Popover {
    let (key, glyph, name) = trigger_of(which);
    let open = vp.open_popover == Some(which);
    let trigger = IconButton::new(glyph)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(item_size(vp.expanded))
        .expanded(open)
        .label(name)
        .help(name)
        .on_press(move |s: &mut App| super::toggle_popover(s, which))
        .build(crate::chrome::capsule_kit(k.dark))
        .key(format!("{key}-button"))
        .preserve_focus_on_press(true);
    Popover::new(format!("{key}-pop")).label(name).trigger(trigger).open(open).placement(Placement::Top).on_close(super::close_popover)
}

/// The toolbar's popovers its model has, in their order.
fn popovers_of(vp: &Viewport3D, viewer: &Viewer3D) -> Vec<Popover3D> {
    let mut list = Vec::with_capacity(5);
    if vp.info.has_views() {
        list.push(Popover3D::Views);
    }
    list.extend([Popover3D::Mode, Popover3D::Lighting]);
    if viewer.scene().nodes.len() > 1 {
        list.push(Popover3D::Parts);
    }
    list.push(Popover3D::Section);
    list
}

/// The floating toolbar (DESIGN.md: bars and pills): one capsule, its items one inset in, every
/// shape inside concentric (an item's radius the capsule's less the inset, so a full-height item
/// is a capsule too), icon-only items with a tooltip naming them, Done last in the primary
/// style. Until the model is decoded it holds Done alone (no greyed-out buttons).
fn toolbar(vp: &Viewport3D, k: &Kit) -> El {
    let expanded = vp.expanded;
    let (h, size) = (item_h(expanded), item_size(expanded));
    let ck = crate::chrome::capsule_kit(k.dark);
    let tool = |key: &'static str, glyph: &'static Icon, name: &'static str, command: &'static str, f: fn(&mut App, &mut Tx)| {
        IconButton::new(glyph).variant(IconButtonVariant::GhostMuted).control_size(size).label(name).help(name).shortcut(crate::keymap::label(command)).on_press(f).build(ck).key(key)
    };
    let mut items = Vec::new();
    if let LoadState::Ready(viewer) = &vp.state {
        items.push(tool("scene3d-reset", &ic::OUTLINE_RESET, t::scene3d_reset(), "scene3d-reset", |s, _| {
            super::reset(s);
        }));
        for which in popovers_of(vp, viewer) {
            items.push(popover(vp, which, k).build(k, &mut Vec::new()));
        }
        let (glyph, name) = if expanded { (&ic::COLLAPSE, t::scene3d_restore()) } else { (&ic::OUTLINE_EXPAND, t::scene3d_expand()) };
        items.push(tool("scene3d-expand", glyph, name, "scene3d-expand", expand));
    }
    items.push(Button::new(t::done()).variant(ButtonVariant::Submit).control_size(size).on_press(super::deactivate).build(ck).key("scene3d-done"));
    let bar = row()
        .key("scene3d-bar")
        .h(h + 2.0 * INSET)
        .padding(INSET)
        .gap(INSET)
        .center_y()
        .radius((h + 2.0 * INSET) / 2.0)
        .fill(k.c.bg_base)
        .border(1.0, k.c.border_base)
        .role("toolbar")
        .label(t::scene3d_model())
        // A press between its items is the toolbar's: no orbit, no page selection, no scroll.
        .on_drag(|_: &mut App, _: &mut Drag, _: &mut Tx| {})
        .on_wheel(|_: &mut App, _: WheelEvent, _: &mut Tx| true)
        .children(items);
    k.elevate(bar, &k.elevation.floating)
}

/// Expand or restore, focus following the model (in the window or back in the page).
fn expand(s: &mut App, tx: &mut Tx) {
    super::toggle_expanded(s);
    tx.focus_when_shown(VIEW, tx.by_keys());
}

/// The toolbar's width, about: what its row needs at its item size.
fn bar_w(vp: &Viewport3D, k: &Kit) -> f32 {
    let h = item_h(vp.expanded);
    let icons = match &vp.state {
        LoadState::Ready(viewer) => 2 + popovers_of(vp, viewer).len(),
        _ => 0,
    };
    let done = rune::text::measure(t::done(), &[], k.ty.ui_medium, None).0.ceil() + 2.0 * 14.0;
    icons as f32 * (h + INSET) + done + 2.0 * INSET
}

/// The toolbar of the model in box `r`, centred along the foot of its part in view (`seen`), or
/// under the box when that's too small to hold it with room to turn the model (still on the
/// page's width).
fn placed_bar(vp: &Viewport3D, r: [f32; 4], seen: [f32; 2], page_w: f32, k: &Kit) -> Option<El> {
    if matches!(vp.state, LoadState::Failed(_)) {
        return None;
    }
    let bar_h = item_h(false) + 2.0 * INSET;
    let need = bar_w(vp, k) + 2.0 * FOOT;
    let inside = r[2] >= need && seen[1] - seen[0] >= bar_h + 3.0 * FOOT + 48.0;
    let y = if inside { r[1] + seen[1] - FOOT - bar_h } else { r[1] + r[3] + FOOT };
    let w = r[2].max(need).min(page_w.max(need));
    let x = (r[0] + (r[2] - w) / 2.0).clamp(0.0f32.min(page_w - w), (page_w - w).max(0.0));
    Some(row().key("scene3d-bar-row").absolute(x, y).w(w).justify_center().child(toolbar(vp, k)))
}

// ---- The window's layer: filling it, and the popovers ----

/// The model filling the window (Expand), on a dark ground whatever the theme, its toolbar 16
/// above the window's foot; then the toolbar's popover open, over it or over the page.
pub fn layer(s: &App, k: &Kit, window: Option<[f32; 2]>, layer: &mut Vec<El>) {
    let Some(tab) = s.tab() else { return };
    let Some(vp) = tab.scene3d.active.as_ref() else { return };
    let k = if vp.expanded { crate::chrome::kit(true) } else { k };
    if vp.expanded {
        let [w, h] = window.unwrap_or(s.viewport);
        let mut canvas = el().key(VIEW).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).role("group").label(t::scene3d_model()).focusable(true).no_focus_ring();
        canvas = match &vp.state {
            LoadState::Ready(_) => gestures(canvas.cursor(if vp.grab.is_some() { Cursor::Grabbing } else { Cursor::Grab }), w, h).child(super::effect_el(tab.id, vp.key).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))),
            LoadState::Loading => gestures(canvas, w, h).children(vp.slow.then(|| loading(k))),
            LoadState::Failed(why) => canvas.child(failed(why, k)),
        };
        let bar = row().pin(Some(0.0), None, Some(0.0), Some(FOOT_EXPANDED)).justify_center().child(toolbar(vp, k));
        let modal = el()
            .key("scene3d-modal")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .fill(Color::BLACK.alpha(0.92))
            .role("dialog")
            .label(t::scene3d_model())
            .modal(false, |s: &mut App| {
                super::toggle_expanded(s);
            })
            .child(canvas)
            .children((!matches!(vp.state, LoadState::Failed(_))).then_some(bar));
        layer.push(modal);
    }
    let (Some(which), LoadState::Ready(viewer)) = (vp.open_popover, &vp.state) else { return };
    let body = match which {
        Popover3D::Views => views(vp, viewer, k),
        Popover3D::Mode => modes(viewer, k),
        Popover3D::Lighting => lights(viewer, k),
        Popover3D::Parts => parts(viewer, k),
        Popover3D::Section => section(vp, k),
    };
    let _ = popover(vp, which, k).padding(INSET).child(body).build(k, layer);
}

/// One choice in a popover's list: its words, a check when it's the one in force, its row's
/// highlight the full height of the row (DESIGN.md: a selected item's highlight is its cell's).
fn choice(key: String, label: String, on: bool, k: &Kit, f: impl Fn(&mut App) + 'static) -> El {
    let mark = icon(&ic::CHECK_SMALL, 16.0).color(if on { k.c.icon_base } else { Color::TRANSPARENT });
    let words = label.clone();
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Large)
        .pressed(on)
        .label_with(move |font, ink| row().grow(1.0).gap(8.0).center_y().child(text(words).font(font).color(ink).grow(1.0)).child(mark))
        .on_press(f)
        .build(k)
        .key(key)
        .w_full()
}

fn list(rows: Vec<El>) -> El {
    col().w(220.0).gap(2.0).role("group").children(rows)
}

fn rule(k: &Kit) -> El {
    el().w_full().h(1.0).my(2.0).fill(k.c.border_muted)
}

/// Views: the file's default view, then its named ones (`/VA`), the one in force checked; a pick
/// lands at once.
fn views(vp: &Viewport3D, viewer: &Viewer3D, k: &Kit) -> El {
    let current = viewer.current_view();
    let mut rows = vec![choice("scene3d-view-default".into(), t::scene3d_default_view().into(), current.is_none(), k, |s: &mut App| {
        super::set_view(s, GoTo3DViewTarget::Default);
    })];
    rows.extend(vp.info.views.iter().enumerate().map(|(i, v)| {
        let name = if v.name.trim().is_empty() { t::scene3d_view_n(i + 1) } else { v.name.clone() };
        choice(format!("scene3d-view-{i}"), name, current == Some(i), k, move |s: &mut App| {
            super::set_view(s, GoTo3DViewTarget::Index(i));
        })
    }));
    col().max_h(360.0).scroll(rune::ScrollSpec::default()).child(list(rows)).scroll_bar(k)
}

/// The render modes people pick from, grouped: surfaces, then lines and points.
const MODES: [&[RenderMode]; 2] = [
    &[RenderMode::Solid, RenderMode::SolidWireframe, RenderMode::Transparent, RenderMode::Illustration, RenderMode::ShadedIllustration],
    &[RenderMode::Wireframe, RenderMode::HiddenWireframe, RenderMode::Vertices, RenderMode::BoundingBox],
];

fn mode_name(m: RenderMode) -> &'static str {
    match m {
        RenderMode::SolidWireframe => t::scene3d_solid_wireframe(),
        RenderMode::Transparent => t::scene3d_transparent(),
        RenderMode::Illustration => t::scene3d_illustration(),
        RenderMode::ShadedIllustration => t::scene3d_shaded_illustration(),
        RenderMode::Wireframe => t::scene3d_wireframe(),
        RenderMode::HiddenWireframe => t::scene3d_hidden_wireframe(),
        RenderMode::Vertices => t::scene3d_vertices(),
        RenderMode::BoundingBox => t::scene3d_bounding_box(),
        _ => t::scene3d_solid(),
    }
}

fn modes(viewer: &Viewer3D, k: &Kit) -> El {
    let now = viewer.render_mode();
    let mut rows = Vec::new();
    for (g, group) in MODES.iter().enumerate() {
        if g > 0 {
            rows.push(rule(k));
        }
        rows.extend(group.iter().map(|&m| {
            choice(format!("scene3d-mode-{m:?}"), mode_name(m).into(), m == now, k, move |s: &mut App| {
                super::set_render_mode(s, m);
            })
        }));
    }
    list(rows)
}

const LIGHTS: [LightingScheme; 9] = [LightingScheme::Cad, LightingScheme::White, LightingScheme::Day, LightingScheme::Night, LightingScheme::Headlamp, LightingScheme::Artwork, LightingScheme::Primary, LightingScheme::Cube, LightingScheme::None];

fn light_name(l: LightingScheme) -> &'static str {
    match l {
        LightingScheme::White => t::scene3d_light_white(),
        LightingScheme::Day => t::scene3d_light_day(),
        LightingScheme::Night => t::scene3d_light_night(),
        LightingScheme::Headlamp => t::scene3d_light_headlamp(),
        LightingScheme::Artwork => t::scene3d_light_artwork(),
        LightingScheme::Primary => t::scene3d_light_primary(),
        LightingScheme::Cube => t::scene3d_light_cube(),
        LightingScheme::None => t::scene3d_light_none(),
        _ => t::scene3d_light_cad(),
    }
}

fn lights(viewer: &Viewer3D, k: &Kit) -> El {
    let now = viewer.lighting();
    list(
        LIGHTS
            .iter()
            .map(|&l| {
                choice(format!("scene3d-light-{l:?}"), light_name(l).into(), l == now, k, move |s: &mut App| {
                    super::set_lighting(s, l);
                })
            })
            .collect(),
    )
}

/// Parts: the node tree, each node's eye (hide or show it and what hangs under it), a press on
/// its name shows it alone; Show all under the list.
fn parts(viewer: &Viewer3D, k: &Kit) -> El {
    let nodes = &viewer.scene().nodes;
    let depth = |mut i: usize| {
        let mut d = 0;
        // Bounded: a damaged file's parents could loop.
        while let Some(p) = nodes.get(i).and_then(|n| n.parent) {
            d += 1;
            i = p as usize;
            if d >= 16 {
                break;
            }
        }
        d
    };
    let rows: Vec<El> = nodes
        .iter()
        .enumerate()
        .take(MAX_PARTS)
        .map(|(i, n)| {
            let name = if n.name.trim().is_empty() { t::scene3d_part_n(i + 1) } else { n.name.clone() };
            let shown = viewer.node_visible(i as u32).unwrap_or(n.visible);
            let eye_words = if shown { t::scene3d_hide_part(&name) } else { t::scene3d_show_part(&name) };
            let eye = IconButton::new(if shown { &ic::OUTLINE_EYE } else { &ic::OUTLINE_EYE_SLASH })
                .variant(IconButtonVariant::GhostMuted)
                .label(eye_words.clone())
                .help(eye_words)
                .on_press(move |s: &mut App| {
                    super::toggle_node(s, i);
                })
                .build(k)
                .key(format!("scene3d-eye-{i}"));
            let words = name.clone();
            let ink = if shown { k.c.text_base } else { k.c.text_faint };
            let pick = Button::new(name.clone())
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .help(t::scene3d_isolate_part(&name))
                .label_with(move |font, _| text(words).font(font).color(ink).grow(1.0).max_lines(1))
                .on_press(move |s: &mut App| {
                    super::isolate_node(s, i);
                })
                .build(k)
                .key(format!("scene3d-part-{i}"))
                .grow(1.0)
                .min_w(0.0);
            row().w_full().gap(2.0).pl(depth(i) as f32 * 12.0).center_y().child(eye).child(pick)
        })
        .collect();
    let all = Button::new(t::scene3d_show_all()).variant(ButtonVariant::Neutral).control_size(ControlSize::Regular).on_press(|s: &mut App| {
        super::show_all_nodes(s);
    });
    col()
        .w(280.0)
        .gap(6.0)
        .child(col().max_h(320.0).scroll(rune::ScrollSpec::default()).child(col().w_full().gap(1.0).role("group").children(rows)).scroll_bar(k))
        .child(row().w_full().justify_end().child(all.build(k).key("scene3d-show-all")))
}

/// Cross-section: off or the axis the plane cuts across, then where along it (once there's a
/// plane to move: no greyed-out slider).
fn section(vp: &Viewport3D, k: &Kit) -> El {
    let labels = [t::scene3d_section_off(), t::scene3d_axis_x(), t::scene3d_axis_y(), t::scene3d_axis_z()];
    let at = vp.active_axis.map_or(0, |a| usize::from(a) + 1);
    let axes = SegmentedControl::new(&labels, Some(at)).width(Some(240.0)).label(t::scene3d_section()).on_pick(|s: &mut App, i, _tx: &mut Tx| {
        let pos = super::viewport(s).map_or(0.5, |vp| vp.section_pos);
        super::set_cross_section(s, i.checked_sub(1).map(|a| a as u8), pos);
    });
    let mut body = col().w(240.0).gap(10.0).child(axes.build(k));
    if let Some(axis) = vp.active_axis {
        let pos = vp.section_pos;
        let slider = Slider::new("scene3d-section-position", pos)
            .range(0.0..=1.0)
            .keyboard_step(0.05)
            .label(t::scene3d_section_position())
            .value_text(t::scene3d_percent((pos * 100.0).round() as u32))
            .width(240.0)
            .on_change(move |s: &mut App, v, _done| {
                super::set_cross_section(s, Some(axis), v);
            });
        body = body.child(slider.build(k));
    }
    body.on_press(|_: &mut App| {}).role("group")
}