//! inoda-desktop: the desktop test shell for the inodA engine.
//!
//! Task 0.4 built the minifb window (240x320 logical pixels at 2x scale) with
//! shell-level chrome — a loading indicator and an offline/error page drawn
//! with an embedded 5x7 bitmap font, deliberately not the engine's text stack,
//! so chrome renders with no page, no provisioned fonts, and nothing laid out.
//!
//! Task 0.6 wires the end-to-end pipeline: `inoda-desktop <file>` runs
//! file -> parse -> discover -> deliver (settle) -> style -> layout -> draw ->
//! present through the engine and the tiny-skia backend. Load failure falls
//! back to the offline chrome. Since task 1.26 the shell fetches external
//! `<link rel=stylesheet>` CSS, `<script src>`, and `<img src>` through the
//! engine's asynchronous ResourceLoader over local fixture paths (relative
//! URLs only; anything it cannot resolve completes as a failure), and
//! rendering waits for the stylesheet set to settle. Stylesheets are fetched
//! but not yet applied (2.11 — only inline `<style>` applies, so pages still
//! render as unstyled flow on white) and scripts are fetched but not
//! executed (1.9).
//!
//! Task 1.7 wires document scrolling: the mouse wheel, PageUp/PageDown, and
//! the Up/Down arrows funnel through `InputHal::scroll` with shell-computed
//! deltas (positive delta = toward the document bottom, the engine's
//! `scrollBy` direction; minifb's wheel reports positive toward the top, so
//! its sign is negated; page scroll = viewport height, line scroll = a
//! pinned 40 px step; key repeat is not emulated, so holding a key scrolls
//! one step — the same documented limitation as Tab). Scrolling is a view
//! transform, not content state: it never marks `Document::dirty` and is
//! re-presented through a draw-only path — the shell retains the root taffy
//! id from the last full render and repaints it with the `(0.0, -scroll_y)`
//! translation — because re-running layout per tick would multiply scroll
//! cost several-fold (measured on A-1/A-5, debug build: draw-only ~15 ms vs
//! ~66-84 ms for the full set_viewport+layout+draw path). The full
//! `render()` path stays for viewport changes and `rerender()` for content
//! dirt; those paths refresh the retained taffy id, so staleness is
//! impossible — layout only changes through them. A resize while scrolled
//! keeps showing the same content region because every draw path renders
//! the current scroll position. `--screenshot` gains an optional
//! `--scroll-y <px>` offset (default 0, so committed goldens stay
//! byte-identical); dumps stay view-independent. Without a script runtime
//! (1.9), scrolling changes state and repaints but fires no JS scroll
//! events — documented, not simulated (the same two-tier reality as 1.6).
//!
//! Task 1.6 wires the first live input path: keyboard events route through
//! `InputHal::key` with a shell-side key-mapping table (minifb `Key` -> spec
//! `key`/`code`/`keyCode`, edge-detected via `KeyRepeat::No`; the OS shell
//! owns the T9 vocabulary later) and event-time modifier composition from
//! polled keys; left-click press edges route through `InputHal::pointer`
//! with coordinates converted from window pixels to the logical space by the
//! blit scale. Input is gated on the settle boundary (pre-settle frames drop
//! all input), Esc is intercepted by the window loop for close and never
//! reaches the engine, and after input processing the shell re-runs the
//! style -> layout -> draw pipeline when `Document::dirty` is set (the same
//! full pipeline as a resize). Focus state changes repaint, but no focus
//! ring paints yet (2.4/2.5), and without a script runtime (1.9) no JS
//! listeners can fire from input -- focus/traversal work engine-side.
//!
//! `--render-test <png>` (task 0.5) renders a fixed rect+glyph sample to PNG.
//! `--dump-dom <file.html>` (task 0.7) serializes the parsed arena as indented,
//! escaped HTML without running style, layout, drawing, or opening a window.
//! `--dump-styles <file.html>` (task 0.8) runs the cascade and emits per-node
//! resolved values as JSON, keyed by `index:generation` node IDs.
//! `--dump-layout <file.html>` (task 0.9) additionally runs Taffy and emits
//! absolute node boxes and shaped text-run geometry with the same IDs.
//!
//! Task 0.18 makes shaping independent of the host: the font database starts
//! empty and loads only bundled Noto Sans, Noto Sans Mono, and Noto Sans
//! Devanagari Regular faces with a fixed en-US locale.
//! `--golden <expected.png> <actual.png>` (task 0.13) compares decoded pixels
//! exactly and exits non-zero on dimension or pixel drift.
//! `--perf <file.html>` (task 0.16) reports warm-run stage timings/counters and
//! a two-second warm-font full-pipeline execution rate as JSON; since task
//! 1.26 it includes an additive `resources_ms` stage (discovery plus
//! completion delivery). `--mem <file.html>` (task 0.17) reports portable
//! subsystem estimates plus the stored-resource byte counter (task 1.26) and
//! optional host current/peak working-set sizes as JSON.
//! `--viewport WxH --screenshot <file.html> <out.png>` and `--viewport WxH
//! <file.html>` (task 0.19) exercise the versioned HostHal viewport contract.
//! Interactive windows are resizable. Resizes retain the parsed document,
//! bundled fonts, and text buffers, rerun layout, and rebuild presentation
//! only after page/window geometry changes.

mod backend;
mod fonts;
mod loader;
mod memory;

use cosmic_text::{Buffer, FontSystem};
use inoda_core::events::{KeyData, Modifiers};
use inoda_core::hal::{InputHal, Viewport};
use inoda_core::render::RendererBackend;
use loader::FileResourceLoader;
use minifb::{Key, KeyRepeat, MouseButton, MouseMode, Window, WindowOptions};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};
use tiny_skia::{Pixmap, PremultipliedColorU8};

const LOGICAL_W: usize = 240;
const LOGICAL_H: usize = 320;
const SCALE: usize = 2;
const FPS_TARGET: usize = 60;
const LOADING_FRAMES: usize = 120;

/// Scroll step constants (plan task 1.7): one wheel notch and one line-scroll
/// (arrow key) step move the document by the same pinned 40 px; PageUp/
/// PageDown scroll by the viewport height. The pixels-per-notch constant is
/// pinned here rather than derived from platform wheel deltas, which vary
/// across platforms (minifb reports notches; the exact pixel cost per notch
/// is a shell decision).
const WHEEL_NOTCH_PX: f32 = 40.0;
const LINE_STEP_PX: f32 = 40.0;

/// Converts one minifb wheel event into an `InputHal::scroll` delta. minifb
/// reports wheel deltas in notches with **positive = toward the document top**
/// (the Windows convention), so the sign is negated into the engine's
/// positive-toward-bottom (`scrollBy`) semantic.
fn wheel_scroll_delta(wheel_y: f32) -> f32 {
    -wheel_y * WHEEL_NOTCH_PX
}

/// Shell-computed scroll delta for the scroll keys (plan task 1.7):
/// PageDown/PageUp page-scroll by the viewport height, Down/Up line-scroll by
/// the pinned step. These are browser-standard keys that were previously
/// inert. Other keys produce no scroll delta. The keys still go through
/// `InputHal::key` as before (the engine-side keyboard event stays inert;
/// two-tier dispatch); no focused-widget consumption exists until forms (5.x)
/// make inputs editable, so there is no focus/scroll conflict to resolve in
/// v1.
fn key_scroll_delta(key: Key, viewport_height: f32) -> Option<f32> {
    match key {
        Key::PageDown => Some(viewport_height),
        Key::PageUp => Some(-viewport_height),
        Key::Down => Some(LINE_STEP_PX),
        Key::Up => Some(-LINE_STEP_PX),
        _ => None,
    }
}

/// Keys the desktop shell maps to engine key events (task 1.6). Escape is
/// deliberately absent: the window loop intercepts it for close and it never
/// reaches the engine (documented exception). Modifier keys are polled for
/// event-time composition instead of being mapped.
const MAPPED_KEYS: &[Key] = &[
    Key::Enter,
    Key::Tab,
    Key::Backspace,
    Key::Delete,
    Key::Space,
    Key::Left,
    Key::Up,
    Key::Right,
    Key::Down,
    Key::Home,
    Key::End,
    Key::PageUp,
    Key::PageDown,
    Key::A,
    Key::B,
    Key::C,
    Key::D,
    Key::E,
    Key::F,
    Key::G,
    Key::H,
    Key::I,
    Key::J,
    Key::K,
    Key::L,
    Key::M,
    Key::N,
    Key::O,
    Key::P,
    Key::Q,
    Key::R,
    Key::S,
    Key::T,
    Key::U,
    Key::V,
    Key::W,
    Key::X,
    Key::Y,
    Key::Z,
    Key::Key0,
    Key::Key1,
    Key::Key2,
    Key::Key3,
    Key::Key4,
    Key::Key5,
    Key::Key6,
    Key::Key7,
    Key::Key8,
    Key::Key9,
];

/// Shell-side keyboard mapping (task 1.6): a minifb `Key` becomes the spec
/// `key`/`code`/`keyCode` triple routed through `InputHal::key` (e.g. Enter
/// -> "Enter"/"Enter"/13). This is the desktop-test mapping only; the T9
/// keypad vocabulary is the OS shell's job later (the field-tested reference
/// is the .brain/re/ SYNTHESIS 3.1 and POSSIBLE_ADAPTATIONS 4 sections, which
/// also pin task 1.29's design). Letters report the shifted/unshifted `key`
/// from the polled Shift state; digit shift symbols are not emulated.
fn map_key(key: Key, shift: bool) -> Option<KeyData> {
    fn data(key: &str, code: &str, key_code: u32) -> Option<KeyData> {
        Some(KeyData {
            key: key.to_string(),
            code: code.to_string(),
            key_code,
        })
    }
    // minifb letters (A..=Z) and digits (Key0..=Key9) are contiguous blocks.
    let discriminant = key as u8;
    match key {
        Key::Enter => data("Enter", "Enter", 13),
        Key::Tab => data("Tab", "Tab", 9),
        Key::Backspace => data("Backspace", "Backspace", 8),
        Key::Delete => data("Delete", "Delete", 46),
        Key::Space => data(" ", "Space", 32),
        Key::Left => data("ArrowLeft", "ArrowLeft", 37),
        Key::Up => data("ArrowUp", "ArrowUp", 38),
        Key::Right => data("ArrowRight", "ArrowRight", 39),
        Key::Down => data("ArrowDown", "ArrowDown", 40),
        Key::Home => data("Home", "Home", 36),
        Key::End => data("End", "End", 35),
        Key::PageUp => data("PageUp", "PageUp", 33),
        Key::PageDown => data("PageDown", "PageDown", 34),
        _ if (Key::A as u8..=Key::Z as u8).contains(&discriminant) => {
            let upper = (b'A' + (discriminant - Key::A as u8)) as char;
            let produced = if shift { upper } else { upper.to_ascii_lowercase() };
            data(&produced.to_string(), &format!("Key{upper}"), upper as u32)
        }
        _ if (Key::Key0 as u8..=Key::Key9 as u8).contains(&discriminant) => {
            let digit = discriminant - Key::Key0 as u8;
            let produced = (b'0' + digit) as char;
            data(
                &produced.to_string(),
                &format!("Digit{digit}"),
                48 + digit as u32,
            )
        }
        _ => None,
    }
}

/// Composes the event-time modifier state from polled modifier keys.
fn compose_modifiers(ctrl: bool, alt: bool, shift: bool, meta: bool) -> Modifiers {
    Modifiers {
        ctrl,
        alt,
        shift,
        meta,
    }
}

/// Polls the window's modifier keys at event time (task 1.6 wiring).
fn poll_modifiers(window: &Window) -> Modifiers {
    compose_modifiers(
        window.is_key_down(Key::LeftCtrl) || window.is_key_down(Key::RightCtrl),
        window.is_key_down(Key::LeftAlt) || window.is_key_down(Key::RightAlt),
        window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift),
        window.is_key_down(Key::LeftSuper) || window.is_key_down(Key::RightSuper),
    )
}

const COL_BG: u32 = 0xFF14171A;
const COL_BAR: u32 = 0xFF1E2226;
const COL_FG: u32 = 0xFFE6E6E6;
const COL_MUTED: u32 = 0xFF8A8F98;
const COL_ACCENT: u32 = 0xFF3D7EDB;

enum ShellState {
    Loading { frames: usize },
    Offline,
}

/// 5x7 column-major bitmap font for ASCII 0x20..=0x5F (classic public-domain
/// table). Each byte is one column; bit 0 is the top row. Lowercase input is
/// uppercased; anything outside the range renders as space.
const FONT5X7: [[u8; 5]; 64] = [
    [0x00, 0x00, 0x00, 0x00, 0x00], // 0x20 space
    [0x00, 0x00, 0x5F, 0x00, 0x00], // 0x21 !
    [0x00, 0x07, 0x00, 0x07, 0x00], // 0x22 "
    [0x14, 0x7F, 0x14, 0x7F, 0x14], // 0x23 #
    [0x24, 0x2A, 0x7F, 0x2A, 0x12], // 0x24 $
    [0x23, 0x13, 0x08, 0x64, 0x62], // 0x25 %
    [0x36, 0x49, 0x55, 0x22, 0x50], // 0x26 &
    [0x00, 0x05, 0x03, 0x00, 0x00], // 0x27 '
    [0x00, 0x1C, 0x22, 0x41, 0x00], // 0x28 (
    [0x00, 0x41, 0x22, 0x1C, 0x00], // 0x29 )
    [0x14, 0x08, 0x3E, 0x08, 0x14], // 0x2A *
    [0x08, 0x08, 0x3E, 0x08, 0x08], // 0x2B +
    [0x00, 0x50, 0x30, 0x00, 0x00], // 0x2C ,
    [0x08, 0x08, 0x08, 0x08, 0x08], // 0x2D -
    [0x00, 0x60, 0x60, 0x00, 0x00], // 0x2E .
    [0x20, 0x10, 0x08, 0x04, 0x02], // 0x2F /
    [0x3E, 0x51, 0x49, 0x45, 0x3E], // 0x30 0
    [0x00, 0x42, 0x7F, 0x40, 0x00], // 0x31 1
    [0x42, 0x61, 0x51, 0x49, 0x46], // 0x32 2
    [0x21, 0x41, 0x45, 0x4B, 0x31], // 0x33 3
    [0x18, 0x14, 0x12, 0x7F, 0x10], // 0x34 4
    [0x27, 0x45, 0x45, 0x45, 0x39], // 0x35 5
    [0x3C, 0x4A, 0x49, 0x49, 0x30], // 0x36 6
    [0x01, 0x71, 0x09, 0x05, 0x03], // 0x37 7
    [0x36, 0x49, 0x49, 0x49, 0x36], // 0x38 8
    [0x06, 0x49, 0x49, 0x29, 0x1E], // 0x39 9
    [0x00, 0x36, 0x36, 0x00, 0x00], // 0x3A :
    [0x00, 0x56, 0x36, 0x00, 0x00], // 0x3B ;
    [0x08, 0x14, 0x22, 0x41, 0x00], // 0x3C <
    [0x14, 0x14, 0x14, 0x14, 0x14], // 0x3D =
    [0x00, 0x41, 0x22, 0x14, 0x08], // 0x3E >
    [0x02, 0x01, 0x51, 0x09, 0x06], // 0x3F ?
    [0x32, 0x49, 0x79, 0x41, 0x3E], // 0x40 @
    [0x7E, 0x11, 0x11, 0x11, 0x7E], // 0x41 A
    [0x7F, 0x49, 0x49, 0x49, 0x36], // 0x42 B
    [0x3E, 0x41, 0x41, 0x41, 0x22], // 0x43 C
    [0x7F, 0x41, 0x41, 0x22, 0x1C], // 0x44 D
    [0x7F, 0x49, 0x49, 0x49, 0x41], // 0x45 E
    [0x7F, 0x09, 0x09, 0x09, 0x01], // 0x46 F
    [0x3E, 0x41, 0x49, 0x49, 0x7A], // 0x47 G
    [0x7F, 0x08, 0x08, 0x08, 0x7F], // 0x48 H
    [0x00, 0x41, 0x7F, 0x41, 0x00], // 0x49 I
    [0x20, 0x40, 0x41, 0x3F, 0x01], // 0x4A J
    [0x7F, 0x08, 0x14, 0x22, 0x41], // 0x4B K
    [0x7F, 0x40, 0x40, 0x40, 0x40], // 0x4C L
    [0x7F, 0x02, 0x0C, 0x02, 0x7F], // 0x4D M
    [0x7F, 0x04, 0x08, 0x10, 0x7F], // 0x4E N
    [0x3E, 0x41, 0x41, 0x41, 0x3E], // 0x4F O
    [0x7F, 0x09, 0x09, 0x09, 0x06], // 0x50 P
    [0x3E, 0x41, 0x51, 0x21, 0x5E], // 0x51 Q
    [0x7F, 0x09, 0x19, 0x29, 0x46], // 0x52 R
    [0x46, 0x49, 0x49, 0x49, 0x31], // 0x53 S
    [0x01, 0x01, 0x7F, 0x01, 0x01], // 0x54 T
    [0x3F, 0x40, 0x40, 0x40, 0x3F], // 0x55 U
    [0x1F, 0x20, 0x40, 0x20, 0x1F], // 0x56 V
    [0x3F, 0x40, 0x38, 0x40, 0x3F], // 0x57 W
    [0x63, 0x14, 0x08, 0x14, 0x63], // 0x58 X
    [0x07, 0x08, 0x70, 0x08, 0x07], // 0x59 Y
    [0x61, 0x51, 0x49, 0x45, 0x43], // 0x5A Z
    [0x00, 0x7F, 0x41, 0x41, 0x00], // 0x5B [
    [0x02, 0x04, 0x08, 0x10, 0x20], // 0x5C backslash
    [0x00, 0x41, 0x41, 0x7F, 0x00], // 0x5D ]
    [0x04, 0x02, 0x01, 0x02, 0x04], // 0x5E ^
    [0x40, 0x40, 0x40, 0x40, 0x40], // 0x5F _
];

fn fill_rect(buf: &mut [u32], x: i32, y: i32, w: i32, h: i32, color: u32) {
    for yy in y.max(0)..(y + h).min(LOGICAL_H as i32) {
        for xx in x.max(0)..(x + w).min(LOGICAL_W as i32) {
            buf[yy as usize * LOGICAL_W + xx as usize] = color;
        }
    }
}

fn draw_text(buf: &mut [u32], x: i32, y: i32, text: &str, color: u32) {
    let mut cx = x;
    for ch in text.chars() {
        let upper = ch.to_ascii_uppercase();
        let idx = (upper as usize).wrapping_sub(0x20);
        if idx < 64 {
            for (col, bits) in FONT5X7[idx].iter().enumerate() {
                for row in 0..7 {
                    if bits & (1 << row) != 0 {
                        let px = cx + col as i32;
                        let py = y + row as i32;
                        if px >= 0 && px < LOGICAL_W as i32 && py >= 0 && py < LOGICAL_H as i32 {
                            buf[py as usize * LOGICAL_W + px as usize] = color;
                        }
                    }
                }
            }
        }
        cx += 6;
    }
}

fn text_width(text: &str) -> i32 {
    text.chars().count() as i32 * 6 - 1
}

fn draw_centered_text(buf: &mut [u32], y: i32, text: &str, color: u32) {
    draw_text(buf, (LOGICAL_W as i32 - text_width(text)) / 2, y, text, color);
}

/// Top chrome bar: shell identity now, URL bar in later tasks.
fn draw_top_bar(buf: &mut [u32]) {
    fill_rect(buf, 0, 0, LOGICAL_W as i32, 14, COL_BAR);
    draw_text(buf, 4, 4, "INODA", COL_MUTED);
}

fn draw_loading(buf: &mut [u32], frames: usize) {
    draw_top_bar(buf);
    draw_centered_text(buf, 148, "LOADING", COL_FG);

    // Marquee bar: 120px track, 30px segment sweeping left-to-right.
    const TRACK_X: i32 = 60;
    const TRACK_Y: i32 = 170;
    const TRACK_W: i32 = 120;
    const SEG_W: i32 = 30;
    fill_rect(buf, TRACK_X, TRACK_Y, TRACK_W, 4, COL_BAR);
    let travel = TRACK_W - SEG_W;
    let pos = (frames % 60) as i32 * travel / 59;
    fill_rect(buf, TRACK_X + pos, TRACK_Y, SEG_W, 4, COL_ACCENT);
}

fn draw_offline(buf: &mut [u32]) {
    draw_top_bar(buf);

    // Error page: bordered box, headline, one muted detail line. Real
    // diagnostic content (error text, retry affordance) arrives with the
    // navigation work in plan task 1.14.
    const BOX_X: i32 = 50;
    const BOX_Y: i32 = 120;
    const BOX_W: i32 = 140;
    const BOX_H: i32 = 80;
    fill_rect(buf, BOX_X, BOX_Y, BOX_W, BOX_H, COL_BAR);
    fill_rect(buf, BOX_X, BOX_Y, BOX_W, 1, COL_MUTED);
    fill_rect(buf, BOX_X, BOX_Y + BOX_H - 1, BOX_W, 1, COL_MUTED);
    fill_rect(buf, BOX_X, BOX_Y, 1, BOX_H, COL_MUTED);
    fill_rect(buf, BOX_X + BOX_W - 1, BOX_Y, 1, BOX_H, COL_MUTED);

    draw_centered_text(buf, 140, "OFFLINE", COL_FG);
    draw_centered_text(buf, 160, "NO PAGE LOADED", COL_MUTED);
}

#[derive(Debug, Default, Clone, Copy)]
struct ParseStats {
    source_bytes: usize,
    read_ms: f64,
    parse_ms: f64,
}

/// Per-stage stats for the settle-boundary document load:
/// read -> parse -> discover -> deliver (settle) -> style.
#[derive(Debug, Default, Clone, Copy)]
struct LoadStats {
    parse: ParseStats,
    /// Discovery plus completion delivery (task 1.26's `resources` stage).
    resources_ms: f64,
    style_ms: f64,
}

#[derive(Debug, Default, Clone, Copy)]
struct PageRenderStats {
    load: LoadStats,
    dom_nodes: usize,
    font_init_ms: f64,
    layout_build_ms: f64,
    layout_solver_ms: f64,
    shaping_ms: f64,
    render_ms: f64,
    total_ms: f64,
    glyph_requests: u64,
    glyph_cache_entries: u64,
    glyph_cache_estimate_bytes: usize,
    dom_est_bytes: usize,
    stored_resource_bytes: usize,
    taffy_est_bytes: usize,
    rss_bytes: Option<u64>,
    peak_rss_bytes: Option<u64>,
}

impl PageRenderStats {
    fn layout_ms(self) -> f64 {
        self.layout_build_ms + self.layout_solver_ms + self.shaping_ms
    }
}

/// Load a document through the task-1.26 settle boundary:
/// read file -> parse -> `discover_resources(&loader)` -> deliver queued
/// completions -> (stylesheet set settled) -> style.
///
/// The `Document` lives in an `Rc<RefCell<Document>>` (headless commands use
/// a local one and settle before rendering; the interactive loop keeps it
/// across frames for later tasks). The file loader completes every discovered
/// request before this returns, so the stylesheet set is settled — a failure
/// settles too (fail-open, rendered unstyled). The fetched CSS is stored but
/// not applied until task 2.11; scripts (1.9) and images (4.x) only store.
fn load_settled_document(path: &str) -> Result<(Rc<RefCell<inoda_core::dom::Document>>, LoadStats), String>
{
    let read_started = Instant::now();
    let html_text = std::fs::read_to_string(path)
        .map_err(|error| format!("could not read {path}: {error}"))?;
    let read_ms = read_started.elapsed().as_secs_f64() * 1000.0;

    let parse_started = Instant::now();
    let document = inoda_core::html::parse_html(&html_text);
    let parse_ms = parse_started.elapsed().as_secs_f64() * 1000.0;
    let source_bytes = html_text.len();
    let document = Rc::new(RefCell::new(document));

    // Discovery borrows the document mutably; the loader queues during
    // request() and every completion lands after discovery returns.
    let resources_started = Instant::now();
    let loader = FileResourceLoader::for_document(path);
    {
        let mut doc = document.borrow_mut();
        doc.discover_resources(&loader);
        loader.deliver_all(&mut doc);
        debug_assert!(
            doc.stylesheets_settled(),
            "the file loader must complete every discovered stylesheet"
        );
    }
    let resources_ms = resources_started.elapsed().as_secs_f64() * 1000.0;

    // Clone the document's inline stylesheet so the mutable document borrow
    // and the stylesheet borrow do not conflict during the cascade.
    let style_started = Instant::now();
    {
        let mut doc = document.borrow_mut();
        let stylesheet = doc.stylesheet.clone();
        inoda_core::css::compute_styles(&mut doc, &stylesheet);
    }
    let style_ms = style_started.elapsed().as_secs_f64() * 1000.0;

    Ok((
        document,
        LoadStats {
            parse: ParseStats {
                source_bytes,
                read_ms,
                parse_ms,
            },
            resources_ms,
            style_ms,
        },
    ))
}

/// Task 0.6 end-to-end wiring: file -> parse -> discover -> settle -> style ->
/// layout -> draw.
///
/// Since task 1.26 external stylesheet/script/image URLs are fetched through
/// the engine's asynchronous ResourceLoader and rendering waits for the
/// stylesheet set to settle; the fetched CSS is stored but not applied until
/// task 2.11 and scripts stay unexecuted (1.9), so only inline `<style>`
/// rules apply via the document's own stylesheet. The shell paints the white
/// canvas base because the engine draws only explicit backgrounds — the
/// browser-default page background is host-side, like the window and event
/// loop themselves.
fn render_page(path: &str) -> Result<Pixmap, String> {
    render_page_detailed(path, None, false).map(|(pixmap, _)| pixmap)
}

fn render_page_at_viewport(path: &str, viewport: Viewport) -> Result<Pixmap, String> {
    render_page_detailed_with_viewport(path, None, viewport, false, None).map(|(pixmap, _)| pixmap)
}

/// Headless render at an explicit scroll offset (the `--screenshot --scroll-y`
/// knob, task 1.7). The offset goes through the engine's clamping `scroll_to`,
/// so out-of-range values clamp to the document's real scrollable range.
fn render_page_at_scroll(path: &str, viewport: Viewport, scroll_y: f32) -> Result<Pixmap, String> {
    render_page_detailed_with_viewport(path, None, viewport, false, Some(scroll_y))
        .map(|(pixmap, _)| pixmap)
}

fn render_page_detailed(
    path: &str,
    shared_fonts: Option<Rc<RefCell<FontSystem>>>,
    collect_memory: bool,
) -> Result<(Pixmap, PageRenderStats), String> {
    render_page_detailed_with_viewport(path, shared_fonts, Viewport::default(), collect_memory, None)
}

fn render_page_detailed_with_viewport(
    path: &str,
    shared_fonts: Option<Rc<RefCell<FontSystem>>>,
    viewport: Viewport,
    collect_memory: bool,
    scroll_y: Option<f32>,
) -> Result<(Pixmap, PageRenderStats), String> {
    let pipeline_started = Instant::now();
    let (document, load) = load_settled_document(path)?;
    let mut doc = document.borrow_mut();
    inoda_core::hal::HostHal::set_viewport(&mut *doc, viewport.width, viewport.height)
        .map_err(|error| format!("could not set viewport: {error}"))?;

    let font_init_started = Instant::now();
    let (font_system, font_init_ms) = match shared_fonts {
        Some(font_system) => (font_system, 0.0),
        None => (
            Rc::new(RefCell::new(fonts::bundled_font_system())),
            font_init_started.elapsed().as_secs_f64() * 1000.0,
        ),
    };
    let mut buffer_cache: HashMap<inoda_core::dom::NodeId, Buffer> = HashMap::new();
    let (root_taffy, layout_timings) = inoda_core::layout::compute_layout_with_timings(
        &mut doc,
        viewport.width as f32,
        viewport.height as f32,
        &mut font_system.borrow_mut(),
        &mut buffer_cache,
    );
    if let Some(requested) = scroll_y {
        doc.scroll_to(requested);
    }

    let render_started = Instant::now();
    let mut backend = backend::SkiaBackend::new(
        viewport.width,
        viewport.height,
        font_system,
    );
    backend.fill_rect(
        0.0,
        0.0,
        viewport.width as f32,
        viewport.height as f32,
        inoda_core::render::Color {
            r: 0xFF,
            g: 0xFF,
            b: 0xFF,
            a: 0xFF,
        },
    );
    inoda_core::render::draw_layout_tree(
        &mut backend,
        &doc,
        &doc.taffy_tree,
        doc.root_id,
        root_taffy,
        0.0,
        -doc.scroll_y(),
        &buffer_cache,
    );
    let render_ms = render_started.elapsed().as_secs_f64() * 1000.0;
    let glyph_stats = backend.glyph_cache_stats();
    let memory = if collect_memory {
        memory::sample_process_memory()
    } else {
        Default::default()
    };
    let stats = PageRenderStats {
        load,
        dom_nodes: doc.nodes.len(),
        font_init_ms,
        layout_build_ms: layout_timings.build_ms,
        layout_solver_ms: layout_timings.solver_ms,
        shaping_ms: layout_timings.shaping_ms,
        render_ms,
        total_ms: pipeline_started.elapsed().as_secs_f64() * 1000.0,
        glyph_requests: glyph_stats.requests,
        glyph_cache_entries: glyph_stats.unique_glyphs,
        glyph_cache_estimate_bytes: glyph_stats.estimate_bytes,
        dom_est_bytes: if collect_memory {
            doc.estimate_memory_bytes()
        } else {
            0
        },
        stored_resource_bytes: if collect_memory {
            doc.stored_resource_bytes()
        } else {
            0
        },
        taffy_est_bytes: if collect_memory {
            inoda_core::layout::estimate_taffy_bytes(&doc)
        } else {
            0
        },
        rss_bytes: memory.rss_bytes,
        peak_rss_bytes: memory.peak_rss_bytes,
    };
    Ok((backend.pixmap, stats))
}

struct PageRenderState {
    document: Rc<RefCell<inoda_core::dom::Document>>,
    fonts: Rc<RefCell<FontSystem>>,
    buffers: HashMap<inoda_core::dom::NodeId, Buffer>,
    /// The root taffy node of the last computed layout (task 1.7). The
    /// draw-only scroll re-present (`represent`) draws from this retained
    /// tree. Every path that can change layout — the initial render, the
    /// resize `render()`, and the content-dirt `rerender()` (which shares
    /// `render`) — refreshes it, so staleness is impossible: layout only
    /// changes through those paths (the invariant that keeps the draw-only
    /// scroll path correct; 2.x tasks must preserve it).
    root_taffy: Option<taffy::NodeId>,
}

impl PageRenderState {
    /// Stages up to the settle boundary: read -> parse -> discover -> deliver
    /// (settle) -> style. Layout and drawing happen in `render`, after the
    /// stylesheet set has settled.
    fn load(path: &str) -> Result<Self, String> {
        let (document, _) = load_settled_document(path)?;
        Ok(Self {
            document,
            fonts: Rc::new(RefCell::new(fonts::bundled_font_system())),
            buffers: HashMap::new(),
            root_taffy: None,
        })
    }

    fn render(&mut self, viewport: Viewport) -> Result<Pixmap, String> {
        let mut doc = self.document.borrow_mut();
        inoda_core::hal::HostHal::set_viewport(&mut *doc, viewport.width, viewport.height)
            .map_err(|error| format!("could not set viewport: {error}"))?;
        let (root_taffy, _) = inoda_core::layout::compute_layout_with_timings(
            &mut doc,
            viewport.width as f32,
            viewport.height as f32,
            &mut self.fonts.borrow_mut(),
            &mut self.buffers,
        );
        self.root_taffy = Some(root_taffy);
        let mut backend = backend::SkiaBackend::new(
            viewport.width,
            viewport.height,
            self.fonts.clone(),
        );
        backend.fill_rect(
            0.0,
            0.0,
            viewport.width as f32,
            viewport.height as f32,
            inoda_core::render::Color {
                r: 0xFF,
                g: 0xFF,
                b: 0xFF,
                a: 0xFF,
            },
        );
        // Every draw path renders the current scroll position (task 1.7): a
        // resize while scrolled must keep showing the same content region,
        // not snap back to the top. Layout is scroll-invariant, so only the
        // draw translation changes.
        inoda_core::render::draw_layout_tree(
            &mut backend,
            &doc,
            &doc.taffy_tree,
            doc.root_id,
            root_taffy,
            0.0,
            -doc.scroll_y(),
            &self.buffers,
        );
        Ok(backend.pixmap)
    }

    /// Draw-only scroll re-present (task 1.7): scrolling is a view transform,
    /// not content state, so the shell repaints it without re-running layout
    /// (measured on A-1/A-5, debug build: ~15 ms draw-only vs ~66-84 ms for
    /// the full set_viewport+layout+draw path per tick). Structurally the
    /// mirror of `render()`'s draw section
    /// minus `set_viewport` and `compute_layout`: a fresh backend, the white
    /// base fill, and `draw_layout_tree` from the retained root taffy id with
    /// the current scroll translation. The glyph viewport-band cull in the
    /// backend needs no changes: glyph positions arrive already in view
    /// space.
    fn represent(&mut self, viewport: Viewport) -> Result<Pixmap, String> {
        let root_taffy = self
            .root_taffy
            .ok_or_else(|| "scroll re-present before the first full render".to_string())?;
        let doc = self.document.borrow();
        let mut backend = backend::SkiaBackend::new(
            viewport.width,
            viewport.height,
            self.fonts.clone(),
        );
        backend.fill_rect(
            0.0,
            0.0,
            viewport.width as f32,
            viewport.height as f32,
            inoda_core::render::Color {
                r: 0xFF,
                g: 0xFF,
                b: 0xFF,
                a: 0xFF,
            },
        );
        inoda_core::render::draw_layout_tree(
            &mut backend,
            &doc,
            &doc.taffy_tree,
            doc.root_id,
            root_taffy,
            0.0,
            -doc.scroll_y(),
            &self.buffers,
        );
        Ok(backend.pixmap)
    }

    /// Dirty-driven re-render (task 1.6): re-runs style -> layout -> draw when
    /// `Document::dirty` is set (the same full pipeline as a viewport change;
    /// a full re-run is acceptable at corpus scale -- draw-only optimization
    /// is deferred until tasks 2.4/2.5 make focus visually meaningful) and
    /// clears the flag. The resize path shares this method so both routes
    /// leave the dirty flag clean. Scrolling never sets `dirty` — it takes
    /// the `represent` path above instead (a view transform is not content
    /// state; `dirty` stays reserved for resize/focus/2.4+).
    fn rerender(&mut self, viewport: Viewport) -> Result<Pixmap, String> {
        {
            let mut doc = self.document.borrow_mut();
            let stylesheet = doc.stylesheet.clone();
            inoda_core::css::compute_styles(&mut doc, &stylesheet);
        }
        let pixmap = self.render(viewport)?;
        self.document.borrow_mut().dirty = false;
        Ok(pixmap)
    }
}

fn parse_viewport(value: &str) -> Result<Viewport, String> {
    let separator = value
        .find(|character| character == 'x' || character == 'X')
        .ok_or_else(|| format!("invalid viewport {value:?}; expected WIDTHxHEIGHT"))?;
    let (width, remainder) = value.split_at(separator);
    let height = &remainder[1..];
    let width = width
        .parse::<u32>()
        .map_err(|_| format!("invalid viewport width in {value:?}"))?;
    let height = height
        .parse::<u32>()
        .map_err(|_| format!("invalid viewport height in {value:?}"))?;
    Viewport::new(width, height).map_err(|error| error.to_string())
}

fn save_screenshot(pixmap: &Pixmap, output: &str) -> Result<(), String> {
    let bytes = pixmap
        .encode_png()
        .map_err(|error| format!("screenshot encode failed: {error:?}"))?;
    std::fs::write(output, bytes).map_err(|error| format!("screenshot write failed: {error}"))
}

const PERF_STEADY_STATE_BUDGET: Duration = Duration::from_millis(2_000);

fn run_perf(path: &str) -> Result<String, String> {
    let font_init_started = Instant::now();
    let shared_fonts = Rc::new(RefCell::new(fonts::bundled_font_system()));
    let font_init_ms = font_init_started.elapsed().as_secs_f64() * 1000.0;

    let (_warm_pixmap, mut warm_stats) =
        render_page_detailed(path, Some(shared_fonts.clone()), false)?;
    warm_stats.font_init_ms = font_init_ms;
    warm_stats.total_ms += font_init_ms;

    // Each iteration is a complete parse/style/layout/draw execution with a
    // fresh DOM, buffers, backend, and glyph cache. Only the immutable bundled
    // font database is shared, so this measures warm-font steady state rather
    // than charging font discovery to every iteration.
    let steady_started = Instant::now();
    let mut runs = 0_u64;
    loop {
        let (_pixmap, _) = render_page_detailed(path, Some(shared_fonts.clone()), false)?;
        runs += 1;
        if steady_started.elapsed() >= PERF_STEADY_STATE_BUDGET {
            break;
        }
    }
    let steady_elapsed = steady_started.elapsed();
    let execs_per_sec = runs as f64 / steady_elapsed.as_secs_f64();
    let steady_ms = steady_elapsed.as_secs_f64() * 1000.0;

    Ok(format!(
        concat!(
            "{{\"bytes\":{},\"dom_nodes\":{},\"parse_ms\":{},\"resources_ms\":{},",
            "\"style_ms\":{},",
            "\"layout_ms\":{},\"layout_build_ms\":{},\"layout_solver_ms\":{},",
            "\"shaping_ms\":{},\"render_ms\":{},\"read_ms\":{},\"font_init_ms\":{},",
            "\"total_ms\":{},\"glyph_cache_estimate\":{},\"glyph_cache_entries\":{},",
            "\"glyph_requests\":{},\"execs_per_sec\":{},\"steady_state_runs\":{},",
            "\"steady_state_ms\":{},\"time_budget_ms\":{}}}\n"
        ),
        warm_stats.load.parse.source_bytes,
        warm_stats.dom_nodes,
        warm_stats.load.parse.parse_ms,
        warm_stats.load.resources_ms,
        warm_stats.load.style_ms,
        warm_stats.layout_ms(),
        warm_stats.layout_build_ms,
        warm_stats.layout_solver_ms,
        warm_stats.shaping_ms,
        warm_stats.render_ms,
        warm_stats.load.parse.read_ms,
        warm_stats.font_init_ms,
        warm_stats.total_ms,
        warm_stats.glyph_cache_estimate_bytes,
        warm_stats.glyph_cache_entries,
        warm_stats.glyph_requests,
        execs_per_sec,
        runs,
        steady_ms,
        PERF_STEADY_STATE_BUDGET.as_millis(),
    ))
}

fn run_mem(path: &str) -> Result<String, String> {
    // Keep the rendered pixmap alive while reporting the sample taken at the
    // end of the pipeline, when the DOM, text buffers, and backend were alive.
    let (_pixmap, stats) = render_page_detailed(path, None, true)?;
    let rss = stats
        .rss_bytes
        .map(|value| value.to_string())
        .unwrap_or_else(|| "null".to_string());
    let peak_rss = stats
        .peak_rss_bytes
        .map(|value| value.to_string())
        .unwrap_or_else(|| "null".to_string());
    Ok(format!(
        concat!(
            "{{\"dom_est_bytes\":{},\"stored_resource_bytes\":{},\"taffy_est_bytes\":{},",
            "\"glyph_cache_bytes\":{},",
            "\"js_heap_bytes\":0,\"js_runtime_present\":false,\"rss_bytes\":{},",
            "\"peak_rss_bytes\":{}}}\n"
        ),
        stats.dom_est_bytes,
        stats.stored_resource_bytes,
        stats.taffy_est_bytes,
        stats.glyph_cache_estimate_bytes,
        rss,
        peak_rss,
    ))
}

/// Un-premultiply a pixmap pixel for presentation. The page canvas is filled
/// opaque white before drawing, so alpha is 255 for nearly every pixel; the
/// general path exists for correctness, not for the common case.
fn unpremultiply(p: PremultipliedColorU8) -> (u8, u8, u8) {
    let a = p.alpha();
    if a == 255 {
        (p.red(), p.green(), p.blue())
    } else if a == 0 {
        (0xFF, 0xFF, 0xFF)
    } else {
        let u = |c: u8| ((u16::from(c) * 255 + u16::from(a) / 2) / u16::from(a)) as u8;
        (u(p.red()), u(p.green()), u(p.blue()))
    }
}

/// Blit the logical page framebuffer at 2x into the current window buffer.
fn blit_page_2x(pixmap: &Pixmap, buf: &mut [u32], buffer_width: usize) {
    if buffer_width == 0 {
        return;
    }
    let buffer_height = buf.len() / buffer_width;
    let width = pixmap.width() as usize;
    let height = pixmap.height() as usize;
    let pixels = pixmap.pixels();
    for ly in 0..height {
        for lx in 0..width {
            let (r, g, b) = unpremultiply(pixels[ly * width + lx]);
            let color = 0xFF00_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
            for oy in 0..SCALE {
                let dy = ly * SCALE + oy;
                if dy >= buffer_height {
                    continue;
                }
                for ox in 0..SCALE {
                    let dx = lx * SCALE + ox;
                    if dx < buffer_width {
                        buf[dy * buffer_width + dx] = color;
                    }
                }
            }
        }
    }
}

fn blit_pixels_2x(
    source: &[u32],
    source_width: usize,
    source_height: usize,
    destination: &mut [u32],
    destination_width: usize,
) {
    if destination_width == 0 {
        return;
    }
    let destination_height = destination.len() / destination_width;
    for ly in 0..source_height {
        for lx in 0..source_width {
            let color = source[ly * source_width + lx];
            for oy in 0..SCALE {
                let dy = ly * SCALE + oy;
                if dy >= destination_height {
                    continue;
                }
                for ox in 0..SCALE {
                    let dx = lx * SCALE + ox;
                    if dx < destination_width {
                        destination[dy * destination_width + dx] = color;
                    }
                }
            }
        }
    }
}

enum Screen {
    /// No file requested: loading -> offline chrome transition (task 0.4).
    Skeleton,
    /// A file was requested but could not be loaded: the offline chrome is
    /// the shell-level error page (task 0.4), shown immediately.
    LoadError,
    /// A rendered page with retained DOM/font/buffer caches for resize.
    Page {
        state: PageRenderState,
        pixmap: Pixmap,
        viewport: Viewport,
    },
}

fn load_page_screen(path: &str, viewport: Viewport) -> Screen {
    match PageRenderState::load(path).and_then(|mut state| {
        state
            .render(viewport)
            .map(|pixmap| (state, pixmap))
    }) {
        Ok((state, pixmap)) => Screen::Page {
            state,
            pixmap,
            viewport,
        },
        Err(error) => {
            eprintln!("inoda-desktop: {error}");
            Screen::LoadError
        }
    }
}

fn run_window(mut screen: Screen) {
    let initial_viewport = match &screen {
        Screen::Page { viewport, .. } => *viewport,
        _ => Viewport::default(),
    };
    let initial_width = initial_viewport.width as usize * SCALE;
    let initial_height = initial_viewport.height as usize * SCALE;
    let options = WindowOptions {
        resize: true,
        ..WindowOptions::default()
    };
    let mut window = Window::new("inoda", initial_width, initial_height, options)
        .expect("failed to open window");
    window.set_target_fps(FPS_TARGET);

    let mut window_size = (initial_width, initial_height);
    let mut buf = vec![0u32; initial_width * initial_height];
    let mut logical = vec![0u32; LOGICAL_W * LOGICAL_H];
    let mut state = match &screen {
        Screen::Page { .. } => None,
        Screen::Skeleton => Some(ShellState::Loading { frames: 0 }),
        Screen::LoadError => Some(ShellState::Offline),
    };
    let mut page_dirty = matches!(&screen, Screen::Page { .. });
    let mut unsettled_frames = 0usize;
    let mut prev_mouse_down = false;

    while window.is_open() && !window.is_key_down(Key::Escape) {
        let current_size = window.get_size();
        if current_size != window_size {
            window_size = current_size;
            buf.resize(current_size.0 * current_size.1, 0);
            buf.fill(0);
            page_dirty = true;
            if let Screen::Page {
                state,
                pixmap,
                viewport,
            } = &mut screen
            {
                let next = Viewport::new(
                    (current_size.0 / SCALE).max(1) as u32,
                    (current_size.1 / SCALE).max(1) as u32,
                )
                .expect("clamped window viewport is nonzero");
                if next != *viewport {
                    match state.rerender(next) {
                        Ok(rendered) => {
                            *pixmap = rendered;
                            *viewport = next;
                        }
                        Err(error) => eprintln!("viewport re-render failed: {error}"),
                    }
                }
            }
        }

        if let Some(shell) = &mut state {
            logical.fill(COL_BG);
            match shell {
                ShellState::Loading { frames } => {
                    draw_loading(&mut logical, *frames);
                    *frames += 1;
                    if *frames >= LOADING_FRAMES {
                        *shell = ShellState::Offline;
                    }
                }
                ShellState::Offline => draw_offline(&mut logical),
            }
            blit_pixels_2x(
                &logical,
                LOGICAL_W,
                LOGICAL_H,
                &mut buf,
                window_size.0,
            );
        } else if let Screen::Page {
            state,
            pixmap,
            viewport,
        } = &mut screen
        {
            if state.document.borrow().stylesheets_settled() {
                // Input path (task 1.6): the first live input route. Keyboard
                // events use edge detection (minifb does not emulate OS key
                // repeat, so holding Tab traverses once -- documented
                // limitation; the OS shell owns repeat later); modifiers are
                // composed from polled keys at event time. Mouse clicks use
                // press-edge detection, coordinates converted from window
                // pixels to the logical space by the blit scale (view
                // coordinates; the engine entry translates by the scroll
                // offset internally). Pointer-move tracking is out of scope.
                // Esc is intercepted by the window loop above and never
                // reaches the engine.
                let modifiers = poll_modifiers(&window);
                let scroll_before = state.document.borrow().scroll_y();
                for mapped in MAPPED_KEYS {
                    if window.is_key_pressed(*mapped, KeyRepeat::No) {
                        if let Some(key_data) = map_key(*mapped, modifiers.shift) {
                            let mut doc = state.document.borrow_mut();
                            InputHal::key(&mut *doc, key_data, modifiers);
                        }
                        // Scroll keys always scroll (task 1.7); the
                        // engine-side keyboard event above stays inert
                        // (two-tier dispatch).
                        if let Some(delta) = key_scroll_delta(*mapped, viewport.height as f32) {
                            let mut doc = state.document.borrow_mut();
                            InputHal::scroll(&mut *doc, delta);
                        }
                    }
                }
                // Mouse wheel (task 1.7): minifb's positive wheel delta means
                // toward the document top (Windows convention), negated into
                // the engine's positive-toward-bottom semantic by
                // `wheel_scroll_delta`.
                if let Some((_, wheel_y)) = window.get_scroll_wheel() {
                    let mut doc = state.document.borrow_mut();
                    InputHal::scroll(&mut *doc, wheel_scroll_delta(wheel_y));
                }
                let mouse_down = window.get_mouse_down(MouseButton::Left);
                if mouse_down && !prev_mouse_down {
                    if let Some((window_x, window_y)) =
                        window.get_unscaled_mouse_pos(MouseMode::Clamp)
                    {
                        let mut doc = state.document.borrow_mut();
                        InputHal::pointer(
                            &mut *doc,
                            window_x / SCALE as f32,
                            window_y / SCALE as f32,
                            modifiers,
                        );
                    }
                }
                prev_mouse_down = mouse_down;

                // Scroll re-present (task 1.7): a view transform never marks
                // `Document::dirty`, so a changed offset repaints through the
                // draw-only path (a full layout per tick would multiply scroll
                // cost several-fold on the tall fixtures -- measured ~15 ms
                // draw-only vs ~66-84 ms full render per tick, debug build).
                // A frame whose content also changed takes the full dirty
                // pipeline below, which renders at the current scroll anyway.
                let scrolled = state.document.borrow().scroll_y() != scroll_before;

                // Dirty-driven re-render: focus state changes mark the
                // document dirty (no focus ring painting yet -- 2.4/2.5).
                if state.document.borrow().dirty {
                    match state.rerender(*viewport) {
                        Ok(rendered) => {
                            *pixmap = rendered;
                            page_dirty = true;
                        }
                        Err(error) => eprintln!("input re-render failed: {error}"),
                    }
                } else if scrolled {
                    match state.represent(*viewport) {
                        Ok(rendered) => {
                            *pixmap = rendered;
                            page_dirty = true;
                        }
                        Err(error) => eprintln!("scroll re-present failed: {error}"),
                    }
                }

                if page_dirty {
                    blit_page_2x(pixmap, &mut buf, window_size.0);
                    page_dirty = false;
                }
            } else {
                // Settle gate (tasks 1.26 + 1.6): draw the 0.4 loading chrome
                // until the stylesheet set settles, then present the page.
                // While pre-settle, ALL key/pointer events are dropped -- the
                // engine contract (computed styles, layout, focusable walk)
                // only holds for a settled, rendered document. The file
                // loader completes every request before the window opens, so
                // interactive runs take the page branch immediately; an
                // asynchronous host loader would hold this chrome while its
                // requests are in flight.
                logical.fill(COL_BG);
                draw_loading(&mut logical, unsettled_frames);
                unsettled_frames += 1;
                blit_pixels_2x(
                    &logical,
                    LOGICAL_W,
                    LOGICAL_H,
                    &mut buf,
                    window_size.0,
                );
            }
        }

        if window_size.0 != 0 && window_size.1 != 0 {
            window
                .update_with_buffer(&buf, window_size.0, window_size.1)
                .expect("failed to present frame");
        }
    }
}

fn main() {
    // Usage: inoda-desktop [<file>]
    //        inoda-desktop --render-test <png>
    //        inoda-desktop --screenshot <file.html> <out.png>   (task 0.10, headless)
    //        inoda-desktop --screenshot <file.html> <out.png> --scroll-y <px> (task 1.7)
    //        inoda-desktop --dump-dom <file.html>               (task 0.7)
    //        inoda-desktop --dump-styles <file.html>            (task 0.8)
    //        inoda-desktop --dump-layout <file.html>            (task 0.9)
    //        inoda-desktop --golden <expected.png> <actual.png> (task 0.13)
    //        inoda-desktop --perf <file.html>                   (task 0.16)
    //        inoda-desktop --mem <file.html>                    (task 0.17)
    //        inoda-desktop --viewport <WxH> [--screenshot] <file.html> [<out.png>]
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 2 && args[0] == "--dump-dom" {
        return match std::fs::read_to_string(&args[1]) {
            Ok(html) => {
                let document = inoda_core::html::parse_html(&html);
                print!("{}", inoda_core::dom::dump_dom(&document));
            }
            Err(error) => {
                eprintln!("could not read {}: {error}", args[1]);
                std::process::exit(1);
            }
        };
    }
    if args.len() == 2 && args[0] == "--dump-styles" {
        return match load_settled_document(&args[1]) {
            Ok((document, _)) => print!("{}", inoda_core::dom::dump_styles(&document.borrow())),
            Err(error) => {
                eprintln!("inoda-desktop: {error}");
                std::process::exit(1);
            }
        };
    }
    if args.len() == 2 && args[0] == "--dump-layout" {
        return match load_settled_document(&args[1]) {
            Ok((document, _)) => {
                let mut document = document.borrow_mut();
                let mut font_system = fonts::bundled_font_system();
                let mut buffers = HashMap::new();
                let viewport = document.viewport();
                inoda_core::layout::compute_layout(
                    &mut document,
                    viewport.width as f32,
                    viewport.height as f32,
                    &mut font_system,
                    &mut buffers,
                );
                print!("{}", inoda_core::layout::dump_layout(&document, &buffers));
            }
            Err(error) => {
                eprintln!("inoda-desktop: {error}");
                std::process::exit(1);
            }
        };
    }
    if args.len() == 2 && args[0] == "--mem" {
        return match run_mem(&args[1]) {
            Ok(json) => print!("{json}"),
            Err(error) => {
                eprintln!("inoda-desktop: {error}");
                std::process::exit(1);
            }
        };
    }
    if args.len() == 2 && args[0] == "--perf" {
        return match run_perf(&args[1]) {
            Ok(json) => print!("{json}"),
            Err(error) => {
                eprintln!("inoda-desktop: {error}");
                std::process::exit(1);
            }
        };
    }
    if args.len() == 2 && args[0] == "--render-test" {
        // Task 0.5 exit artifact: rect + glyph -> PNG.
        if let Err(e) = backend::run_render_test(&args[1]) {
            eprintln!("render test failed: {e}");
            std::process::exit(1);
        }
        println!("wrote {}", args[1]);
        return;
    }
    if args.len() == 3 && args[0] == "--golden" {
        return match backend::compare_png_files(&args[1], &args[2]) {
            Ok(()) => println!("golden match: {} == {}", args[1], args[2]),
            Err(error) => {
                eprintln!("golden mismatch: {error}");
                std::process::exit(1);
            }
        };
    }
    if args.len() == 5 && args[0] == "--viewport" && args[2] == "--screenshot" {
        let viewport = match parse_viewport(&args[1]) {
            Ok(viewport) => viewport,
            Err(error) => {
                eprintln!("inoda-desktop: {error}");
                std::process::exit(2);
            }
        };
        return match render_page_at_viewport(&args[3], viewport)
            .and_then(|pixmap| save_screenshot(&pixmap, &args[4]))
        {
            Ok(()) => println!("wrote {}", args[4]),
            Err(error) => {
                eprintln!("inoda-desktop: {error}");
                std::process::exit(1);
            }
        };
    }
    if args.len() == 3 && args[0] == "--screenshot" {
        // Task 0.10: headless pipeline run at the default 240x320 viewport.
        return match render_page(&args[1]).and_then(|pixmap| save_screenshot(&pixmap, &args[2])) {
            Ok(()) => println!("wrote {}", args[2]),
            Err(error) => {
                eprintln!("inoda-desktop: {error}");
                std::process::exit(1);
            }
        };
    }
    if args.len() == 5 && args[0] == "--screenshot" && args[3] == "--scroll-y" {
        // Task 1.7: capture a scrolled view. The offset clamps to the
        // document's real scrollable range (engine `scroll_to`), and the
        // default-0 form above keeps committed goldens byte-identical.
        let scroll_y = match args[4].parse::<f32>() {
            Ok(scroll_y) => scroll_y,
            Err(_) => {
                eprintln!("inoda-desktop: invalid --scroll-y value {:?}", args[4]);
                std::process::exit(2);
            }
        };
        return match render_page_at_scroll(&args[1], Viewport::default(), scroll_y)
            .and_then(|pixmap| save_screenshot(&pixmap, &args[2]))
        {
            Ok(()) => println!("wrote {}", args[2]),
            Err(error) => {
                eprintln!("inoda-desktop: {error}");
                std::process::exit(1);
            }
        };
    }
    if args.len() == 3 && args[0] == "--viewport" {
        let viewport = match parse_viewport(&args[1]) {
            Ok(viewport) => viewport,
            Err(error) => {
                eprintln!("inoda-desktop: {error}");
                std::process::exit(2);
            }
        };
        run_window(load_page_screen(&args[2], viewport));
        return;
    }

    let screen = match args.as_slice() {
        [] => Screen::Skeleton,
        [file] => load_page_screen(file, Viewport::default()),
        _ => {
            eprintln!("usage: inoda-desktop [<file>] | --render-test <png> | --screenshot <file.html> <out.png> [--scroll-y <px>] | --viewport <WxH> [--screenshot] <file.html> [<out.png>] | --golden <expected.png> <actual.png> | --perf <file.html> | --mem <file.html> | --dump-dom <file.html> | --dump-styles <file.html> | --dump-layout <file.html>");
            std::process::exit(2);
        }
    };

    run_window(screen);
}

#[cfg(test)]
mod viewport_tests {
    use super::parse_viewport;

    #[test]
    fn viewport_argument_accepts_presets_and_rejects_invalid_sizes() {
        let portrait = parse_viewport("240x320").expect("portrait");
        assert_eq!((portrait.width, portrait.height), (240, 320));
        let landscape = parse_viewport("320X240").expect("landscape");
        assert_eq!((landscape.width, landscape.height), (320, 240));
        assert!(parse_viewport("320").is_err());
        assert!(parse_viewport("0x320").is_err());
        assert!(parse_viewport("320x0").is_err());
        assert!(parse_viewport("widexhigh").is_err());
    }
}

#[cfg(test)]
mod input_tests {
    use super::{compose_modifiers, map_key, MAPPED_KEYS};
    use inoda_core::events::Modifiers;
    use minifb::Key;

    #[test]
    fn key_mapping_produces_spec_triples() {
        let enter = map_key(Key::Enter, false).expect("Enter mapped");
        assert_eq!(
            (enter.key.as_str(), enter.code.as_str(), enter.key_code),
            ("Enter", "Enter", 13)
        );
        let tab = map_key(Key::Tab, false).expect("Tab mapped");
        assert_eq!((tab.key.as_str(), tab.code.as_str(), tab.key_code), ("Tab", "Tab", 9));
        let left = map_key(Key::Left, false).expect("Left mapped");
        assert_eq!(
            (left.key.as_str(), left.code.as_str(), left.key_code),
            ("ArrowLeft", "ArrowLeft", 37)
        );
        let space = map_key(Key::Space, false).expect("Space mapped");
        assert_eq!((space.key.as_str(), space.code.as_str(), space.key_code), (" ", "Space", 32));
    }

    #[test]
    fn key_mapping_letters_report_shifted_key_and_constant_code() {
        let unshifted = map_key(Key::A, false).expect("A mapped");
        assert_eq!(
            (unshifted.key.as_str(), unshifted.code.as_str(), unshifted.key_code),
            ("a", "KeyA", 65)
        );
        let shifted = map_key(Key::A, true).expect("A mapped with shift");
        assert_eq!(
            (shifted.key.as_str(), shifted.code.as_str(), shifted.key_code),
            ("A", "KeyA", 65)
        );
        let digit = map_key(Key::Key5, false).expect("5 mapped");
        assert_eq!(
            (digit.key.as_str(), digit.code.as_str(), digit.key_code),
            ("5", "Digit5", 53)
        );
    }

    #[test]
    fn key_mapping_table_covers_its_keys_and_rejects_unmapped() {
        // Every key the input loop iterates must produce a mapping.
        for key in MAPPED_KEYS {
            assert!(map_key(*key, false).is_some(), "{key:?} must be mapped");
        }
        // Modifiers, Escape, and unknown keys map to nothing: modifiers are
        // polled for composition, and Escape is intercepted by the window
        // loop for close (never reaches the engine).
        assert!(map_key(Key::Escape, false).is_none());
        assert!(map_key(Key::LeftShift, false).is_none());
        assert!(map_key(Key::LeftCtrl, false).is_none());
        assert!(map_key(Key::Unknown, false).is_none());
        assert!(map_key(Key::F5, false).is_none());
    }

    #[test]
    fn modifier_composition_reflects_polled_keys() {
        assert_eq!(compose_modifiers(false, false, false, false), Modifiers::default());
        let modifiers = compose_modifiers(true, false, true, false);
        assert!(modifiers.ctrl);
        assert!(!modifiers.alt);
        assert!(modifiers.shift);
        assert!(!modifiers.meta);
        let modifiers = compose_modifiers(false, true, false, true);
        assert!(modifiers.alt && modifiers.meta && !modifiers.ctrl && !modifiers.shift);
    }
}

#[cfg(test)]
mod scroll_tests {
    use super::{key_scroll_delta, render_page_at_scroll, wheel_scroll_delta, PageRenderState};
    use inoda_core::hal::{InputHal, Viewport};
    use minifb::Key;

    /// A tall document (well over 1000 px of content at 240x320). Written to
    /// a per-test temp file because the shell pipeline loads from paths.
    fn write_scroll_fixture(tag: &str) -> std::path::PathBuf {
        let mut body = String::new();
        for i in 0..40 {
            body.push_str(&format!(
                "<p>Paragraph {} of the scroll fixture. Lorem ipsum dolor sit amet, \
                 consectetur adipiscing elit, sed do eiusmod tempor incididunt.</p>",
                i + 1
            ));
        }
        let html = format!("<html><body>{body}</body></html>");
        let path = std::env::temp_dir().join(format!("inoda-scroll-{tag}.html"));
        std::fs::write(&path, html).expect("write scroll fixture");
        path
    }

    #[test]
    fn wheel_delta_negates_the_minifb_top_positive_convention() {
        // One notch toward the top (+1 in minifb) becomes a negative engine
        // delta (toward the top in the engine's scrollBy semantic is
        // negative); one notch down negates to positive.
        assert_eq!(wheel_scroll_delta(1.0), -40.0);
        assert_eq!(wheel_scroll_delta(-1.0), 40.0);
        assert_eq!(wheel_scroll_delta(0.0), 0.0);
    }

    #[test]
    fn key_delta_maps_scroll_keys_by_page_and_line_only() {
        let viewport = Viewport::default();
        let height = viewport.height as f32;
        assert_eq!(key_scroll_delta(Key::PageDown, height), Some(height));
        assert_eq!(key_scroll_delta(Key::PageUp, height), Some(-height));
        assert_eq!(key_scroll_delta(Key::Down, height), Some(40.0));
        assert_eq!(key_scroll_delta(Key::Up, height), Some(-40.0));
        // Non-scroll keys produce no delta (they still map to key events).
        assert_eq!(key_scroll_delta(Key::Space, height), None);
        assert_eq!(key_scroll_delta(Key::A, height), None);
        assert_eq!(key_scroll_delta(Key::Home, height), None);
        assert_eq!(key_scroll_delta(Key::End, height), None);
    }

    #[test]
    fn draw_only_represent_is_pixel_identical_to_full_render_at_offset() {
        let path = write_scroll_fixture("equivalence");
        let viewport = Viewport::default();
        let mut state =
            PageRenderState::load(path.to_str().expect("utf8 path")).expect("load fixture");
        let initial = state.render(viewport).expect("initial render");

        // Scroll through the real input entry; the full path re-renders at
        // the new offset, the draw-only path re-presents the retained tree.
        InputHal::scroll(&mut *state.document.borrow_mut(), 400.0);
        let full = state.render(viewport).expect("full render at 400");
        let draw_only = state.represent(viewport).expect("draw-only re-present");
        assert_eq!(
            full.data(),
            draw_only.data(),
            "the draw-only re-present must be pixel-identical to a full render \
             at the same offset (catches stale-layout bugs)"
        );
        assert_ne!(
            initial.data(),
            full.data(),
            "scrolling 400 px must actually move the content"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn scroll_offset_translates_the_captured_view_by_the_px_amount() {
        let path = write_scroll_fixture("translate");
        let viewport = Viewport::default();
        let at_0 = render_page_at_scroll(&path.to_str().unwrap(), viewport, 0.0)
            .expect("render at scroll 0");
        let at_200 = render_page_at_scroll(&path.to_str().unwrap(), viewport, 200.0)
            .expect("render at scroll 200");
        let at_400 = render_page_at_scroll(&path.to_str().unwrap(), viewport, 400.0)
            .expect("render at scroll 400");

        let width = at_400.width() as usize;
        let height = at_400.height() as usize;
        assert_eq!((width, height), (viewport.width as usize, viewport.height as usize));
        // The 240x320 viewport cannot overlap a 400 px shift in one hop, so
        // the 400 px displacement is verified through a 200 px bridge: view
        // row y at scroll s shows document row y + s, so a capture at s+shift
        // must equal the capture at s moved up by `shift` rows wherever the
        // two document windows overlap (shift < viewport height).
        //
        // The first `TOP_EDGE_BAND` rows are excluded: cosmic-text's glyph
        // placement truncates the baseline y ("hinting in Y axis"), so ink
        // from glyphs whose baseline sits just above the viewport top snaps
        // by up to one pixel differently at different scroll offsets. Below
        // that band the row equivalence is exact.
        const TOP_EDGE_BAND: usize = 24;
        let data = [(0.0, at_0), (200.0, at_200), (400.0, at_400)];
        for ((s_low, low), (s_high, high)) in data.iter().zip(data.iter().skip(1)) {
            let shift = (s_high - s_low) as usize;
            let low_data = low.data();
            let high_data = high.data();
            for y in TOP_EDGE_BAND..height - shift {
                let high_row = &high_data[y * width * 4..(y + 1) * width * 4];
                let low_row = &low_data[(y + shift) * width * 4..(y + shift + 1) * width * 4];
                assert_eq!(
                    high_row, low_row,
                    "row {y} at scroll {s_high} must equal row y+{shift} at scroll {s_low}"
                );
            }
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn scroll_offset_clamps_to_the_document_range() {
        let path = write_scroll_fixture("clamp");
        let viewport = Viewport::default();
        // The knob routes through the engine's clamping scroll_to, so an
        // overflowing offset lands on max_scroll_y.
        let mut state =
            PageRenderState::load(path.to_str().expect("utf8 path")).expect("load");
        state.render(viewport).expect("render");
        {
            let mut doc = state.document.borrow_mut();
            doc.scroll_to(1.0e9);
            let max = doc.max_scroll_y();
            assert_eq!(doc.scroll_y(), max, "overflow clamps to max_scroll_y");
            assert!(max > 0.0, "the fixture must be scrollable");
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn retained_layout_stays_usable_across_represent_and_rerender() {
        // The draw-only re-present reuses the retained buffer cache; this
        // pins that represent() leaves the retained layout usable for a
        // subsequent full render (the invariant both paths rely on).
        let path = write_scroll_fixture("retained");
        let viewport = Viewport::default();
        let mut state =
            PageRenderState::load(path.to_str().expect("utf8 path")).expect("load");
        let initial = state.render(viewport).expect("initial render");
        InputHal::scroll(&mut *state.document.borrow_mut(), 100.0);
        let represented = state.represent(viewport).expect("represent");
        let rerendered = state.rerender(viewport).expect("rerender after represent");
        assert_eq!(rerendered.data(), represented.data());
        assert_ne!(initial.data(), represented.data());
        let _ = std::fs::remove_file(path);
    }
}
