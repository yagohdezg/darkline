//! Back and Forward, as in a browser. Each tab keeps the places the reader jumped from (a link,
//! an outline entry, a search hit off screen, Go to Page, a thumbnail) and goes back to them and
//! forward again, the view restored as it was, at once. Scrolling never adds a place; a jump
//! after going back drops what was ahead. A run of ⌘G through hits is one place: the one before
//! it. Nothing here runs while scrolling or drawing; a page's links are read the first time the
//! pointer is over it. A link to the web or an e-mail address opens with the system's handler
//! (`open_url`), its address shown in a pill while the pointer is over it.

use reader_i18n::t;
use crate::app::App;
use crate::tab::Tab;
use reader_core::{LinkTarget, PageLink};
pub use reader_rune_view::nav::{History, Nav, Spot};
use rune::{PointerButton, PointerEvent, Tx};

impl Tab {
    /// The view now.
    pub fn spot(&self) -> Option<Spot> {
        self.view.spot()
    }

    /// Back to view `to`: its zoom (a fit worked out again for the window now), then where it was.
    fn show(&mut self, to: Spot, viewport: [f32; 2], scale: f32) {
        self.view.restore_spot(to, viewport, scale);
    }

    /// The link at view point (x, y), if any.
    fn link_at(&mut self, x: f32, y: f32) -> Option<PageLink> {
        let doc = self.doc.as_ref()?;
        self.view.link_at(doc, x, y)
    }

    /// The link at page point `pt` on `page`, if any: a link annotation is over the page's
    /// drawing (an added image included), so a press on one is the link's.
    pub(crate) fn link_at_point(&mut self, page: usize, pt: [f64; 2]) -> Option<PageLink> {
        let doc = self.doc.as_ref()?;
        self.view.nav.link_at_point(doc, page, pt)
    }
}

fn trace(on: bool, what: &str, spot: Option<Spot>) {
    if on && let Some(p) = spot {
        eprintln!("trace: nav {what} page {} at ({:.2}, {:.2}) zoom {:.4}", p.page + 1, p.at[0], p.at[1], p.zoom);
    }
}

/// A jump (`go` moves the view): where the view was is kept to go back to, if it moved.
pub fn jump(s: &mut App, go: impl FnOnce(&mut App)) {
    let here = s.tab().and_then(Tab::spot);
    go(s);
    let on = s.trace;
    let Some(tab) = s.tab_mut() else { return };
    if let (Some(here), Some(now)) = (here, tab.spot())
        && !here.near(&now)
    {
        tab.view.nav.history.push(here);
        trace(on, "from", Some(here));
    }
}

/// After a jump to a search hit from `here`: kept unless the hit was on screen, or the view is
/// where the last hit left it (a run of ⌘G is one place).
pub fn searched(tab: &mut Tab, here: Option<Spot>, on: bool) {
    let (Some(here), Some(now)) = (here, tab.spot()) else { return };
    if !here.near(&now) && tab.view.nav.history.searched(here, now) {
        trace(on, "from", Some(here));
    }
}

fn go(s: &mut App, forward: bool) {
    s.goto_open = false;
    let (viewport, scale, on) = (s.viewport, s.scale, s.trace);
    let Some(tab) = s.tab_mut() else { return };
    let Some(here) = tab.spot() else { return };
    let to = if forward { tab.view.nav.history.forward(here) } else { tab.view.nav.history.back(here) };
    let Some(to) = to else { return };
    trace(on, "leaving", Some(here));
    tab.show(to, viewport, scale);
    trace(on, if forward { "forward to" } else { "back to" }, tab.spot());
    crate::split::moved(s);
    crate::tiles::jumped(s);
    s.mark_dirty();
}

pub fn back(s: &mut App) {
    go(s, false);
}

pub fn forward(s: &mut App) {
    go(s, true);
}

pub fn can_back(s: &App) -> bool {
    s.tab().is_some_and(|t| t.view.nav.history.can_back())
}

pub fn can_forward(s: &App) -> bool {
    s.tab().is_some_and(|t| t.view.nav.history.can_forward())
}

/// Mouse buttons 4 and 5.
pub fn on_button(s: &mut App, b: PointerButton, _tx: &mut Tx) -> bool {
    match b {
        PointerButton::Back => back(s),
        PointerButton::Forward => forward(s),
        _ => return false,
    }
    true
}

/// The pointer over the pages: the hand over a link (the view is built again only when that
/// changes).
pub fn hover(s: &mut App, p: PointerEvent, tx: &mut Tx) {
    // An annotation under it takes the move cursor (a picked text box's edges the width's); a
    // video or sound under it shows its play disc.
    let moved = !p.pressing && crate::edit::markup::hover(s, p.x, p.y);
    // With Edit text on, the paragraph or line a click opens is marked.
    let moved = (!p.pressing && crate::edit::text_edit::hover(s, p.x, p.y)) || moved;
    let moved = (!p.pressing && crate::media::hover(s, p.x, p.y)) || moved;
    // A form widget's mouse-enter and mouse-exit scripts (/AA /E, /AA /X).
    let moved = (!p.pressing && crate::edit::forms::hover(s, p.x, p.y)) || moved;
    // An armed markup tool and Crop take the pointer for themselves: no link under it.
    let markup = crate::edit::markup::busy(s) || s.edit.cr.on;
    let Some(tab) = s.tab_mut() else { return };
    // Not while the view scrolls under the pointer: a page's links are read the first time it's
    // under it, and an index page's hundreds of named destinations took a frame or more
    // (flinging a grid into the end of the PDF reference). The next move after it stops reads them.
    if tab.view.wheel_at.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(250)) {
        if !moved {
            tx.live_only();
        }
        return;
    }
    let over = (!markup && !p.pressing).then(|| tab.link_at(p.x, p.y).map(|l| l.target)).flatten();
    if over == tab.view.nav.over_link {
        if !moved {
            tx.live_only();
        }
        return;
    }
    tab.view.nav.over_link = over;
}

/// The address of the web or mail link under the pointer, or the name of a remote file, for the
/// pill over the pages (and over a presentation's page, whose links the session tracks).
pub fn pill(s: &App) -> Option<String> {
    if s.edit.cr.on || s.pending_gotor.is_some() {
        return None;
    }
    let over = if crate::present::is_active(s) {
        crate::present::hover_link(s)?
    } else {
        s.tab()?.view.nav.over_link.as_ref()?
    };
    match over {
        LinkTarget::Uri(u) => Some(pill_text(u)),
        // Not while a remote link's error pill shows: it would sit on it, saying its name again.
        LinkTarget::GoToR { file, .. } if s.gotor_notice.is_none() => Some(gotor_pill_text(file)),
        _ => None,
    }
}

/// A remote file's name for the pill: the parsed file name, or, for a name the parser refuses,
/// its last component with nothing that can reorder the line.
fn gotor_pill_text(file: &reader_core::gotor::FileSpec) -> String {
    if let Ok(path) = reader_core::gotor::parse(file) {
        return path.display_name;
    }
    let raw = file.raw_display();
    let name = raw.rsplit(['/', '\\', ':']).find(|part| !part.is_empty()).unwrap_or(raw);
    let safe: String = name.chars().filter(|c| safe_name_char(*c)).collect();
    if safe.is_empty() { raw.chars().filter(|c| safe_name_char(*c)).take(64).collect() } else { safe }
}

/// A character safe to show in a pill: no control, no bidi or zero-width one that could reorder
/// the line (the parser refuses such names, so this only ever shows what was refused).
fn safe_name_char(c: char) -> bool {
    // ALM (U+061C) is a bidi format control too: it orders an Arabic run and can move the name's
    // apparent start, so it must not reach a pill like the overrides beside it.
    !c.is_control() && !matches!(c as u32, 0x61C | 0x200B..=0x200F | 0x202A..=0x202E | 0x2066..=0x2069 | 0xFEFF)
}

/// What the pill says for link `u`: where it really goes (`open_url::display`).
fn pill_text(u: &str) -> String {
    let shown = crate::open_url::display(u);
    if crate::open_url::allowed(u) { shown } else { t::link_not_opened(shown) }
}

/// A remote (`/GoToR`) link's next step: the question about a file outside this document's
/// folder, or the file picker for a name a platform without paths (the browser) can't resolve.
#[derive(Clone, Debug)]
pub enum PendingGoToR {
    ConfirmOutside {
        source_tab_id: u64,
        resolved: std::path::PathBuf,
        display_name: String,
        reason: reader_core::gotor::Outside,
        dest: Option<reader_core::gotor::RemoteDest>,
        new_window: Option<bool>,
    },
    PickSandboxed {
        file_name: String,
        relative_hint: String,
        dest: Option<reader_core::gotor::RemoteDest>,
        new_window: Option<bool>,
    },
}

/// A click at view point (x, y): a link followed, as a jump, or opened (a web or mail link).
/// Whether there was one.
pub fn follow(s: &mut App, tx: &mut Tx, x: f32, y: f32) -> bool {
    if crate::edit::markup::busy(s) || s.edit.cr.on {
        return false;
    }
    let Some(link) = s.tab_mut().and_then(|t| t.link_at(x, y)) else { return false };
    let page = s.tab().filter(|t| !t.view.layout.is_empty()).map_or(0, |t| t.view.layout.to_page(reader_core::Point::new(t.view.scroll[0] + x, t.view.scroll[1] + y)).0);
    follow_link(s, tx, page, &link)
}

pub fn follow_link(s: &mut App, tx: &mut Tx, page: usize, link: &PageLink) -> bool {
    let targets: Vec<LinkTarget> = std::iter::once(&link.target).chain(link.next.iter()).cloned().collect();
    follow_targets(s, tx, page, &targets)
}

/// Follow each target in order, from a link or a push button whose annotation is on `page`: its
/// action first, then each target its `/Next` chains to (a layer change that then goes to a page,
/// or a jump that then changes the layers). A remote link's file takes the window over, so the
/// chain stops there.
pub fn follow_targets(s: &mut App, tx: &mut Tx, page: usize, targets: &[LinkTarget]) -> bool {
    let mut handled = false;
    for target in targets {
        let remote = matches!(target, LinkTarget::GoToR { .. });
        let did = follow_target(s, tx, page, target);
        handled |= did;
        if remote && did {
            break;
        }
    }
    handled
}

/// One target of a link whose annotation is on `page`: whether it did something.
fn follow_target(s: &mut App, tx: &mut Tx, page: usize, target: &LinkTarget) -> bool {
    // Presenting: a page link turns the show to that page, through its own transition.
    if crate::present::is_active(s)
        && let LinkTarget::Page { page, .. } = target
    {
        crate::present::step_event(s, tx, reader_core::PresentationEvent::GoTo { page: *page, use_transition: true });
        return true;
    }
    match target {
        LinkTarget::Page { page, top } => {
            if s.trace {
                eprintln!("trace: link to page {}", page + 1);
            }
            jump(s, |s| s.go_to_page(*page, *top));
            true
        }
        LinkTarget::Uri(u) => {
            if crate::open_url::allowed(u) {
                crate::open_url::open(u, s.trace);
            } else {
                crate::js::refuse_link(s);
            }
            true
        }
        // A form submit from a link or a non-script button: a person's click, classified and
        // confirmed with the whole destination and every field before anything is sent.
        LinkTarget::SubmitForm { url, fields, flags } => {
            crate::js::follow_submit(s, url, fields, *flags, true);
            true
        }
        // A Launch action: a file or app this viewer never opens.
        LinkTarget::Launch { .. } => {
            crate::js::refuse_launch(s);
            true
        }
        // A button or link carrying a rendition, movie, sound or RichMediaExecute action: the
        // clip it names plays, pauses or stops (the click is the person's gesture).
        LinkTarget::Media(action) => crate::media::follow(s, page, action),
        LinkTarget::View3D { page, annot, view } => {
            // The annotation's page, or this one when the action doesn't resolve one (ISO
            // 32000-1: a GoTo3DView without /TA drives the annotation holding the link).
            let here = s.tab().and_then(Tab::spot).map(|spot| spot.page);
            let to_page = page.or(here).unwrap_or(0);
            let Some(annot) = s.tab_mut().and_then(|tab| crate::scene3d::resolve(tab, to_page, *annot)) else { return false };
            if here != Some(to_page) {
                jump(s, |s| s.go_to_page(to_page, None));
            }
            if s.trace {
                eprintln!("trace: link to the 3D annotation {} on page {}", annot, to_page + 1);
            }
            // The view applies at once when the model is decoded, else the instant it is.
            crate::scene3d::activate(s, to_page, annot);
            crate::scene3d::set_view(s, view.clone());
            true
        }
        // Layers: the document applies the action, and the view asks for tiles of the new
        // generation while it keeps the old ones until they land. Handled even when the layers
        // were already in that state: the link still led here, and its `/Next` still runs.
        LinkTarget::SetOcgState(action) => {
            let Some(doc) = s.tab().and_then(|t| t.doc.clone()) else { return false };
            let id = doc.id();
            let before = doc.layer_generation();
            doc.apply_set_ocg_state(action);
            if doc.layer_generation() != before {
                crate::tiles::layers_changed(s, id);
            }
            true
        }
        // A viewer command: the presentation's machine owns its page turns, Print and Back and
        // Forward stay the tab's (and the system's).
        LinkTarget::Named(action) => follow_named(s, tx, action),
        // Another document: classified first, then opened here or in its new tab.
        LinkTarget::GoToR { file, dest, new_window } => goto_remote(s, tx, file, dest, *new_window),
        // A link's own script: run in the document's session under the scripts setting.
        LinkTarget::JavaScript(source) => crate::js::run_script(s, source),
    }
}

/// A `/Named` action from a link: the presentation's own, or the page view's.
fn follow_named(s: &mut App, tx: &mut Tx, action: &reader_core::NamedAction) -> bool {
    if crate::present::is_active(s) {
        crate::present::step_event(s, tx, reader_core::PresentationEvent::Named(action.clone()));
        return true;
    }
    let current = s.tab().map(|t| t.view.current_page(s.viewport)).unwrap_or(0);
    let count = s.tab().and_then(|t| t.doc.as_ref()).map_or(0, |d| d.page_count());
    if let Some(to) = action.target_page(current, count) {
        jump(s, |s| s.go_to_page(to, None));
        return true;
    }
    match action {
        reader_core::NamedAction::GoBack => {
            back(s);
            true
        }
        reader_core::NamedAction::GoForward => {
            forward(s);
            true
        }
        reader_core::NamedAction::Print if crate::commands::built("print") => {
            crate::print::open(s, tx);
            true
        }
        _ => false,
    }
}

/// The folder a relative remote name resolves against: the document's own, on a platform with
/// real paths. The browser's stand-in names have none, so every remote link is sandboxed there.
#[cfg(not(target_arch = "wasm32"))]
fn document_dir(s: &App) -> Option<std::path::PathBuf> {
    let path = &s.tab()?.path;
    path.is_absolute().then(|| path.parent().map(|d| d.to_path_buf())).flatten()
}

#[cfg(target_arch = "wasm32")]
fn document_dir(_s: &App) -> Option<std::path::PathBuf> {
    None
}

/// A `/GoToR` link: classify the name, then switch to the document, open it, or ask first.
/// Whether it did something (it always does: the question or the picker is the something).
fn goto_remote(s: &mut App, tx: &mut Tx, file: &reader_core::gotor::FileSpec, dest: &Option<reader_core::gotor::RemoteDest>, new_window: Option<bool>) -> bool {
    let dir = document_dir(s);
    match reader_core::gotor::resolve(file, dir.as_deref()) {
        reader_core::gotor::Resolution::SameDirectory(canon) => {
            open_remote(s, tx, canon, dest.clone(), new_window);
        }
        reader_core::gotor::Resolution::OutsideDirectory { resolved, reason } => {
            let approved = s.tab().is_some_and(|t| t.approved_gotor.contains(&resolved));
            if approved {
                open_remote(s, tx, resolved, dest.clone(), new_window);
            } else {
                let source_tab_id = s.tab().map_or(0, |t| t.id);
                let display_name = path_name(&resolved);
                s.pending_gotor = Some(PendingGoToR::ConfirmOutside { source_tab_id, resolved, display_name, reason, dest: dest.clone(), new_window });
            }
        }
        // Its fix: choose the file where it is now, the link's destination applied.
        reader_core::gotor::Resolution::NotFound { display_name, .. } => {
            let words = t::gotor_not_found(&display_name);
            s.gotor_notice = Some((words, Some(PendingGoToR::PickSandboxed { file_name: display_name, relative_hint: String::new(), dest: dest.clone(), new_window })));
        }
        reader_core::gotor::Resolution::Blocked { .. } => notice(s, t::gotor_blocked(gotor_pill_text(file))),
        reader_core::gotor::Resolution::Sandboxed { file_name, relative_hint } => match tab_by_name(s, &file_name) {
            Some(i) => {
                if crate::present::is_active(s) {
                    crate::present::exit(s, tx);
                }
                open_existing(s, i, dest.clone());
            }
            None => s.pending_gotor = Some(PendingGoToR::PickSandboxed { file_name, relative_hint, dest: dest.clone(), new_window }),
        },
    }
    true
}

/// A file name as the reader reads it.
fn path_name(path: &std::path::Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

/// Whether a tab's path is `path` (a saved path may not be canonical yet).
fn same_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    a == b || a.canonicalize().is_ok_and(|p| p == b)
}

/// The open tab whose file has this name, exact first and then without case (a platform without
/// folders can only match by name).
fn tab_by_name(s: &App, name: &str) -> Option<usize> {
    let named = |t: &Tab| t.path.file_name().map(|n| n.to_string_lossy().into_owned());
    s.tabs.iter().position(|t| named(t).as_deref() == Some(name)).or_else(|| {
        let lower = name.to_lowercase();
        s.tabs.iter().position(|t| named(t).is_some_and(|n| n.to_lowercase() == lower))
    })
}

/// Switch to the open tab at `i` and, when the link names one, its destination once the document
/// is there.
fn open_existing(s: &mut App, i: usize, dest: Option<reader_core::gotor::RemoteDest>) {
    s.activate(i);
    if let Some(dest) = dest {
        apply_dest(s, i, dest);
    }
}

/// A remote destination's page, in a tab already open (or to apply when it opens).
fn apply_dest(s: &mut App, i: usize, dest: reader_core::gotor::RemoteDest) {
    let doc = s.tabs.get(i).and_then(|t| t.doc.clone());
    let Some(doc) = doc else {
        if let Some(t) = s.tabs.get_mut(i) {
            t.pending_remote_dest = Some(dest);
        }
        return;
    };
    if let Some((page, top)) = doc.resolve_remote_dest(&dest) {
        s.active = i.min(s.tabs.len().saturating_sub(1));
        jump(s, |s| s.go_to_page(page, top));
    }
}

/// Open the file at `path` (already approved) in a new tab, or the one already open there; or in
/// the current tab when the link asked for no new window. Only a PDF is opened.
fn open_remote(s: &mut App, tx: &mut Tx, path: std::path::PathBuf, dest: Option<reader_core::gotor::RemoteDest>, new_window: Option<bool>) {
    // The window goes back to the page view before another document takes it over.
    if crate::present::is_active(s) {
        crate::present::exit(s, tx);
    }
    s.gotor_notice = None;
    // Tabs opened by path are canonical: an outside name (approved lexically) is made to match.
    let path = path.canonicalize().unwrap_or(path);
    if let Some(i) = s.tabs.iter().position(|t| same_path(&t.path, &path)) {
        open_existing(s, i, dest);
        return;
    }
    // The header is checked before the window shows it: a renamed file, a folder or a file this
    // user can't read says so, and nothing opens.
    if reader_core::gotor::verify_pdf_file(&path).is_err() {
        notice(s, t::gotor_open_failed(path_name(&path)));
        return;
    }
    if new_window == Some(false) {
        replace_tab(s, path, dest);
    } else {
        s.open_path(path.clone());
        if let Some(i) = s.tabs.iter().position(|t| same_path(&t.path, &path)) {
            open_existing(s, i, dest);
        }
    }
}

/// Open a remote file in the tab on screen (a link that asked for no new window), as if it were
/// that tab's document from the start.
fn replace_tab(s: &mut App, path: std::path::PathBuf, dest: Option<reader_core::gotor::RemoteDest>) {
    let Some(tab) = s.tab_mut() else { return };
    tab.title = path_name(&path);
    tab.path = path.clone();
    tab.pending_remote_dest = dest;
    tab.hints = None;
    tab.view.restore = Some(crate::tab::Restore { page: 0, page_offset: 0.0, zoom: 1.0, per_row: 1, per_row_locked: false, cover: None, r2l: None });
    tab.view.nav.clear_links();
    tab.view.selection = None;
    tab.error = None;
    tab.failure = None;
    tab.details = false;
    let id = tab.id;
    s.start_open(id, path);
    s.mark_dirty();
}

/// The question about an outside file was answered: this tab lets it open from now on.
pub fn confirm_gotor_outside(s: &mut App, tx: &mut Tx) {
    match s.pending_gotor.take() {
        Some(PendingGoToR::ConfirmOutside { source_tab_id, resolved, dest, new_window, .. }) => {
            if let Some(t) = s.tabs.iter_mut().find(|t| t.id == source_tab_id) {
                t.approved_gotor.insert(resolved.clone());
            }
            open_remote(s, tx, resolved, dest, new_window);
        }
        other => s.pending_gotor = other,
    }
}

/// The file picker for a sandboxed remote name: the file chosen opens, its destination applied.
pub fn pick_gotor_sandboxed(s: &mut App, tx: &mut Tx) {
    let Some(pending) = s.pending_gotor.take() else { return };
    let PendingGoToR::PickSandboxed { file_name, dest, .. } = pending else {
        s.pending_gotor = Some(pending);
        return;
    };
    s.pending_gotor_pick_dest = dest;
    s.gotor_notice = None;
    if crate::present::is_active(s) {
        crate::present::exit(s, tx);
    }
    let title = t::gotor_sandboxed_title(&file_name).to_string();
    let options = rune::FileDialogOptions { title, ..Default::default() }.filter("PDF", &["pdf"]);
    crate::files::ask_open(tx, options, |s: &mut App, paths: Vec<std::path::PathBuf>, _tx: &mut Tx| {
        let dest = s.pending_gotor_pick_dest.take();
        for path in paths {
            s.open_path(path.clone());
            if let Some(i) = s.tabs.iter().position(|t| t.path == path || same_path(&t.path, &path))
                && let Some(dest) = dest.clone()
            {
                apply_dest(s, i, dest);
            }
        }
    });
}

/// The question or the picker was cancelled.
pub fn cancel_gotor(s: &mut App) {
    s.pending_gotor = None;
    s.pending_gotor_pick_dest = None;
}

/// The last remote link that couldn't be followed, in words, for the error pill.
pub fn gotor_notice(s: &App) -> Option<&str> {
    s.gotor_notice.as_ref().map(|(words, _)| words.as_str())
}

/// Whether the error pill has a fix: a file that isn't where the link says can be chosen.
pub fn gotor_findable(s: &App) -> bool {
    s.gotor_notice.as_ref().is_some_and(|(_, find)| find.is_some())
}

/// The error pill's fix: the file picker for the missing file, as the browser's is.
pub fn find_gotor(s: &mut App, tx: &mut Tx) {
    if let Some((_, Some(find))) = s.gotor_notice.take() {
        s.pending_gotor = Some(find);
        pick_gotor_sandboxed(s, tx);
    }
}

/// Put the remote link's pill away.
pub fn dismiss_gotor_notice(s: &mut App) {
    s.gotor_notice = None;
}

fn notice(s: &mut App, words: String) {
    s.gotor_notice = Some((words, None));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pill shows where a link really goes (the security audit's L-1).
    #[test]
    fn the_link_pill_shows_the_real_host() {
        // A long user name ahead of the host: the pill's cut fell before it.
        let long = format!("https://www.trusted-bank.example.com.session.{}@evil.example/login", "a".repeat(120));
        assert!(pill_text(&long).contains("evil.example"), "{}", pill_text(&long));
        // Right-to-left and invisible characters turn what's shown around.
        let flipped = "https://evil.example/\u{202E}fdp.exe";
        assert!(!pill_text(flipped).contains('\u{202E}'), "{:?}", pill_text(flipped));
        assert!(!pill_text("https://exa\u{200B}mple.org/").contains('\u{200B}'));
        // A host in look-alike letters (a Cyrillic "a") shows as what it is.
        assert!(pill_text("https://\u{430}pple.com/").contains("xn--pple-43d.com"), "{}", pill_text("https://\u{430}pple.com/"));
    }

    /// T05-F03: ALM (U+061C) orders an Arabic run and can move a name's apparent start; a remote
    /// file's pill drops it as it drops the overrides.
    #[test]
    fn a_remote_name_pill_drops_alm() {
        assert!(!safe_name_char('\u{61C}'));
        assert!(safe_name_char('\u{627}'));
    }
}
