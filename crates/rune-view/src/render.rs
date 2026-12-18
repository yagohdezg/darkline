//! Shared Rune element builders for PDF pages and overlay scrollbars, used directly by both
//! [`crate::PdfView`] and host applications such as the desktop reader.

use crate::theme::PdfViewTheme;
use crate::tiles::{Shown, preview_key};
use crate::view::{BAR_W, BAR_W_HOT, Search, View};
use reader_core::{Document, PageRenderer, Rect, TileKey, TileKind};
use rune::{Color, El, Spring, el};
use std::collections::HashMap;

/// Place an element at an absolute rectangle inside its parent.
pub fn place(e: El, r: Rect) -> El {
    e.absolute(r.x0, r.y0).size(r.width(), r.height())
}

/// Scale a PDF page-space rectangle to view points at `zoom`.
pub fn scale_rect(r: &Rect, z: f32) -> Rect {
    Rect::new(r.x0 * z, r.y0 * z, r.x1 * z, r.y1 * z)
}

/// Draw a [`Shown`] tile or preview as pixels or a solid fill.
pub fn show(e: El, s: &Shown) -> El {
    match &s.px {
        Some(px) => e.pixels(px),
        None => e.fill(s.solid),
    }
}

/// One bitmap tile placed on its page at the current zoom.
pub fn bitmap(key: &TileKey, s: &Shown, zoom: f32) -> El {
    let k = zoom / key.scale();
    // Layer generation is part of the key so new tiles paint over old ones during layer toggles.
    let name = match key.kind {
        TileKind::Tile { col, row } => format!("t{}-{col}-{row}-{}", key.scale_q, key.layers),
        TileKind::Preview => "preview".into(),
    };
    show(el().key(name).absolute(s.x as f32 * k, s.y as f32 * k).size(s.w as f32 * k, s.h as f32 * k), s)
}

/// Apply [`PdfViewTheme`] paper border and drop shadow to a page element.
pub fn apply_theme_elevation(mut e: El, theme: &PdfViewTheme) -> El {
    if let Some(border) = theme.page_border {
        e = e.border(1.0, border);
    }
    if let Some(shadow) = theme.page_shadow {
        e = e.shadow(shadow.y, shadow.blur, shadow.color);
    }
    e
}

/// Borrowed inputs for rendering one page element.
pub struct PageLayer<'a> {
    pub doc: Option<&'a Document>,
    pub view: &'a View,
    pub page: usize,
    pub scale: f32,
    pub tiles: &'a HashMap<TileKey, Shown>,
    pub renderer: &'a PageRenderer,
    pub gpu: Option<&'a crate::gpu::Scenes>,
    pub search: &'a Search,
    pub theme: &'a PdfViewTheme,
}

/// Render page `ctx.page` with paper background, layout flip animation, preview/failed fallback,
/// sorted CPU tiles, optional GPU effect slot, search hit highlights, and text selection.
///
/// Host apps can customize the page container's elevation (`decorate_root`) and inject page-local
/// overlays before (`before_highlights`) and after (`after_highlights`) search/selection highlights
/// without duplicating page rendering logic.
pub fn page_el(
    ctx: &PageLayer<'_>,
    decorate_root: impl FnOnce(El) -> El,
    before_highlights: impl FnOnce(El) -> El,
    after_highlights: impl FnOnce(El) -> El,
) -> El {
    let v = ctx.view;
    let l = &v.layout;
    let i = ctx.page;
    let r = l.page_rect(i);
    let z = l.zoom;
    let grid = l.arrange.grid();
    let mut e = decorate_root(el().key(format!("page-{i}")).absolute(r.x0, r.y0 - v.origin_y).size(r.width(), r.height()).fill(ctx.theme.paper_bg));
    // Moving to a new layout: from where it was drawn, on the render thread.
    if let Some(f) = v.flip(i) {
        e = e.origin(0.0, 0.0).live_offset(f.offset.smooth(f.spring)).live_scale(f.scale.smooth(f.spring)).live_opacity(f.opacity.smooth(f.spring));
    }
    let Some(doc) = ctx.doc else { return e };
    let id = doc.id();
    let generation = doc.layer_generation();
    let pk = preview_key(l, id, i, generation);
    let preview = ctx.tiles.get(&pk).or_else(|| {
        ctx.tiles
            .iter()
            .filter(|(k, _)| k.doc == id && k.page as usize == i && k.kind == TileKind::Preview)
            .max_by_key(|(k, _)| (k.layers, k.scale_q))
            .map(|(_, s)| s)
    });
    if let Some(s) = preview {
        e = e.child(show(el().absolute(0.0, 0.0).size(r.width(), r.height()), s));
    } else if ctx.renderer.failed(&pk) {
        let mut msg = rune::text(ctx.theme.page_failed_label.clone()).color(ctx.theme.muted_text);
        if let Some(font) = ctx.theme.ui_font {
            msg = msg.font(font);
        }
        e = e.child(el().key("failed").absolute(0.0, 0.0).size(r.width(), r.height()).center().child(msg));
    }
    // A page leaving the view goes on its preview: no tiles or GPU scene for its way off.
    if v.flip(i).is_some_and(|f| f.leaving) {
        return e;
    }
    let current_q = TileKey::quantize(z * ctx.scale);
    let mut tiles: Vec<(&TileKey, &Shown)> = if grid {
        Vec::new()
    } else {
        ctx.tiles.iter().filter(|(k, _)| k.doc == id && k.page as usize == i && matches!(k.kind, TileKind::Tile { .. })).collect()
    };
    tiles.sort_by_key(|(k, _)| {
        (k.layers == generation, k.scale_q == current_q, match k.kind {
            TileKind::Tile { col, row } => (row, col),
            TileKind::Preview => (0, 0),
        })
    });
    for (k, s) in tiles {
        e = e.child(bitmap(k, s, z));
    }
    // The GPU draws the page here once its scene is ready (over the preview); not in the grid.
    if !grid
        && let Some(g) = ctx.gpu
        && g.has(id, i)
    {
        e = e.child(crate::gpu::effect(id, i).key("gpu").absolute(0.0, 0.0).size(r.width(), r.height()));
    }
    e = before_highlights(e);
    // Search hits, then text selection.
    for (n, h) in ctx.search.hits_on(i).iter().enumerate() {
        let color = if ctx.search.current == Some((i, n)) { ctx.theme.search_current } else { ctx.theme.search_hit };
        for rect in &h.rects {
            e = e.child(place(el(), scale_rect(rect, z).inflate(1.0, 1.0)).fill(color).radius(2.0));
        }
    }
    if let Some(sel) = &v.selection
        && let Ok(tp) = doc.text_page(i)
        && let Some(range) = sel.page_range(i, tp.chars.len())
    {
        for rect in tp.range_rects(range) {
            e = e.child(place(el(), scale_rect(&rect, z)).fill(ctx.theme.selection));
        }
    }
    after_highlights(e)
}

/// Overlay scroll bars for `v`, driven by `v.bars` and `v.bars_shown` live values.
pub fn scroll_bars_el(v: &View, theme: &PdfViewTheme) -> El {
    let always = !rune::system_scroll_bars().is_overlay(rune::system_scroller_overlay());
    let thumb = |i: usize| {
        let a = 1 - i;
        let hot = v.bar_hover == Some(a) || v.bar_press.is_some_and(|(p, _)| p == a);
        let (w, fill) = if hot { (BAR_W_HOT, theme.scrollbar_hot) } else { (BAR_W, theme.scrollbar) };
        let e = el().key(if i == 0 { "bar-y" } else { "bar-x" }).absolute(0.0, 0.0).live_rect(&v.bars[i]).radius(w * 0.5).fill(fill).border(1.0, theme.scrollbar_border);
        if always { e } else { e.live_opacity(v.bars_shown.smooth(Spring::new(0.2, 0.0))) }
    };
    el().key("bars").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(thumb(0)).child(thumb(1))
}

/// Optional grid page number and focus/search rings for standalone grid mode.
pub fn grid_marks_el(v: &View, search: &Search, i: usize, r: Rect, theme: &PdfViewTheme, e: El) -> El {
    let current = v.vis.current == i;
    let hit = search.current.is_some_and(|(p, _)| p == i);
    let mut txt = rune::text((i + 1).to_string()).color(if current { theme.primary_text } else { theme.muted_text });
    if let Some(font) = theme.ui_font {
        txt = txt.font(font);
    }
    let label = rune::row().absolute(-6.0, r.height() + 3.0).w(r.width() + 12.0).justify_center().child(txt);
    let mut e = e.child(label);
    if hit || current {
        e = e.child(el().absolute(-4.0, -4.0).size(r.width() + 8.0, r.height() + 8.0).radius(4.0).border(2.0, if hit { theme.accent } else { theme.focus_ring }));
    }
    e
}

/// Default empty-state surface colour for a viewport with or without a document.
pub fn viewport_bg(has_doc: bool, theme: &PdfViewTheme) -> Color {
    if has_doc { theme.canvas_bg } else { theme.empty_bg }
}