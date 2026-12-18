//! Minimal standalone Rune app embedding [`reader_rune_view::PdfView`].
//!
//! Run with:
//!   cargo run -p reader-rune-view --example embed -- path/to/file.pdf

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use reader_rune_view::{Fit, PdfCompositor, PdfView, PdfViewEvent, PdfViewTheme};
    use rune::{AppSpec, Cx, El, Tx, col, row, text};

    struct HostApp {
        pdf: PdfView,
        dark: bool,
        status: String,
    }

    fn init() -> HostApp {
        let mut pdf = PdfView::new();
        let status = match std::env::args().nth(1) {
            Some(path) => match pdf.open_path(&path, None) {
                Ok(()) => format!("Opened {path} ({} pages)", pdf.page_count()),
                Err(e) => format!("Failed to open {path}: {e}"),
            },
            None => "Pass a PDF path as the first argument".into(),
        };
        HostApp { pdf, dark: false, status }
    }

    fn render(app: &HostApp, _cx: &mut Cx<HostApp>) -> El {
        let theme = PdfViewTheme::for_appearance(app.dark);
        let bar = row()
            .h(36.0)
            .w_full()
            .gap(12.0)
            .padding(8.0)
            .fill(theme.empty_bg)
            .child(text(format!("Page {}/{}  {:.0}%  {}", app.pdf.current_page() + 1, app.pdf.page_count().max(1), app.pdf.zoom() * 100.0, app.status)).color(theme.primary_text));

        let viewer = reader_rune_view::view(app, |s: &HostApp| &s.pdf, |s: &mut HostApp| &mut s.pdf)
            .key("embedded-pdf")
            .theme(&theme)
            .on_event(|s: &mut HostApp, ev: PdfViewEvent, _tx: &mut Tx| match ev {
                PdfViewEvent::PageChanged { page, page_count } => s.status = format!("Page {}/{page_count}", page + 1),
                PdfViewEvent::ZoomChanged { zoom, fit } => s.status = format!("Zoom {:.0}% ({fit:?})", zoom * 100.0),
                PdfViewEvent::LinkClicked { target, .. } => s.status = format!("Link: {target:?}"),
                _ => {}
            })
            .build();

        col().w_full().h_full().child(bar).child(viewer)
    }

    let spec = AppSpec {
        setup: Some(|s: &mut HostApp, waker| {
            s.pdf.set_fit(Fit::Width);
            s.pdf.setup(waker);
        }),
        poll: Some(|s: &mut HostApp, _now, tx: &mut Tx| s.pdf.poll(tx)),
        ..AppSpec::new("Embedded PDF Viewer", (960.0, 720.0), init, render)
    };

    rune::App::new(spec).compositor(PdfCompositor::new(|s: &HostApp| &s.pdf)).run();
    reader_rune_view::gpu::settle();
}