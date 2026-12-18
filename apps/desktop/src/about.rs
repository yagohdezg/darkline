//! About (the app menu's first item on macOS, the ≡ menu's File elsewhere): a card over the
//! window with the app's icon, the name, the version and the commit it was built from, Copy
//! Version, links, and the maker's wordmark at the foot. Nothing is read or decoded until it opens;
//! Esc, ⌘W, × or a click outside close it.

use crate::app::App;
use crate::brand;
use reader_i18n::t;
use rune::{Color, Cursor, El, Icon, Pixels, ScrollSpec, TextStyle, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, ScrollBar};
use rune_theme_opencode::icons as ic;
use std::sync::{Mutex, OnceLock};

#[derive(Default)]
pub struct About {
    pub open: bool,
    /// Acknowledgements, in place of the card's front.
    credits: bool,
    /// Copy version says "Copied" until then, on the window's clock.
    copied_until: Option<f64>,
    /// Counts the openings: the card's key.
    shown: u32,
}

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Anomaly's wordmark (its press kit's), drawn as vector paths in the text colour.
const WORDMARK: &str = include_str!("../assets/about/anomaly-wordmark.svg");
/// build.rs: name, version and licence of every third-party crate in this build, a crate a line.
const CRATES: &str = include_str!(concat!(env!("OUT_DIR"), "/acknowledgements.tsv"));
/// The app icon at 512 px (`assets/icon`), glossy: sharp at 112 points on a 2× screen. The
/// browser fetches it beside the page instead of carrying it in app_bg.wasm (`load_icon`).
#[cfg(not(target_arch = "wasm32"))]
const ICON_512: &[u8] = include_bytes!("../assets/icon/png/icon-512.png");
/// 520 high: the version's three lines (`version`) and, under Copy version, the room the
/// card had when they were one.
const SIZE: (f32, f32) = (360.0, 520.0);
/// Seconds "Copied" stays before the button says Copy version again.
const COPIED_FOR: f64 = 2.0;

pub fn open(s: &mut App, tx: &mut Tx) {
    tx.animated();
    #[cfg(target_arch = "wasm32")]
    load_icon();
    let a = &mut s.about;
    a.open = true;
    a.credits = false;
    a.copied_until = None;
    a.shown += 1;
}

pub fn close(s: &mut App) {
    s.about.open = false;
}

/// The menu item's title, "About Darkline", in the current language.
pub fn title() -> &'static str {
    static TITLES: Mutex<Vec<(reader_i18n::Language, &'static str)>> = Mutex::new(Vec::new());
    let lang = reader_i18n::Language::current();
    let mut titles = TITLES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, title)) = titles.iter().find(|(l, _)| *l == lang) {
        return title;
    }
    // One per language the app is shown in, at most fifteen.
    let title: &'static str = Box::leak(t::about_app(brand::NAME).into_boxed_str());
    titles.push((lang, title));
    title
}

/// What Copy Version puts on the clipboard, for a bug report.
fn report() -> String {
    format!("{} {VERSION} ({} {}), {} {}", brand::NAME, reader_log::COMMIT, reader_log::COMMIT_DATE, std::env::consts::OS, std::env::consts::ARCH)
}

/// The crates besides hayro's, vello's and Rune's own, for "and N other open-source crates".
fn others() -> usize {
    let family = |n: &str| n.starts_with("hayro") || n.starts_with("vello") || n == "rune" || n.starts_with("rune-") || n.starts_with("rune_");
    CRATES.lines().filter(|l| !family(l.split('\t').next().unwrap_or(""))).count()
}

/// A PNG as its RGBA pixels (nothing set when it doesn't decode).
fn decode_icon(bytes: &[u8]) -> Pixels {
    let px = Pixels::new();
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    if let Ok(mut r) = dec.read_info()
        && let Some(size) = r.output_buffer_size()
    {
        let mut buf = vec![0; size];
        if let Ok(info) = r.next_frame(&mut buf)
            && info.color_type == png::ColorType::Rgba
        {
            buf.truncate(info.buffer_size());
            px.set(info.width, info.height, buf);
        }
    }
    px
}

/// Native: the icon's pixels, decoded the first time About shows.
#[cfg(not(target_arch = "wasm32"))]
fn icon_pixels() -> &'static Pixels {
    static PIXELS: OnceLock<Pixels> = OnceLock::new();
    PIXELS.get_or_init(|| decode_icon(ICON_512))
}

/// The browser: the icon's pixels once its fetch lands; empty (nothing drawn) until then.
#[cfg(target_arch = "wasm32")]
static ICON_PIXELS: OnceLock<Pixels> = OnceLock::new();

#[cfg(target_arch = "wasm32")]
fn icon_pixels() -> &'static Pixels {
    static EMPTY: OnceLock<Pixels> = OnceLock::new();
    ICON_PIXELS.get().unwrap_or_else(|| EMPTY.get_or_init(Pixels::new))
}

/// The browser: `scripts/web.sh` puts `icon-512.png` beside the page (the service worker caches
/// it), so About fetches it once, the first time it opens, rather than carry 151 KB in
/// app_bg.wasm. A failed fetch leaves the tile empty, and nothing else changes.
#[cfg(target_arch = "wasm32")]
fn load_icon() {
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STARTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    wasm_bindgen_futures::spawn_local(async {
        if let Some(bytes) = crate::web_assets::fetch_bytes("icon-512.png").await {
            let _ = ICON_PIXELS.set(decode_icon(&bytes));
            crate::boot::wake();
        }
    });
}

/// The app icon, its tile `size` points square.
fn mark(size: f32) -> El {
    // The tile spans 100..924 of the icon's 1024: the drawing's own margin is the card's.
    let full = size * 1024.0 / 824.0;
    let inset = (full - size) / 2.0;
    el().key("icon").size(size, size).role("img").label(t::about_icon(brand::NAME)).child(el().absolute(-inset, -inset).size(full, full).pixels(icon_pixels()).a11y_hidden())
}

/// The wordmark as an icon: its paths in the current colour, on a square view as wide as the art,
/// which fills its top (1639 × 719), so an icon `w` wide draws it `w` × 0.439 at its top.
pub(crate) fn wordmark() -> &'static Icon {
    static ICON: OnceLock<Icon> = OnceLock::new();
    ICON.get_or_init(|| {
        let inner = WORDMARK.split_once('>').map_or("", |(_, rest)| rest).rsplit_once("</svg>").map_or("", |(body, _)| body);
        Icon { name: "anomaly-wordmark", view: 1639.0, body: Box::leak(inner.replace("fill=\"white\"", "fill=\"currentColor\"").into_boxed_str()) }
    })
}

/// The maker's wordmark, `w` wide, in `color`; it links to the maker.
fn maker(w: f32, color: Color) -> El {
    el().key("maker")
        .size(w, (w * 719.0 / 1639.0).ceil())
        .role("link")
        .label(brand::MAKER)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .on_press(|_: &mut App, tx: &mut Tx| {
            let _ = tx.open_url(brand::MAKER_URL);
        })
        .child(rune::icon(wordmark(), w).color(color).absolute(0.0, 0.0).a11y_hidden())
}

fn display(k: &Kit, size: f32) -> TextStyle {
    TextStyle { size, weight: 650.0, tracking: -0.02 * size, ..k.ty.ui_medium }.lh(size * 1.15)
}

/// The card's links and Back, as Rune's ghost buttons: a subtle rounded fill under the pointer,
/// deeper while pressed, and the kit's ring for keyboard focus. The words keep their colour.
fn ghost(k: &Kit, e: El) -> El {
    k.interactive(e.px(6.0).py(3.0).radius(k.radius.md).cursor(Cursor::Pointer).focusable(true).focus_ring(2.0, 2.0, k.c.border_focus))
}

/// A link, ↗ when it leaves the app.
fn link(k: &Kit, key: &str, label: &str, out: bool, press: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    let r = row().key(key.to_string()).gap(3.0).center_y().role("link").label(label.to_string()).on_press(press).child(text(label.to_string()).font(k.ty.small_medium).color(k.c.text_muted));
    // Narrower than Back: the four keep to one line in English.
    ghost(k, r.children(out.then(|| rune::icon(&ic::ARROW_UP_RIGHT, 12.0).color(k.c.icon_faint)))).px(4.0)
}

/// Licence, Acknowledgements and "Built on …": the card on its credits (opened, from Settings).
fn show_credits(s: &mut App) {
    if !s.about.open {
        s.about.open = true;
        s.about.shown += 1;
    }
    s.about.credits = true;
}

/// Website · Source · Licence · Acknowledgements, wrapping in a long language, each after the
/// first keeping its dot.
fn links(k: &Kit) -> El {
    let credits = |s: &mut App, _: &mut Tx| show_credits(s);
    let all = [
        link(k, "website", t::about_website(), true, |_, tx| {
            let _ = tx.open_url(brand::WEBSITE);
        }),
        link(k, "source", t::about_source(), true, |_, tx| {
            let _ = tx.open_url(brand::SOURCE);
        }),
        link(k, "licence", t::about_licence(), false, credits),
        link(k, "acknowledgements", t::about_acknowledgements(), false, credits),
    ];
    let dot = || text("·").font(k.ty.small).color(k.c.text_faint);
    // With the links' padding, 8 points from each word to a dot.
    row().max_w(SIZE.0 - 32.0).flex_wrap().justify_center().gap(4.0).children(all.into_iter().enumerate().map(|(i, l)| if i == 0 { l } else { row().gap(4.0).center_y().child(dot()).child(l) }))
}

fn copy_button(s: &App, k: &Kit) -> El {
    Button::new(if s.about.copied_until.is_some() { t::about_copied() } else { t::about_copy_version() })
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .on_press(|s: &mut App, tx: &mut Tx| {
            tx.copy(report());
            // Pressed again, it counts from now.
            s.about.copied_until = Some(tx.clock() + COPIED_FOR);
            tx.wake_after(std::time::Duration::from_secs_f64(COPIED_FOR));
        })
        .build(k)
        .key("copy-version")
        .preserve_focus_on_press(true)
}

/// "Copied" back to Copy version once its time is up (at once, no fade); true when it changed.
pub fn poll(s: &mut App, now: f64, tx: &mut Tx) -> bool {
    let Some(until) = s.about.copied_until else { return false };
    if now < until {
        // An earlier wake (a press since restarted the time): wait for the rest.
        tx.wake_after(std::time::Duration::from_secs_f64(until - now));
        return false;
    }
    s.about.copied_until = None;
    true
}

/// "Version 0.1.0", then the commit and the day it was made, each on a line of its own (when the
/// build knows them): selectable, for whoever would rather copy a part.
fn version(k: &Kit) -> El {
    let lines = [t::about_version(VERSION), reader_log::COMMIT.to_string(), reader_log::COMMIT_DATE.to_string()];
    let line = |l: String| text(l).font(k.ty.mono).color(k.c.text_faint).selectable(true);
    col().key("version").items_center().gap(2.0).children(lines.into_iter().filter(|l| !l.is_empty()).map(line))
}

/// "Built on hayro, vello, Rune and 521 other open-source crates.", opening Acknowledgements.
fn built_on(k: &Kit) -> El {
    let words = text(t::about_built_on(others() as u64)).font(k.ty.small).color(k.c.text_faint).wrap().align(rune::Align::Center).max_w(SIZE.0 - 12.0);
    ghost(k, words.role("link").on_press(show_credits).key("built-on"))
}

// The card's front and Settings' About page are made of the same three pieces, so they can't
// drift apart: `head`, `sources` and `foot`.

/// The icon (`icon` points), the name and tagline, the version and Copy version.
fn head(s: &App, k: &Kit, icon: f32) -> El {
    let c = &k.c;
    col()
        .items_center()
        .child(mark(icon))
        .child(text(brand::NAME).font(display(k, 28.0)).color(c.text_strong).mt(22.0))
        .child(text(t::about_tagline()).font(k.ty.ui).color(c.text_muted).wrap().align(rune::Align::Center).max_w(SIZE.0 - 48.0).mt(4.0))
        .child(version(k).mt(18.0))
        .child(copy_button(s, k).mt(14.0))
}

/// What it's built on, then the links.
fn sources(k: &Kit) -> El {
    col().items_center().children((!CRATES.is_empty()).then(|| built_on(k).mb(14.0))).child(links(k))
}

/// The maker's wordmark, on its own.
fn foot(k: &Kit) -> El {
    row().h(64.0).center_y().child(maker(104.0, k.c.text_strong))
}

fn front(s: &App, k: &Kit) -> El {
    col()
        .size(SIZE.0, SIZE.1)
        .items_center()
        .pt(40.0)
        .child(head(s, k, 112.0))
        .child(el().grow(1.0))
        .child(sources(k))
        .child(el().w_full().h(1.0).fill(k.c.border_muted).mt(20.0))
        .child(foot(k))
}

/// Settings' About page: the card's front, unboxed and centred in the page's column, as Rune's
/// Settings pages lay out their About.
pub(crate) fn page(s: &App, k: &Kit) -> El {
    col()
        .key("settings-about")
        .w_full()
        .items_center()
        .pt(24.0)
        .gap(36.0)
        .child(head(s, k, 112.0))
        .child(sources(k))
        .child(col().items_center().child(el().w(SIZE.0 - 32.0).h(1.0).fill(k.c.border_muted)).child(foot(k)))
}

/// The licence and the crates it's built with, all of them listed.
fn credits(k: &Kit) -> El {
    let c = &k.c;
    static LIST: OnceLock<(String, usize)> = OnceLock::new();
    let (list, n) = LIST.get_or_init(|| {
        let rows: Vec<String> = CRATES
            .lines()
            .filter_map(|l| {
                let mut f = l.split('\t');
                Some(format!("{} {}  {}", f.next()?, f.next()?, f.next()?))
            })
            .collect();
        (rows.join("\n"), rows.len())
    });
    let back = row()
        .key("about-back")
        .gap(4.0)
        .center_y()
        .self_start()
        .ml(-6.0)
        .role("button")
        .label(t::about_back())
        .on_press(|s: &mut App| s.about.credits = false)
        .child(rune::icon(&ic::CHEVRON_LEFT, 14.0).color(c.icon_muted))
        .child(text(t::about_back()).font(k.ty.small_medium).color(c.text_muted));
    let back = ghost(k, back);
    col()
        .size(SIZE.0, SIZE.1)
        .padding(24.0)
        .gap(10.0)
        .child(back)
        .child(text(t::about_acknowledgements()).font(display(k, 20.0)).color(c.text_strong).mt(6.0))
        .child(text(t::about_licence_text(brand::NAME)).font(k.ty.ui).color(c.text_muted).wrap().w_full())
        .child(text(t::about_crates(*n as u64)).font(k.ty.ui).color(c.text_base).wrap().w_full())
        .child(col().w_full().grow(1.0).min_h(0.0).radius(8.0).fill(c.layer_02).padding(12.0).scroll(ScrollSpec::default()).child(text(list.clone()).font(TextStyle { size: 11.0, ..k.ty.mono }.lh(16.0)).color(c.text_muted).selectable(true).wrap().w_full()).scroll_bar(k))
}

/// The card, over the window's other layers.
pub fn dialog(s: &App, k: &Kit, layer: &mut Vec<El>) {
    if !s.about.open {
        return;
    }
    // The front and the credits swap at once, as wholes: no crossfade (DESIGN.md).
    let body = if s.about.credits { credits(k).key("about-credits-face") } else { front(s, k).key("about-front-face") }.transition(rune::Transition::none());
    let close_button = IconButton::new(k.glyph.close).variant(IconButtonVariant::Ghost).control_size(ControlSize::Regular).label(t::close()).on_press(close).build(k).key("about-close").preserve_focus_on_press(true);
    let card = el()
        .key(format!("about-{}", s.about.shown))
        .role("dialog")
        .label(title())
        .size(SIZE.0, SIZE.1)
        .radius(14.0)
        .clip_rounded(14.0)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(body)
        .child(el().absolute(SIZE.0 - 36.0, 10.0).child(close_button))
        .modal(true, close);
    layer.push(el().key("about-scrim").absolute(0.0, 0.0).w_full().h_full().fill(k.c.scrim).a11y_hidden());
    layer.push(col().key("about-layer").absolute(0.0, 0.0).w_full().h_full().center().child(k.elevate(card, &k.elevation.overlay)));
}
