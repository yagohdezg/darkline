//! Notes: a document's notes (`/Text`) and its markups with a comment (a highlight that carries
//! one), as other apps make them too. A note is drawn as a marker of one size at any zoom, in the
//! theme colour (the page leaves notes out: `RenderRequest::no_zoom`), the colour it was given
//! kept in the file for other apps and shown as a dot. Pointing at one shows its first lines; a
//! click opens its bubble (`markup::layers`), where it's edited, recoloured or deleted. The
//! sidebar on the right (⌥⌘4) lists them all by page, searchable, selected with what's picked on
//! the page and the other way round, edited and deleted in place.

use super::markup;
use crate::app::App;
use reader_core::outline::PageAnnot;
use reader_core::{Document, notes};
use reader_i18n::t;
use reader_ops::edit::annots;
use reader_ops::edit::Op;
use rune::{Color, Cursor, El, Key, KeyEvent, ScrollSpec, TextEdit, TextStyle, Tx, col, el, icon, row, text, text_input};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, ScrollBar};
use rune_theme_opencode::icons as ic;
use std::sync::{Arc, Mutex};

/// A note marker's side, in view points, whatever the zoom; a commented markup's, smaller; and
/// the badge a commented markup gets where there's no margin and no room beside the page.
pub const MARKER: f32 = 20.0;
const SMALL: f32 = 16.0;
const BADGE: f32 = 12.0;
/// A hover card's height at most (four lines), for keeping it on its page.
const CARD_H: f32 = 84.0;
/// Whether markers show (View ▸ Show notes, ⇧⌥⌘4), in settings.toml; on unless turned off.
const SHOW: &str = "show-notes";
/// Up to this many pages the list is read on the spot (0.02–0.05 ms a page, M5); beyond, on a
/// thread, the last list shown meanwhile.
const QUICK_PAGES: usize = 400;

#[derive(Default)]
pub struct State {
    /// The sidebar on the right is open.
    pub open: bool,
    pub query: TextEdit,
    /// The marker under the pointer: its page and place in `/Annots`.
    pub hover: Option<(usize, usize)>,
    /// The listed note whose text is being edited in the list, and its text.
    pub editing: Option<(usize, usize)>,
    pub text: TextEdit,
    /// Where the keys go on the next poll (`take_focus`): into the list, a row's field, the row
    /// now at a place in the list (after a delete), or a marker on the page (Next note).
    focus: Option<Focus>,
    list: Arc<Mutex<Listed>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Focus {
    List,
    Field,
    Row(usize),
    Marker(usize, usize),
}

#[derive(Default)]
struct Listed {
    /// The document the list is of, and the list.
    doc: u64,
    notes: Arc<Vec<Note>>,
    /// A document being read on a thread.
    reading: u64,
}

/// A note or a commented markup, with its replies.
#[derive(Clone, Debug)]
pub struct Note {
    pub page: usize,
    pub annot: PageAnnot,
    /// The text under a text mark.
    pub quote: Option<String>,
    /// Replies with words, oldest first (review states aren't replies to read).
    pub replies: Vec<PageAnnot>,
}

/// Page `p`'s notes, in reading order (top to bottom, then left to right).
fn page_notes(doc: &Document, p: usize) -> Vec<Note> {
    let list = doc.annots(p);
    let mut out: Vec<Note> = list
        .iter()
        .filter(|a| a.listed())
        .map(|a| Note {
            page: p,
            annot: a.clone(),
            quote: None,
            replies: list.iter().filter(|r| r.reply_to == Some(a.index) && r.state.is_none() && r.contents.is_some()).cloned().collect(),
        })
        .collect();
    if out.iter().any(|n| n.annot.text_mark()) && let Ok(tp) = doc.text_page(p) {
        for n in out.iter_mut().filter(|n| n.annot.text_mark()) {
            n.quote = notes::quote(&tp, &n.annot);
        }
    }
    out.sort_by(|a, b| a.annot.rect[1].total_cmp(&b.annot.rect[1]).then(a.annot.rect[0].total_cmp(&b.annot.rect[0])));
    out
}

/// The first words of `s`, about `n` characters, cut at a word.
fn first_words(s: &str, n: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= n {
        return flat;
    }
    let cut: String = flat.chars().take(n).collect();
    format!("{}…", cut.rsplit_once(' ').map_or(cut.as_str(), |(a, _)| a))
}

/// What a screen reader calls a marker: its kind and first words ("Note: Check the title…",
/// "Comment on “transduction”: Is dominant…").
fn marker_name(doc: &Document, p: usize, a: &PageAnnot) -> String {
    let words = a.contents.as_deref().map(|w| first_words(w, 60)).unwrap_or_default();
    let q = (!a.note() && a.text_mark()).then(|| doc.text_page(p).ok().and_then(|tp| notes::quote(&tp, a))).flatten();
    match q {
        Some(q) => t::comment_marker(first_words(&q, 30), words),
        None if words.is_empty() => t::markup_note().to_string(),
        None => t::note_marker(words),
    }
}

fn read_all(doc: &Document) -> Vec<Note> {
    (0..doc.page_count()).flat_map(|p| page_notes(doc, p)).collect()
}

/// The shown document's notes: read now for a short document, else on a thread (the previous
/// list meanwhile, and a redraw when it's ready).
pub fn all(s: &App) -> Arc<Vec<Note>> {
    let Some(doc) = s.tab().and_then(|t| t.doc.clone()) else { return Arc::default() };
    let shared = s.edit.nt.list.clone();
    let mut l = shared.lock().unwrap();
    if l.doc == doc.id() {
        return l.notes.clone();
    }
    if doc.page_count() <= QUICK_PAGES {
        (l.doc, l.notes) = (doc.id(), Arc::new(read_all(&doc)));
        return l.notes.clone();
    }
    if l.reading != doc.id() {
        l.reading = doc.id();
        let (waker, shared) = (s.waker.clone(), shared.clone());
        let _ = crate::background::spawn("notes", move || {
            let notes = Arc::new(read_all(&doc));
            let mut l = shared.lock().unwrap();
            if l.reading == doc.id() {
                (l.doc, l.notes) = (doc.id(), notes);
            }
            drop(l);
            if let Some(w) = waker {
                w();
            }
        });
    }
    l.notes.clone()
}

/// The note at place `index` of page `page`, as listed.
pub fn note(s: &App, page: usize, index: usize) -> Option<Note> {
    let doc = s.tab()?.doc.as_ref()?;
    page_notes(doc, page).into_iter().find(|n| n.annot.index == index)
}

/// The picked annotation's page and place in `/Annots`, as the shown document lists it.
pub fn picked(s: &App) -> Option<(usize, usize)> {
    let (page, r) = s.edit.mk.picked?;
    let tab = s.tab()?;
    let ed = tab.edit.editor.as_ref()?;
    tab.doc.as_ref()?.annots(page).iter().find(|a| annots::at(&ed.doc, page, a.index) == Some(r)).map(|a| (page, a.index))
}

/// The paper's kit: markers sit on the page, white in both appearances.
fn paper() -> &'static Kit {
    crate::chrome::kit(false)
}

/// Whether markers show: View ▸ Show notes.
pub fn markers_on() -> bool {
    crate::config::switch(SHOW).unwrap_or(true)
}

/// View ▸ Show notes: markers off (highlights stay: they're the page's marks) or on again,
/// remembered.
pub fn toggle_markers(s: &mut App) {
    crate::config::set(SHOW, (markers_on()).then_some(false));
    s.edit.nt.hover = None;
    s.mark_dirty();
}

/// A marker placed on its page (page-local view points): its note, where, its side, and whether
/// it's a markup's comment, beside the text (a note is where it was put).
#[derive(Clone, Debug)]
pub struct Placed {
    pub annot: PageAnnot,
    pub x: f32,
    pub y: f32,
    pub side: f32,
    pub comment: bool,
}


/// Page `p`'s markers at zoom `z`, `room` view points free beside the page. A note sits where
/// it was put (its rectangle's top left, where the spec anchors the icon). A markup's comment
/// never covers text: just past the end of its line nearer its words, level with it (the other
/// end when that would touch text), side by side with others there; with no room on the page,
/// just outside it; without room there either, a small badge over its last line's end.
pub fn placed(doc: &Document, p: usize, z: f32, room: f32) -> Vec<Placed> {
    let list = doc.annots(p);
    let sizes = notes::Sizes { note: MARKER, comment: SMALL, badge: BADGE };
    notes::markers(doc, p, z, room, sizes)
        .into_iter()
        .filter_map(|m| list.iter().find(|a| a.index == m.index).map(|a| Placed { annot: a.clone(), x: m.x, y: m.y, side: m.side, comment: m.comment }))
        .collect()
}

/// The free view points beside the shown pages, each side.
pub fn room(s: &App, page: usize) -> f32 {
    let Some(tab) = s.tab() else { return 0.0 };
    let l = &tab.view.layout;
    let w = l.sizes.get(page).map_or(0.0, |z| z.w * l.zoom);
    ((s.viewport[0] - w) / 2.0).max(0.0)
}

/// The picked markup's comment marker, where its bubble opens.
pub fn picked_marker(s: &App, z: f32) -> Option<(f32, f32, f32)> {
    let (page, index) = picked(s)?;
    let doc = s.tab()?.doc.as_ref()?;
    placed(doc, page, z, room(s, page)).into_iter().find(|m| m.comment && m.annot.index == index).map(|m| (m.x, m.y, m.side))
}

/// The picked marker's left and right edges in the window (`chrome::beside_or_under`).
pub fn picked_marker_span(s: &App) -> Option<[f32; 2]> {
    let (page, _) = picked(s)?;
    let z = s.tab()?.view.layout.zoom;
    let (x, y, side) = picked_marker(s, z)?;
    let (wx, _) = window_point(s, page, x, y)?;
    Some([wx, wx + side])
}

/// The note whose marker is under page point `pt` of page `page` at zoom `z`, topmost first
/// (a markup's comment marker takes its own clicks: `markers`).
pub fn under(doc: &Document, page: usize, pt: [f64; 2], z: f32) -> Option<PageAnnot> {
    let (x, y) = (pt[0] as f32 * z, pt[1] as f32 * z);
    doc.annots(page).iter().rev().filter(|a| a.note() && a.reply_to.is_none()).find(|a| {
        let (mx, my) = (a.rect[0] * z, a.rect[1] * z);
        x >= mx - 2.0 && x <= mx + MARKER + 2.0 && y >= my - 2.0 && y <= my + MARKER + 2.0
    }).cloned()
}

/// A note or a markup's comment, from its marker (a click, Return or Space): picked, its bubble
/// open, its words taking the keys.
fn open_comment(s: &mut App, page: usize, index: usize) {
    select(s, page, index);
    markup::open_picked_bubble(s);
}

fn marker(side: f32) -> El {
    let c = &paper().c;
    // A white ring keeps it apart from what's under it (a figure, a dark band).
    el().size(side, side).radius(side / 4.0).fill(c.bg_icon_button_contrast).border(1.5, c.white).center().child(icon(&ic::COMMENT, side * 0.6).color(c.submit_fg))
}

/// Where a marker holds to its page while the page moves or is pinched, as fractions of its box:
/// the point `placed` puts beside the text. A note's top left (where it was put); a comment's
/// edge nearer its words, level with their line; a badge's middle over its line's end.
fn hold(m: &Placed, z: f32) -> (f32, f32) {
    if !m.comment {
        return (0.0, 0.0);
    }
    if m.side == BADGE {
        return (0.5, 0.8);
    }
    let (Some(first), Some(last)) = (m.annot.lines.first(), m.annot.lines.last()) else { return (0.0, 0.5) };
    if m.x >= last[2] * z {
        (0.0, 0.5)
    } else if m.x + m.side <= first[0] * z {
        (1.0, 0.5)
    } else {
        (0.5, 0.5)
    }
}

/// What's shown of a page's markers: each alone, or those that would touch drawn as one, a count
/// on it, its notes in a menu (zoomed far out, the markers keep their size while the text
/// shrinks). The picked one is always alone: its ring, its bubble.
enum Shown {
    One(Placed),
    Many(Vec<Placed>),
}

/// Page `i`'s markers at zoom `z` as they're shown (`Shown`): Show notes off, only the picked one.
fn on_page(s: &App, doc: &Document, i: usize, z: f32) -> Vec<Shown> {
    let held = picked(s);
    let on = markers_on();
    let touch = |a: &Placed, b: &Placed| a.x < b.x + b.side + 1.0 && b.x < a.x + a.side + 1.0 && a.y < b.y + b.side + 1.0 && b.y < a.y + a.side + 1.0;
    let mut out: Vec<Shown> = Vec::new();
    for m in placed(doc, i, z, room(s, i)) {
        let at = (i, m.annot.index);
        if !on && held != Some(at) {
            continue;
        }
        let near = if held == Some(at) {
            None
        } else {
            out.iter().position(|g| match g {
                Shown::One(o) => held != Some((i, o.annot.index)) && touch(o, &m),
                Shown::Many(v) => v.iter().any(|o| touch(o, &m)),
            })
        };
        match near {
            Some(k) => {
                let g = std::mem::replace(&mut out[k], Shown::Many(Vec::new()));
                out[k] = match g {
                    Shown::One(o) => Shown::Many(vec![o, m]),
                    Shown::Many(mut v) => {
                        v.push(m);
                        Shown::Many(v)
                    }
                };
            }
            None => out.push(Shown::One(m)),
        }
    }
    out
}

/// Where page point (`x`, `y`) of page `page` (view points at the zoom) is in the window.
pub(super) fn window_point(s: &App, page: usize, x: f32, y: f32) -> Option<(f32, f32)> {
    let tab = s.tab()?;
    let l = &tab.view.layout;
    if page >= l.len() {
        return None;
    }
    let r = l.page_rect(page);
    Some((s.canvas_at[0] + r.x0 + x - tab.view.scroll[0], s.canvas_at[1] + r.y0 + y - tab.view.scroll[1]))
}

/// A group's menu at `at`: each of its notes by name; a pick opens that one's bubble.
fn group_menu(s: &mut App, page: usize, items: Vec<(usize, String)>, at: crate::own_menu::At) {
    use crate::own_menu::{Item, Rows};
    let mut rows = Rows::new();
    for (index, name) in items {
        rows = rows.item(Item::new(index.to_string(), name).icon(&ic::COMMENT));
    }
    crate::own_menu::open(s, t::notes(), rows.done(), at, move |s, picked, _| {
        if let Ok(index) = picked.parse::<usize>() {
            open_comment(s, page, index);
        }
    });
}

/// A press at window point (`x`, `y`) that closed a bubble (its outside press): on another
/// marker, that note opens, or a group's menu, as the same click would with no bubble up; on the
/// marker of the bubble it closed (`was`), it only closed it.
pub fn press_at(s: &mut App, x: f32, y: f32, was: Option<(usize, usize)>) {
    let Some(tab) = s.tab() else { return };
    let Some(doc) = tab.doc.clone() else { return };
    let (l, scroll, h) = (&tab.view.layout, tab.view.scroll, s.viewport[1]);
    let z = l.zoom;
    for i in l.range(scroll[1], scroll[1] + h) {
        for g in on_page(s, &doc, i, z) {
            let (first, n) = match &g {
                Shown::One(m) => (m, 1),
                Shown::Many(v) => (&v[0], v.len()),
            };
            let Some((mx, my)) = window_point(s, i, first.x, first.y) else { continue };
            let side = if n > 1 { MARKER } else { first.side };
            if !(x >= mx - 2.0 && x <= mx + side + 2.0 && y >= my - 2.0 && y <= my + side + 2.0) {
                continue;
            }
            match g {
                Shown::One(m) if was != Some((i, m.annot.index)) => open_comment(s, i, m.annot.index),
                Shown::One(_) => {}
                Shown::Many(v) => {
                    let items = v.iter().map(|m| (m.annot.index, marker_name(&doc, i, &m.annot))).collect();
                    group_menu(s, i, items, crate::own_menu::At::Point(mx, my + side + 4.0));
                }
            }
            return;
        }
    }
}

/// The pointed-at comment's words, outlined on page `i` at zoom `z` (with the text, so they
/// scale with it), so its marker says which.
pub fn outlines(s: &App, doc: &Document, i: usize, z: f32, k: &Kit, mut e: El) -> El {
    let Some(at) = s.edit.nt.hover.filter(|(p, _)| *p == i) else { return e };
    if !markers_on() && picked(s) != Some(at) {
        return e;
    }
    if let Some(m) = placed(doc, i, z, room(s, i)).into_iter().find(|m| m.comment && m.annot.index == at.1) {
        for r in &m.annot.lines {
            e = e.child(el().absolute(r[0] * z - 2.0, r[1] * z - 1.0).size((r[2] - r[0]) * z + 4.0, (r[3] - r[1]) * z + 2.0).radius(2.0).border(1.5, k.c.border_focus));
        }
    }
    e
}

/// A group of markers that would touch (`Shown::Many`), drawn as one where its first is held, with
/// their count; a click or Return lists them in a menu, each opening its bubble. Named by them
/// all, for a screen reader.
fn group(members: Vec<Placed>, i: usize, doc: &Document, (px, py): (f32, f32), v: &crate::tab::View, k: &Kit) -> El {
    let first = &members[0];
    let z = v.layout.zoom;
    let (hx, hy) = hold(first, z);
    let anchor = [first.x + hx * first.side, first.y + hy * first.side];
    let (x, y) = (anchor[0] - hx * MARKER, anchor[1] - hy * MARKER);
    let names: Vec<(usize, String)> = members.iter().map(|m| (m.annot.index, marker_name(doc, i, &m.annot))).collect();
    let label = names.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join("; ");
    let c = &paper().c;
    let below = (x, y + MARKER + 4.0);
    let mut e = el()
        .key(format!("notes-{i}-{}", first.annot.index))
        .size(MARKER, MARKER)
        .radius(MARKER / 4.0)
        .fill(c.bg_icon_button_contrast)
        .border(1.5, c.white)
        .center()
        .child(text(members.len().to_string()).font(k.ty.small).color(c.submit_fg))
        .absolute(px + x, py + y)
        .origin(hx, hy)
        .role("button")
        .label(label)
        .focusable(true)
        .focus_ring(2.0, 1.0, k.c.border_focus)
        .cursor(Cursor::Default)
        .on_press(move |s: &mut App| {
            if let Some((wx, wy)) = window_point(s, i, below.0, below.1) {
                group_menu(s, i, names.clone(), crate::own_menu::At::Point(wx, wy));
            }
        })
        .press_on_return()
        .live_scale(&v.unscale);
    if let Some(f) = v.flip(i) {
        e = e.live_offset(f.mark(first.annot.index, anchor).smooth(f.spring));
    }
    e
}

/// Page `i`'s note markers, and the hovered one's first lines, over the page rather than in it:
/// one size in every frame, whatever its zoom. Each keeps its place beside the text (`hold`)
/// as the page is pinched (undoing `View::scale` with `View::unscale`) or moves to a new layout
/// (its `Flip::mark`), where the page's own scale would stretch it. The picked one is ringed
/// here (`focused`: the pane that takes markup), and, while it's dragged, drawn where it would go.
pub fn layer(s: &App, v: &crate::tab::View, doc: &Document, i: usize, k: &Kit, focused: bool) -> Vec<El> {
    let mut out = Vec::new();
    let z = v.layout.zoom;
    let page = v.layout.page_rect(i);
    let (px, py) = (page.x0, page.y0 - v.origin_y);
    let flip = v.flip(i);
    let off = markup::moving(s).filter(|_| picked(s).is_some_and(|(p, _)| p == i));
    let held = picked(s);
    let (pw, ph) = doc.page_size(i).map_or((612.0, 792.0), |s| (s.w, s.h));
    let (pw, ph) = (pw * z, ph * z);
    for g in on_page(s, doc, i, z) {
        let m = match g {
            Shown::One(m) => m,
            Shown::Many(members) => {
                out.push(group(members, i, doc, (px, py), v, k));
                continue;
            }
        };
        let at = (i, m.annot.index);
        let (mut x, mut y) = (m.x, m.y);
        if let Some(o) = off
            && held == Some(at)
            && !m.comment
        {
            (x, y) = (x + o[0] as f32 * z, y + o[1] as f32 * z);
        }
        let (hx, hy) = hold(&m, z);
        let anchor = [x + hx * m.side, y + hy * m.side];
        let fixed = |e: El| {
            let e = e.live_scale(&v.unscale);
            match flip {
                // On the page's own spring, as the page's offset and scale are.
                Some(f) => e.live_offset(f.mark(m.annot.index, anchor).smooth(f.spring)),
                None => e,
            }
        };
        let hover = move |s: &mut App, on: bool, _tx: &mut Tx| {
            let h = &mut s.edit.nt.hover;
            if on {
                *h = Some(at);
            } else if *h == Some(at) {
                *h = None;
            }
        };
        // A button to assistive technology and the keyboard (Tab visits them in page order;
        // Return or Space opens the bubble), the arrow over it, as a form field's control.
        let dragged = off.is_some() && held == Some(at) && !m.comment;
        let mut mk = marker(m.side)
            .key(format!("note-{i}-{}", m.annot.index))
            .absolute(px + x, py + y)
            .origin(hx, hy)
            .role("button")
            .label(marker_name(doc, i, &m.annot))
            .focusable(true)
            .focus_ring(2.0, 1.0, k.c.border_focus)
            .cursor(if dragged { Cursor::Move } else { Cursor::Default })
            .on_hover_change(hover)
            // Its own menu, not the page's: what's done to the note or the words it's on.
            .on_secondary_press(move |s: &mut App, p: rune::PointerPress, _tx: &mut Tx| {
                select(s, at.0, at.1);
                markup::open_menu(s, crate::own_menu::At::from(p));
            });
        if m.comment {
            // Beside the text, over nothing to select: it takes its own click.
            mk = mk.on_press(move |s: &mut App| open_comment(s, at.0, at.1)).press_on_return();
        } else {
            // A note's own press: a drag moves it, a click opens it (`markup::note_drag`).
            mk = mk.on_drag(move |s: &mut App, d: &mut rune::Drag, _tx: &mut Tx| {
                if d.phase == rune::Phase::Down {
                    select(s, at.0, at.1);
                }
                let z = s.tab().map_or(1.0, |t| t.view.layout.zoom) as f64;
                markup::note_drag(s, d.phase, [d.dx as f64 / z, d.dy as f64 / z]);
            });
            mk = mk.on_key(move |s: &mut App, ev: &KeyEvent, _tx: &mut Tx| match &ev.key {
                Key::Enter => {
                    open_comment(s, at.0, at.1);
                    true
                }
                Key::Text(t) if t == " " => {
                    open_comment(s, at.0, at.1);
                    true
                }
                _ => false,
            });
        }
        // Picked: ringed, keyed as rune-kit keys a popover's trigger (the bubble's anchor).
        if focused && held == Some(at) {
            mk = mk.child(el().key("markup-note-trigger").absolute(-3.0, -3.0).size(m.side + 6.0, m.side + 6.0).radius(2.0).border(1.5, k.c.border_focus));
        }
        out.push(fixed(mk));
        // Its first lines while pointed at, at once (not after a tooltip's delay), unless a
        // bubble or a menu is up: one thing over the text at a time. On the side with room.
        let pointed = s.edit.nt.hover == Some(at);
        if pointed
            && !markup::bubble_open(s)
            && s.own_menu.is_none()
            && let Some(words) = m.annot.contents.as_deref()
        {
            let c = &k.c;
            // Under its marker, clear of the line it's on (a comment's words stay in sight),
            // centred on it and inside the page; above the line where the page ends first.
            let cw = 260.0f32.min(pw - 8.0);
            let line = m.annot.lines.last().map(|l| (l[1] * z, l[3] * z));
            let bottom = line.map_or(y + m.side, |l| l.1.max(y + m.side));
            let top = line.map_or(y, |l| l.0.min(y));
            let cx = (x + m.side / 2.0 - cw / 2.0).clamp(4.0, (pw - cw - 4.0).max(4.0));
            let cy = if bottom + 6.0 + CARD_H <= ph { bottom + 6.0 } else { (top - 6.0 - CARD_H).max(0.0) };
            let card = col().key("note-preview").absolute(px + cx, py + cy).w(cw).origin((anchor[0] - cx) / cw, 0.0).px(10.0).py(7.0).radius(k.radius.md).fill(c.bg_base).border(1.0, c.border_base).child(text(words.to_string()).font(k.ty.small).color(c.text_base).wrap().max_lines(4));
            out.push(fixed(k.elevate(card, &k.elevation.floating)));
        }
    }
    out
}

// ---- The sidebar ----

/// Notes is open, beside the frame: the toolbar's button, View ▸ Notes, ⌥⌘4. A narrow window has
/// room for one sidebar: opening it closes the other.
pub fn toggle(s: &mut App) {
    s.edit.nt.open = !s.edit.nt.open;
    if s.edit.nt.open && cramped(s) {
        s.sidebar = false;
    }
    // Opened, the keys go to the list: its picked row, else its first.
    if s.edit.nt.open {
        s.edit.nt.focus = Some(Focus::List);
    }
    s.mark_dirty();
    crate::tiles::sync(s);
}

/// Whether a second sidebar would leave the pages too little room (with one open, the frame
/// that's left).
pub fn cramped(s: &App) -> bool {
    s.canvas[0] > 0.0 && s.canvas[0] - crate::chrome::SIDEBAR_W < 480.0
}

pub fn shown(s: &App) -> bool {
    s.edit.nt.open && s.tab().is_some_and(|t| t.doc.is_some() && !t.reading.on)
}

/// How many notes the document has, for the toolbar's button.
pub fn count(s: &App) -> usize {
    all(s).len()
}

/// Pick note `index` of page `page` (from the list, or Next and Previous note) and bring it
/// into view: the editor finds it by its place.
pub fn select(s: &mut App, page: usize, index: usize) {
    markup::close_bubble(s);
    let Some(r) = super::editor(s).and_then(|ed| annots::at(&ed.doc, page, index)) else { return };
    s.edit.mk.picked = Some((page, r));
    let Some(a) = s.tab().and_then(|t| t.doc.as_ref()).and_then(|d| d.annots(page).iter().find(|a| a.index == index).cloned()) else { return };
    let (viewport, scale) = (s.viewport, s.scale);
    let Some(tab) = s.tab_mut() else { return };
    let l = &tab.view.layout;
    if page >= l.len() {
        return;
    }
    let z = l.zoom;
    let (top, bottom) = (l.tops[page] + a.rect[1] * z, l.tops[page] + a.rect[3].max(a.rect[1] + MARKER / z) * z);
    if top < tab.view.scroll[1] || bottom > tab.view.scroll[1] + viewport[1] {
        tab.view.scroll[1] = top - viewport[1] * 0.35;
    }
    let x = l.lefts[page] + a.rect[0] * z;
    if x < tab.view.scroll[0] || x + MARKER > tab.view.scroll[0] + viewport[0] {
        tab.view.scroll[0] = x - viewport[0] * 0.2;
    }
    tab.view.apply_scroll(viewport, scale);
    crate::tiles::sync(s);
}

/// Next note (or previous), after the picked one or from the page in view.
pub fn step(s: &mut App, forward: bool) {
    let notes = all(s);
    if notes.is_empty() {
        return;
    }
    let at = picked(s).and_then(|(p, i)| notes.iter().position(|n| n.page == p && n.annot.index == i));
    let i = match (at, forward) {
        (Some(i), true) => (i + 1) % notes.len(),
        (Some(i), false) => (i + notes.len() - 1) % notes.len(),
        (None, _) => {
            let page = s.tab().map_or(0, |t| t.view.vis.current);
            let first = notes.iter().position(|n| n.page >= page).unwrap_or(0);
            if forward { first } else { (first + notes.len() - 1) % notes.len() }
        }
    };
    let n = &notes[i];
    select(s, n.page, n.annot.index);
    // Its marker takes the keys, so Return opens it and Tab goes on from it.
    s.edit.nt.focus = Some(Focus::Marker(n.page, n.annot.index));
}

fn start_edit(s: &mut App, page: usize, index: usize) {
    select(s, page, index);
    let words = note(s, page, index).and_then(|n| n.annot.contents).unwrap_or_default();
    s.edit.nt.text = TextEdit::new(words);
    s.edit.nt.editing = Some((page, index));
    s.edit.nt.focus = Some(Focus::Field);
}

/// The list's edit, kept: the note's words (an emptied one too, as the bubble keeps it).
fn commit_edit(s: &mut App) {
    let Some((page, index)) = s.edit.nt.editing.take() else { return };
    let words = s.edit.nt.text.text.trim().to_string();
    let Some(r) = super::editor(s).and_then(|ed| annots::at(&ed.doc, page, index)) else { return };
    let Some(mut m) = super::editor(s).and_then(|ed| annots::list(&ed.doc, page).ok()).and_then(|l| l.into_iter().find(|a| a.annot == r)).and_then(|a| a.markup) else { return };
    if m.contents.as_deref().unwrap_or("") == words {
        return;
    }
    m.contents = (!words.is_empty()).then_some(words);
    super::apply(s, Op::EditMarkup { page, annot: r, markup: m, date: annots::stamp().1 });
}

fn delete(s: &mut App, page: usize, index: usize) {
    s.edit.nt.editing = None;
    // The row after it takes the keys (the one before, for the last).
    if let Some(k) = visible(s).iter().position(|n| n.page == page && n.annot.index == index) {
        s.edit.nt.focus = Some(Focus::Row(k));
    }
    if let Some(r) = super::editor(s).and_then(|ed| annots::at(&ed.doc, page, index)) {
        s.edit.mk.picked = None;
        super::apply(s, Op::DeleteAnnots { items: vec![(page, r)] });
    }
}

/// A date as the list and the bubble say it ("3 Mar 2026").
pub fn day(iso: &str) -> String {
    super::document::day_text(iso)
}

/// What kind of note it is, in words.
fn kind(a: &PageAnnot) -> &'static str {
    match a.subtype.as_str() {
        "Highlight" => t::markup_highlight(),
        "Underline" => t::markup_underline(),
        "StrikeOut" => t::markup_strike_through(),
        _ => t::markup_note(),
    }
}

/// The colour a note was given, as a dot (none for one without).
pub fn dot(c: Option<[f32; 3]>, k: &Kit) -> Option<El> {
    let [r, g, b] = c?;
    Some(el().size(8.0, 8.0).radius(4.0).fill(Color { r, g, b, a: 1.0 }).border(1.0, k.c.border_base).a11y_hidden())
}

/// Who and when, as the list and the bubble head a note.
pub fn byline(a: &PageAnnot) -> String {
    [a.author.clone(), a.modified.as_deref().map(day)].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

fn row_el(s: &App, n: &Note, selected: bool, k: &Kit) -> El {
    let c = &k.c;
    let (page, index) = (n.page, n.annot.index);
    let editing = s.edit.nt.editing == Some((page, index));
    let words = n.annot.contents.clone().unwrap_or_default();
    let mut meta = row().w_full().gap(6.0).center_y().children(dot(n.annot.color, k)).child(text(kind(&n.annot)).font(k.ty.small).color(c.text_faint)).child(el().grow(1.0));
    let by = byline(&n.annot);
    if !by.is_empty() {
        meta = meta.child(text(by).font(k.ty.small).color(c.text_faint).truncate().shrink());
    }
    if selected && !editing {
        meta = meta.child(IconButton::new(&ic::TRASH).variant(IconButtonVariant::GhostMuted).control_size(ControlSize::Small).help(t::markup_delete_note()).on_press(move |s: &mut App| delete(s, page, index)).build(k).key("note-row-delete"));
    }
    let mut r = col()
        .key(format!("n-{page}-{index}"))
        .role("option")
        .label(if words.is_empty() { kind(&n.annot).to_string() } else { words.clone() })
        .w_full()
        .px(8.0)
        .py(7.0)
        .gap(3.0)
        .radius(k.radius.md)
        // Focusable while its field is open too: a row that stopped being so sent the keys to
        // the next row, which picked it.
        .focusable(true)
        .focus_selected(selected)
        .child(meta);
    if let Some(q) = &n.quote {
        r = r.child(text(q.clone()).font(k.ty.small).color(c.text_muted).wrap().max_lines(2));
    }
    r = if editing {
        r.child(
            text_input(&s.edit.nt.text, k.ty.ui)
                .key("note-row-text")
                .autofocus()
                .placeholder(t::markup_note().to_string(), c.text_faint)
                .w_full()
                .min_h(48.0)
                .max_lines(12)
                .px(6.0)
                .py(4.0)
                .radius(k.radius.sm)
                .fill(c.bg_base)
                .border(1.0, c.border_focus)
                .color(c.text_base)
                .caret(c.text_base, k.selection())
                .on_edit(|s: &mut App| &mut s.edit.nt.text)
                .on_focus_change(|s: &mut App, on: bool, _tx: &mut Tx| {
                    if !on {
                        commit_edit(s);
                    }
                }),
        )
    } else if words.is_empty() {
        r
    } else {
        r.child(text(words).font(k.ty.ui).color(c.text_base).wrap().max_lines(4))
    };
    if !n.replies.is_empty() {
        r = r.child(text(t::note_replies(n.replies.len() as u64)).font(k.ty.small).color(c.text_faint));
    }
    if editing {
        return r.fill(c.pressed);
    }
    let r = k.interactive(r.hover_group())
        .on_press(move |s: &mut App| {
            commit_edit(s);
            select(s, page, index);
        })
        .on_double_press(move |s: &mut App| start_edit(s, page, index))
        .on_focus_change(move |s: &mut App, on: bool, _tx: &mut Tx| {
            if on && picked(s) != Some((page, index)) {
                select(s, page, index);
            }
        })
        .on_key(move |s: &mut App, ev: &KeyEvent, _tx: &mut Tx| match ev.key {
            Key::Enter => {
                start_edit(s, page, index);
                true
            }
            Key::Backspace | Key::Delete => {
                delete(s, page, index);
                true
            }
            _ => false,
        });
    if selected { r.fill(c.pressed) } else { r }
}

/// The notes the list shows: all, or those its search finds.
fn visible(s: &App) -> Vec<Note> {
    let query = s.edit.nt.query.text.trim().to_lowercase();
    all(s)
        .iter()
        .filter(|n| query.is_empty() || [n.annot.contents.as_deref(), n.quote.as_deref(), n.annot.author.as_deref()].into_iter().flatten().chain(n.replies.iter().filter_map(|r| r.contents.as_deref())).any(|w| w.to_lowercase().contains(&query)))
        .cloned()
        .collect()
}

/// The element that takes the keys now, if the list or Next note asked for it (`app::poll`).
pub fn take_focus(s: &mut App) -> Option<String> {
    let f = s.edit.nt.focus.take()?;
    let row = |n: &Note| format!("n-{}-{}", n.page, n.annot.index);
    match f {
        Focus::Marker(page, index) => Some(format!("note-{page}-{index}")),
        _ if !shown(s) => None,
        Focus::Field => Some("note-row-text".into()),
        Focus::List => {
            let (rows, p) = (visible(s), picked(s));
            rows.iter().find(|n| Some((n.page, n.annot.index)) == p).or(rows.first()).map(row)
        }
        Focus::Row(k) => {
            let rows = visible(s);
            rows.get(k.min(rows.len().saturating_sub(1))).map(row)
        }
    }
}

/// The sidebar on the right: Notes, its count, the search field and the list by page.
pub fn sidebar(s: &App, k: &Kit) -> Option<El> {
    if !shown(s) {
        return None;
    }
    let c = &k.c;
    let notes = all(s);
    let query = s.edit.nt.query.text.trim().to_lowercase();
    let matches = |n: &&Note| query.is_empty() || [n.annot.contents.as_deref(), n.quote.as_deref(), n.annot.author.as_deref()].into_iter().flatten().chain(n.replies.iter().filter_map(|r| r.contents.as_deref())).any(|w| w.to_lowercase().contains(&query));
    let shown: Vec<&Note> = notes.iter().filter(matches).collect();
    let picked = picked(s);
    let close = IconButton::new(&ic::SIDEBAR).variant(IconButtonVariant::GhostMuted).help(t::close()).shortcut(crate::keymap::label("notes")).on_press(toggle).build(k).key("notes-close");
    let head = row()
        .key("notes-head")
        .w_full()
        .h(40.0)
        .pl(10.0)
        .pr(4.0)
        .gap(6.0)
        .center_y()
        .child(text(t::notes()).font(TextStyle { weight: 600.0, ..k.ty.ui }).color(c.text_base))
        .children((!notes.is_empty()).then(|| text(notes.len().to_string()).font(k.ty.ui.features(crate::chrome::TNUM)).color(c.text_faint)))
        .child(el().grow(1.0))
        .child(close);
    let mut side = col().key("notes").role("complementary").label(t::notes()).w(crate::chrome::SIDEBAR_W).h_full().min_h(0.0).child(head);
    if !notes.is_empty() {
        side = side.child(
            // One inset (8) from the sidebar's sides for the field and the rows, as rune-kit's
            // sidebars have.
            row().key("notes-search-row").w_full().px(8.0).pb(6.0).child(
                text_input(&s.edit.nt.query, k.ty.ui)
                    .key("notes-search")
                    .single_line()
                    .label(t::search_notes())
                    .placeholder(t::search_notes().to_string(), c.text_faint)
                    .w_full()
                    .h(28.0)
                    // The kit's 20 pt line centred in the field, as the go-to-page field's.
                    .px(8.0)
                    .py(4.0)
                    .radius(k.radius.md)
                    .fill(c.bg_base)
                    .border(1.0, c.border_base)
                    .color(c.text_base)
                    .caret(c.text_base, k.selection())
                    .on_edit(|s: &mut App| &mut s.edit.nt.query),
            ),
        );
    }
    let empty = |words: String, button: El| col().key("notes-empty").w_full().grow(1.0).center().gap(10.0).px(16.0).child(text(words).font(k.ty.ui).color(c.text_muted).wrap().align(rune::Align::Center)).child(button);
    if notes.is_empty() {
        let add = Button::new(t::add_note()).on_press(|s: &mut App| markup::set_tool(s, markup::Tool::Note)).build(k).key("notes-add");
        return Some(side.child(empty(t::notes_empty().to_string(), add)));
    }
    if shown.is_empty() {
        let clear = Button::new(t::clear_search()).variant(ButtonVariant::Ghost).control_size(ControlSize::Regular).on_press(|s: &mut App| s.edit.nt.query = TextEdit::default()).build(k).key("notes-clear");
        return Some(side.child(empty(t::notes_no_match(s.edit.nt.query.text.trim()), clear)));
    }
    let mut list = col().key("notes-list").role("listbox").label(t::notes()).focus_group().w_full().grow(1.0).min_h(0.0).px(8.0).pb(8.0).scroll(ScrollSpec::default());
    let mut page = usize::MAX;
    for n in shown {
        if n.page != page {
            page = n.page;
            list = list.child(text(t::page_n(page as u64 + 1)).key(format!("notes-p{page}")).font(TextStyle { weight: 600.0, ..k.ty.small }).color(c.text_faint).pl(8.0).pt(10.0).pb(4.0));
        }
        list = list.child(row_el(s, n, picked == Some((n.page, n.annot.index)), k));
    }
    Some(side.child(list.scroll_bar(k)))
}
