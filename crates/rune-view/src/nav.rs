//! Navigation history (Back and Forward) and per-page link cache for a PDF view.

use crate::layout::Arrange;
use crate::view::Fit;
use reader_core::{Document, LinkTarget, PageLink};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

/// Places kept to go back to.
const KEEP: usize = 100;

/// A view position: the page at its top-left corner and the point there (page space, past the
/// page's edges when the view starts beside it), the zoom and how it fits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub page: usize,
    pub at: [f32; 2],
    pub zoom: f32,
    pub fit: Fit,
    /// Pages per row (and whether the reader locked it) and the spread's options: going back
    /// from a page opened in the grid shows the grid, its ring on the page that was opened
    /// (`current`).
    pub arrange: Arrange,
    pub per_row_locked: bool,
    pub current: Option<usize>,
}

impl Spot {
    /// The same view, within a point on screen.
    pub fn near(&self, o: &Spot) -> bool {
        self.page == o.page
            && self.fit == o.fit
            && self.arrange == o.arrange
            && (self.zoom - o.zoom).abs() < 1e-3
            && (0..2).all(|i| ((self.at[i] - o.at[i]) * self.zoom).abs() < 1.0)
    }
}

#[derive(Default)]
pub struct History {
    back: VecDeque<Spot>,
    forward: Vec<Spot>,
    /// Where the last jump to a search hit landed: a jump to the next one from there continues
    /// the run.
    run: Option<Spot>,
}

impl History {
    /// About to jump away from `here`.
    pub fn push(&mut self, here: Spot) {
        self.forward.clear();
        self.run = None;
        if self.back.back().is_some_and(|b| b.near(&here)) {
            return;
        }
        if self.back.len() == KEEP {
            self.back.pop_front();
        }
        self.back.push_back(here);
    }

    /// Jumped from `here` to a search hit, landing at `now`: one place for a run of them.
    /// Returns whether `here` was kept.
    pub fn searched(&mut self, here: Spot, now: Spot) -> bool {
        let kept = !self.run.is_some_and(|r| r.near(&here));
        if kept {
            self.push(here);
        }
        self.run = Some(now);
        kept
    }

    pub fn back(&mut self, here: Spot) -> Option<Spot> {
        let to = self.back.pop_back()?;
        self.forward.push(here);
        self.run = None;
        Some(to)
    }

    pub fn forward(&mut self, here: Spot) -> Option<Spot> {
        let to = self.forward.pop()?;
        if self.back.len() == KEEP {
            self.back.pop_front();
        }
        self.back.push_back(here);
        self.run = None;
        Some(to)
    }

    /// Where Back and Forward would go now.
    pub fn ends(&self) -> impl Iterator<Item = &Spot> {
        self.back.back().into_iter().chain(self.forward.last())
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub fn clear(&mut self) {
        self.back.clear();
        self.forward.clear();
        self.run = None;
    }
}

/// A view's history, its pages' links (keyed by the document shown: an edit shows a new one) and
/// the link the pointer is over.
#[derive(Default)]
pub struct Nav {
    pub history: History,
    links: HashMap<(u64, usize), Rc<Vec<PageLink>>>,
    pub over_link: Option<LinkTarget>,
}

impl Nav {
    /// The document's layers changed: every page's links were read with the old state, so a
    /// hidden layer's links stop being clickable and a shown one's start at once.
    pub fn clear_links(&mut self) {
        self.links.clear();
        self.over_link = None;
    }

    /// How many pages' links are cached: a layer change clears them, a view that never read
    /// any has none.
    pub fn links_cached(&self) -> usize {
        self.links.len()
    }

    /// Links on `page` of `doc`, cached per `(doc.id(), page)`.
    pub fn links_for(&mut self, doc: &Document, page: usize) -> Rc<Vec<PageLink>> {
        let key = (doc.id(), page);
        if let Some(l) = self.links.get(&key) {
            return l.clone();
        }
        // Keep only the current document's links and bound the cache size across long grids.
        self.links.retain(|k, _| k.0 == key.0);
        if self.links.len() >= 64 {
            self.links.clear();
        }
        let l = Rc::new(doc.links(page));
        self.links.insert(key, l.clone());
        l
    }

    /// The link at page-space point `pt` on `page` of `doc`, if any.
    pub fn link_at_point(&mut self, doc: &Document, page: usize, pt: [f64; 2]) -> Option<PageLink> {
        self.links_for(doc, page)
            .iter()
            .find(|l| pt[0] >= l.rect[0] as f64 && pt[0] <= l.rect[2] as f64 && pt[1] >= l.rect[1] as f64 && pt[1] <= l.rect[3] as f64)
            .cloned()
    }
}