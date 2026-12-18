//! Theme colours and presentation tokens for [`crate::PdfView`].
//!
//! Host Rune apps can start from [`PdfViewTheme::light`] or [`PdfViewTheme::dark`] and override
//! individual colours (accent, canvas background, scrollbars, highlights) to match their own
//! design system without depending on any specific shell kit.

use rune::Color;

/// Subtle drop shadow behind each paper page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageShadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
}

/// Visual tokens injected by the host Rune app into [`crate::PdfView`].
#[derive(Clone, Debug, PartialEq)]
pub struct PdfViewTheme {
    /// Background behind the pages when a document is open (the "desk" ground).
    pub canvas_bg: Color,
    /// Background when no document is loaded.
    pub empty_bg: Color,
    /// Paper fill behind each page (normally white).
    pub paper_bg: Color,
    /// Optional subtle hairline border around each page.
    pub page_border: Option<Color>,
    /// Optional drop shadow behind each page.
    pub page_shadow: Option<PageShadow>,
    /// Text selection highlight (drawn over paper).
    pub selection: Color,
    /// Search match highlight (drawn over paper).
    pub search_hit: Color,
    /// Active/current search match highlight (drawn over paper).
    pub search_current: Color,
    /// Overlay scrollbar thumb at rest.
    pub scrollbar: Color,
    /// Overlay scrollbar thumb while hovered or dragged.
    pub scrollbar_hot: Color,
    /// Thin outline around scrollbar thumbs so they read over light and dark paper.
    pub scrollbar_border: Color,
    /// Muted text (e.g., failed page label, inactive grid page numbers).
    pub muted_text: Color,
    /// Primary text (e.g., active grid page number).
    pub primary_text: Color,
    /// Keyboard focus ring / active page outline.
    pub focus_ring: Color,
    /// Accent colour (e.g., current search hit ring in grid view).
    pub accent: Color,
    /// Optional font used for status/fallback text inside the viewer.
    pub ui_font: Option<rune::TextStyle>,
    /// Label shown on a page that failed to render.
    pub page_failed_label: String,
}

impl Default for PdfViewTheme {
    fn default() -> Self {
        Self::light()
    }
}

impl PdfViewTheme {
    /// Clean light appearance with neutral desk ground and high-contrast highlights.
    pub fn light() -> Self {
        let accent = Color::srgb(0x0d9488);
        let amber = Color::srgb(0xf59e0b);
        let ember = Color::srgb(0xea580c);
        Self {
            canvas_bg: Color::srgb(0xe9ebee),
            empty_bg: Color::srgb(0xf5f6f8),
            paper_bg: Color::WHITE,
            page_border: Some(Color::BLACK.alpha(0.08)),
            page_shadow: Some(PageShadow { x: 0.0, y: 2.0, blur: 10.0, spread: 0.0, color: Color::BLACK.alpha(0.10) }),
            selection: accent.alpha(0.28),
            search_hit: amber.alpha(0.40),
            search_current: ember.alpha(0.45),
            scrollbar: Color::srgb(0x40454d).alpha(0.55),
            scrollbar_hot: Color::srgb(0x333840).alpha(0.85),
            scrollbar_border: Color::WHITE.alpha(0.50),
            muted_text: Color::srgb(0x646973),
            primary_text: Color::srgb(0x18191c),
            focus_ring: accent,
            accent,
            ui_font: None,
            page_failed_label: "Page failed to render".to_string(),
        }
    }

    /// Clean dark appearance with a dark desk ground and white paper.
    pub fn dark() -> Self {
        let accent = Color::srgb(0x2dd4bf);
        let light_accent = Color::srgb(0x0d9488);
        let amber = Color::srgb(0xf59e0b);
        let ember = Color::srgb(0xea580c);
        Self {
            canvas_bg: Color::srgb(0x141518),
            empty_bg: Color::srgb(0x141518),
            paper_bg: Color::WHITE,
            page_border: Some(Color::WHITE.alpha(0.08)),
            page_shadow: Some(PageShadow { x: 0.0, y: 3.0, blur: 14.0, spread: 0.0, color: Color::BLACK.alpha(0.42) }),
            selection: light_accent.alpha(0.28),
            search_hit: amber.alpha(0.40),
            search_current: ember.alpha(0.45),
            scrollbar: Color::srgb(0xbec4d1).alpha(0.50),
            scrollbar_hot: Color::srgb(0xd8dde6).alpha(0.85),
            scrollbar_border: Color::srgb(0x141518).alpha(0.50),
            muted_text: Color::srgb(0x9aa0ab),
            primary_text: Color::srgb(0xeef0f4),
            focus_ring: accent,
            accent,
            ui_font: None,
            page_failed_label: "Page failed to render".to_string(),
        }
    }

    /// Convenience constructor matching the system appearance.
    pub fn for_appearance(dark: bool) -> Self {
        if dark { Self::dark() } else { Self::light() }
    }

    /// Override the accent and selection colours.
    pub fn with_accent(mut self, accent: Color) -> Self {
        self.accent = accent;
        self.focus_ring = accent;
        self.selection = accent.alpha(0.28);
        self
    }

    /// Override the canvas background colour behind pages.
    pub fn with_canvas_bg(mut self, color: Color) -> Self {
        self.canvas_bg = color;
        self
    }

    /// Override the label shown when a page fails to render.
    pub fn with_page_failed_label(mut self, label: impl Into<String>) -> Self {
        self.page_failed_label = label.into();
        self
    }
}