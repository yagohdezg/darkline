//! Where pages sit in the continuous vertical scroll at a zoom: pure math, no UI.

use reader_core::{Point, Rect, Size};
use std::ops::Range;
use std::sync::Arc;

/// Space between pages and around them, in view points at any zoom.
pub const GAP: f32 = 12.0;
pub const MIN_ZOOM: f32 = 0.1;
pub const MAX_ZOOM: f32 = 16.0;
/// Under each page of the grid, its number.
pub const LABEL: f32 = 18.0;

/// How the pages are set out: pages per row (1, a column; 2, a spread; 4 to 16, a grid), page 1
/// in the first row's second cell, as a book's cover (`cover`), and rows read right to left
/// (`r2l`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arrange {
    pub per_row: u8,
    pub cover: bool,
    pub r2l: bool,
}

impl Default for Arrange {
    fn default() -> Self {
        Self { per_row: 1, cover: false, r2l: false }
    }
}

impl Arrange {
    /// The steps, like the zoom levels of Photos' grid.
    pub const COUNTS: [u8; 5] = [1, 2, 4, 8, 16];

    pub fn grid(self) -> bool {
        self.per_row >= 4
    }
}

/// How many pages the first row holds before rows of `per_row`: one short of it for a cover,
/// so with an even count per row each pair of cells holds a spread (2-3, 4-5, ...).
fn first_row(a: Arrange, len: usize) -> usize {
    let n = a.per_row.max(1) as usize;
    if a.cover && n.is_multiple_of(2) { (n - 1).min(len) } else { 0 }
}

/// What a fit fills the view with for page `page` arranged as `a`: the page, or the largest of
/// its row's pages on each axis.
pub fn row_size(sizes: &[Size], a: Arrange, page: usize) -> Size {
    let (n, first) = (a.per_row.max(1) as usize, first_row(a, sizes.len()));
    let page = page.min(sizes.len().saturating_sub(1));
    let start = if page < first { 0 } else { first + (page - first) / n * n };
    let end = if page < first { first } else { (start + n).min(sizes.len()) };
    sizes.get(start..end).unwrap_or_default().iter().fold(Size::default(), |a, s| Size::new(a.w.max(s.w), a.h.max(s.h)))
}

/// The zoom at which `n` columns of pages `max_w` wide fill `width` (the grid's).
pub fn grid_zoom(max_w: f32, width: f32, n: usize) -> f32 {
    ((width - (n + 1) as f32 * GAP) / (n as f32 * max_w.max(1.0))).max(0.005)
}

#[derive(Clone, Default)]
pub struct Layout {
    pub zoom: f32,
    pub arrange: Arrange,
    /// The display scale it was laid out for.
    pub scale: f32,
    pub sizes: Arc<Vec<Size>>,
    pub tops: Vec<f32>,
    pub lefts: Vec<f32>,
    /// Each page's row, top to bottom (its label included): equal along a row, and never
    /// decreasing, so the pages in a band are found by binary search whatever the arrangement.
    pub row_tops: Vec<f32>,
    pub row_bottoms: Vec<f32>,
    /// The scrollable content's size in view points.
    pub width: f32,
    pub height: f32,
}

impl Layout {
    /// One column (`arranged` with the default).
    pub fn new(sizes: Arc<Vec<Size>>, zoom: f32, viewport: [f32; 2], scale: f32) -> Self {
        Self::arranged(sizes, zoom, viewport, scale, Arrange::default())
    }

    /// Pages in rows of `a.per_row`, centred in `viewport`, each edge on a device pixel at
    /// `scale`. An axis scrolls only where the pages overflow the view: the margins around them
    /// give way first (`GAP` once they overflow by twice that), and on an axis they fit they sit
    /// in the middle, as PDFKit's. A spread's pages meet at the spine, `GAP` apart; a grid's are
    /// centred in equal cells that fill the width (its `zoom` is the grid's own), each with its
    /// number under it.
    pub fn arranged(sizes: Arc<Vec<Size>>, zoom: f32, viewport: [f32; 2], scale: f32, a: Arrange) -> Self {
        let scale = scale.max(0.1);
        let snap = |v: f32| (v * scale).round() / scale;
        let n = a.per_row.max(1) as usize;
        let max_w = sizes.iter().map(|s| s.w).fold(0.0, f32::max);
        let zoom = if a.grid() { grid_zoom(max_w, viewport[0], n) } else { zoom };
        // Tiles render at a scale quantised to 1/256 (`TileKey::quantize`); a zoom on the same
        // grid draws them one device pixel per pixel, so nothing is resampled.
        let zoom = reader_core::TileKey::quantize(zoom * scale) as f32 / 256.0 / scale;
        let label = if a.grid() { LABEL } else { 0.0 };
        // A cover leaves the first cell empty (`first_row`), in a grid as in a spread.
        let cover = a.cover && n.is_multiple_of(2);
        // The rows as page ranges: one short first for a cover, then `n` at a time.
        let first = first_row(a, sizes.len());
        let rows = (first > 0).then_some(0..first).into_iter().chain((first..sizes.len()).step_by(n).map(|s| s..(s + n).min(sizes.len())));
        let row_h = |r: &Range<usize>| sizes[r.clone()].iter().map(|s| s.h).fold(0.0, f32::max) * zoom + label;
        let (cell, count) = (max_w * zoom, rows.clone().count());
        let row_w = n as f32 * cell + (n - 1) as f32 * GAP;
        let pages_h = rows.clone().map(|r| row_h(&r)).sum::<f32>() + GAP * count.saturating_sub(1) as f32;
        let margin = |pages: f32, view: f32| ((pages - view) * 0.5).clamp(0.0, GAP);
        let width = viewport[0].max(row_w + 2.0 * margin(row_w, viewport[0]));
        let height = viewport[1].max(pages_h + 2.0 * margin(pages_h, viewport[1]));
        let x0 = (width - row_w) * 0.5;
        let len = sizes.len();
        let (mut tops, mut lefts) = (Vec::with_capacity(len), Vec::with_capacity(len));
        let (mut row_tops, mut row_bottoms) = (Vec::with_capacity(len), Vec::with_capacity(len));
        let mut y = (height - pages_h) * 0.5;
        for r in rows {
            let (top, h) = (snap(y), row_h(&r));
            // The cover sits in the second cell, beside the spine.
            let skip = if cover && r.start == 0 { 1 } else { 0 };
            for (k, i) in r.clone().enumerate() {
                let (pw, ph) = (sizes[i].w * zoom, sizes[i].h * zoom);
                let slot = k + skip;
                let col = if a.r2l { n - 1 - slot } else { slot };
                let cx = x0 + col as f32 * (cell + GAP);
                let left = match n {
                    1 => (width - pw) * 0.5,
                    // A spread's pages meet at the spine.
                    2 if col == 0 => cx + cell - pw,
                    2 => cx,
                    _ => cx + (cell - pw) * 0.5,
                };
                let t = snap(top + (h - label - ph) * 0.5);
                tops.push(t);
                lefts.push(snap(left));
                row_tops.push(top);
                row_bottoms.push(top + h);
            }
            y = top + h + GAP;
        }
        Self { zoom, arrange: a, scale, sizes, tops, lefts, row_tops, row_bottoms, width, height }
    }

    pub fn len(&self) -> usize {
        self.tops.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tops.is_empty()
    }

    pub fn page_rect(&self, i: usize) -> Rect {
        let s = self.sizes[i];
        Rect::from_xywh(self.lefts[i], self.tops[i], s.w * self.zoom, s.h * self.zoom)
    }

    /// Pages whose rows intersect the band `y0..y1`.
    pub fn range(&self, y0: f32, y1: f32) -> Range<usize> {
        let first = self.row_bottoms.partition_point(|b| *b <= y0);
        let last = self.row_tops.partition_point(|t| *t < y1);
        first..last.max(first)
    }

    /// A page in the row at height `y` (its last), the nearer row in a gap.
    pub fn page_at(&self, y: f32) -> usize {
        if self.tops.is_empty() {
            return 0;
        }
        let i = self.row_tops.partition_point(|t| *t <= y).saturating_sub(1);
        if i + 1 < self.len() && y > (self.row_bottoms[i] + self.row_tops[i + 1]) * 0.5 { i + 1 } else { i }
    }

    /// The pages of `i`'s row.
    pub fn row_of(&self, i: usize) -> Range<usize> {
        let t = self.row_tops[i];
        self.row_tops.partition_point(|r| *r < t)..self.row_tops.partition_point(|r| *r <= t)
    }

    /// The page at content point `w`: in its row, the one nearest across.
    pub fn page_at_point(&self, w: Point) -> usize {
        let i = self.page_at(w.y);
        if self.arrange.per_row <= 1 || self.tops.is_empty() {
            return i;
        }
        let off = |j: &usize| {
            let (x0, x1) = (self.lefts[*j], self.lefts[*j] + self.sizes[*j].w * self.zoom);
            (x0 - w.x).max(w.x - x1).max(0.0)
        };
        self.row_of(i).min_by(|a, b| off(a).total_cmp(&off(b))).unwrap_or(i)
    }

    /// A content point as a page and a page-space point.
    pub fn to_page(&self, w: Point) -> (usize, Point) {
        let i = self.page_at_point(w);
        (i, Point::new((w.x - self.lefts[i]) / self.zoom, (w.y - self.tops[i]) / self.zoom))
    }

    pub fn to_view(&self, page: usize, p: Point) -> Point {
        Point::new(self.lefts[page] + p.x * self.zoom, self.tops[page] + p.y * self.zoom)
    }
}