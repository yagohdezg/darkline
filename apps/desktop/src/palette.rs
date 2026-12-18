//! The command palette (⇧⌘P or ⌘K; ⋯ ▸ All commands…): every command of the registry
//! (`commands::all`) in a menu or the palette that can run now, with where it lives and its
//! shortcut, filtered as the query is typed. ↑ and ↓ move, Return runs, Esc or the shortcut again
//! closes it (`keymap.rs`'s Palette layer). Nothing is built until it opens. It's how every
//! command is reached where there's no menu bar.

use crate::app::App;
use crate::commands::{self, Command};
use reader_i18n::t;
use rune::{El, TextEdit, Tx, col, el, icon, row, text, text_input};
use rune_kit::{Kit, ScrollBar};
use rune_theme_opencode::icons as ic;

#[derive(Default)]
pub struct Palette {
    pub open: bool,
    query: TextEdit,
    /// The highlighted row, in the filtered list.
    at: usize,
}

/// All commands…, its shortcut and ⌘K: opens the palette, or closes it.
pub fn open(s: &mut App, tx: &mut Tx) {
    if s.palette.open {
        return close(s);
    }
    s.custom.menu = None;
    s.palette = Palette { open: true, ..Default::default() };
    tx.focus_when_shown("palette-input", false);
}

pub fn close(s: &mut App) {
    s.palette.open = false;
}

/// How well `query` matches `name` (both lowercase), if at all: a substring best (at a word's
/// start better still), else the query's letters in order where each starts a word or follows the
/// last one ("ap" for Apply redactions, "rlf" for Rotate left), so a scatter of letters across
/// unrelated words doesn't match.
fn score(query: &str, name: &str) -> Option<i32> {
    if let Some(at) = name.find(query) {
        let word = at == 0 || !name[..at].ends_with(char::is_alphanumeric);
        return Some(1000 - at as i32 + if word { 200 } else { 0 });
    }
    let mut q = query.chars().filter(|c| !c.is_whitespace()).peekable();
    let (mut score, mut last, mut prev) = (0, None::<usize>, ' ');
    for (i, c) in name.chars().enumerate() {
        let start = !prev.is_alphanumeric();
        let next = last == Some(i.wrapping_sub(1));
        if q.peek() == Some(&c) && (start || next) {
            q.next();
            score += if next { 12 } else { 8 };
            last = Some(i);
        }
        prev = c;
    }
    q.peek().is_none().then_some(score - name.len() as i32)
}

/// The commands the query lists, best first (in the table's order with no query).
fn listed(s: &App) -> Vec<&'static Command> {
    let q = s.palette.query.text.trim().to_lowercase();
    let all = commands::all().iter().filter(|e| e.is_command() && e.in_palette() && e.id() != "all-commands" && e.is_enabled(s));
    if q.is_empty() {
        return all.collect();
    }
    // Its name, or its title as the menu has it ("Toggle split view" for Split view).
    let best = |e: &Command| [e.name().as_str(), e.title().trim_end_matches('…')].iter().filter_map(|n| score(&q, &n.to_lowercase())).max();
    let mut hits: Vec<(i32, &'static Command)> = all.filter_map(|e| best(e).map(|n| (n, e))).collect();
    hits.sort_by_key(|h| -h.0);
    hits.into_iter().map(|h| h.1).collect()
}

fn run(s: &mut App, e: &'static Command, tx: &mut Tx) {
    close(s);
    e.run(s, tx);
}

/// ↑ and ↓: the row before or after highlighted, round the ends.
pub fn step(s: &mut App, tx: &mut Tx, forward: bool) {
    let list = listed(s);
    let n = list.len();
    if n == 0 {
        return;
    }
    let at = s.palette.at.min(n - 1);
    let to = if forward { (at + 1) % n } else { (at + n - 1) % n };
    s.palette.at = to;
    tx.scroll_into_view(format!("cmd-{}", list[to].id()));
}

/// Return: the highlighted command.
pub fn run_current(s: &mut App, tx: &mut Tx) {
    let list = listed(s);
    if let Some(cmd) = list.get(s.palette.at.min(list.len().saturating_sub(1))) {
        run(s, cmd, tx);
    }
}

/// The palette over the window, while it's open: the query, then the commands, as OpenCode's
/// (its large dialog): the window dimmed by the kit's scrim, the card centred across it, 680 wide
/// and up to 600 tall with 16 to spare at the sides and 48 above and below, its top where a card
/// that tall would be centred so it grows down as rows come. Nothing animates, as in OpenCode.
/// `window`: the window's size, once laid out.
pub fn layer(s: &App, k: &Kit, window: Option<[f32; 2]>, layer: &mut Vec<El>) {
    if !s.palette.open {
        return;
    }
    let c = &k.c;
    let list = listed(s);
    // The shortcuts in one column, as wide as the longest listed (so the places line up too).
    let keys_w = list.iter().map(|e| crate::keymap::label(e.id()).chars().count()).max().map_or(40.0, |n| (n as f32 * 6.5).clamp(40.0, 120.0));
    let [win_w, win_h] = window.unwrap_or([1280.0, 820.0]);
    let w = (win_w - 32.0).clamp(0.0, 680.0);
    let max_h = (win_h - 96.0).clamp(0.0, 600.0);
    let top = (win_h - max_h) / 2.0;
    // The list as tall as fits under the field (6, 28, then the hairline's 6 and 2).
    let list_h = (max_h - 42.0).max(0.0);
    let at = s.palette.at.min(list.len().saturating_sub(1));
    let name = t::all_commands().trim_end_matches('…').trim_end().to_string();
    // An input's 13 on a 16 line, as tall as its line: the row centres it, the glyph, the
    // placeholder, the text and the caret on one line (a taller box drew its line at the top).
    let input = text_input(&s.palette.query, k.ty.ui_compact)
        .key("palette-input")
        .single_line()
        .label(name.clone())
        // The highlighted row, as a screen reader hears it while focus stays in the field.
        .active_descendant(list.get(at).map_or(String::new(), |e| format!("cmd-{}", e.id())))
        .placeholder(t::search_commands().to_string(), c.text_faint)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .color(c.text_base)
        .caret(c.text_base, k.selection())
        .on_edit(|s: &mut App| &mut s.palette.query)
        .on_input_change(|s: &mut App, _tx: &mut Tx| s.palette.at = 0);
    let rows = list.iter().enumerate().map(|(i, &e)| {
        let keys = crate::keymap::label(e.id());
        let glyph = e.tool.map_or_else(|| el().size(16.0, 16.0), |(_, g)| icon(g, 16.0).color(c.icon_base));
        let r = row()
            .key(format!("cmd-{}", e.id()))
            .role("option")
            .label(e.name())
            .w_full()
            .h(32.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(k.radius.md)
            .child(glyph)
            .child(text(e.name()).font(k.ty.ui).color(c.text_base).truncate().grow(1.0).shrink().min_w(0.0))
            .child(text(e.group()).font(k.ty.small).color(c.text_faint))
            .child(text(keys).font(k.ty.small.features(crate::chrome::TNUM)).color(c.text_muted).w(keys_w).align(rune::Align::End))
            .on_press(move |s: &mut App, tx: &mut Tx| run(s, e, tx));
        let r = if i == at { r.fill(c.pressed).focus_selected(true) } else { r };
        k.interactive(r)
    });
    let body = if list.is_empty() {
        col().child(text(t::no_commands()).font(k.ty.ui).color(c.text_faint).py(20.0).w_full().align(rune::Align::Center))
    } else {
        col().key("palette-list").role("listbox").w_full().max_h(list_h).px(6.0).pt(4.0).pb(6.0).scroll(rune::ScrollSpec::default()).children(rows).scroll_bar(k)
    };
    let card = col()
        .key("palette")
        .role("dialog")
        .label(name)
        .w(w)
        .max_h(max_h)
        .radius(12.0)
        .fill(c.bg_base)
        .clip_rounded(12.0)
        // Modal: the window behind it inert and hidden from a screen reader, a press outside or Esc
        // closes it, and focus goes back where it was (it fell to the window's last control).
        .modal(true, close)
        // OpenCode's palette (`switcher-search`): a 28 pt field 6 in from the card, the glyph 6 in
        // and 6 from the text, a hairline 6 under it and 2 over the list (whose rows start 4 lower).
        .child(col().key("palette-search").w_full().pt(6.0).px(6.0).child(row().key("palette-field").h(28.0).px(6.0).gap(6.0).center_y().child(icon(&ic::MAGNIFYING_GLASS, 16.0).color(c.icon_muted)).child(input)))
        .child(rune::hairline(c.border_muted).w_full().mt(6.0).mb(2.0))
        .child(body);
    // The scrim under it, as the kit's dialogs have (OpenCode's `overlay-simple-overlay-scrim`).
    layer.push(el().key("palette-scrim").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).fill(c.scrim).a11y_hidden());
    layer.push(k.elevate(card, &k.elevation.overlay).absolute((win_w - w) / 2.0, top));
}
