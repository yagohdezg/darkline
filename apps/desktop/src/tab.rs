//! One open document (its search, outline and edits) and its views: a camera each (zoom,
//! scroll, pinch, selection).

use crate::layout::{Arrange, GAP, Layout, MAX_ZOOM, MIN_ZOOM, row_size};
use reader_core::{CancelToken, Document, FindProgress, LinkTarget, PageMatches, Point, Rect, SearchHit, Selection, Size};
use rune::{GesturePhase, Live, Spring, WheelEvent};
use std::path::PathBuf;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::mpsc::Receiver;
use rune::time::Instant;
use std::time::Duration;

/// The spring a pull past the ends returns on (the view's offset binding).
pub const RETURN: Spring = Spring::new(0.4, 0.0);
/// Points of pull that show nothing, so stray motion doesn't start a stretch (WebKit's).
const SLACK: f32 = 10.0;
/// A coast that reaches an end overshoots by this many of its last deltas (before the rubber
/// band), held this long before it returns.
const BOUNCE: f32 = 6.0;
const BOUNCE_HOLD: Duration = Duration::from_millis(50);
/// A pause that ends a gesture from a device without phases (most trackpads off macOS).
const IDLE: Duration = Duration::from_millis(100);
/// The spring pages move on to their places in a new layout, zooming or changing pages per row:
/// no bounce, about .3 s (DESIGN.md: an approved exception, so people see where pages go).
pub const MOVE: Spring = Spring::new(0.3, 0.0);
/// The spring pages leaving the view move on: a fifth faster (DESIGN.md).
pub const EXIT: Spring = Spring::new(0.24, 0.0);

/// A page moving to its place in a new layout (`Tab::rearrange`): it's drawn at its new place,
/// its live offset and scale starting where it was and springing to `to`. A page coming into
/// view slides in at its new size from where it was in the old layout, one leaving it slides
/// out at the size it was toward its new place, either no further off the view than just past
/// its edge; only the pages that stay change size. Released a frame after the view that binds
/// them.
pub struct Flip {
    pub offset: Live<[f32; 2]>,
    pub scale: Live<f32>,
    pub opacity: Live<f32>,
    pub spring: Spring,
    /// Coming into the view or leaving it: drawn under the pages that stay.
    pub passing: bool,
    /// Leaving the view: drawn from its preview alone, on its way off.
    pub leaving: bool,
    /// Where it started and where it goes (offset, scale), and how fast it started (per
    /// second: a change picked up mid-flight keeps its pages' speed), for picking it up again.
    from: ([f32; 2], f32),
    to: ([f32; 2], f32),
    speed: ([f32; 2], f32),
    /// The offsets of what's drawn over the page at one size (notes' markers, `Flip::mark`).
    marks: std::sync::Mutex<Vec<Mark>>,
    /// Gone to rest (`View::release_flips`): a mark asked for after starts where it goes.
    released: std::sync::atomic::AtomicBool,
}

/// The view state a set of layout flips belongs to (`View::rearrange`). Checked in one place
/// (`View::flips_live`): any scroll, layout or viewport change invalidates the flips so a
/// `leaving` flip can never suppress or displace a page that is now in view.
#[derive(Clone, Copy, PartialEq, Eq)]
struct FlipKey {
    scroll: [u32; 2],
    zoom: u32,
    size: [u32; 2],
    arrange: Arrange,
    pages: usize,
    viewport: [u32; 2],
}

/// What's drawn over a moving page at one size (`Flip::mark`): its key, the page point it's held
/// at, its offset, and where that goes and how fast it starts.
struct Mark {
    key: usize,
    at: [f32; 2],
    live: Live<[f32; 2]>,
    to: [f32; 2],
    speed: [f32; 2],
}

impl Flip {
    /// The offset for something drawn over this page at one size whatever the page's scale (a
    /// note's marker), held at page point `at` (view points, in the new layout), placed at
    /// `at` beside the page rather than in it: the page's offset plus how far its scale moves
    /// that point. A spring is linear, so it moves exactly as that point of the page does.
    pub fn mark(&self, key: usize, at: [f32; 2]) -> Live<[f32; 2]> {
        let mut marks = self.marks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = marks.iter().find(|m| m.key == key && m.at == at) {
            return m.live.clone();
        }
        let along = |(o, s): ([f32; 2], f32), d: f32| [o[0] + (s - d) * at[0], o[1] + (s - d) * at[1]];
        let (from, to, speed) = (along(self.from, 1.0), along(self.to, 1.0), along(self.speed, 0.0));
        let released = self.released.load(std::sync::atomic::Ordering::Relaxed);
        let live = Live::new(if released { to } else { from });
        marks.push(Mark { key, at, live: live.clone(), to, speed });
        live
    }
}

/// Where a trackpad gesture is (`Tab::wheel`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Gesture {
    #[default]
    Idle,
    /// The fingers are down: the axes the gesture moves (x, y), None until its first delta
    /// picks them, and for a device without phases when its last delta came.
    Fingers { axes: Option<[bool; 2]>, unphased: Option<Instant> },
    /// The coast after the fingers lifted, on their axes.
    Momentum { axes: Option<[bool; 2]> },
    /// A pull returning (`RETURN`) from the offset it was drawn at since `at`; what is left
    /// of the gesture's coast is dropped.
    Return { from: [f32; 2], at: Instant },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fit {
    #[default]
    Width,
    Page,
    None,
}

impl Fit {
    pub fn as_str(self) -> &'static str {
        match self {
            Fit::Width => "width",
            Fit::Page => "page",
            Fit::None => "none",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "page" => Fit::Page,
            "none" => Fit::None,
            _ => Fit::Width,
        }
    }
}

pub struct OutlineRow {
    pub depth: usize,
    pub title: String,
    pub page: Option<usize>,
    pub top: Option<f32>,
    /// Open in the file (`/Count` positive).
    pub open: bool,
    /// The entry's own action (a `SetOCGState`), run as well as its destination.
    pub action: Option<LinkTarget>,
}

/// What the search's threads send the view.
pub enum SearchMsg {
    /// A page with matches, in search order (from the current page on, then wrapping).
    Page(PageMatches),
    Progress(FindProgress),
    /// A page's hit rectangles, resolved on the worker.
    Resolved(usize, Vec<SearchHit>),
    Done,
}

/// The search in a tab. The index (`reader_core::text_index`) finds matches on all cores; the
/// tab keeps only each page's count (the index has the offsets) and the rectangles of the pages
/// it shows, so a search over 10k pages with 100k hits holds a few hundred KB here.
#[derive(Default)]
pub struct Search {
    pub query: String,
    /// The query couldn't be compiled (a bad regular expression).
    pub error: Option<String>,
    /// Matches per page, for pages with any.
    pub pages: BTreeMap<usize, usize>,
    pub progress: FindProgress,
    /// The current hit: its page and its index on the page.
    pub current: Option<(usize, usize)>,
    /// The last jump went to the previous hit: the hit pages that way are prefetched.
    pub back: bool,
    /// Hit rectangles of the pages asked for (on screen, or the current hit's).
    pub resolved: HashMap<usize, Vec<SearchHit>>,
    pub asked: HashSet<usize>,
    pub cancel: Option<CancelToken>,
    pub rx: Option<Receiver<SearchMsg>>,
    pub resolve: Option<crate::background::Lane<usize>>,
    pub done: bool,
    /// A new query's search, and when it started, while this one stays shown (`App::drain_search`).
    pub next: Option<(Box<Search>, Instant)>,
    /// The document's layers changed since this search ran: its pages and counts are the old
    /// state's, and `App::activate` runs it again when the tab comes forward.
    pub stale: bool,
}

impl Search {
    pub fn new(query: String) -> Self {
        Self { query, ..Default::default() }
    }

    pub fn hits_on(&self, page: usize) -> &[SearchHit] {
        self.resolved.get(&page).map_or(&[], |v| v.as_slice())
    }

    /// Hits found so far.
    pub fn total(&self) -> usize {
        self.pages.values().sum()
    }

    /// The current hit's place among all hits (0-based).
    pub fn position(&self) -> Option<usize> {
        let (p, k) = self.current?;
        Some(self.pages.range(..p).map(|(_, c)| c).sum::<usize>() + k)
    }

    /// The next `n` pages with hits after the current hit's, the way the last jump went, wrapping
    /// around as jumps do: what holding cmd-G shows next.
    pub fn ahead(&self, n: usize) -> Vec<usize> {
        let Some((p, _)) = self.current else { return Vec::new() };
        let pages: Vec<usize> = if self.back {
            self.pages.range(..p).rev().chain(self.pages.range(p + 1..).rev()).map(|(p, _)| *p).take(n).collect()
        } else {
            self.pages.range(p + 1..).chain(self.pages.range(..p)).map(|(p, _)| *p).take(n).collect()
        };
        pages
    }

    /// Resolve a page's hit rectangles on the worker, once.
    pub fn want(&mut self, page: usize) {
        if self.pages.contains_key(&page)
            && self.asked.insert(page)
            && let Some(lane) = &self.resolve
        {
            lane.send(page);
        }
    }

    /// A page's rectangles resolved here (the current hit's page, when the worker hasn't yet).
    pub fn put(&mut self, page: usize, hits: Vec<SearchHit>) {
        self.asked.insert(page);
        self.resolved.insert(page, hits);
    }

    /// Drop cached hit state for pages at or past `page_count` (e.g. after deleting trailing pages).
    pub fn retain_pages(&mut self, page_count: usize) {
        self.pages.retain(|&p, _| p < page_count);
        self.resolved.retain(|&p, _| p < page_count);
        self.asked.retain(|&p| p < page_count);
        if self.current.is_some_and(|(p, _)| p >= page_count) {
            self.current = None;
        }
        if let Some((next, _)) = &mut self.next {
            next.retain_pages(page_count);
        }
    }

    pub fn stop(&mut self) {
        if let Some(c) = self.cancel.take() {
            c.cancel();
        }
        self.rx = None;
        self.resolve = None;
        if let Some((mut next, _)) = self.next.take() {
            next.stop();
        }
    }
}

/// Where to put the view once the document is open (from the saved session).
#[derive(Clone, Copy, Debug)]
pub struct Restore {
    pub page: usize,
    pub page_offset: f32,
    pub zoom: f32,
    /// Pages per row, whether the reader locked it, and the spread options the reader chose
    /// (unset: as the file asks).
    pub per_row: u8,
    pub per_row_locked: bool,
    pub cover: Option<bool>,
    pub r2l: Option<bool>,
}

/// The parts of the view that, when they change, need the view rebuilt (rather than only the
/// live camera values moved).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VisKey {
    pub first: usize,
    pub last: usize,
    pub current: usize,
    pub cell: (i32, i32),
}

/// The zoom a fit mode gives page `page` arranged as `a` (none in the grid, whose zoom is its
/// own): that page, or its row in a spread, fills the view rather than the document's widest
/// page, so one oversized page (a plan folded into a report) leaves the rest at their fit, and a
/// page cropped small fits as a close-up. It's worked out when a fit is applied (opening,
/// choosing it, a resize, an edit resizing the page in view), never as the view scrolls past
/// pages of other sizes: the column keeps one zoom.
pub fn fit_zoom_of(sizes: &[Size], page: usize, a: Arrange, fit: Fit, viewport: [f32; 2]) -> Option<f32> {
    let m = row_size(sizes, a, page);
    if m.w <= 0.0 || viewport[0] <= 0.0 || a.grid() {
        return None;
    }
    // A spread fits two pages and the spine between them across.
    let cols = if a.per_row == 2 { 2.0 } else { 1.0 };
    let zw = (viewport[0] - (cols + 1.0) * GAP) / (cols * m.w);
    let zh = (viewport[1] - 2.0 * GAP) / m.h.max(1.0);
    let zoom = match fit {
        // Past 4× only while the whole page still shows: a small page (a 99×130 pt crop) fills
        // the view, 6× in a 1440×800 one, where a narrow strip stays at 4× rather than a tower.
        Fit::Width => zw.min(zh.max(4.0)),
        Fit::Page => zw.min(zh),
        Fit::None => return None,
    };
    Some(zoom.clamp(MIN_ZOOM, MAX_ZOOM))
}

/// The layout and scroll a freshly opened document starts at: a saved position, or the top at
/// the fit zoom of the page it opens at.
pub fn initial_view(sizes: std::sync::Arc<Vec<Size>>, fit: Fit, restore: Option<Restore>, arrange: Arrange, viewport: [f32; 2], scale: f32) -> (Layout, [f32; 2]) {
    let page = restore.map_or(0, |r| r.page);
    let zoom = match restore {
        Some(r) if fit == Fit::None => r.zoom,
        _ => fit_zoom_of(&sizes, page, arrange, if fit == Fit::Page { Fit::Page } else { Fit::Width }, viewport).unwrap_or(1.0),
    };
    let layout = Layout::arranged(sizes, zoom.clamp(MIN_ZOOM, MAX_ZOOM), viewport, scale, arrange);
    // The pages' middle across (`View::centre_across`), past a wider page elsewhere.
    let mut scroll = [(layout.width - viewport[0]).max(0.0) * 0.5, 0.0];
    if let Some(r) = restore
        && r.page < layout.len()
    {
        let h = layout.sizes[r.page].h * layout.zoom;
        scroll[1] = layout.tops[r.page] - GAP + r.page_offset * (h + GAP);
    }
    // Clamp as `apply_scroll` does, so a prerender asks for the same tiles.
    let maxy = (layout.height - viewport[1]).max(0.0);
    scroll[1] = ((scroll[1].clamp(0.0, maxy)) * scale).round() / scale;
    scroll[0] = (scroll[0] * scale).round() / scale;
    (layout, scroll)
}

/// How far a pull of `over` points past an end shows: UIScrollView's curve, giving less the
/// further it's pulled and never past `size`, after `SLACK`.
fn band(over: f32, size: f32) -> f32 {
    let o = (over.abs() - SLACK).max(0.0);
    if o == 0.0 || size <= 0.0 { 0.0 } else { over.signum() * (1.0 - 1.0 / (o * 0.55 / size + 1.0)) * size }
}

/// The pull that shows as `b` (`band`'s inverse).
fn unband(b: f32, size: f32) -> f32 {
    // Under a tenth of a point is a return that has come to rest.
    if b.abs() < 0.1 || size <= 0.0 {
        return 0.0;
    }
    let s = b.abs().min(size * 0.99);
    b.signum() * (s * size / ((size - s) * 0.55) + SLACK)
}

/// The overlay scroll bars, as Rune's kit draws its own: the thumb's width at rest and while
/// the pointer is on its strip or holds it, and its gap from the view's edges; the strip along
/// the edge that takes the pointer, and how near the edge the pointer brings an overlay bar up;
/// how long one stays after a scroll or the pointer leaving.
pub const BAR_W: f32 = 6.0;
pub const BAR_W_HOT: f32 = 10.0;
const BAR_INSET: f32 = 2.0;
pub const BAR_STRIP: f32 = 14.0;
pub const BAR_REVEAL: f32 = 20.0;
const BARS_HOLD: Duration = Duration::from_millis(800);

/// Where a scroll bar's thumb runs along its edge: the track's start and length, the thumb's
/// place on it and its length, and how far the view scrolls on that axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarTrack {
    pub start: f32,
    pub len: f32,
    pub at: f32,
    pub thumb: f32,
    pub max: f32,
}

impl BarTrack {
    /// The scroll that puts the thumb's top at `top` along the track, ends included: the pages
    /// follow the thumb 1:1 in proportion.
    pub fn scroll_at(&self, top: f32) -> f32 {
        let travel = self.len - self.thumb;
        if travel <= 0.0 {
            return 0.0;
        }
        ((top - self.start) / travel).clamp(0.0, 1.0) * self.max
    }
}

/// Where a view is: its layout, zoom, fit, scroll and the grid's current page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub arrange: Arrange,
    pub zoom: f32,
    pub fit: Fit,
    pub scroll: [f32; 2],
    pub current: Option<usize>,
}

/// A view of a document (a pane's camera): its zoom, fit, layout, scroll, pinch and rubber band,
/// selection and Back/Forward. A tab has one; a split of a document against itself gives it two.
pub struct View {
    pub layout: Layout,
    pub fit: Fit,
    /// The view's top-left in content points (at `layout.zoom`).
    pub scroll: [f32; 2],
    /// Content y the world element is placed from, so coordinates stay small in long files.
    pub origin_y: f32,
    /// Extra scale while a pinch is in progress (1 at rest), and when it last moved and where
    /// the fingers were.
    pub pinch: f32,
    pub pinch_at: Option<(Instant, [f32; 2])>,
    pub offset: Live<[f32; 2]>,
    pub scale: Live<f32>,
    /// One over `scale`: what's drawn at one size over the pages (notes' markers) undoes the
    /// pinch with it, set with it.
    pub unscale: Live<f32>,
    /// How far a trackpad has pulled the view past the content's ends, in points before the
    /// rubber band's resistance: positive past the end, negative before the start. Only the
    /// live offset shows it; `scroll` stays inside the content.
    pub over: [f32; 2],
    pub gesture: Gesture,
    /// The spread options the reader chose, unset while they follow the file's `/PageLayout`
    /// and `/Direction` (`hints`, read the first time a layout needs them).
    pub cover: Option<bool>,
    pub r2l: Option<bool>,
    /// The grid's current page (ringed), while it's on screen; otherwise the one in view is.
    pub current: Option<usize>,
    /// Pages per row the reader locked (unset: Auto, zooming steps between counts).
    pub per_row_locked: bool,
    /// The layout before the grid (with its zoom, fit and locked count), where opening a page
    /// goes back to.
    pub back: Option<(Arrange, f32, Fit, bool)>,
    /// Where a zoom out began, and where it has left the view since: zoomed back into that
    /// layout, untouched meanwhile, the view lands there again (`arrange::back_or_to`).
    pub zoomed_from: Option<(Place, Place)>,
    /// Pages moving to a new layout, `flip_first` onwards; released after `flip_arm` polls,
    /// at `flip_at`, and valid only while the view still matches `flip_for`.
    pub flips: Vec<Flip>,
    pub flip_first: usize,
    pub flip_arm: u8,
    pub flip_at: Option<Instant>,
    flip_for: Option<FlipKey>,
    /// When the last trackpad or wheel scroll came (`nav::hover` waits for the view to stop).
    pub wheel_at: Option<Instant>,
    /// The overlay scroll bars' thumbs (vertical, horizontal) in the viewer's points, and how
    /// much they show.
    pub bars: [Live<[f32; 4]>; 2],
    pub bars_shown: Live<f32>,
    /// The pointer near a scroll bar's edge (it holds an overlay bar up), on a bar's strip (its
    /// axis: 0 across, 1 down), and a press holding a bar: its axis and how far down its thumb
    /// it caught it (`viewer::bar_drag`).
    pub bar_near: bool,
    pub bar_hover: Option<usize>,
    pub bar_press: Option<(usize, f32)>,
    /// Bitmask of scroll-bar pointer regions currently hovered: 1 pane, 2 right gutter, 4 bottom gutter.
    pub bar_in: u8,
    pub selection: Option<Selection>,
    pub restore: Option<Restore>,
    pub vis: VisKey,
    /// Laid out for a real viewport (not yet when the document beat the first layout).
    pub placed: bool,
    /// Back and Forward.
    pub nav: crate::nav::Nav,
    /// The size of the pane showing it, in points.
    pub viewport: [f32; 2],
}

pub struct Tab {
    pub id: u64,
    pub path: PathBuf,
    pub title: String,
    pub doc: Option<Document>,
    pub error: Option<String>,
    /// `error` in words (`chrome::Failure`), and whether its Details are open.
    pub failure: Option<crate::chrome::Failure>,
    pub details: bool,
    /// The file's own `/PageLayout` and `/Direction` (cover page alone, right to left), read the
    /// first time a layout needs them.
    pub hints: Option<(bool, bool)>,
    pub search: Search,
    pub outline: Vec<OutlineRow>,
    /// The sidebar's folding and filter of `outline`.
    pub ov: crate::outline::View,
    /// The sidebar's Layers panel: the document's layers as rows, and their folding.
    pub layers_ui: crate::layers::State,
    pub opened_at: Instant,
    pub first_paint: Option<f32>,
    pub edit: crate::edit::TabEdit,
    /// The camera, and a second one while the document is split against itself (the focused
    /// pane's is always `view`).
    pub view: View,
    pub second: Option<View>,
    /// The file needed repairing to be read (repair.rs).
    pub damaged: Option<crate::repair::Damaged>,
    /// The document's scripts: whether it has any, their session, what they ask (src/js.rs).
    pub js: crate::js::Scripts,
    /// Reading mode: the document as a column of text (reading/).
    pub reading: crate::reading::Reading,
    /// The page's 3D viewport, its model cache and the decode behind it (scene3d). Allocations
    /// wait until a page has a 3D annotation.
    pub scene3d: crate::scene3d::TabScene3D,
    /// A remote link's destination for the document opening in this tab, applied once it has
    /// (App::on_opened): the page the other file's link names.
    pub pending_remote_dest: Option<reader_core::gotor::RemoteDest>,
    /// Files outside this document's folder that the reader let a /GoToR link open: this tab's
    /// session only, never kept.
    pub approved_gotor: HashSet<std::path::PathBuf>,
}

impl Tab {
    pub fn new(id: u64, path: PathBuf) -> Self {
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
        Self {
            id,
            path,
            title,
            doc: None,
            error: None,
            failure: None,
            details: false,
            hints: None,
            search: Search::default(),
            outline: Vec::new(),
            ov: Default::default(),
            layers_ui: Default::default(),
            opened_at: Instant::now(),
            first_paint: None,
            edit: Default::default(),
            view: View::new(),
            second: None,
            damaged: None,
            js: Default::default(),
            reading: Default::default(),
            scene3d: Default::default(),
            pending_remote_dest: None,
            approved_gotor: HashSet::new(),
        }
    }

    /// The arrangement `per_row` gives this document: the spread options the reader chose, or
    /// as the file asks (read here the first time, so a document shown one page per row never
    /// reads them).
    pub fn arrangement(&mut self, per_row: u8) -> Arrange {
        if per_row <= 1 {
            return Arrange::default();
        }
        let hints = match (self.hints, &self.doc) {
            (Some(h), _) => h,
            (None, Some(doc)) => {
                let info = doc.info();
                *self.hints.insert((info.cover_alone(), info.right_to_left()))
            }
            (None, None) => (false, false),
        };
        Arrange { per_row, cover: self.view.cover.unwrap_or(hints.0), r2l: self.view.r2l.unwrap_or(hints.1) }
    }
}

impl Default for View {
    fn default() -> Self {
        Self::new()
    }
}

impl View {
    pub fn new() -> Self {
        Self {
            layout: Layout::default(),
            fit: Fit::Width,
            scroll: [0.0, 0.0],
            origin_y: 0.0,
            pinch: 1.0,
            pinch_at: None,
            offset: Live::new([0.0, 0.0]),
            scale: Live::new(1.0),
            unscale: Live::new(1.0),
            over: [0.0, 0.0],
            gesture: Gesture::Idle,
            cover: None,
            r2l: None,
            current: None,
            per_row_locked: false,
            back: None,
            zoomed_from: None,
            flips: Vec::new(),
            flip_first: 0,
            flip_arm: 0,
            flip_at: None,
            flip_for: None,
            wheel_at: None,
            bars: [Live::new([0.0; 4]), Live::new([0.0; 4])],
            bars_shown: Live::new(0.0),
            bar_near: false,
            bar_hover: None,
            bar_press: None,
            bar_in: 0,
            selection: None,
            restore: None,
            vis: VisKey::default(),
            placed: false,
            nav: Default::default(),
            viewport: [0.0, 0.0],
        }
    }

    pub fn zoom(&self) -> f32 {
        self.layout.zoom
    }

    pub fn place(&self) -> Place {
        Place { arrange: self.layout.arrange, zoom: self.layout.zoom, fit: self.fit, scroll: self.scroll, current: self.current }
    }

    /// The zoom a fit mode gives for a viewport.
    pub fn fit_zoom(&self, fit: Fit, viewport: [f32; 2]) -> Option<f32> {
        self.fit_zoom_in(self.layout.arrange, fit, viewport)
    }

    /// The zoom a fit mode gives arranged as `a`, for the page in view (`fit_zoom_of`).
    pub fn fit_zoom_in(&self, a: Arrange, fit: Fit, viewport: [f32; 2]) -> Option<f32> {
        fit_zoom_of(&self.layout.sizes, self.current_page(viewport), a, fit, viewport)
    }

    /// Puts the pages' middle across in the view's: a column's pages are centred on it and a
    /// spread's spine is on it, so a fitted page shows whole, not pushed aside by a wider page
    /// elsewhere in the document (`Layout::arranged` makes the content as wide as that one).
    pub fn centre_across(&mut self, viewport: [f32; 2]) {
        self.scroll[0] = (self.layout.width - viewport[0]).max(0.0) * 0.5;
    }

    /// The document's exact page sizes replace provisional ones: re-lay out, keeping the page
    /// at the top of the view where it is (most long documents have one page size, so nothing
    /// moves but the scroll bar).
    pub fn set_sizes(&mut self, sizes: std::sync::Arc<Vec<Size>>, viewport: [f32; 2], scale: f32) {
        if sizes.len() != self.layout.len() && !self.layout.is_empty() {
            // The tree had fewer pages than its count promised: start from the top.
            let width = self.layout.width;
            self.layout = Layout::arranged(sizes, self.layout.zoom.max(MIN_ZOOM), [viewport[0].max(1.0), viewport[1]], scale, self.layout.arrange);
            self.scroll[0] += (self.layout.width - width) * 0.5;
            self.apply_scroll(viewport, scale);
            return;
        }
        if !self.placed {
            self.layout = Layout::arranged(sizes, 1.0, [viewport[0].max(1.0), viewport[1]], scale, self.layout.arrange);
            return;
        }
        self.relay(sizes, |p| p, viewport, scale);
    }

    /// New page sizes, page `p` now `moved(p)` (an edit's, or exact ones for provisional):
    /// re-lay out, keeping the page at the top of the view where it is, and the pages' middle
    /// where it is across (a wider page coming or going leaves the page in view still). A fit is
    /// worked out again only when the page in view (its row in a spread) changed size: a crop
    /// shows the cropped page as a close-up, from its top, and Undo brings its fit back. Another
    /// page's change, or an annotation, moves nothing.
    pub fn relay(&mut self, sizes: std::sync::Arc<Vec<Size>>, moved: impl Fn(usize) -> usize, viewport: [f32; 2], scale: f32) {
        let l = &self.layout;
        let top = if !l.is_empty() { l.page_at(self.scroll[1]) } else { 0 };
        let frac = if !l.is_empty() { (self.scroll[1] - l.tops[top]) / (l.sizes[top].h * l.zoom + GAP) } else { 0.0 };
        let focus = self.current_page(viewport);
        let (a, zoom, width, was) = (l.arrange, l.zoom, l.width, row_size(&l.sizes, l.arrange, focus));
        let (top, focus) = (moved(top), moved(focus));
        let vp = [viewport[0].max(1.0), viewport[1]];
        self.layout = Layout::arranged(sizes, zoom, vp, scale, a);
        let refit = if row_size(&self.layout.sizes, a, focus) != was { fit_zoom_of(&self.layout.sizes, focus, a, self.fit, viewport) } else { None };
        if let Some(z) = refit.filter(|z| (z - zoom).abs() > 1e-4) {
            self.layout = Layout::arranged(self.layout.sizes.clone(), z, vp, scale, a);
            self.centre_across(viewport);
            self.go_to(focus, None, viewport, scale);
            return;
        }
        let l = &self.layout;
        if top < l.len() {
            self.scroll[1] = l.tops[top] + frac * (l.sizes[top].h * l.zoom + GAP);
        }
        self.scroll[0] += (l.width - width) * 0.5;
        self.apply_scroll(viewport, scale);
    }

    /// Clamp the scroll to the content and push it to the live offset, on whole device pixels.
    pub fn apply_scroll(&mut self, viewport: [f32; 2], scale: f32) {
        let maxx = (self.layout.width - viewport[0]).max(0.0);
        let maxy = (self.layout.height - viewport[1]).max(0.0);
        let snap = |v: f32| (v * scale).round() / scale;
        self.scroll = [snap(self.scroll[0].clamp(0.0, maxx)), snap(self.scroll[1].clamp(0.0, maxy))];
        if self.layout.width <= viewport[0] {
            self.scroll[0] = 0.0;
        }
        // `snap`: the view binds the offset with a spring for the rubber band's return, which
        // nothing else should wait on. Only when it moved: a snap cuts that return short.
        let to = self.shown_offset(viewport);
        if self.offset.get() != to {
            self.offset.snap(to);
        }
        self.scale.set(1.0);
        self.unscale.set(1.0);
        self.pinch = 1.0;
        self.place_bars(viewport);
    }

    /// The world's offset: the scroll, and any pull past the ends through the rubber band.
    fn shown_offset(&self, viewport: [f32; 2]) -> [f32; 2] {
        [-self.scroll[0] - band(self.over[0], viewport[0]), -(self.scroll[1] - self.origin_y) - band(self.over[1], viewport[1])]
    }

    /// A trackpad's scroll by `d` content points. A gesture moves one axis, picked by its first
    /// delta and kept by its coast, as AppKit's predominant-axis scrolling does. On macOS the
    /// fingers pull past the ends, and lifting them springs the pull back and drops the coast; a
    /// coast that reaches an end bounces once and stops there. Elsewhere the ends stop it.
    pub fn wheel(&mut self, e: &WheelEvent, d: [f32; 2], viewport: [f32; 2], scale: f32) {
        let now = Instant::now();
        self.wheel_at = Some(now);
        if e.momentum {
            match self.gesture {
                Gesture::Return { .. } => return,
                Gesture::Fingers { axes, .. } | Gesture::Momentum { axes } => self.gesture = Gesture::Momentum { axes },
                Gesture::Idle => self.gesture = Gesture::Momentum { axes: None },
            }
        } else if e.phase == GesturePhase::Began {
            self.catch(viewport, now);
            self.gesture = Gesture::Fingers { axes: None, unphased: None };
        } else if match self.gesture {
            Gesture::Fingers { unphased: Some(at), .. } => now - at > IDLE,
            Gesture::Fingers { unphased: None, .. } => false,
            _ => e.phase == GesturePhase::Moved,
        } {
            // Without phases, a pause starts the next gesture.
            self.gesture = Gesture::Fingers { axes: None, unphased: Some(now) };
        }
        let (axes, fingers) = match &mut self.gesture {
            Gesture::Fingers { axes, unphased } => {
                let phased = unphased.is_none();
                if let Some(at) = unphased {
                    *at = now;
                }
                (axes, phased)
            }
            Gesture::Momentum { axes } => (axes, false),
            _ => return,
        };
        let max = [(self.layout.width - viewport[0]).max(0.0), (self.layout.height - viewport[1]).max(0.0)];
        if axes.is_none() && d != [0.0, 0.0] {
            let [ax, ay] = [d[0].abs(), d[1].abs()];
            *axes = Some(match [max[0] > 0.0, max[1] > 0.0] {
                // Zoomed in: a clear start keeps to its axis, any other moves freely.
                [true, true] => [ax * 2.0 >= ay, ay * 2.0 >= ax],
                // Nothing scrolls: the predominant axis, vertical on a tie (it may pull).
                [false, false] => [ax > ay, ay >= ax],
                // The axis that scrolls when only one does (Rune's own lock).
                scrolls => scrolls,
            });
        }
        let axes = *axes;
        let [x, y] = axes.unwrap_or([true, true]);
        let d = [if x { d[0] } else { 0.0 }, if y { d[1] } else { 0.0 }];
        let mac = cfg!(target_os = "macos");
        let from = self.scroll;
        self.pan(d, mac && fingers, viewport, scale);
        if e.momentum
            && mac
            && let Some(a) = (0..2).find(|&a| max[a] > 0.0 && d[a] != 0.0 && from[a] + d[a] != (from[a] + d[a]).clamp(0.0, max[a]))
        {
            self.bounce(a, d[a], viewport, now);
        }
        if e.phase == GesturePhase::Ended && e.momentum && matches!(self.gesture, Gesture::Momentum { .. }) {
            self.gesture = Gesture::Idle;
        } else if e.phase == GesturePhase::Ended && fingers {
            if self.over != [0.0, 0.0] {
                let from = self.shown_offset(viewport);
                self.settle(viewport);
                self.gesture = Gesture::Return { from, at: now };
            } else {
                self.gesture = Gesture::Momentum { axes };
            }
        }
    }

    /// A new touch while a pull returns takes it from where it's drawn now, so nothing jumps.
    fn catch(&mut self, viewport: [f32; 2], now: Instant) {
        if let Gesture::Return { from, at } = self.gesture {
            let t = now.saturating_duration_since(at).as_secs_f32();
            self.over = [0.0, 0.0];
            let rest = self.shown_offset(viewport);
            for a in 0..2 {
                self.over[a] = unband(rest[a] - RETURN.sample(from[a], 0.0, rest[a], t).0, viewport[a]);
            }
        }
    }

    /// A coast reached an end on axis `a` moving `d` a step: overshoot it as fast as it came
    /// and return; the rest of the coast is dropped.
    fn bounce(&mut self, a: usize, d: f32, viewport: [f32; 2], now: Instant) {
        let rest = self.shown_offset(viewport);
        let mut peak = rest;
        peak[a] -= band(d.signum() * (SLACK + d.abs() * BOUNCE), viewport[a]);
        self.offset.pulse(peak, rest, BOUNCE_HOLD);
        let top = RETURN.sample(rest[a], 0.0, peak[a], BOUNCE_HOLD.as_secs_f32()).0;
        let mut from = rest;
        from[a] = top;
        self.gesture = Gesture::Return { from, at: now + BOUNCE_HOLD };
    }

    /// Where a pinch by `f`, drawn at offset `off`, lands when it ends: the layout at its zoom,
    /// the scroll that keeps the content point under `anchor` there as far as the ends and the
    /// centring allow, and where in the view that point then is.
    pub fn pinched(&self, f: f32, off: [f32; 2], anchor: [f32; 2], viewport: [f32; 2], scale: f32) -> (Layout, [f32; 2], [f32; 2]) {
        let w = Point::new((anchor[0] - off[0]) / f, (anchor[1] - off[1]) / f + self.origin_y);
        let (page, pt) = self.layout.to_page(w);
        let layout = Layout::arranged(self.layout.sizes.clone(), (self.layout.zoom * f).clamp(MIN_ZOOM, MAX_ZOOM), viewport, scale, self.layout.arrange);
        let nw = layout.to_view(page, pt);
        let max = [(layout.width - viewport[0]).max(0.0), (layout.height - viewport[1]).max(0.0)];
        let scroll = [(nw.x - anchor[0]).clamp(0.0, max[0]), (nw.y - anchor[1]).clamp(0.0, max[1])];
        (layout, scroll, [nw.x - scroll[0], nw.y - scroll[1]])
    }

    /// Scroll by `d` content points on both axes. A trackpad's pan (`elastic`) pulls past the
    /// ends instead of stopping there, except sideways while the pages fit across; scrolling
    /// back gives up a pull before it scrolls.
    pub fn pan(&mut self, d: [f32; 2], elastic: bool, viewport: [f32; 2], scale: f32) {
        let max = [(self.layout.width - viewport[0]).max(0.0), (self.layout.height - viewport[1]).max(0.0)];
        for a in 0..2 {
            let mut d = d[a];
            if self.over[a] != 0.0 && d != 0.0 && d.signum() != self.over[a].signum() {
                let back = d.abs().min(self.over[a].abs()) * d.signum();
                self.over[a] += back;
                d -= back;
            }
            let to = self.scroll[a] + d;
            self.scroll[a] = to.clamp(0.0, max[a]);
            if elastic && !(a == 0 && max[0] == 0.0) {
                self.over[a] += to - self.scroll[a];
            } else {
                self.over[a] = 0.0;
            }
        }
        self.apply_scroll(viewport, scale);
    }

    /// The fingers lifted: a pull springs back (the view's spring on the offset, so the render
    /// thread runs it).
    fn settle(&mut self, viewport: [f32; 2]) {
        if self.over != [0.0, 0.0] {
            self.over = [0.0, 0.0];
            self.offset.set(self.shown_offset(viewport));
        }
    }

    /// Where the scroll bar on axis `a` (0 across, 1 down) runs for the current scroll: its
    /// thumb as long as the view is of the content, at least 24 pt, on a track inset 2 pt from
    /// the edges and clear of the perpendicular bar's hot corner when both axes overflow; none
    /// on an axis the content fits.
    pub fn bar_track(&self, a: usize, viewport: [f32; 2]) -> Option<BarTrack> {
        let (content, other) = if a == 0 { (self.layout.width, self.layout.height) } else { (self.layout.height, self.layout.width) };
        let corner = if other > viewport[1 - a] { BAR_W_HOT + BAR_INSET } else { 0.0 };
        let (view, len) = (viewport[a], viewport[a] - 2.0 * BAR_INSET - corner);
        if self.layout.is_empty() || content <= view || len <= 0.0 {
            return None;
        }
        let thumb = (view / content * len).clamp(24.0_f32.min(len), len);
        let max = content - view;
        let at = (self.scroll[a] / max).clamp(0.0, 1.0) * (len - thumb);
        Some(BarTrack { start: BAR_INSET, len, at, thumb, max })
    }

    /// The thumbs for the current scroll (`bar_track`), wider while the pointer is on their
    /// strip or holds them.
    pub fn place_bars(&self, viewport: [f32; 2]) {
        let [vw, vh] = viewport;
        let w = |a: usize| if self.bar_hover == Some(a) || self.bar_press.is_some_and(|(p, _)| p == a) { BAR_W_HOT } else { BAR_W };
        let v = self.bar_track(1, viewport).map_or([0.0; 4], |t| [vw - w(1) - BAR_INSET, t.start + t.at, w(1), t.thumb]);
        let h = self.bar_track(0, viewport).map_or([0.0; 4], |t| [t.start + t.at, vh - w(0) - BAR_INSET, t.thumb, w(0)]);
        self.bars[0].set(v);
        self.bars[1].set(h);
    }

    /// An overlay scroll bar shows after a scroll, and fades after a moment as the system's do,
    /// unless the pointer is near its edge or holds it: then it stays until that ends.
    pub fn show_bars(&self) {
        if !rune::system_scroll_bars().is_overlay(rune::system_scroller_overlay()) {
            // Keep `bars_shown` primed while hovered or held so toggling the system setting
            // from "always" to overlay mid-interaction never hides an active bar.
            if self.bar_near || self.bar_press.is_some() {
                self.bars_shown.set(1.0);
            }
            return;
        }
        if self.bar_near || self.bar_press.is_some() {
            self.bars_shown.set(1.0);
        } else {
            self.bars_shown.pulse(1.0, 0.0, BARS_HOLD);
        }
    }

    /// Drop any held or hovered scroll-bar state so a tab switch, focus loss or cancelled drag
    /// never leaves a bar stuck wide or capturing presses.
    pub fn clear_bar(&mut self, viewport: [f32; 2]) {
        self.bar_in = 0;
        if !self.bar_near && self.bar_hover.is_none() && self.bar_press.is_none() {
            return;
        }
        self.bar_near = false;
        self.bar_hover = None;
        self.bar_press = None;
        self.place_bars(viewport);
        self.show_bars();
    }

    /// Re-lay out at `zoom`, keeping the content point under `anchor` (view points) still.
    pub fn zoom_to(&mut self, zoom: f32, anchor: [f32; 2], viewport: [f32; 2], scale: f32) {
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        if self.layout.is_empty() {
            return;
        }
        let w = Point::new(self.scroll[0] + anchor[0], self.scroll[1] + anchor[1]);
        let (page, pt) = self.layout.to_page(w);
        self.layout = Layout::arranged(self.layout.sizes.clone(), zoom, viewport, scale, self.layout.arrange);
        let nw = self.layout.to_view(page, pt);
        self.scroll = [nw.x - anchor[0], nw.y - anchor[1]];
        self.apply_scroll(viewport, scale);
    }

    /// The page most of the view's upper part shows (the first of its row); in the grid, the
    /// current page while it's on screen.
    pub fn current_page(&self, viewport: [f32; 2]) -> usize {
        let l = &self.layout;
        if l.is_empty() {
            return 0;
        }
        if let Some(c) = self.current.filter(|c| *c < l.len() && l.arrange.grid() && l.range(self.scroll[1], self.scroll[1] + viewport[1]).contains(c)) {
            return c;
        }
        let top_row = l.row_of(l.page_at(self.scroll[1]));
        let row_h = (l.row_bottoms[top_row.start] - l.row_tops[top_row.start]).max(0.0);
        let probe = self.scroll[1] + (viewport[1] * 0.3).min(row_h * 0.5);
        l.row_of(l.page_at(probe)).start
    }

    pub fn go_to(&mut self, page: usize, top: Option<f32>, viewport: [f32; 2], scale: f32) {
        if page >= self.layout.len() {
            return;
        }
        let l = &self.layout;
        if l.arrange.grid() {
            // The grid moves its ring there and only scrolls as far as it must.
            self.current = Some(page);
            let (t, b) = (l.row_tops[page] - GAP, l.row_bottoms[page] + GAP);
            self.scroll[1] = self.scroll[1].min(t).max(b - viewport[1]);
        } else {
            self.scroll[1] = l.tops[page] + top.unwrap_or(0.0) * l.zoom - if top.is_some() { 24.0 } else { GAP };
        }
        self.apply_scroll(viewport, scale);
    }

    /// Where page `i` of layout `l` is drawn now, in view points: through the camera (`off`,
    /// the pinch `f`), and any move to a new layout still under way; with how fast its corner
    /// and its width are moving (points a second).
    fn drawn(&self, l: &Layout, (off, f): ([f32; 2], f32), i: usize, had_flips: bool, now: Instant) -> (Rect, [f32; 2], f32) {
        let r = l.page_rect(i);
        let (mut d, mut s, mut vd, mut vs) = ([0.0, 0.0], 1.0, [0.0, 0.0], 0.0);
        if let (Some(fl), Some(at)) = (had_flips.then(|| self.flip_raw(i)).flatten(), self.flip_at) {
            let t = now.saturating_duration_since(at).as_secs_f32();
            let (x, y) = (fl.spring.sample(fl.from.0[0], fl.speed.0[0], fl.to.0[0], t), fl.spring.sample(fl.from.0[1], fl.speed.0[1], fl.to.0[1], t));
            (d, vd) = ([x.0, y.0], [x.1, y.1]);
            (s, vs) = fl.spring.sample(fl.from.1, fl.speed.1, fl.to.1, t);
        }
        let (x, y) = (off[0] + f * (r.x0 + d[0]), off[1] + f * (r.y0 - self.origin_y + d[1]));
        (Rect::from_xywh(x, y, r.width() * f * s, r.height() * f * s), [f * vd[0], f * vd[1]], r.width() * f * vs)
    }

    /// Lay the pages out as `a` at `zoom`, keeping the content point drawn at `anchor` (view
    /// points) where it is, or at `scroll`, or with `page`'s top at the view's when given;
    /// `centre` puts the pages' middle across in the view's (`centre_across`) instead. The
    /// pages on screen, before or after, move from where they were drawn to their new places on
    /// `MOVE` (leaving it, `EXIT`), picked up mid-flight at the speed they had when the last change
    /// is still moving; Reduce Motion lands them at once (Rune does that for smoothed offsets and
    /// scales).
    #[allow(clippy::too_many_arguments)]
    pub fn rearrange(&mut self, a: Arrange, zoom: f32, anchor: [f32; 2], page: Option<usize>, scroll: Option<[f32; 2]>, centre: bool, viewport: [f32; 2], scale: f32) {
        if self.layout.is_empty() {
            return;
        }
        let now = Instant::now();
        let had_flips = self.flips_live();
        let vh = viewport[1] / self.pinch.min(1.0);
        let was = self.layout.range(self.scroll[1] - 1.0, self.scroll[1] + vh + 1.0);
        let camera = (self.offset.get(), self.pinch);
        let (off, f) = camera;
        let w = Point::new((anchor[0] - off[0]) / f, (anchor[1] - off[1]) / f + self.origin_y);
        let (at, pt) = self.layout.to_page(w);
        let next = Layout::arranged(self.layout.sizes.clone(), zoom.clamp(MIN_ZOOM, MAX_ZOOM), viewport, scale, a);
        let before = std::mem::replace(&mut self.layout, next);
        let nw = self.layout.to_view(at, pt);
        self.scroll = scroll.unwrap_or([nw.x - anchor[0], nw.y - anchor[1]]);
        if centre && scroll.is_none() {
            self.centre_across(viewport);
        }
        self.pinch_at = None;
        self.over = [0.0, 0.0];
        self.gesture = Gesture::Idle;
        if !a.grid() {
            self.current = None;
        }
        match page {
            Some(p) => self.go_to(p, None, viewport, scale),
            None => self.apply_scroll(viewport, scale),
        }
        // Each page on screen, before or after, starts where it was drawn (or, coming into view,
        // where it was off it) and goes to its new place (or, leaving the view, toward it).
        let vis = self.layout.range(self.scroll[1], self.scroll[1] + viewport[1]);
        let span = if was.start <= vis.end && vis.start <= was.end { was.start.min(vis.start)..was.end.max(vis.end) } else { vis.clone() };
        let flips: Vec<Flip> = span
            .clone()
            .map(|i| {
                let r = self.layout.page_rect(i);
                let place = [r.x0 - self.scroll[0], r.y0 - self.scroll[1]];
                let (o, v, vw) = self.drawn(&before, camera, i, had_flips, now);
                let s = if r.width() > 0.0 { o.width() / r.width() } else { 1.0 };
                let leaving = !vis.contains(&i);
                let ((start, s0), (end, s1)) = match (was.contains(&i), leaving) {
                    (false, _) => ((just_off([o.x0, o.y0], [r.width(), r.height()], viewport), 1.0), (place, 1.0)),
                    (true, true) => (([o.x0, o.y0], s), (just_off(place, [o.width(), o.height()], viewport), s)),
                    (true, false) => (([o.x0, o.y0], s), (place, 1.0)),
                };
                let from = ([start[0] - place[0], start[1] - place[1]], s0);
                let to = ([end[0] - place[0], end[1] - place[1]], s1);
                // Still moving from the last change: it goes on at the speed it had.
                let speed = if was.contains(&i) && r.width() > 0.0 { (v, vw / r.width()) } else { ([0.0, 0.0], 0.0) };
                let passing = leaving || !was.contains(&i);
                Flip { offset: Live::new(from.0), scale: Live::new(from.1), opacity: Live::new(1.0), spring: if leaving { EXIT } else { MOVE }, passing, leaving, from, to, speed, marks: Default::default(), released: Default::default() }
            })
            .collect();
        self.viewport = viewport;
        self.flips = flips;
        self.flip_first = span.start;
        self.flip_arm = 2;
        self.flip_at = None;
        self.flip_for = Some(self.flip_key());
    }

    fn flip_key(&self) -> FlipKey {
        FlipKey {
            scroll: [self.scroll[0].to_bits(), self.scroll[1].to_bits()],
            zoom: self.layout.zoom.to_bits(),
            size: [self.layout.width.to_bits(), self.layout.height.to_bits()],
            arrange: self.layout.arrange,
            pages: self.layout.len(),
            viewport: [self.viewport[0].to_bits(), self.viewport[1].to_bits()],
        }
    }

    /// Whether `self.flips` still belongs to the view's current scroll, layout and viewport.
    fn flips_live(&self) -> bool {
        !self.flips.is_empty() && self.flip_for == Some(self.flip_key())
    }

    fn flip_raw(&self, i: usize) -> Option<&Flip> {
        i.checked_sub(self.flip_first).and_then(|k| self.flips.get(k))
    }

    /// One poll after the view bound the flips: they go to rest. True while there's more to do.
    /// Drops stale flips immediately once the view has moved or laid out again.
    pub fn release_flips(&mut self) -> bool {
        if !self.flips_live() {
            if !self.flips.is_empty() {
                self.flips.clear();
                self.flip_for = None;
                self.flip_arm = 0;
                self.flip_at = None;
            }
            return false;
        }
        match self.flip_arm {
            0 => false,
            1 => {
                self.flip_arm = 0;
                self.flip_at = Some(Instant::now());
                for fl in &self.flips {
                    fl.offset.set_with_velocity(fl.to.0, fl.speed.0);
                    fl.scale.set_with_velocity(fl.to.1, fl.speed.1);
                    fl.opacity.set(1.0);
                    fl.released.store(true, std::sync::atomic::Ordering::Relaxed);
                    for m in fl.marks.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                        m.live.set_with_velocity(m.to, m.speed);
                    }
                }
                false
            }
            _ => {
                self.flip_arm -= 1;
                true
            }
        }
    }

    /// The flip binding page `i`, while it still belongs to the current view.
    pub fn flip(&self, i: usize) -> Option<&Flip> {
        self.flips_live().then(|| self.flip_raw(i)).flatten()
    }

    /// The pages to draw over `vis`: with those still moving off it, while they're beside it.
    pub fn with_flips(&self, vis: std::ops::Range<usize>) -> std::ops::Range<usize> {
        if !self.flips_live() {
            return vis;
        }
        let end = self.flip_first + self.flips.len();
        if end < vis.start || vis.end < self.flip_first {
            return vis;
        }
        vis.start.min(self.flip_first)..vis.end.max(end)
    }
}

/// Where a page of `size` at `at` (view points) is, moved no further off the view than just past
/// its edge, on each axis.
fn just_off(at: [f32; 2], size: [f32; 2], viewport: [f32; 2]) -> [f32; 2] {
    [at[0].clamp(-size[0] - GAP, viewport[0] + GAP), at[1].clamp(-size[1] - GAP, viewport[1] + GAP)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const VP: [f32; 2] = [1440.0, 800.0];
    const SCALE: f32 = 2.0;

    /// 24 pages of 794×496 pt with a 2382×1488 pt one (three times the size) as page 25, as
    /// G20 found it, laid out at fit width from the top.
    fn report() -> (Vec<Size>, View) {
        let mut sizes = vec![Size::new(794.0, 496.0); 25];
        sizes[24] = Size::new(2382.0, 1488.0);
        let mut v = View::new();
        (v.layout, v.scroll) = initial_view(Arc::new(sizes.clone()), Fit::Width, None, Arrange::default(), VP, SCALE);
        (v.placed, v.viewport) = (true, VP);
        v.apply_scroll(VP, SCALE);
        (sizes, v)
    }

    /// Page `i`'s rectangle in the view.
    fn shown(v: &View, i: usize) -> Rect {
        let r = v.layout.page_rect(i);
        Rect::from_xywh(r.x0 - v.scroll[0], r.y0 - v.scroll[1], r.width(), r.height())
    }

    fn centred(v: &View, i: usize) -> bool {
        let r = shown(v, i);
        ((r.x0 + r.x1) * 0.5 - VP[0] * 0.5).abs() < 1.0
    }

    /// Fit width fits the page in view, not the widest page in the document, and that page
    /// shows in the middle of the view though the wider one makes the content nearly three times
    /// as wide.
    #[test]
    fn fit_width_fits_the_page_in_view_not_the_widest() {
        let (sizes, v) = report();
        let z = (VP[0] - 2.0 * GAP) / 794.0;
        assert!((v.zoom() - z).abs() < 0.01, "{} (the widest page's fit is 0.59)", v.zoom());
        assert!(v.layout.width > 2.5 * VP[0], "{}", v.layout.width);
        assert!(centred(&v, 0), "{:?} scrolled {:?}", shown(&v, 0), v.scroll);
        // A long document opens on provisional sizes (all page 1's): the exact ones widen the
        // content and leave page 1 where it is, at the same zoom.
        let mut p = View::new();
        (p.layout, p.scroll) = initial_view(Arc::new(vec![sizes[0]; 25]), Fit::Width, None, Arrange::default(), VP, SCALE);
        (p.placed, p.viewport) = (true, VP);
        p.apply_scroll(VP, SCALE);
        let before = shown(&p, 0);
        p.set_sizes(Arc::new(sizes), VP, SCALE);
        assert_eq!((p.zoom(), shown(&p, 0)), (v.zoom(), before));
        // A phone's portrait pages with one turned page: page 1 fills the width.
        let mut phone = vec![Size::new(400.0, 800.0); 12];
        phone[5] = Size::new(800.0, 400.0);
        let (l, s) = initial_view(Arc::new(phone), Fit::Width, None, Arrange::default(), VP, SCALE);
        assert!((l.page_rect(0).width() - (VP[0] - 2.0 * GAP)).abs() < 2.0, "{:?}", l.page_rect(0));
        assert_eq!(s[0], ((l.width - VP[0]) * 0.5 * SCALE).round() / SCALE);
    }

    /// Scrolling through pages of other sizes never changes the zoom or jumps: the wide page
    /// overflows the view on both sides, the others stay in its middle.
    #[test]
    fn scrolling_past_a_wider_page_keeps_zoom_and_place() {
        let (_, mut v) = report();
        let (zoom, x) = (v.zoom(), v.scroll[0]);
        let end = ((v.layout.height - VP[1]) * SCALE).round() / SCALE;
        while v.scroll[1] < end {
            let y = v.scroll[1];
            v.pan([0.0, 100.0], false, VP, SCALE);
            assert_eq!((v.zoom(), v.scroll[0]), (zoom, x));
            assert_eq!(v.scroll[1], (y + 100.0).min(end));
        }
        let wide = shown(&v, 24);
        assert!(wide.x0 < 0.0 && wide.x1 > VP[0] && centred(&v, 24), "{wide:?}");
    }

    /// Cropping the page in view to a small box fits it as a close-up, whole and in the middle
    /// of the view; an edit elsewhere moves nothing; Undo brings the page's own fit back.
    #[test]
    fn a_crop_fits_a_close_up_and_undo_fits_back() {
        let (mut sizes, mut v) = report();
        v.go_to(24, None, VP, SCALE);
        let zoom = v.zoom();
        assert_eq!(v.current_page(VP), 24);
        // An annotation, or another page cropped: nothing on screen moves.
        let at = shown(&v, 24);
        v.relay(Arc::new(sizes.clone()), |p| p, VP, SCALE);
        assert_eq!((v.zoom(), shown(&v, 24)), (zoom, at));
        sizes[3] = Size::new(300.0, 200.0);
        v.relay(Arc::new(sizes.clone()), |p| p, VP, SCALE);
        assert_eq!((v.zoom(), shown(&v, 24)), (zoom, at));
        sizes[3] = Size::new(794.0, 496.0);
        v.relay(Arc::new(sizes.clone()), |p| p, VP, SCALE);
        // Page 25 cropped to the figure, 99×130 pt: fit width zooms past 4× while it all shows.
        let full = sizes[24];
        sizes[24] = Size::new(99.0, 130.0);
        v.relay(Arc::new(sizes.clone()), |p| p, VP, SCALE);
        let r = shown(&v, 24);
        assert!((v.zoom() - (VP[1] - 2.0 * GAP) / 130.0).abs() < 0.02, "{}", v.zoom());
        assert!(r.y0 >= 0.0 && r.y1 <= VP[1] && r.height() > VP[1] * 0.9 && centred(&v, 24), "{r:?}");
        // Undo: the page's own size and fit, its top at the view's.
        sizes[24] = full;
        v.relay(Arc::new(sizes), |p| p, VP, SCALE);
        let r = shown(&v, 24);
        assert!((v.zoom() - (VP[0] - 2.0 * GAP) / 2382.0).abs() < 0.01, "{}", v.zoom());
        assert!((r.y0 - GAP).abs() < 1.0 && centred(&v, 24) && r.x0 >= 0.0, "{r:?}");
    }

    /// Short landscape pages in a tall viewport must report page 0 at scroll 0 and advance to
    /// page 1 once page 0 scrolls halfway past the top, rather than opening on page 2.
    #[test]
    fn short_landscape_pages_start_on_page_1_at_top() {
        let tall_vp = [390.0, 900.0];
        let sizes = Arc::new(vec![Size::new(794.0, 496.0); 5]);
        let mut v = View {
            layout: Layout::new(sizes, 1.0, tall_vp, SCALE),
            placed: true,
            viewport: tall_vp,
            scroll: [0.0, 0.0],
            ..Default::default()
        };
        assert_eq!(v.current_page(tall_vp), 0, "fresh open at top must report page 1 (index 0)");
        let row_h = v.layout.row_bottoms[0] - v.layout.row_tops[0];
        v.scroll[1] = v.layout.row_tops[0] + row_h * 0.6;
        assert_eq!(v.current_page(tall_vp), 1, "scrolling past half of page 1 advances to page 2");
    }
}
