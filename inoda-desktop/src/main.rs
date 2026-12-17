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
//! render as unstyled flow on white).
//!
//! Task 1.9a attaches the first script runtime to the pipeline: when
//! scripting is on and the document actually contains `<script>` elements,
//! the shell calls `JsEngine::attach` (executing inline scripts, then the
//! DOMContentLoaded/load dispatches) so script mutations flow through the
//! standard style -> layout -> render path. Script-less pages and
//! `--no-script` never allocate the runtime (no QuickJS runtime — a real RAM
//! win on target, per the locked resource-first policy). An attach failure
//! degrades to the no-runtime rendering path (logged through the console
//! sink; the document is still readable). `--no-script` (scripting on by
//! default; cohort C needs scripts) also threads the html5ever scripting
//! flag so `<noscript>` content parses and renders as elements. The runtime
//! integration: `pump()` runs each frame so `setTimeout` works; left-clicks
//! dispatch JS `click` events alongside the `InputHal::pointer` focus path
//! (click tier-merge); the shell's
//! `NavigationHal` implementation only enqueues (`location.reload`/`assign`/
//! href-set), and the window loop drains the queue between frames, with
//! reload re-rendering at scroll 0 (a fresh document; restoration is 5.28).
//! A boot-time navigation is drained by the loop before the first meaningful
//! frame (one extra rebuild — acceptable).
//!
//! Task 1.10 merges the keyboard tiers. Runtime-attached pages call
//! `JsEngine::dispatch_keyboard`, which dispatches keydown/keyup and runs
//! the minimal text-input defaults; script-less pages keep `InputHal::key`.
//! The extracted `handle_key` helper owns both branches and the shell-owned
//! scroll default, so `preventDefault()` on keydown blocks that scroll while
//! an unhandled key scrolls exactly as before. A throwing key listener is
//! logged with the shell convention and treated as not prevented, so the
//! default action still runs. The extracted `handle_pointer` helper commits
//! a pending input `change` after an actual focus change and before
//! dispatching the click event. Values are not rendered yet; the runtime keyboard tests
//! observe them through the event counters.
//!
//! Task 1.9b wires external and dynamic scripts into the same pipeline. The
//! load order is parse -> set URL -> discover -> deliver (settle) -> attach
//! -> style: the resource pass runs before the runtime attaches, so external
//! script bytes are stored on their elements and the boot pass executes them
//! — inline and external scripts share one merged document-order pass —
//! before DOMContentLoaded. The shell keeps the file loader alive for the
//! page: `PageRenderState` holds the same `Rc<FileResourceLoader>` the
//! runtime uses, and the window loop delivers queued completions once per
//! frame (pinned order: input -> pump() -> deliver -> drain navigation ->
//! draw), so a dynamically inserted script loads and executes while the page
//! lives. The file loader reads local files synchronously inside the frame
//! (a shell simplification bounded by fixture sizes; the OS shell owns async
//! transport). Headless captures keep the one-shot semantics: they execute
//! boot scripts (external included) but never pump, so a dynamically inserted
//! script is requested but never loaded (documented asymmetry). `--dump-dom`
//! runs the same discover -> deliver -> attach order as the other paths.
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
//! Task 1.6 wires the first live input path: keyboard events use a
//! shell-side key-mapping table (minifb `Key` -> spec
//! `key`/`code`/`keyCode`, edge-detected via `KeyRepeat::No`; the OS shell
//! owns the T9 vocabulary later) and event-time modifier composition from
//! polled keys; left-click press edges route through `InputHal::pointer`
//! with coordinates converted from window pixels to the logical space by the
//! blit scale. Input is gated on the settle boundary (pre-settle frames drop
//! all input), Esc is intercepted by the window loop for close and never
//! reaches the engine, and after input processing the shell re-runs the
//! style -> layout -> draw pipeline when `Document::dirty` is set (the same
//! full pipeline as a resize). Focus state changes repaint, but no focus
//! ring paints yet (2.4/2.5); since task 1.9a a click additionally
//! dispatches a JS `click` event when a runtime is attached.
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

/// A queued navigation request (plan task 1.9a). The shell's
/// `NavigationHal` implementation only enqueues (the pinned re-entrancy
/// rule: no pipeline work inside JS execution); the interactive loop drains
/// between frames (order: input -> `pump()` -> resource delivery -> drain
/// -> draw).
#[derive(Debug, Clone, PartialEq, Eq)]
enum NavigationRequest {
    Reload,
    Assign(String),
}

/// The shell's `NavigationHal` implementation (plan task 1.9a): callbacks
/// only enqueue into the shared pending cell and return immediately. A
/// queued reload resolves to whatever document is current at drain time
/// (an assign queued first wins) — the shell's `PageRenderState` owns the
/// current-path cell and reads it in `resolve_navigation`, so the impl
/// carries only the queue. Assign's URL is treated as a file path by the
/// desktop shell (missing path -> the 0.4 error page; the same path is a
/// normal reload, no dedup in v1). Reload loads a fresh document, so scroll
/// resets to 0 (restoration is plan task 5.28).
struct ShellNavigation {
    pending: Rc<RefCell<Option<NavigationRequest>>>,
}

impl inoda_core::hal::NavigationHal for ShellNavigation {
    fn reload(&mut self) {
        *self.pending.borrow_mut() = Some(NavigationRequest::Reload);
    }

    fn assign(&mut self, url: &str) {
        *self.pending.borrow_mut() = Some(NavigationRequest::Assign(url.to_string()));
    }
}

/// Cheap post-parse walk (plan task 1.9a): whether the document contains
/// any `<script>` element at all. Script-less pages never allocate the
/// runtime — no scripts means no dynamic insertion, so the DOMContentLoaded/
/// load dispatches would be meaningless — which keeps the committed goldens
/// and most cohort-A pages on the exact pre-1.9a no-runtime path.
fn document_has_script_elements(document: &inoda_core::dom::Document) -> bool {
    document.nodes.iter().any(|(_, node)| {
        matches!(
            node,
            inoda_core::dom::Node::Element(data) if &*data.tag_name == "script"
        )
    })
}

/// A loaded document plus its optional script runtime (plan task 1.9a).
struct LoadedDocument {
    /// The live document. When the runtime attached, this is the engine's
    /// own `Rc` (the shell clones `engine.document`); otherwise the plain
    /// parsed document. Both share one `Rc<RefCell<Document>>` ownership
    /// shape.
    document: Rc<RefCell<inoda_core::dom::Document>>,
    /// The script runtime when one attached (scripting on AND the document
    /// contains script elements). None on the no-runtime path: scripting
    /// off (`--no-script`), a script-less page, or a degraded attach.
    engine: Option<inoda_core::js::JsEngine>,
    /// Shared pending-navigation cell with the shell's `NavigationHal`
    /// impl. Always present; headless paths never drain it (a one-shot
    /// capture neither advances timers nor performs navigation).
    pending_navigation: Rc<RefCell<Option<NavigationRequest>>>,
    /// The current document path, shared with the `NavigationHal` impl so a
    /// queued reload resolves to the current path at drain time.
    current_path: Rc<RefCell<String>>,
    /// The file-backed resource loader for this document (task 1.9b). The
    /// same handle goes to the script runtime, so dynamically inserted
    /// scripts queue requests into the loader the shell delivers each frame.
    loader: Rc<FileResourceLoader>,
    load: LoadStats,
}

/// True when the runtime should attach (plan task 1.9a): scripting on and
/// the parsed document actually contains script elements.
fn should_attach_runtime(document: &inoda_core::dom::Document, scripting: bool) -> bool {
    scripting && document_has_script_elements(document)
}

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
/// inert. Other keys produce no scroll delta. The scroll default is applied
/// by `handle_key` only when the runtime keydown was not default-prevented;
/// the no-runtime path scrolls unconditionally as before.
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
/// `key`/`code`/`keyCode` triple routed through `handle_key` (e.g. Enter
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

/// Runs the complete keyboard path for one mapped key.
///
/// With a runtime, the engine dispatches keydown, applies its default
/// actions, and dispatches keyup. A prevented keydown suppresses the
/// shell-owned scroll default action. Dispatch errors are logged and treated
/// as not prevented so the default action still runs. Without a runtime, the
/// original `InputHal::key` path is unchanged.
fn handle_key(
    document: &Rc<RefCell<inoda_core::dom::Document>>,
    engine: Option<&inoda_core::js::JsEngine>,
    key_data: KeyData,
    modifiers: Modifiers,
    scroll_delta: Option<f32>,
) -> bool {
    let prevented = match engine {
        Some(engine) => match engine.dispatch_keyboard(key_data, modifiers) {
            Ok(result) => result.default_prevented,
            Err(error) => {
                eprintln!("inoda-desktop: {error}");
                false
            }
        },
        None => {
            let mut doc = document.borrow_mut();
            InputHal::key(&mut *doc, key_data, modifiers);
            false
        }
    };
    if !prevented {
        if let Some(delta) = scroll_delta {
            let mut doc = document.borrow_mut();
            InputHal::scroll(&mut *doc, delta);
        }
    }
    prevented
}

/// Runs the complete pointer path for one left-click press edge.
///
/// The focus move happens first. With a runtime, a pending input change is
/// committed after an actual focus change and before the click event reaches
/// the page. Clicking the already-focused input does not commit it. The
/// original hit target is captured before the change listener can mutate the
/// DOM, so the click cannot be retargeted.
fn handle_pointer(
    document: &Rc<RefCell<inoda_core::dom::Document>>,
    engine: Option<&inoda_core::js::JsEngine>,
    x: f32,
    y: f32,
    modifiers: Modifiers,
) {
    let focused_before = document.borrow().active_element;
    {
        let mut doc = document.borrow_mut();
        InputHal::pointer(&mut *doc, x, y, modifiers);
    }
    let focused_after = document.borrow().active_element;
    let click_target = {
        let doc = document.borrow();
        doc.hit_test(x, y + doc.scroll_y())
    };
    if let Some(engine) = engine {
        if focused_before != focused_after {
            let _ = engine.flush_input_change();
        }
        if let Some(target) = click_target {
            let _ = engine.dispatch_event(inoda_core::events::Event::new("click", target));
        }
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
    /// Whether the task-1.9a runtime attached for this load (scripting on
    /// and the document contains script elements). Reported truthfully by
    /// `--mem`; the QuickJS heap figure stays zero until a heap API is
    /// wired (1.16 owns memory limits).
    js_runtime_present: bool,
    rss_bytes: Option<u64>,
    peak_rss_bytes: Option<u64>,
}

impl PageRenderStats {
    fn layout_ms(self) -> f64 {
        self.layout_build_ms + self.layout_solver_ms + self.shaping_ms
    }
}

/// Load a document through the task-1.26 settle boundary plus the
/// task-1.9a/1.9b runtime attach:
/// read file -> parse (scripting flag known) -> set URL ->
/// `discover_resources(&loader)` -> deliver queued completions (stylesheet
/// set settled) -> [attach runtime + execute inline and external scripts] ->
/// style.
///
/// The runtime attaches only when scripting is on AND the parsed document
/// actually contains script elements; script-less pages and `--no-script`
/// never allocate it (a real RAM win on target). The shell sets the document
/// URL before discovery (so boot scripts observe `location.href`) and clones
/// the engine's own document from there on. The order flip is deliberate:
/// the resource pass must store external script bytes before the boot pass
/// reads them. An attach failure (`Err`: runtime/context init) degrades,
/// never fails the page: the error is logged through the console sink and
/// the file is re-parsed onto the no-runtime rendering path with its own
/// discover + deliver pass — the document is still readable without scripts,
/// and the failure happened before any script executed, so the fresh parse
/// is semantically identical (the corpus degradation lesson: a broken script
/// layer must not take the page down).
///
/// The `Document` lives in an `Rc<RefCell<Document>>` in both cases
/// (headless commands use a local one and settle before rendering; the
/// interactive loop keeps it across frames). The file loader completes every
/// discovered request before this returns, so the stylesheet set is settled
/// — a failure settles too (fail-open, rendered unstyled). The fetched CSS
/// is stored but not applied until task 2.11; external script bytes are
/// executed by the boot pass (task 1.9b) and images (4.x) only store.
fn load_document(path: &str, scripting: bool) -> Result<LoadedDocument, String> {
    let read_started = Instant::now();
    let html_text = std::fs::read_to_string(path)
        .map_err(|error| format!("could not read {path}: {error}"))?;
    let read_ms = read_started.elapsed().as_secs_f64() * 1000.0;

    let parse_started = Instant::now();
    let mut document = if scripting {
        inoda_core::html::parse_html(&html_text)
    } else {
        inoda_core::html::parse_html_with_scripting(&html_text, false)
    };
    let parse_ms = parse_started.elapsed().as_secs_f64() * 1000.0;
    let source_bytes = html_text.len();

    let pending_navigation: Rc<RefCell<Option<NavigationRequest>>> = Rc::new(RefCell::new(None));
    let current_path: Rc<RefCell<String>> = Rc::new(RefCell::new(path.to_string()));
    let loader = Rc::new(FileResourceLoader::for_document(path));

    // Task 1.9b order flip: discovery and delivery run before the runtime
    // attaches, so external script bytes are stored on their elements and
    // the boot pass can execute them before DOMContentLoaded. Discovery
    // borrows the document mutably; the loader queues during request() and
    // every completion lands after discovery returns.
    document.set_url(path);
    let resources_started = Instant::now();
    {
        document.discover_resources(loader.as_ref());
        loader.deliver_all(&mut document);
        debug_assert!(
            document.stylesheets_settled(),
            "the file loader must complete every discovered stylesheet"
        );
    }
    let resources_ms = resources_started.elapsed().as_secs_f64() * 1000.0;

    let (document, engine) = if should_attach_runtime(&document, scripting) {
        let navigation = Rc::new(RefCell::new(ShellNavigation {
            pending: pending_navigation.clone(),
        }));
        let loader_dyn: Rc<dyn inoda_core::ResourceLoader> = loader.clone();
        match inoda_core::js::JsEngine::attach(document, Some(navigation), Some(loader_dyn)) {
            Ok(attached) => (attached.document.clone(), Some(attached)),
            Err(error) => {
                println!(
                    "[JS console.error] script runtime attach failed, rendering without \
                     scripts: {error}"
                );
                // The failed attempt consumed the first document (and its
                // discovery pass), so the fallback re-parses and runs its own
                // discover + deliver pass over the fresh document.
                let mut fallback = if scripting {
                    inoda_core::html::parse_html(&html_text)
                } else {
                    inoda_core::html::parse_html_with_scripting(&html_text, false)
                };
                fallback.set_url(path);
                fallback.discover_resources(loader.as_ref());
                loader.deliver_all(&mut fallback);
                (Rc::new(RefCell::new(fallback)), None)
            }
        }
    } else {
        (Rc::new(RefCell::new(document)), None)
    };

    // Clone the document's inline stylesheet so the mutable document borrow
    // and the stylesheet borrow do not conflict during the cascade.
    let style_started = Instant::now();
    {
        let mut doc = document.borrow_mut();
        let stylesheet = doc.stylesheet.clone();
        inoda_core::css::compute_styles(&mut doc, &stylesheet);
    }
    let style_ms = style_started.elapsed().as_secs_f64() * 1000.0;

    Ok(LoadedDocument {
        document,
        engine,
        pending_navigation,
        current_path,
        loader,
        load: LoadStats {
            parse: ParseStats {
                source_bytes,
                read_ms,
                parse_ms,
            },
            resources_ms,
            style_ms,
        },
    })
}

/// Headless DOM dump (task 1.9b): read -> parse -> [discover -> deliver ->
/// attach] -> dump.
///
/// The dump path discovers resources before the runtime attaches, so
/// external scripts execute with their stored bytes exactly like the
/// interactive and screenshot paths. The attach-failure fallback stays
/// discovery-free: a dump needs no subresources.
fn dump_dom_document(path: &str, scripting: bool) -> Result<String, String> {
    let html = std::fs::read_to_string(path)
        .map_err(|error| format!("could not read {path}: {error}"))?;
    let mut document = if scripting {
        inoda_core::html::parse_html(&html)
    } else {
        inoda_core::html::parse_html_with_scripting(&html, false)
    };
    if !should_attach_runtime(&document, scripting) {
        return Ok(inoda_core::dom::dump_dom(&document));
    }
    document.set_url(path);
    let loader = Rc::new(FileResourceLoader::for_document(path));
    document.discover_resources(loader.as_ref());
    loader.deliver_all(&mut document);
    let loader_dyn: Rc<dyn inoda_core::ResourceLoader> = loader.clone();
    match inoda_core::js::JsEngine::attach(document, None, Some(loader_dyn)) {
        Ok(engine) => Ok(inoda_core::dom::dump_dom(&engine.document.borrow())),
        Err(error) => {
            println!(
                "[JS console.error] script runtime attach failed, dumping without scripts: {error}"
            );
            let document = if scripting {
                inoda_core::html::parse_html(&html)
            } else {
                inoda_core::html::parse_html_with_scripting(&html, false)
            };
            Ok(inoda_core::dom::dump_dom(&document))
        }
    }
}

/// Task 0.6 end-to-end wiring: file -> parse -> discover -> settle -> [runtime
/// attach + script execution] -> style -> layout -> draw (headless; no timers
/// are pumped and no navigation is drained in single-shot mode).
///
/// Since task 1.26 external stylesheet/script/image URLs are fetched through
/// the engine's asynchronous ResourceLoader and rendering waits for the
/// stylesheet set to settle; the fetched CSS is stored but not applied until
/// task 2.11. Since task 1.9b inline and external scripts execute during the
/// load (see `load_document`) when scripting is on and scripts exist; a
/// dynamically inserted script is requested but never loaded in a one-shot
/// capture (no pump). The shell paints the white canvas base because the
/// engine draws only explicit backgrounds — the browser-default page
/// background is host-side, like the window and event loop themselves.
fn render_page(path: &str, scripting: bool) -> Result<Pixmap, String> {
    render_page_detailed(path, None, false, scripting).map(|(pixmap, _)| pixmap)
}

fn render_page_at_viewport(
    path: &str,
    viewport: Viewport,
    scripting: bool,
) -> Result<Pixmap, String> {
    render_page_detailed_with_viewport(path, None, viewport, false, None, scripting)
        .map(|(pixmap, _)| pixmap)
}

/// Headless render at an explicit scroll offset (the `--screenshot --scroll-y`
/// knob, task 1.7). The offset goes through the engine's clamping `scroll_to`,
/// so out-of-range values clamp to the document's real scrollable range.
fn render_page_at_scroll(
    path: &str,
    viewport: Viewport,
    scroll_y: f32,
    scripting: bool,
) -> Result<Pixmap, String> {
    render_page_detailed_with_viewport(path, None, viewport, false, Some(scroll_y), scripting)
        .map(|(pixmap, _)| pixmap)
}

fn render_page_detailed(
    path: &str,
    shared_fonts: Option<Rc<RefCell<FontSystem>>>,
    collect_memory: bool,
    scripting: bool,
) -> Result<(Pixmap, PageRenderStats), String> {
    render_page_detailed_with_viewport(
        path,
        shared_fonts,
        Viewport::default(),
        collect_memory,
        None,
        scripting,
    )
}

fn render_page_detailed_with_viewport(
    path: &str,
    shared_fonts: Option<Rc<RefCell<FontSystem>>>,
    viewport: Viewport,
    collect_memory: bool,
    scroll_y: Option<f32>,
    scripting: bool,
) -> Result<(Pixmap, PageRenderStats), String> {
    let pipeline_started = Instant::now();
    let loaded = load_document(path, scripting)?;
    let js_runtime_present = loaded.engine.is_some();
    // The runtime (when attached) is dropped here: scripts already executed
    // during the load, and a one-shot capture pumps no timers and drains no
    // navigation. The document stays alive through its own Rc.
    let LoadedDocument { document, load, .. } = loaded;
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
        js_runtime_present,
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
    /// The script runtime when one attached (task 1.9a); None keeps the page
    /// on the no-runtime path (no pump, no JS click dispatch). The engine
    /// holds its own clone of the same `Rc<RefCell<Document>>` the shell
    /// keeps, so script mutations and engine-side state stay one document.
    engine: Option<inoda_core::js::JsEngine>,
    /// Shared pending-navigation cell with the shell's `NavigationHal` impl
    /// (task 1.9a): the callbacks only enqueue, and the window loop drains
    /// between frames (input -> pump() -> delivery -> drain -> draw).
    pending_navigation: Rc<RefCell<Option<NavigationRequest>>>,
    /// The current document path, shared with the `NavigationHal` impl so a
    /// queued reload resolves to the current path at drain time.
    current_path: Rc<RefCell<String>>,
    /// The file-backed resource loader for this page (task 1.9b). The
    /// interactive loop delivers queued completions once per frame, so
    /// dynamically inserted scripts load and execute while the page lives.
    loader: Rc<FileResourceLoader>,
    /// The scripting permission this page loaded with (a drained
    /// reload/assign re-loads with the same flag).
    scripting: bool,
}

impl PageRenderState {
    /// Stages up to the settle boundary, attaching the runtime when the
    /// document is scripted (tasks 1.9a and 1.9b): read -> parse -> discover
    /// -> deliver (settle) -> [attach + script execution] -> style. Layout
    /// and drawing happen in `render`, after the stylesheet set has settled.
    fn load_with_scripting(path: &str, scripting: bool) -> Result<Self, String> {
        let loaded = load_document(path, scripting)?;
        Ok(Self {
            document: loaded.document,
            fonts: Rc::new(RefCell::new(fonts::bundled_font_system())),
            buffers: HashMap::new(),
            root_taffy: None,
            engine: loaded.engine,
            pending_navigation: loaded.pending_navigation,
            current_path: loaded.current_path,
            loader: loaded.loader,
            scripting,
        })
    }

    /// Takes the pending navigation request out of the shared queue, if any
    /// (task 1.9a). Called once per frame after input and pump.
    fn take_pending_navigation(&self) -> Option<NavigationRequest> {
        self.pending_navigation.borrow_mut().take()
    }

    /// Resolves a taken request to the (path, scripting) pair to load:
    /// reload re-loads whatever document is current at drain time; assign
    /// loads the requested URL (a file path for the desktop shell).
    fn resolve_navigation(&self, request: &NavigationRequest) -> (String, bool) {
        match request {
            NavigationRequest::Reload => (self.current_path.borrow().clone(), self.scripting),
            NavigationRequest::Assign(url) => (url.clone(), self.scripting),
        }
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

fn run_perf(path: &str, scripting: bool) -> Result<String, String> {
    let font_init_started = Instant::now();
    let shared_fonts = Rc::new(RefCell::new(fonts::bundled_font_system()));
    let font_init_ms = font_init_started.elapsed().as_secs_f64() * 1000.0;

    let (_warm_pixmap, mut warm_stats) =
        render_page_detailed(path, Some(shared_fonts.clone()), false, scripting)?;
    warm_stats.font_init_ms = font_init_ms;
    warm_stats.total_ms += font_init_ms;

    // Each iteration is a complete parse/style/layout/draw execution with a
    // fresh DOM, buffers, backend, and glyph cache. Only the immutable bundled
    // font database is shared, so this measures warm-font steady state rather
    // than charging font discovery to every iteration.
    let steady_started = Instant::now();
    let mut runs = 0_u64;
    loop {
        let (_pixmap, _) = render_page_detailed(path, Some(shared_fonts.clone()), false, scripting)?;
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

fn run_mem(path: &str, scripting: bool) -> Result<String, String> {
    // Keep the rendered pixmap alive while reporting the sample taken at the
    // end of the pipeline, when the DOM, text buffers, and backend were alive.
    let (_pixmap, stats) = render_page_detailed(path, None, true, scripting)?;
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
            "\"js_heap_bytes\":0,\"js_runtime_present\":{},\"rss_bytes\":{},",
            "\"peak_rss_bytes\":{}}}\n"
        ),
        stats.dom_est_bytes,
        stats.stored_resource_bytes,
        stats.taffy_est_bytes,
        stats.glyph_cache_estimate_bytes,
        stats.js_runtime_present,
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

fn load_page_screen_with_scripting(path: &str, viewport: Viewport, scripting: bool) -> Screen {
    match PageRenderState::load_with_scripting(path, scripting).and_then(|mut state| {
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
                            let scroll_delta = key_scroll_delta(*mapped, viewport.height as f32);
                            handle_key(
                                &state.document,
                                state.engine.as_ref(),
                                key_data,
                                modifiers,
                                scroll_delta,
                            );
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
                        let x = window_x / SCALE as f32;
                        let y = window_y / SCALE as f32;
                        handle_pointer(&state.document, state.engine.as_ref(), x, y, modifiers);
                    }
                }
                prev_mouse_down = mouse_down;

                // Pump the timer queue (task 1.9a): timers already exist
                // engine-side, but without this call setTimeout is dead in
                // the shell and chat-app scenarios can't progress. Fired
                // callbacks may mutate the DOM or enqueue navigation (both
                // handled below).
                if let Some(engine) = &state.engine {
                    engine.pump();
                }

                // Resource delivery (task 1.9b, pinned order: input ->
                // pump() -> deliver -> drain navigation -> draw): the pump
                // issues targeted requests for dynamically inserted scripts;
                // the loader completes them here, and the next pump executes
                // the ready script. The file loader reads local files
                // synchronously inside the frame (a shell simplification
                // bounded by fixture sizes; the OS shell owns async I/O).
                {
                    let mut doc = state.document.borrow_mut();
                    state.loader.deliver_all(&mut doc);
                }

                // Navigation drain (task 1.9a, pinned order: input -> pump()
                // timers -> drain -> draw): the callbacks only enqueued, so
                // the drain happens here, outside JS execution. The request
                // is resolved now but the screen swap lands after this
                // frame's page section (the fresh page loads with its
                // initial render and is blitted below).
                let pending_navigation = state
                    .take_pending_navigation()
                    .map(|request| {
                        let (path, scripting) = state.resolve_navigation(&request);
                        (path, scripting, *viewport)
                    });

                // Scroll re-present (task 1.7): a view transform never marks
                // `Document::dirty`, so a changed offset repaints through the
                // draw-only path (a full layout per tick would multiply scroll
                // cost several-fold on the tall fixtures -- measured ~15 ms
                // draw-only vs ~66-84 ms full render per tick, debug build).
                // A frame whose content also changed takes the full dirty
                // pipeline below, which renders at the current scroll anyway.
                let scrolled = state.document.borrow().scroll_y() != scroll_before;

                // Dirty-driven re-render: focus state changes mark the
                // document dirty (no focus ring painting yet -- 2.4/2.5);
                // since task 1.9a script mutations do too (the click/pump
                // paths above), which is what makes script-driven DOM
                // changes visible.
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

                // Swap in the drained navigation's replacement page, if any
                // (task 1.9a). The new page loaded with its initial render;
                // blit it this frame. Reload/assign load a fresh document,
                // so scroll is 0 (restoration is 5.28); a missing assign
                // path degrades to the 0.4 error page, and assigning the
                // same path is a normal reload (no dedup in v1).
                if let Some((path, scripting, viewport)) = pending_navigation {
                    screen = load_page_screen_with_scripting(&path, viewport, scripting);
                    if let Screen::Page { pixmap, .. } = &mut screen {
                        blit_page_2x(pixmap, &mut buf, window_size.0);
                    }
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
    //        [--no-script] disables scripting anywhere in the list (task 1.9a)
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // --no-script (task 1.9a): scripting is ON by default (cohort C needs
    // scripts); the flag disables it everywhere — scripted pages load on the
    // no-runtime path with <noscript> content rendered, and headless
    // commands parse with the matching html5ever flag.
    let scripting = !args.contains(&"--no-script".to_string());
    args.retain(|arg| arg != "--no-script");
    if args.len() == 2 && args[0] == "--dump-dom" {
        return match dump_dom_document(&args[1], scripting) {
            Ok(dump) => {
                print!("{dump}");
            }
            Err(error) => {
                eprintln!("inoda-desktop: {error}");
                std::process::exit(1);
            }
        };
    }
    if args.len() == 2 && args[0] == "--dump-styles" {
        return match load_document(&args[1], scripting) {
            Ok(loaded) => print!("{}", inoda_core::dom::dump_styles(&loaded.document.borrow())),
            Err(error) => {
                eprintln!("inoda-desktop: {error}");
                std::process::exit(1);
            }
        };
    }
    if args.len() == 2 && args[0] == "--dump-layout" {
        return match load_document(&args[1], scripting) {
            Ok(loaded) => {
                let mut document = loaded.document.borrow_mut();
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
        return match run_mem(&args[1], scripting) {
            Ok(json) => print!("{json}"),
            Err(error) => {
                eprintln!("inoda-desktop: {error}");
                std::process::exit(1);
            }
        };
    }
    if args.len() == 2 && args[0] == "--perf" {
        return match run_perf(&args[1], scripting) {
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
        return match render_page_at_viewport(&args[3], viewport, scripting)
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
        return match render_page(&args[1], scripting)
            .and_then(|pixmap| save_screenshot(&pixmap, &args[2]))
        {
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
        return match render_page_at_scroll(&args[1], Viewport::default(), scroll_y, scripting)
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
        run_window(load_page_screen_with_scripting(&args[2], viewport, scripting));
        return;
    }

    let screen = match args.as_slice() {
        [] => Screen::Skeleton,
        [file] => load_page_screen_with_scripting(file, Viewport::default(), scripting),
        _ => {
            eprintln!("usage: inoda-desktop [<file>] [--no-script] | --render-test <png> | --screenshot <file.html> <out.png> [--scroll-y <px>] [--no-script] | --viewport <WxH> [--screenshot] <file.html> [<out.png>] | --golden <expected.png> <actual.png> | --perf <file.html> | --mem <file.html> | --dump-dom <file.html> | --dump-styles <file.html> | --dump-layout <file.html>");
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
            PageRenderState::load_with_scripting(path.to_str().expect("utf8 path"), true).expect("load fixture");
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
        let at_0 = render_page_at_scroll(&path.to_str().unwrap(), viewport, 0.0, true)
            .expect("render at scroll 0");
        let at_200 = render_page_at_scroll(&path.to_str().unwrap(), viewport, 200.0, true)
            .expect("render at scroll 200");
        let at_400 = render_page_at_scroll(&path.to_str().unwrap(), viewport, 400.0, true)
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
            PageRenderState::load_with_scripting(path.to_str().expect("utf8 path"), true)
                .expect("load");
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
            PageRenderState::load_with_scripting(path.to_str().expect("utf8 path"), true)
                .expect("load");
        let initial = state.render(viewport).expect("initial render");
        InputHal::scroll(&mut *state.document.borrow_mut(), 100.0);
        let represented = state.represent(viewport).expect("represent");
        let rerendered = state.rerender(viewport).expect("rerender after represent");
        assert_eq!(rerendered.data(), represented.data());
        assert_ne!(initial.data(), represented.data());
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod runtime_tests {
    use super::{
        document_has_script_elements, handle_key, handle_pointer, load_document,
        load_page_screen_with_scripting, NavigationRequest, PageRenderState, Screen, Viewport,
    };
    use inoda_core::events::{KeyData, Modifiers};
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Writes a fixture into the shared temp scratch dir with a unique name
    /// per call site (tests run in parallel; cargo cleans nothing here, and
    /// each test removes its own file).
    fn write_fixture(name: &str, html: &str) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join("inoda-desktop-runtime-tests");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!(
            "{name}-{}-{}.html",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, html).expect("write fixture");
        path
    }

    fn tall_body(marker: &str) -> String {
        let mut words = String::new();
        for _ in 0..200 {
            words.push_str("lorem ipsum ");
        }
        format!(
            "<html><body><div style=\"height:500px\">spacer</div>\
             <p id=\"{marker}\">target</p><p>{words}</p>\
             <script>globalThis.__booted = 1;</script></body></html>"
        )
    }

    fn as_page(screen: Screen) -> PageRenderState {
        match screen {
            Screen::Page { state, .. } => state,
            Screen::LoadError => panic!("expected a loaded page, got the error screen"),
            Screen::Skeleton => panic!("expected a loaded page, got the skeleton"),
        }
    }

    fn key_data(key: &str) -> KeyData {
        KeyData {
            key: key.to_string(),
            code: key.to_string(),
            key_code: 0,
        }
    }

    fn element_attribute(state: &PageRenderState, id: &str, attribute: &str) -> Option<String> {
        let doc = state.document.borrow();
        let node_id = *doc.id_map.get(id).expect("element id");
        match doc.nodes.get(node_id) {
            Some(inoda_core::dom::Node::Element(data)) => data
                .attributes
                .iter()
                .find(|(key, _)| key == attribute)
                .map(|(_, value)| value.clone()),
            _ => None,
        }
    }

    #[test]
    fn script_less_pages_never_allocate_the_runtime() {
        let path = write_fixture("plain", "<html><body><p>plain</p></body></html>");
        let loaded = load_document(path.to_str().expect("utf8"), true).expect("load");
        assert!(
            loaded.engine.is_none(),
            "a script-less page must stay on the no-runtime path"
        );
        assert!(
            !document_has_script_elements(&loaded.document.borrow()),
            "the detector must agree"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn scripted_pages_execute_inline_scripts_during_load() {
        let path = write_fixture(
            "scripted",
            "<html><body><p id=\"x\">x</p>\
             <script>document.getElementById('x').setAttribute('data-boot', 'ran');</script>\
             </body></html>",
        );
        let loaded = load_document(path.to_str().expect("utf8"), true).expect("load");
        let engine = loaded.engine.expect("the runtime must attach");
        assert!(
            loaded.document.borrow().dirty,
            "the script mutation marks the document dirty (content changed)"
        );
        // The script ran before load returned, so styles computed after it
        // already see the mutated document; the attribute proves execution.
        let doc = loaded.document.borrow();
        let x = *doc.id_map.get("x").expect("x id");
        let has_flag = match doc.nodes.get(x) {
            Some(inoda_core::dom::Node::Element(data)) => data
                .attributes
                .iter()
                .any(|(key, value)| key == "data-boot" && value == "ran"),
            _ => false,
        };
        assert!(has_flag, "the inline script must have executed");
        assert!(engine.boot_script_errors.is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn drained_reload_rerenders_at_scroll_zero() {
        let path = write_fixture("reload", &tall_body("b"));
        let screen = load_page_screen_with_scripting(
            path.to_str().expect("utf8"),
            Viewport::default(),
            true,
        );
        let state = as_page(screen);
        {
            let mut doc = state.document.borrow_mut();
            doc.scroll_to(150.0);
            assert_eq!(doc.scroll_y(), 150.0, "fixture must scroll for the test");
        }

        // A script (or the user) enqueues a reload through the real JS ->
        // native -> NavigationHal -> queue path.
        let engine = state.engine.as_ref().expect("runtime");
        engine.execute_script("location.reload();").expect("reload");

        let request = state.take_pending_navigation().expect("queued reload");
        assert_eq!(request, NavigationRequest::Reload);
        let (path_string, scripting) = state.resolve_navigation(&request);
        assert_eq!(scripting, true);
        let reloaded = as_page(load_page_screen_with_scripting(
            &path_string,
            Viewport::default(),
            scripting,
        ));
        assert_eq!(
            reloaded.document.borrow().scroll_y(),
            0.0,
            "reload loads a fresh document: scroll resets to 0 (restoration is 5.28)"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn drained_assign_swaps_the_page() {
        let path_a = write_fixture(
            "assign-a",
            "<html><body><p id=\"page-a\">A</p><script>globalThis.__booted = 1;</script></body></html>",
        );
        let path_b = write_fixture(
            "assign-b",
            "<html><body><p id=\"page-b\">B</p></body></html>",
        );
        let screen = load_page_screen_with_scripting(
            path_a.to_str().expect("utf8"),
            Viewport::default(),
            true,
        );
        let state = as_page(screen);
        {
            let doc = state.document.borrow();
            assert!(
                doc.id_map.contains_key("page-a"),
                "fixture A loaded"
            );
        }

        // A click listener navigates (chat-app error-recovery shape): the
        // enqueued assign is drained by the loop and loads the target path.
        let engine = state.engine.as_ref().expect("runtime");
        let target = path_b.to_str().expect("utf8").replace('\\', "/");
        engine
            .execute_script(&format!("location.assign('{target}');"))
            .expect("assign");

        let request = state.take_pending_navigation().expect("queued assign");
        let (path_string, scripting) = state.resolve_navigation(&request);
        assert_eq!(request, NavigationRequest::Assign(target.clone()));
        assert_eq!(path_string, target);
        let swapped = as_page(load_page_screen_with_scripting(
            &path_string,
            Viewport::default(),
            scripting,
        ));
        {
            let doc = swapped.document.borrow();
            assert!(
                doc.id_map.contains_key("page-b"),
                "the drained assign must load the assigned page"
            );
            assert!(
                !doc.id_map.contains_key("page-a"),
                "the previous page must be gone"
            );
        }
        let _ = std::fs::remove_file(path_a);
        let _ = std::fs::remove_file(path_b);
    }

    #[test]
    fn drained_assign_same_path_reloads_without_dedup() {
        let path = write_fixture(
            "assign-same",
            "<html><body><p id=\"x\">x</p>\
             <script>window.addEventListener('DOMContentLoaded', function() {\
                document.appendChild(document._documentRootRaw(), document.createElement('div'));\
             });</script></body></html>",
        );
        let screen = load_page_screen_with_scripting(
            path.to_str().expect("utf8"),
            Viewport::default(),
            true,
        );
        let state = as_page(screen);
        let node_count = state.document.borrow().nodes.len();

        // Assigning the same path is a normal reload (no dedup in v1): the
        // drained load rebuilds a fresh document, so the boot-time mutation
        // is gone again.
        let engine = state.engine.as_ref().expect("runtime");
        let current = state.current_path.borrow().clone();
        engine
            .execute_script(&format!("location.assign('{}');", current.replace('\\', "/")))
            .expect("assign same path");

        let request = state.take_pending_navigation().expect("queued assign");
        let (path_string, scripting) = state.resolve_navigation(&request);
        let reloaded = as_page(load_page_screen_with_scripting(
            &path_string,
            Viewport::default(),
            scripting,
        ));
        assert_eq!(
            reloaded.document.borrow().nodes.len(),
            node_count,
            "assign-same-path must reload a fresh document"
        );
        assert!(
            reloaded.engine.is_some(),
            "the reloaded scripted page re-attaches a runtime"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn navigation_enqueues_from_a_click_listener_and_a_timer() {
        let path_a = write_fixture(
            "nav-src",
            "<html><body><p id=\"b\">hit</p></body></html>",
        );
        let path_b = write_fixture(
            "nav-dst",
            "<html><body><p id=\"dst\">B</p></body></html>",
        );

        // A click listener enqueues an assign (the re-entrancy rule: enqueue
        // and return; nothing loads inside the click dispatch).
        let scripted = write_fixture(
            "nav-click",
            &format!(
                "<html><body><p id=\"b\">hit</p></body>\
                 <script>document.getElementById('b').addEventListener('click', function() {{\
                    location.assign('{}');\
                 }});</script></html>",
                path_b.to_str().expect("utf8").replace('\\', "/")
            ),
        );
        let screen = load_page_screen_with_scripting(
            scripted.to_str().expect("utf8"),
            Viewport::default(),
            true,
        );
        let state = as_page(screen);
        let (cx, cy) = {
            let doc = state.document.borrow();
            let p_id = *doc.id_map.get("b").expect("p id");
            let p_taffy = match doc.nodes.get(p_id) {
                Some(inoda_core::dom::Node::Element(data)) => {
                    data.taffy_node.expect("p taffy node")
                }
                _ => panic!("p is not an element"),
            };
            let layout = doc.taffy_tree.layout(p_taffy).expect("p layout");
            (
                layout.location.x + layout.size.width / 2.0,
                layout.location.y + layout.size.height / 2.0,
            )
        };
        let engine = state.engine.as_ref().expect("runtime");
        engine.dispatch_click(cx, cy).expect("click");
        let request = state.take_pending_navigation().expect("click enqueued");
        assert!(matches!(request, NavigationRequest::Assign(_)));
        assert!(
            state.take_pending_navigation().is_none(),
            "the queue drains once"
        );

        // A timer enqueues a reload: pump() fires the due timer, whose
        // callback only enqueues.
        engine
            .execute_script("setTimeout(function() { location.reload(); }, 0);")
            .expect("schedule timer");
        assert!(
            state.take_pending_navigation().is_none(),
            "the timer must not have fired before pump()"
        );
        engine.pump();
        let request = state.take_pending_navigation().expect("timer enqueued");
        assert_eq!(request, NavigationRequest::Reload);
        let _ = std::fs::remove_file(path_a);
        let _ = std::fs::remove_file(path_b);
        let _ = std::fs::remove_file(scripted);
    }

    #[test]
    fn click_dispatch_end_to_end_mutations_rerender() {
        let path = write_fixture(
            "click-e2e",
            "<html><body><p id=\"b\" style=\"background-color: #ffffff\">hit</p></body>\
             <script>document.getElementById('b').addEventListener('click', function() {\
                this.setAttribute('style', 'background-color: #ff0000');\
                document.appendChild(document._documentRootRaw(), document.createElement('div'));\
             });</script></html>",
        );
        let viewport = Viewport::default();
        let screen = load_page_screen_with_scripting(
            path.to_str().expect("utf8"),
            viewport,
            true,
        );
        let mut state = as_page(screen);
        let initial = state.render(viewport).expect("initial render");

        // Click at the paragraph's box center (scroll 0: view == document
        // coordinates). Clear the load-time dirty flag first (parse +
        // boot-script mutations mark it; the shell's first frame consumes
        // it) so the click's dirty-marking is what this test observes.
        let (cx, cy) = {
            let doc = state.document.borrow();
            let p_id = *doc.id_map.get("b").expect("p id");
            let p_taffy = match doc.nodes.get(p_id) {
                Some(inoda_core::dom::Node::Element(data)) => {
                    data.taffy_node.expect("p taffy node")
                }
                _ => panic!("p is not an element"),
            };
            let layout = doc.taffy_tree.layout(p_taffy).expect("p layout");
            (
                layout.location.x + layout.size.width / 2.0,
                layout.location.y + layout.size.height / 2.0,
            )
        };
        state.document.borrow_mut().dirty = false;
        let node_count_before = state.document.borrow().nodes.len();
        state
            .engine
            .as_ref()
            .expect("runtime")
            .dispatch_click(cx, cy)
            .expect("click");

        // The listener mutated the DOM (setAttribute + appendChild): the
        // dirty flag routes through the standard content-dirt re-render.
        assert!(state.document.borrow().dirty);
        assert_eq!(
            state.document.borrow().nodes.len(),
            node_count_before + 1,
            "the listener's appendChild added one node"
        );
        let rerendered = state.rerender(viewport).expect("rerender");

        // The re-render shows the mutation: the paragraph's background is
        // red at the click point (initially white).
        let initial_pixel = initial.pixel(cx as u32, cy as u32).expect("in bounds");
        let rerendered_pixel = rerendered
            .pixel(cx as u32, cy as u32)
            .expect("in bounds");
        assert!(
            initial_pixel.red() > 200 && initial_pixel.green() > 200,
            "the fixture starts white at the click point"
        );
        assert!(
            rerendered_pixel.red() > 200
                && rerendered_pixel.green() < 100
                && rerendered_pixel.blue() < 100,
            "the setAttribute mutation must be visible after rerender()"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn pump_wiring_fires_timer_mutations() {
        let path = write_fixture(
            "pump",
            "<html><body><p id=\"x\">x</p>\
             <script>setTimeout(function() {\
                document.getElementById('x').setAttribute('data-timer', 'fired');\
             }, 0);</script></body></html>",
        );
        let screen = load_page_screen_with_scripting(
            path.to_str().expect("utf8"),
            Viewport::default(),
            true,
        );
        let state = as_page(screen);

        let has_flag = |state: &PageRenderState| {
            let doc = state.document.borrow();
            let x = *doc.id_map.get("x").expect("x id");
            match doc.nodes.get(x) {
                Some(inoda_core::dom::Node::Element(data)) => data
                    .attributes
                    .iter()
                    .any(|(key, _)| key == "data-timer"),
                _ => false,
            }
        };
        assert!(
            !has_flag(&state),
            "the timer must not have fired during the load"
        );
        let engine = state.engine.as_ref().expect("runtime");
        engine.pump();
        assert!(has_flag(&state), "pump() must fire the due timer");
        assert!(
            state.document.borrow().dirty,
            "the timer's mutation marks the document dirty"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn no_script_skips_execution_and_runtime() {
        let path = write_fixture(
            "no-script",
            "<html><body><p id=\"x\">plain</p>\
             <noscript><p id=\"fallback\">fallback</p></noscript>\
             <script>document.getElementById('x').setAttribute('data-js', 'ran');</script>\
             </body></html>",
        );
        let loaded = load_document(path.to_str().expect("utf8"), false).expect("load");
        assert!(
            loaded.engine.is_none(),
            "--no-script must never allocate the runtime"
        );
        let doc = loaded.document.borrow();
        let x = *doc.id_map.get("x").expect("x id");
        let script_ran = match doc.nodes.get(x) {
            Some(inoda_core::dom::Node::Element(data)) => data
                .attributes
                .iter()
                .any(|(key, _)| key == "data-js"),
            _ => false,
        };
        assert!(!script_ran, "no script may execute under --no-script");
        assert!(
            doc.id_map.contains_key("fallback"),
            "<noscript> content must parse as elements under --no-script"
        );
        assert!(!doc.scripting_enabled());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn no_script_noscript_content_lays_out() {
        // The render-path half of the --no-script story: with scripting off,
        // noscript is not inert, so its child element gets a layout box
        // (with scripting on it is raw text and gets none).
        let path = write_fixture(
            "noscript-layout",
            "<html><body><p id=\"fallback\">fallback</p></body></html>",
        );
        let loaded = load_document(path.to_str().expect("utf8"), false).expect("load");
        let mut doc = loaded.document.borrow_mut();
        let mut font_system = cosmic_text::FontSystem::new();
        let mut buffers = std::collections::HashMap::new();
        let viewport = doc.viewport();
        inoda_core::layout::compute_layout(
            &mut doc,
            viewport.width as f32,
            viewport.height as f32,
            &mut font_system,
            &mut buffers,
        );
        let fallback = *doc.id_map.get("fallback").expect("fallback id");
        let laid_out = match doc.nodes.get(fallback) {
            Some(inoda_core::dom::Node::Element(data)) => data.taffy_node.is_some(),
            _ => false,
        };
        assert!(
            laid_out,
            "noscript children must lay out (and render) under scripting-off"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn boot_navigation_from_the_runtime_is_queued_not_executed_inline() {
        // A boot script navigating enqueues into the pending cell; the
        // engine-level attach must not run any pipeline work inside script
        // execution (the re-entrancy rule). Headless single-shot callers
        // never drain it.
        let path = write_fixture(
            "boot-nav",
            "<html><body><p>x</p><script>location.assign('somewhere.html');</script></body></html>",
        );
        let loaded = load_document(path.to_str().expect("utf8"), true).expect("load");
        let engine = loaded.engine.expect("runtime");
        assert!(
            engine.boot_script_errors.is_empty(),
            "navigation enqueue is not an error"
        );
        let pending = loaded
            .pending_navigation
            .borrow()
            .clone();
        assert_eq!(
            pending,
            Some(NavigationRequest::Assign("somewhere.html".to_string())),
            "the boot-time assign is queued for the interactive loop to drain"
        );
        drop(Rc::clone(&engine.document));
        let _ = std::fs::remove_file(path);
    }

    const EXTERNAL_FIXTURE: &str = "../fixtures/scripts/S-01-external-script-mutation/index.html";
    const DYNAMIC_FIXTURE: &str = "../fixtures/scripts/S-02-dynamic-script-mutation/index.html";

    #[test]
    fn external_script_fixture_mutates_the_dom_during_load() {
        // The discover -> deliver -> attach order means the external script's
        // bytes are stored before the boot pass reads them.
        let state = PageRenderState::load_with_scripting(EXTERNAL_FIXTURE, true).expect("load");
        let dump = inoda_core::dom::dump_dom(&state.document.borrow());
        assert!(
            dump.contains("data-executed=\"yes\""),
            "the external script mutated the DOM: {dump}"
        );
    }

    #[test]
    fn headless_render_shows_the_external_script_mutation() {
        let scripted = super::render_page(EXTERNAL_FIXTURE, true).expect("scripted render");
        let inert = super::render_page(EXTERNAL_FIXTURE, false).expect("inert render");
        assert_ne!(
            scripted.data(),
            inert.data(),
            "the external script's mutation must reach the rendered frame"
        );
    }

    #[test]
    fn dump_dom_path_executes_external_scripts() {
        let dump = super::dump_dom_document(EXTERNAL_FIXTURE, true).expect("dump");
        assert!(
            dump.contains("data-executed=\"yes\""),
            "the dump path runs the same discover -> deliver -> attach order: {dump}"
        );
        let inert = super::dump_dom_document(EXTERNAL_FIXTURE, false).expect("dump");
        assert!(
            !inert.contains("data-executed=\"yes\""),
            "scripting off leaves the page inert"
        );
    }

    #[test]
    fn dynamic_script_fixture_executes_within_a_few_frames() {
        let state = PageRenderState::load_with_scripting(DYNAMIC_FIXTURE, true).expect("load");
        let before = inoda_core::dom::dump_dom(&state.document.borrow());
        assert!(
            !before.contains("data-executed=\"yes\""),
            "the dynamic script has not run before the first pump"
        );

        let mut executed = false;
        for _ in 0..4 {
            if let Some(engine) = &state.engine {
                engine.pump();
            }
            {
                let mut doc = state.document.borrow_mut();
                state.loader.deliver_all(&mut doc);
            }
            if let Some(engine) = &state.engine {
                engine.pump();
            }
            let dump = inoda_core::dom::dump_dom(&state.document.borrow());
            if dump.contains("data-executed=\"yes\"") {
                executed = true;
                break;
            }
        }
        assert!(
            executed,
            "the dynamically inserted script must load and execute within a few frames"
        );
    }

    #[test]
    fn headless_capture_does_not_execute_dynamic_scripts() {
        // Documented asymmetry: a one-shot capture never pumps, so a
        // dynamically inserted script is requested but never loaded.
        let dump = super::dump_dom_document(DYNAMIC_FIXTURE, true).expect("dump");
        assert!(
            !dump.contains("data-executed=\"yes\""),
            "headless captures execute boot scripts only: {dump}"
        );
    }

    #[test]
    fn runtime_keydown_mutation_reaches_the_dirty_rerender_path() {
        let path = write_fixture(
            "keyboard-mutation",
            "<html><body><p id=\"target\">target</p>\
             <script>document.addEventListener('keydown', function() {\
                 document.getElementById('target').setAttribute('data-keydown', 'seen');\
             });</script></body></html>",
        );
        let viewport = Viewport::default();
        let mut state = as_page(load_page_screen_with_scripting(
            path.to_str().expect("utf8"),
            viewport,
            true,
        ));
        state.document.borrow_mut().dirty = false;

        let prevented = handle_key(
            &state.document,
            state.engine.as_ref(),
            key_data("ArrowLeft"),
            Modifiers::default(),
            None,
        );
        assert!(!prevented);
        assert!(state.document.borrow().dirty);
        assert_eq!(
            element_attribute(&state, "target", "data-keydown").as_deref(),
            Some("seen")
        );
        state.rerender(viewport).expect("dirty rerender");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn runtime_typing_emits_input_events_and_enter_emits_change() {
        let path = write_fixture(
            "keyboard-typing",
            "<html><body><input id=\"field\">\
             <script>\
             var field = document.getElementById('field');\
             var inputs = 0; var changes = 0;\
             field.addEventListener('input', function() {\
                 inputs += 1; field.setAttribute('data-inputs', String(inputs));\
             });\
             field.addEventListener('change', function() {\
                 changes += 1; field.setAttribute('data-changes', String(changes));\
             });\
             </script></body></html>",
        );
        let state = as_page(load_page_screen_with_scripting(
            path.to_str().expect("utf8"),
            Viewport::default(),
            true,
        ));
        let engine = state.engine.as_ref().expect("runtime");

        assert!(!handle_key(
            &state.document,
            Some(engine),
            key_data("Tab"),
            Modifiers::default(),
            None,
        ));
        for key in ["a", "b", "Enter"] {
            assert!(!handle_key(
                &state.document,
                Some(engine),
                key_data(key),
                Modifiers::default(),
                None,
            ));
        }

        assert_eq!(
            element_attribute(&state, "field", "data-inputs").as_deref(),
            Some("2")
        );
        assert_eq!(
            element_attribute(&state, "field", "data-changes").as_deref(),
            Some("1")
        );
        let field = *state.document.borrow().id_map.get("field").expect("field");
        assert_eq!(
            state
                .document
                .borrow()
                .input_value(field)
                .expect("live value")
                .value,
            "ab"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn prevented_arrow_down_blocks_the_shell_scroll_default() {
        let path = write_fixture(
            "keyboard-scroll-gate",
            "<html><body><div style=\"height:500px\">spacer</div>\
             <p>scroll content</p>\
             <script>globalThis.__block = true;\
             document.addEventListener('keydown', function(e) {\
                 if (e.key === 'ArrowDown' && globalThis.__block) e.preventDefault();\
             });</script></body></html>",
        );
        let state = as_page(load_page_screen_with_scripting(
            path.to_str().expect("utf8"),
            Viewport::default(),
            true,
        ));
        let engine = state.engine.as_ref().expect("runtime");

        let prevented = handle_key(
            &state.document,
            Some(engine),
            key_data("ArrowDown"),
            Modifiers::default(),
            Some(40.0),
        );
        assert!(prevented);
        assert_eq!(state.document.borrow().scroll_y(), 0.0);

        engine
            .execute_script("globalThis.__block = false;")
            .expect("enable scrolling");
        let prevented = handle_key(
            &state.document,
            Some(engine),
            key_data("ArrowDown"),
            Modifiers::default(),
            Some(40.0),
        );
        assert!(!prevented);
        assert_eq!(state.document.borrow().scroll_y(), 40.0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn keyup_listener_error_does_not_reenable_the_scroll_default() {
        let path = write_fixture(
            "keyboard-keyup-error",
            "<html><body><div style=\"height:500px\">spacer</div>\
             <p>scroll content</p>\
             <script>document.addEventListener('keydown', function(e) {\
                 if (e.key === 'ArrowDown') e.preventDefault();\
             });\
             document.addEventListener('keyup', function() {\
                 throw new Error('keyup failed');\
             });</script></body></html>",
        );
        let state = as_page(load_page_screen_with_scripting(
            path.to_str().expect("utf8"),
            Viewport::default(),
            true,
        ));
        let engine = state.engine.as_ref().expect("runtime");

        let prevented = handle_key(
            &state.document,
            Some(engine),
            key_data("ArrowDown"),
            Modifiers::default(),
            Some(40.0),
        );
        assert!(prevented);
        assert_eq!(state.document.borrow().scroll_y(), 0.0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn no_runtime_key_path_still_traverses_focus_and_scrolls() {
        let path = write_fixture(
            "keyboard-no-runtime",
            "<html><body><input id=\"field\"><button id=\"button\">next</button>\
             <div style=\"height:500px\">spacer</div></body></html>",
        );
        let state = as_page(load_page_screen_with_scripting(
            path.to_str().expect("utf8"),
            Viewport::default(),
            true,
        ));
        assert!(state.engine.is_none());

        assert!(!handle_key(
            &state.document,
            None,
            key_data("Tab"),
            Modifiers::default(),
            None,
        ));
        assert_eq!(
            state.document.borrow().active_element,
            Some(*state.document.borrow().id_map.get("field").expect("field"))
        );
        assert!(!handle_key(
            &state.document,
            None,
            key_data("Tab"),
            Modifiers::default(),
            None,
        ));
        assert_eq!(
            state.document.borrow().active_element,
            Some(
                *state
                    .document
                    .borrow()
                    .id_map
                    .get("button")
                    .expect("button")
            )
        );

        assert!(!handle_key(
            &state.document,
            None,
            key_data("ArrowDown"),
            Modifiers::default(),
            Some(40.0),
        ));
        assert_eq!(state.document.borrow().scroll_y(), 40.0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn throwing_key_listener_is_logged_and_treated_as_not_prevented() {
        let path = write_fixture(
            "keyboard-throw",
            "<html><body><input id=\"field\">\
             <script>document.addEventListener('keydown', function() {\
                 throw new Error('keyboard listener failed');\
             });</script></body></html>",
        );
        let state = as_page(load_page_screen_with_scripting(
            path.to_str().expect("utf8"),
            Viewport::default(),
            true,
        ));
        let engine = state.engine.as_ref().expect("runtime");
        let field = *state.document.borrow().id_map.get("field").expect("field");
        state.document.borrow_mut().focus_node(field);

        let prevented = handle_key(
            &state.document,
            Some(engine),
            key_data("a"),
            Modifiers::default(),
            None,
        );
        assert!(!prevented);
        assert_eq!(
            state
                .document
                .borrow()
                .input_value(field)
                .expect("live value")
                .value,
            "a",
            "the fail-open default action still types"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn pointer_path_commits_change_before_dispatching_click() {
        let path = write_fixture(
            "keyboard-pointer-order",
            "<html><body><input id=\"field\" style=\"width:40px;height:20px\">\
             <button id=\"button\">go</button>\
             <script>\
             var field = document.getElementById('field');\
             var button = document.getElementById('button');\
             field.addEventListener('change', function() {\
                 button.setAttribute('data-order', 'change');\
             });\
             button.addEventListener('click', function() {\
                 var order = button.getAttribute('data-order') || '';\
                 button.setAttribute('data-order', order + ',click');\
             });\
             </script></body></html>",
        );
        let state = as_page(load_page_screen_with_scripting(
            path.to_str().expect("utf8"),
            Viewport::default(),
            true,
        ));
        let engine = state.engine.as_ref().expect("runtime");
        handle_key(
            &state.document,
            Some(engine),
            key_data("Tab"),
            Modifiers::default(),
            None,
        );
        handle_key(
            &state.document,
            Some(engine),
            key_data("a"),
            Modifiers::default(),
            None,
        );

        let center = |id: &str| {
            let doc = state.document.borrow();
            let node_id = *doc.id_map.get(id).expect("element id");
            let taffy = match doc.nodes.get(node_id) {
                Some(inoda_core::dom::Node::Element(data)) => {
                    data.taffy_node.expect("element layout")
                }
                _ => panic!("element"),
            };
            let layout = doc.taffy_tree.layout(taffy).expect("element layout");
            (
                layout.location.x + layout.size.width / 2.0,
                layout.location.y + layout.size.height / 2.0,
            )
        };
        handle_pointer(
            &state.document,
            Some(engine),
            1000.0,
            1000.0,
            Modifiers::default(),
        );
        assert_eq!(
            element_attribute(&state, "button", "data-order"),
            None,
            "a pointer press without a focus change does not commit"
        );
        assert!(state.document.borrow().pending_input_change().is_some());

        let (button_x, button_y) = center("button");
        handle_pointer(
            &state.document,
            Some(engine),
            button_x,
            button_y,
            Modifiers::default(),
        );
        assert_eq!(
            element_attribute(&state, "button", "data-order").as_deref(),
            Some("change,click")
        );
        let _ = std::fs::remove_file(path);
    }
}
