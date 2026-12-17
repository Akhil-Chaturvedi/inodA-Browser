//! Arena-based DOM tree.
//!
//! Uses `generational_arena` for O(1) insertion and deletion without
//! index invalidation. Nodes can be safely removed and their indices
//! will not be reused until the generation wraps.
//!
//! Standard HTML tag names are interned as `string_cache::DefaultAtom`
//! for pointer-equality comparison. Custom element names and all attribute
//! keys and values are stored as `String` to prevent unbounded growth of
//! the global intern pool.
//!
//! Parent pointers are stored directly on nodes to keep parent traversal
//! cache-friendly and avoid hashmap overhead in embedded environments.
//!
//! `ComputedStyle` is stored directly inside `ElementData` and `TextData`, populated once
//! during style resolution. Layout and rendering read directly from it rather
//! than scanning dynamic trees.
//!
//! `dump_dom` serializes the current arena as indented, escaped HTML for
//! diagnostics. It is iterative and reconstructs class and recognized inline
//! style declarations from their dedicated storage. `dump_styles` emits the
//! resolved element and text styles as JSON with stable node identifiers.
//! `Document::estimate_memory_bytes` provides a portable estimate of arena
//! capacity and owned DOM allocations; selector/atom/allocator internals are
//! explicitly outside that estimate. A private `Viewport` defaults to 240x320
//! and changes only through the validating, dirty-marking setter used by the
//! versioned `hal::HostHal` contract. The document scroll offset (plan task
//! 1.7) is private for the same reason and moves only through the clamping
//! `scroll_by`/`scroll_to` accessors; it is a view transform and never marks
//! the document dirty (horizontal scrolling is locked at 0 for v1). The
//! document URL string and device pixel ratio (plan task 1.8) are private
//! state set by the host (`set_url` at load; `set_device_pixel_ratio` from a
//! future OS shell) and exposed to scripts only through the `window.location`
//! and `window.devicePixelRatio` surfaces; neither marks the document dirty.
//! Document readiness (plan task 1.9a) moves only through the attach
//! pipeline (`Loading` -> `Interactive` -> `Complete`), and the scripting
//! permission (default true) is set pre-attach by the host; with scripting
//! off, `noscript` parses as real elements and is not inert.
//!
//! **Text-input state** (implementation-plan task 1.10): `input_values` holds
//! one live value only for a text input that received an edit. The value is
//! seeded from the `value` attribute, while that attribute remains the
//! default and is never rewritten by typing. A `dirty` flag replaces a
//! second value snapshot, and `pending_input_change` identifies the one
//! input eligible for a `change` commit. Value-only edits do not mark the
//! document dirty because controls do not render their values until task
//! 5.1. The interim per-field ceiling is 4 KiB; task 1.16 replaces it with
//! the budgeted cap. Removing an input clears its pending change; the
//! 60-tick garbage-collection sweep prunes live-value entries whose nodes no
//! longer exist. The `js::tests` keyboard cases cover seeding, deletion,
//! cleanup, dirty-flag separation, and the interim cap.
//!
//! **Resource scheduling** (implementation-plan task 1.26): after parsing,
//! `Document::discover_resources(&mut doc, loader)` walks the arena once and
//! hands each discovered subresource (`link[rel=stylesheet]` href,
//! `script[src]`, `img[src]`) to the host's `ResourceLoader` with an
//! engine-issued `ResourceId`. The host completes each request through
//! `Document::resource_ready(id, result)` after discovery returns — never
//! re-entrantly inside `request()`. Fetched bytes are stored per element in
//! `ElementData::resource` (no kind is stored; the tag provides context);
//! `Document::stored_resource_bytes()` reports the stored byte capacity.
//! Rendering gates on the outstanding-stylesheet count reaching zero
//! (`stylesheets_settled`); failed stylesheets count as settled (fail-open).
//! Late image completions store silently; script completions enter the
//! dynamic script queue. A completion whose element was freed mid-flight
//! drops the bytes but still settles the counter.
//! Known scope limits: no byte caps (stylesheet caps are 2.26, script caps
//! 1.16, image working-set 4.4), no URL deduplication or cache (6.3), no
//! `data:` URLs (4.10), `srcset`-only images are not requested (4.9), and
//! link `media`/`disabled` attributes are ignored — stylesheets load
//! regardless until `@media` evaluation (2.9).
//!
//! **Script scheduling** (implementation-plan task 1.9b): the document owns
//! the per-element script state machine (`Candidate` → `InFlight` → `Ready`
//! → terminal `Started`) and the two FIFOs that make request order
//! (insertion order) and execution order (completion order) deterministic.
//! `Document::note_script_candidate` and
//! `Document::note_script_candidates_in_subtree` are the public document
//! APIs the insertion hooks use: `Document::append_child` calls the subtree
//! form after a successful insertion, and the JS `setAttribute` native calls
//! the single-node form after a successful `src` write. Both are gated on
//! `runtime_attached`, which is set when a script runtime is constructed and
//! only while scripting is enabled — so parser insertions (which happen
//! before the runtime exists) never become load candidates, and a
//! scripting-off document never requests one. `Document::request_script_resource`
//! issues one targeted request through the existing `ResourceLoader`
//! contract; `Document::resource_ready` routes script completions into the
//! ready queue. The 60-tick garbage-collection sweep prunes state entries
//! whose nodes no longer exist. Template subtrees are inert: their scripts
//! are never marked, never requested, and never executed.

use crate::ResourceError;
use generational_arena::{Arena, Index};

mod dump;
mod tags;

pub use dump::{dump_dom, dump_styles};
pub(crate) use dump::{node_key, push_json_number, push_json_string};

/// Elements whose subtrees layout and rendering skip entirely.
///
/// Until a UA stylesheet exists (implementation-plan task 2.18), this is the
/// hardcoded equivalent of the UA `display: none` rules for raw-text and
/// inert elements: `<script>` and `<noscript>` (with scripting enabled,
/// `noscript` parses as raw text) would otherwise render their source as
/// page text, and `<template>` contents are inert per spec. `<style>` text
/// also feeds the stylesheet and must not double as visible text.
/// `head`/`title` are deliberately absent: rendering their text is the
/// pre-html5ever behavior the committed goldens encode, and task 2.18 owns
/// hiding them. Since task 1.9a, `<noscript>` is inert only while scripting
/// is enabled: parsed with the matching html5ever scripting flag off, its
/// children are real elements and must render (the `--no-script` fallback
/// page), while its `script` descendants stay inert (and unexecuted).
pub fn is_inert_element_name(name: &str, scripting_enabled: bool) -> bool {
    match name {
        "template" | "script" | "style" => true,
        "noscript" => scripting_enabled,
        _ => false,
    }
}

pub const MAX_ATTRIBUTES: usize = 32;
pub const MAX_ATTRIBUTE_VALUE_LEN: usize = 16384; // 16 KB per attribute
/// Maximum number of DOM nodes allowed per document.
/// Prevents memory exhaustion on malicious or malformed HTML.
///
/// **Design decision:** This constant is intentionally NOT enforced in `add_node`.
/// Enforcement would require `add_node -> Result<NodeId, Error>`, a breaking API
/// change affecting the HTML parser, JS bridge, and all DOM mutation paths.
/// For the embedded HMI target (host-generated HTML, <500 nodes), the constant
/// documents the design ceiling. If enforcement is needed, it should be added at
/// the HTML parser boundary, not in the arena allocator.
pub const MAX_NODES: usize = 65536;

/// Interim per-field live-value ceiling for the task-1.10 typing model.
///
/// This is a RAM guard, not a product rule. Task 1.16 replaces it with the
/// budgeted input cap.
pub const MAX_INPUT_VALUE_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy)]
pub struct TextMeasureContext {
    pub node_id: NodeId,
    pub font_size: f32,
    pub max_intrinsic_width: f32,
    pub min_intrinsic_width: f32,
    /// Last definite width from Taffy's measure callback (cache when unchanged between probes).
    pub last_measure_width: Option<f32>,
    pub last_line_count: f32,
}

/// Document readiness (plan task 1.9a).
///
/// `Loading` on a fresh document; the task-1.9a attach pipeline moves it to
/// `Interactive` before inline scripts execute and to `Complete` after the
/// `DOMContentLoaded` dispatch. Scripts observe `"interactive"` because they
/// execute post-parse: the spec's mid-parse `"loading"` execution model is
/// not reproducible in a one-shot parser (a documented divergence; scripts
/// that mutate the tree cannot desync the walk because the boot snapshots
/// first and executes second).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReadyState {
    #[default]
    Loading,
    Interactive,
    Complete,
}

/// Execution state for one script element (plan task 1.9b).
///
/// `Candidate` needs a load, `InFlight` has an outstanding resource request,
/// `Ready` has stored bytes awaiting execution, and `Started` is terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptState {
    Candidate,
    InFlight,
    Ready,
    Started,
}

/// Live value state for one edited text input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputValue {
    pub value: String,
    pub dirty: bool,
}

/// Result of applying one key to a live input value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEdit {
    Unchanged,
    Input(NodeId),
    CapacityExceeded(NodeId),
}

/// A DOM document backed by a generational arena.
///
/// **Design decision — monolithic struct:** `Document` holds DOM, CSS, layout, and GC
/// state in a single struct rather than decomposing into `DomTree` + `StyleEngine` +
/// `LayoutEngine`. This forces `Rc<RefCell<Document>>` in the JS bridge, but the
/// single-threaded QuickJS runtime guarantees non-reentrant borrows. Decomposition
/// would be a large refactoring with no functional benefit for the current architecture.
pub struct Document {
    /// **Design decision — generational-arena:** `generational_arena` allocates in chunks
    /// and never releases memory back to the OS. Removed nodes leave empty slots reused
    /// by future insertions. For bounded HMI documents (<500 nodes, ~200KB peak), this
    /// is acceptable. A slab allocator with compaction would add complexity for marginal
    /// gain on devices with 64MB+ RAM.
    pub nodes: Arena<Node>,
    pub root_id: NodeId,
    pub root_font_size: f32,
    viewport: crate::hal::Viewport,
    /// Persistent CSS parsed actively when `<style>` tags change.
    pub stylesheet: crate::css::StyleSheet,
    /// O(1) lookup map for `getElementById`.
    pub id_map: std::collections::HashMap<String, NodeId>,
    /// Iterative deletion queue used by `remove_node` to avoid recursive stack overflow.
    pub dead_nodes: Vec<NodeId>,
    /// Layout invalidation flag. True if DOM was mutated since the last render.
    pub dirty: bool,
    /// Stylesheet invalidation flag. True if `<style>` tags were added or removed.
    pub styles_dirty: bool,
    /// The focused element (`document.activeElement`), or None when nothing
    /// is focused (browsers report `body` there; the `body` getter is plan
    /// task 5.15). Managed by the task-1.6 focus model and `InputHal`.
    pub active_element: Option<NodeId>,
    /// Document scroll offset in logical pixels (plan task 1.7). A view
    /// transform, not content state: changing it never marks `Document::dirty`
    /// (hosts re-present scrolls through a draw-only path). Horizontal
    /// scrolling is locked at 0 for v1 (documented limitation); layout is
    /// scroll-invariant. Access through `scroll_y`/`scroll_by`/`scroll_to`,
    /// which clamp to `[0, max_scroll_y()]`.
    scroll_y: f32,
    pub taffy_tree: taffy::TaffyTree<TextMeasureContext>,
    /// Next value to issue as a `ResourceId`; starts at 1, so 0 is never issued.
    next_resource_id: u64,
    /// In-flight resource requests: engine-issued id -> element and kind.
    /// The mapping is resolved through the arena's generational check at
    /// completion time, so a freed element drops its bytes without panicking.
    resources: std::collections::HashMap<crate::ResourceId, ResourceRequest>,
    /// Outstanding stylesheet requests. Rendering waits for this to reach
    /// zero; failed stylesheets decrement it like successes (fail-open).
    pending_stylesheets: usize,
    /// The document URL as set by the host at load time (plan task 1.8).
    /// State only: URL *resolution* is plan task 1.13. Empty until the host
    /// sets it; exposed to scripts only through the `window.location` object
    /// (`href` getter, `hash` get/set, `hashchange`).
    url: String,
    /// Device pixel ratio reported to scripts as `window.devicePixelRatio`
    /// (plan task 1.8). Defaults to 1.0; a future OS shell sets the true
    /// device value directly through the plain engine-level setter (no HAL
    /// entry in 1.8). The desktop shell's 2x raster scale is a rendering
    /// convenience, not a device property, and keeps the 1.0 default: it is
    /// invisible to CSS and logical layout.
    device_pixel_ratio: f32,
    /// Document readiness (plan task 1.9a), moved only by the attach
    /// pipeline (`Loading` -> `Interactive` -> `Complete`) and reported to
    /// scripts through the `document.readyState` getter.
    ready_state: ReadyState,
    /// Whether the document permits scripts (plan task 1.9a). Default true;
    /// the host sets it pre-attach through the setter. Scripting off means
    /// `JsEngine::attach` performs the state transitions and the
    /// DOMContentLoaded/load dispatches but executes nothing, and the shell
    /// additionally skips creating the runtime entirely; `<noscript>` parsed
    /// with the matching html5ever flag holds real elements that render.
    scripting_enabled: bool,
    /// Per-element script execution state (plan task 1.9b). `Started` is
    /// terminal; the two queues below make request and completion order
    /// deterministic without an arena walk on every pump.
    script_states: std::collections::HashMap<NodeId, ScriptState>,
    /// Script elements awaiting a targeted resource request, in insertion order.
    candidate_scripts: Vec<NodeId>,
    /// Script elements whose bytes are ready, in completion order.
    ready_dynamic_scripts: Vec<NodeId>,
    /// True once a script runtime has been constructed for this document.
    /// Parser insertions happen before this flag is set, so only
    /// script-driven insertions become dynamic load candidates.
    runtime_attached: bool,
    /// Live values for text inputs edited through the task-1.10 keyboard
    /// path. Only edited fields receive an entry.
    input_values: std::collections::HashMap<NodeId, InputValue>,
    /// The last edited input whose value still needs a `change` commit.
    pending_input_change: Option<NodeId>,
}

/// Scheduler bookkeeping for one in-flight resource request.
#[derive(Debug, Clone, Copy)]
struct ResourceRequest {
    element: NodeId,
    kind: crate::ResourceKind,
}

/// A handle into the arena. Generational indices prevent ABA problems.
pub type NodeId = Index;

#[derive(Debug, Clone)]
pub enum Node {
    Element(ElementData),
    Text(TextData),
    Comment(CommentData),
    Doctype(DoctypeData),
    Root(RootData),
}

/// A comment node. Comment data is stored verbatim (no escaping); comments
/// never have children and are skipped by layout and rendering.
#[derive(Debug, Clone)]
pub struct CommentData {
    pub text: String,
    pub parent: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
    pub js_handles: usize,
}

impl Default for CommentData {
    fn default() -> Self {
        CommentData {
            text: String::new(),
            parent: None,
            prev_sibling: None,
            next_sibling: None,
            js_handles: 0,
        }
    }
}

/// A document-type declaration. `None` fields mean the corresponding id was
/// absent or empty in the source. Doctypes never have children; the HTML
/// parser appends them as a child of the arena root.
#[derive(Debug, Clone)]
pub struct DoctypeData {
    pub name: Option<String>,
    pub public_id: Option<String>,
    pub system_id: Option<String>,
    pub parent: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
    pub js_handles: usize,
}

impl Default for DoctypeData {
    fn default() -> Self {
        DoctypeData {
            name: None,
            public_id: None,
            system_id: None,
            parent: None,
            prev_sibling: None,
            next_sibling: None,
            js_handles: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LocalName {
    Standard(string_cache::DefaultAtom),
    Custom(String),
}

impl LocalName {
    /// `tag` must be ASCII-lowercase (HTML tokenizer and `createElement` enforce this).
    pub fn new(tag: &str) -> Self {
        if tags::HTML_TAGS.contains(tag) {
            LocalName::Standard(string_cache::DefaultAtom::from(tag))
        } else {
            LocalName::Custom(tag.to_string())
        }
    }
}

impl std::ops::Deref for LocalName {
    type Target = str;
    fn deref(&self) -> &Self::Target {
        match self {
            LocalName::Standard(atom) => &**atom,
            LocalName::Custom(s) => s.as_str(),
        }
    }
}

impl std::fmt::Display for LocalName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LocalName::Standard(atom) => write!(f, "{}", atom),
            LocalName::Custom(s) => write!(f, "{}", s),
        }
    }
}

/// Strongly-typed CSS property names for O(1) matching during the cascade.
/// Avoids dereferencing `DefaultAtom` to `&str` for every property comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PropertyName {
    Display,
    FlexDirection,
    Width,
    Height,
    MarginTop,
    MarginRight,
    MarginBottom,
    MarginLeft,
    PaddingTop,
    PaddingRight,
    PaddingBottom,
    PaddingLeft,
    BorderTopWidth,
    BorderRightWidth,
    BorderBottomWidth,
    BorderLeftWidth,
    BackgroundColor,
    BorderColor,
    Color,
    FontSize,
    FontFamily,
    FontWeight,
    LineHeight,
    TextAlign,
    Visibility,
    AlignItems,
    JustifyContent,
    FlexWrap,
    FlexGrow,
    FlexShrink,
    RowGap,
    ColumnGap,
    MinWidth,
    MaxWidth,
    MinHeight,
    MaxHeight,
    Position,
    Top,
    Right,
    Bottom,
    Left,
}

pub const NUM_PROPERTIES: usize = 41;

impl PropertyName {
    pub fn to_index(self) -> usize {
        match self {
            PropertyName::Display => 0,
            PropertyName::FlexDirection => 1,
            PropertyName::Width => 2,
            PropertyName::Height => 3,
            PropertyName::MarginTop => 4,
            PropertyName::MarginRight => 5,
            PropertyName::MarginBottom => 6,
            PropertyName::MarginLeft => 7,
            PropertyName::PaddingTop => 8,
            PropertyName::PaddingRight => 9,
            PropertyName::PaddingBottom => 10,
            PropertyName::PaddingLeft => 11,
            PropertyName::BorderTopWidth => 12,
            PropertyName::BorderRightWidth => 13,
            PropertyName::BorderBottomWidth => 14,
            PropertyName::BorderLeftWidth => 15,
            PropertyName::BackgroundColor => 16,
            PropertyName::BorderColor => 17,
            PropertyName::Color => 18,
            PropertyName::FontSize => 19,
            PropertyName::FontFamily => 20,
            PropertyName::FontWeight => 21,
            PropertyName::LineHeight => 22,
            PropertyName::TextAlign => 23,
            PropertyName::Visibility => 24,
            PropertyName::AlignItems => 25,
            PropertyName::JustifyContent => 26,
            PropertyName::FlexWrap => 27,
            PropertyName::FlexGrow => 28,
            PropertyName::FlexShrink => 29,
            PropertyName::RowGap => 30,
            PropertyName::ColumnGap => 31,
            PropertyName::MinWidth => 32,
            PropertyName::MaxWidth => 33,
            PropertyName::MinHeight => 34,
            PropertyName::MaxHeight => 35,
            PropertyName::Position => 36,
            PropertyName::Top => 37,
            PropertyName::Right => 38,
            PropertyName::Bottom => 39,
            PropertyName::Left => 40,
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        Some(match s {
            "display" => PropertyName::Display,
            "flex-direction" => PropertyName::FlexDirection,
            "width" => PropertyName::Width,
            "height" => PropertyName::Height,
            "margin-top" => PropertyName::MarginTop,
            "margin-right" => PropertyName::MarginRight,
            "margin-bottom" => PropertyName::MarginBottom,
            "margin-left" => PropertyName::MarginLeft,
            "padding-top" => PropertyName::PaddingTop,
            "padding-right" => PropertyName::PaddingRight,
            "padding-bottom" => PropertyName::PaddingBottom,
            "padding-left" => PropertyName::PaddingLeft,
            "border-top-width" => PropertyName::BorderTopWidth,
            "border-right-width" => PropertyName::BorderRightWidth,
            "border-bottom-width" => PropertyName::BorderBottomWidth,
            "border-left-width" => PropertyName::BorderLeftWidth,
            "background-color" => PropertyName::BackgroundColor,
            "border-color" => PropertyName::BorderColor,
            "color" => PropertyName::Color,
            "font-size" => PropertyName::FontSize,
            "font-family" => PropertyName::FontFamily,
            "font-weight" => PropertyName::FontWeight,
            "line-height" => PropertyName::LineHeight,
            "text-align" => PropertyName::TextAlign,
            "visibility" => PropertyName::Visibility,
            "align-items" => PropertyName::AlignItems,
            "justify-content" => PropertyName::JustifyContent,
            "flex-wrap" => PropertyName::FlexWrap,
            "flex-grow" => PropertyName::FlexGrow,
            "flex-shrink" => PropertyName::FlexShrink,
            "row-gap" => PropertyName::RowGap,
            "column-gap" => PropertyName::ColumnGap,
            "min-width" => PropertyName::MinWidth,
            "max-width" => PropertyName::MaxWidth,
            "min-height" => PropertyName::MinHeight,
            "max-height" => PropertyName::MaxHeight,
            "position" => PropertyName::Position,
            "top" => PropertyName::Top,
            "right" => PropertyName::Right,
            "bottom" => PropertyName::Bottom,
            "left" => PropertyName::Left,
            _ => return None,
        })
    }

    /// Returns true if this property is CSS-inheritable.
    ///
    /// Only properties with corresponding `ComputedStyle` fields that are actually
    /// applied during the cascade are listed here. Unimplemented properties
    /// (FontFamily, FontWeight, LineHeight, TextAlign) are parsed
    /// and stored but silently discarded — marking them inheritable would waste
    /// cascade time propagating values that are never applied. `Visibility` is
    /// applied and inherited since plan task 1.6 (the focusable computation
    /// reads the computed value).
    pub fn is_inheritable(&self) -> bool {
        matches!(
            self,
            PropertyName::Color | PropertyName::FontSize | PropertyName::Visibility
        )
    }

    /// Returns the CSS property name string (kebab-case) for this variant.
    /// Used by `getAttribute("style")` to reconstruct inline style text.
    pub fn as_str(self) -> &'static str {
        match self {
            PropertyName::Display => "display",
            PropertyName::FlexDirection => "flex-direction",
            PropertyName::Width => "width",
            PropertyName::Height => "height",
            PropertyName::MarginTop => "margin-top",
            PropertyName::MarginRight => "margin-right",
            PropertyName::MarginBottom => "margin-bottom",
            PropertyName::MarginLeft => "margin-left",
            PropertyName::PaddingTop => "padding-top",
            PropertyName::PaddingRight => "padding-right",
            PropertyName::PaddingBottom => "padding-bottom",
            PropertyName::PaddingLeft => "padding-left",
            PropertyName::BorderTopWidth => "border-top-width",
            PropertyName::BorderRightWidth => "border-right-width",
            PropertyName::BorderBottomWidth => "border-bottom-width",
            PropertyName::BorderLeftWidth => "border-left-width",
            PropertyName::BackgroundColor => "background-color",
            PropertyName::BorderColor => "border-color",
            PropertyName::Color => "color",
            PropertyName::FontSize => "font-size",
            PropertyName::FontFamily => "font-family",
            PropertyName::FontWeight => "font-weight",
            PropertyName::LineHeight => "line-height",
            PropertyName::TextAlign => "text-align",
            PropertyName::Visibility => "visibility",
            PropertyName::AlignItems => "align-items",
            PropertyName::JustifyContent => "justify-content",
            PropertyName::FlexWrap => "flex-wrap",
            PropertyName::FlexGrow => "flex-grow",
            PropertyName::FlexShrink => "flex-shrink",
            PropertyName::RowGap => "row-gap",
            PropertyName::ColumnGap => "column-gap",
            PropertyName::MinWidth => "min-width",
            PropertyName::MaxWidth => "max-width",
            PropertyName::MinHeight => "min-height",
            PropertyName::MaxHeight => "max-height",
            PropertyName::Position => "position",
            PropertyName::Top => "top",
            PropertyName::Right => "right",
            PropertyName::Bottom => "bottom",
            PropertyName::Left => "left",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ElementData {
    pub tag_name: LocalName,
    pub attributes: Vec<(String, String)>,
    /// Space-separated class list. Stored as a flat string to minimize heap fragments.
    ///
    /// **Design decision — String vs SmallVec:** Tokenized via `split_whitespace()` during
    /// the CSS cascade. For <500 node HMI, the per-cascade scan cost is negligible compared
    /// to text shaping and layout. A `SmallVec<[String; 4]>` or `HashSet` would avoid
    /// re-tokenization but add allocation complexity and mutation sync overhead when
    /// `setAttribute("class", ...)` is called. The flat string is the simplest correct
    /// representation for the target scale.
    pub classes: String,
    /// Pre-parsed inline styles to bypass re-parsing during the CSS cascade.
    pub cached_inline_styles: Option<Vec<(PropertyName, StyleValue)>>,
    pub parent: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
    pub computed: ComputedStyle,
    pub taffy_node: Option<taffy::NodeId>,
    pub js_handles: usize,
    /// Set true when styles or content change, triggering a text re-shape.
    pub layout_dirty: bool,
    /// Set true when attributes or classes mutate, demanding a CSS cascade recompute.
    pub styles_dirty: bool,
    /// Completed fetch result for this element's discovered subresource
    /// (implementation-plan task 1.26). `None` until the host completes the
    /// request issued during `Document::discover_resources`. No kind is
    /// stored: the tag provides the context (`link` = stylesheet bytes,
    /// `script` = source text, `img` = encoded image bytes). Consumers attach
    /// per tag: 2.11 walks `<link>`, 1.9b executes `<script>`, 4.x decodes
    /// `<img>`. No byte caps at this level (2.26 / 1.16 / 4.4 own those).
    pub resource: Option<Result<Vec<u8>, ResourceError>>,
}

impl ElementData {
    pub fn new(tag_name: LocalName) -> Self {
        ElementData {
            tag_name,
            attributes: Vec::with_capacity(4),
            classes: String::new(),
            cached_inline_styles: None,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            computed: ComputedStyle::default(),
            taffy_node: None,
            js_handles: 0,
            layout_dirty: false,
            styles_dirty: true,
            resource: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TextData {
    pub text: String,
    pub parent: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
    /// Lightweight computed style for text nodes — only carries the two
    /// inheritable properties that layout and rendering actually read
    /// (`font_size`, `color`).  Avoids allocating the full 36-field
    /// `ComputedStyle` struct for every text node in the document.
    pub computed: TextComputedStyle,
    pub taffy_node: Option<taffy::NodeId>,
    pub js_handles: usize,
    /// Set true when text content changes, triggering a re-shape.
    pub layout_dirty: bool,
    /// Triggers inheritable CSS recompute
    pub styles_dirty: bool,
}

impl TextData {
    pub fn new(text: String) -> Self {
        TextData {
            text,
            parent: None,
            prev_sibling: None,
            next_sibling: None,
            computed: TextComputedStyle::default(),
            taffy_node: None,
            js_handles: 0,
            layout_dirty: false,
            styles_dirty: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RootData {
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub taffy_node: Option<taffy::NodeId>,
    pub js_handles: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StyleValue {
    Keyword(string_cache::DefaultAtom),
    LengthPx(f32),
    Percent(f32),
    ViewportWidth(f32),
    ViewportHeight(f32),
    Em(f32),
    Rem(f32),
    Number(f32),
    Color(u8, u8, u8, u8),
    Auto,
    None,
}

/// **Design decision — Eq on float-containing type:** `StyleValue` carries `f32` fields
/// (`LengthPx`, `Percent`, etc.) which technically violate Rust's `Eq` contract (NaN !=
/// NaN). However, all values originate from CSS parsing — never from arithmetic that
/// could produce NaN or -0.0. The `Eq` impl is required for `HashMap` keys and style
/// comparison in the cascade. This invariant is safe as long as no runtime arithmetic
/// produces NaN (enforced by construction through the CSS parser).
impl Eq for StyleValue {}



#[derive(Debug, Clone, PartialEq)]
pub enum DisplayKeyword { Block, Inline, InlineBlock, Flex, Grid, None, ListItem }

#[derive(Debug, Clone, PartialEq)]
pub enum FlexDirectionKeyword { Row, Column }

#[derive(Debug, Clone, PartialEq)]
pub enum AlignItemsKeyword { FlexStart, FlexEnd, Center, Baseline, Stretch }

#[derive(Debug, Clone, PartialEq)]
pub enum JustifyContentKeyword { FlexStart, FlexEnd, Center, SpaceBetween, SpaceAround, SpaceEvenly }

#[derive(Debug, Clone, PartialEq)]
pub enum FlexWrapKeyword { Wrap, WrapReverse, NoWrap }

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PositionKeyword { Static, Relative, Absolute }

/// Computed `visibility` keyword (plan task 1.6).
///
/// The engine parses `visibility` but previously discarded it; the focusable
/// computation needs the computed value for the spec's "being rendered"
/// requirement, so it is now applied and inherited by the cascade like any
/// other computed property. `hidden` and `collapse` both exclude an element
/// from the Tab-reachable set (and from click-to-focus resolution).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisibilityKeyword { Visible, Hidden, Collapse }

/// Pre-calculated native CSS properties to eliminate O(N) tuple lookups during Layout and Rendering loops.
///
/// **Design decision — monolithic struct (~300 bytes):** All CSS properties are stored
/// inline rather than using a sparse/map representation. For the target embedded HMI
/// (<500 nodes, 64MB+ RAM), the total footprint is ~150KB — well within budget. Sparse
/// representations (e.g., `HashMap<PropertyName, StyleValue>`) would add per-property
/// heap allocation and pointer chasing, degrading cache locality for no measurable
/// memory savings at this scale.
#[derive(Debug, Clone, PartialEq)]
pub struct ComputedStyle {
    pub display: DisplayKeyword,
    pub flex_direction: FlexDirectionKeyword,
    pub align_items: AlignItemsKeyword,
    pub justify_content: JustifyContentKeyword,
    pub flex_wrap: FlexWrapKeyword,
    pub width: StyleValue,
    pub height: StyleValue,
    pub min_width: StyleValue,
    pub max_width: StyleValue,
    pub min_height: StyleValue,
    pub max_height: StyleValue,
    /// Top, Right, Bottom, Left. Inline for cache locality and to reduce allocation overhead.
    pub margin: [StyleValue; 4],
    pub padding: [StyleValue; 4],
    pub border_width: [StyleValue; 4],
    pub row_gap: StyleValue,
    pub column_gap: StyleValue,
    pub bg_color: Option<(u8, u8, u8, u8)>,
    pub border_color: Option<(u8, u8, u8, u8)>,
    pub font_size: f32,
    pub color: (u8, u8, u8, u8),
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub position: PositionKeyword,
    /// Top, Right, Bottom, Left inset values.
    pub inset: [StyleValue; 4],
    pub visibility: VisibilityKeyword,
}

// Eq on float-containing struct — safe by construction, see StyleValue Eq comment.
impl Eq for ComputedStyle {}

impl Default for ComputedStyle {
    fn default() -> Self {
        ComputedStyle {
            display: DisplayKeyword::Block,
            flex_direction: FlexDirectionKeyword::Row,
            align_items: AlignItemsKeyword::Stretch,
            justify_content: JustifyContentKeyword::FlexStart,
            flex_wrap: FlexWrapKeyword::NoWrap,
            width: StyleValue::Auto,
            height: StyleValue::Auto,
            min_width: StyleValue::Auto,
            max_width: StyleValue::Auto,
            min_height: StyleValue::Auto,
            max_height: StyleValue::Auto,
            margin: [
                StyleValue::LengthPx(0.0),
                StyleValue::LengthPx(0.0),
                StyleValue::LengthPx(0.0),
                StyleValue::LengthPx(0.0),
            ],
            padding: [
                StyleValue::LengthPx(0.0),
                StyleValue::LengthPx(0.0),
                StyleValue::LengthPx(0.0),
                StyleValue::LengthPx(0.0),
            ],
            border_width: [
                StyleValue::LengthPx(0.0),
                StyleValue::LengthPx(0.0),
                StyleValue::LengthPx(0.0),
                StyleValue::LengthPx(0.0),
            ],
            row_gap: StyleValue::LengthPx(0.0),
            column_gap: StyleValue::LengthPx(0.0),
            bg_color: None,
            border_color: None,
            font_size: 16.0,
            color: (0, 0, 0, 255),
            flex_grow: 0.0,
            flex_shrink: 1.0,
            position: PositionKeyword::Static,
            inset: [StyleValue::Auto, StyleValue::Auto, StyleValue::Auto, StyleValue::Auto],
            visibility: VisibilityKeyword::Visible,
        }
    }
}

/// Lightweight computed style for text nodes.  Text nodes only carry the two
/// inheritable properties that layout and rendering actually read (`font_size`
/// and `color`), avoiding the full `ComputedStyle` overhead for every text
/// node in the document.
#[derive(Debug, Clone, PartialEq)]
pub struct TextComputedStyle {
    pub font_size: f32,
    pub color: (u8, u8, u8, u8),
}

// Eq on float-containing struct — safe by construction, see StyleValue Eq comment.
impl Eq for TextComputedStyle {}

impl Default for TextComputedStyle {
    fn default() -> Self {
        TextComputedStyle {
            font_size: 16.0,
            color: (0, 0, 0, 255),
        }
    }
}

impl TextComputedStyle {
    /// Construct from the inheritable fields of a parent `ComputedStyle`.
    /// Used by the cascade to propagate inherited values into text nodes.
    pub fn from_computed(src: &ComputedStyle) -> Self {
        TextComputedStyle {
            font_size: src.font_size,
            color: src.color,
        }
    }
}

impl Default for Document {
    fn default() -> Self {
        let mut arena = Arena::new();
        let root_id = arena.insert(Node::Root(RootData {
            first_child: None,
            last_child: None,
            taffy_node: None,
            js_handles: 0,
        }));
        Document {
            nodes: arena,
            root_id,
            root_font_size: 16.0,
            viewport: crate::hal::Viewport::default(),
            stylesheet: crate::css::StyleSheet::default(),
            id_map: std::collections::HashMap::new(),
            dead_nodes: Vec::new(),
            dirty: true,
            styles_dirty: true,
            active_element: None,
            scroll_y: 0.0,
            taffy_tree: taffy::TaffyTree::new(),
            next_resource_id: 1,
            resources: std::collections::HashMap::new(),
            pending_stylesheets: 0,
            url: String::new(),
            device_pixel_ratio: 1.0,
            ready_state: ReadyState::Loading,
            scripting_enabled: true,
            script_states: std::collections::HashMap::new(),
            candidate_scripts: Vec::new(),
            ready_dynamic_scripts: Vec::new(),
            runtime_attached: false,
            input_values: std::collections::HashMap::new(),
            pending_input_change: None,
        }
    }
}

impl Document {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn viewport(&self) -> crate::hal::Viewport {
        self.viewport
    }

    /// The document URL string set by the host at load time (plan task 1.8).
    /// Empty when unset. State only: resolution, joining, and `<base href>`
    /// are plan task 1.13.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Sets the document URL string (plan task 1.8). The host calls this at
    /// load time, before a script runtime attaches, so boot scripts observe
    /// the loaded URL through `location.href`. Never marks the document
    /// dirty: the URL is not content.
    pub fn set_url(&mut self, url: &str) {
        self.url = url.to_string();
    }

    /// The device pixel ratio reported to scripts as
    /// `window.devicePixelRatio` (plan task 1.8). Defaults to 1.0.
    pub fn device_pixel_ratio(&self) -> f32 {
        self.device_pixel_ratio
    }

    /// Sets the device pixel ratio (plan task 1.8). A plain engine-level
    /// setter, not a HAL entry in 1.8: a future OS shell sets the true device
    /// value directly. The desktop shell keeps the 1.0 default (its 2x raster
    /// scale is a rendering convenience, not a device property).
    pub fn set_device_pixel_ratio(&mut self, ratio: f32) {
        self.device_pixel_ratio = ratio;
    }

    /// The document readiness (plan task 1.9a), reported to scripts through
    /// the `document.readyState` getter as `"loading"`/`"interactive"`/
    /// `"complete"`.
    pub fn ready_state(&self) -> ReadyState {
        self.ready_state
    }

    /// Moves the document readiness (plan task 1.9a). Internal to the attach
    /// pipeline in v1: `Loading` -> `Interactive` before inline scripts
    /// execute, `Complete` after the DOMContentLoaded dispatch.
    pub fn set_ready_state(&mut self, state: ReadyState) {
        self.ready_state = state;
    }

    /// Whether the document permits scripts (plan task 1.9a). Default true.
    pub fn scripting_enabled(&self) -> bool {
        self.scripting_enabled
    }

    /// Sets the scripting permission (plan task 1.9a). The host calls this
    /// pre-attach (or parses with the matching html5ever flag through
    /// `html::parse_html_with_scripting`, which records the same value
    /// here). Scripting off: `JsEngine::attach` performs the state
    /// transitions and the DOMContentLoaded/load dispatches but executes
    /// nothing, and the shell skips creating the runtime entirely.
    pub fn set_scripting_enabled(&mut self, enabled: bool) {
        self.scripting_enabled = enabled;
    }

    /// Marks this document as having a live script runtime (plan task 1.9b).
    /// Scripting-off documents never enable dynamic candidacy.
    pub(crate) fn mark_runtime_attached(&mut self) {
        if self.scripting_enabled {
            self.runtime_attached = true;
        }
    }

    /// The current execution state of one script element.
    pub fn script_state(&self, node_id: NodeId) -> Option<ScriptState> {
        self.script_states.get(&node_id).copied()
    }

    /// Number of script elements with recorded execution state.
    pub fn script_state_count(&self) -> usize {
        self.script_states.len()
    }

    pub(crate) fn script_state_is(&self, node_id: NodeId, state: ScriptState) -> bool {
        self.script_states.get(&node_id) == Some(&state)
    }

    pub(crate) fn take_script_candidates(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.candidate_scripts)
    }

    pub(crate) fn take_ready_dynamic_scripts(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.ready_dynamic_scripts)
    }

    pub(crate) fn mark_script_started(&mut self, node_id: NodeId) {
        self.script_states.insert(node_id, ScriptState::Started);
    }

    pub(crate) fn forget_script(&mut self, node_id: NodeId) {
        self.script_states.remove(&node_id);
    }

    /// True when the node is a script element inside a template subtree.
    pub(crate) fn is_in_template_subtree(&self, node_id: NodeId) -> bool {
        let mut current = Some(node_id);
        while let Some(id) = current {
            match self.nodes.get(id) {
                Some(Node::Element(data)) => {
                    if &*data.tag_name == "template" {
                        return true;
                    }
                    current = data.parent;
                }
                _ => return false,
            }
        }
        false
    }

    /// True when the script's `type` is absent or a supported JavaScript MIME.
    pub(crate) fn script_type_is_eligible(&self, node_id: NodeId) -> bool {
        let Some(Node::Element(data)) = self.nodes.get(node_id) else {
            return false;
        };
        if &*data.tag_name != "script" {
            return false;
        }
        match data.attributes.iter().find(|(key, _)| key == "type") {
            None => true,
            Some((_, mime)) => {
                mime.eq_ignore_ascii_case("text/javascript")
                    || mime.eq_ignore_ascii_case("application/javascript")
            }
        }
    }

    /// True when the script can be requested through the resource pipeline.
    pub(crate) fn script_source_is_eligible(&self, node_id: NodeId) -> bool {
        if !self.scripting_enabled || !self.script_type_is_eligible(node_id) {
            return false;
        }
        let Some(Node::Element(data)) = self.nodes.get(node_id) else {
            return false;
        };
        let Some((_, src)) = data.attributes.iter().find(|(key, _)| key == "src") else {
            return false;
        };
        if src.is_empty() || src.starts_with("data:") || data.resource.is_some() {
            return false;
        }
        !self.is_in_template_subtree(node_id)
    }

    /// Marks every non-template script as terminal after the boot pass.
    pub(crate) fn mark_boot_scripts_started(&mut self) {
        let script_ids: Vec<NodeId> = self
            .nodes
            .iter()
            .filter_map(|(node_id, node)| match node {
                Node::Element(data) if &*data.tag_name == "script" => Some(node_id),
                _ => None,
            })
            .filter(|node_id| !self.is_in_template_subtree(*node_id))
            .collect();
        for node_id in script_ids {
            self.script_states.insert(node_id, ScriptState::Started);
        }
    }

    /// Marks one script element as a dynamic load candidate.
    ///
    /// The candidate is ignored when scripting is disabled, when the element
    /// is not a `script[src]`, when the URL is empty or a `data:` URL, when
    /// bytes are already stored, when the element is inside a template, or
    /// when the element already has any recorded state.
    pub fn note_script_candidate(&mut self, node_id: NodeId) {
        if !self.scripting_enabled || self.script_states.contains_key(&node_id) {
            return;
        }
        let Some(Node::Element(data)) = self.nodes.get(node_id) else {
            return;
        };
        if &*data.tag_name != "script" {
            return;
        }
        let Some((_, src)) = data.attributes.iter().find(|(key, _)| key == "src") else {
            return;
        };
        if src.is_empty() || src.starts_with("data:") || data.resource.is_some() {
            return;
        }
        if self.is_in_template_subtree(node_id) {
            return;
        }
        self.script_states.insert(node_id, ScriptState::Candidate);
        self.candidate_scripts.push(node_id);
    }

    /// Marks every eligible `script[src]` in a subtree as a dynamic load
    /// candidate. Template subtrees remain inert.
    pub fn note_script_candidates_in_subtree(&mut self, node_id: NodeId) {
        if !self.scripting_enabled || self.is_in_template_subtree(node_id) {
            return;
        }
        let mut candidates = Vec::new();
        let mut pending = vec![node_id];
        let mut index = 0;
        while index < pending.len() {
            let current = pending[index];
            index += 1;
            let Some(Node::Element(data)) = self.nodes.get(current) else {
                continue;
            };
            if &*data.tag_name == "template" {
                continue;
            }
            if &*data.tag_name == "script" {
                candidates.push(current);
            }
            let mut child = data.first_child;
            while let Some(child_id) = child {
                pending.push(child_id);
                child = self.next_sibling_of(child_id);
            }
        }
        for candidate in candidates {
            self.note_script_candidate(candidate);
        }
    }

    /// Issues one targeted script request through the host resource contract.
    ///
    /// Returns true only when a request was issued. The element must already
    /// be a `Candidate`; eligibility is re-checked before the request.
    pub fn request_script_resource(
        &mut self,
        node_id: NodeId,
        loader: &dyn crate::ResourceLoader,
    ) -> bool {
        if !self.script_state_is(node_id, ScriptState::Candidate)
            || !self.script_source_is_eligible(node_id)
        {
            return false;
        }
        let url = {
            let Some(Node::Element(data)) = self.nodes.get(node_id) else {
                return false;
            };
            let Some((_, src)) = data.attributes.iter().find(|(key, _)| key == "src") else {
                return false;
            };
            src.clone()
        };
        let id = crate::ResourceId::new(self.next_resource_id);
        self.next_resource_id += 1;
        self.resources.insert(
            id,
            ResourceRequest {
                element: node_id,
                kind: crate::ResourceKind::Script,
            },
        );
        self.script_states.insert(node_id, ScriptState::InFlight);
        loader.request(&url, crate::ResourceKind::Script, id);
        true
    }

    /// Inserts a node into the arena without marking the document dirty and
    /// without touching the id map (the node carries no attributes yet —
    /// later `setAttribute("id", ...)` calls register it). Used by the JS
    /// `createElement` bridge (plan task 1.9a mutation-dirty rule): a
    /// detached node is invisible until appended, so creation alone must not
    /// trigger a content-dirt re-render. The parser path uses
    /// [`Document::add_node`], which marks dirty.
    pub fn add_detached_node(&mut self, node: Node) -> NodeId {
        self.nodes.insert(node)
    }

    pub fn set_viewport(
        &mut self,
        width: u32,
        height: u32,
    ) -> Result<(), crate::hal::ViewportError> {
        let viewport = crate::hal::Viewport::new(width, height)?;
        if self.viewport != viewport {
            self.viewport = viewport;
            self.dirty = true;
            // Resize re-clamps the stored offset (plan task 1.7): against the
            // currently retained layout here, and against the fresh layout
            // again after the next pipeline run (`compute_layout`, which owns
            // the only current content height). A grow-resize can only be
            // finalized there because the retained layout predates the new
            // viewport.
            self.reclamp_scroll_y();
        }
        Ok(())
    }

    /// The current vertical scroll offset in logical pixels (plan task 1.7).
    /// Horizontal scrolling is locked at 0 for v1 (documented limitation).
    pub fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    /// Lowers the stored offset into the current scrollable range. Internal:
    /// `set_viewport` applies it against the retained layout and the layout
    /// pipeline applies it again against the fresh layout (the only source
    /// of the current content height).
    pub(crate) fn reclamp_scroll_y(&mut self) {
        self.scroll_y = self.scroll_y.max(0.0).min(self.max_scroll_y());
    }

    /// The scrollable range: `max(0, layout-root height - viewport height)`,
    /// read from the taffy root layout post-pipeline. Before the first layout
    /// run (no root taffy node) there is nothing to scroll, so this is 0.
    pub fn max_scroll_y(&self) -> f32 {
        let root_taffy = match self.nodes.get(self.root_id) {
            Some(Node::Root(root)) => root.taffy_node,
            _ => None,
        };
        let Some(taffy_id) = root_taffy else {
            return 0.0;
        };
        match self.taffy_tree.layout(taffy_id) {
            Ok(layout) => (layout.size.height - self.viewport.height as f32).max(0.0),
            Err(_) => 0.0,
        }
    }

    /// Scrolls by a delta in logical pixels (plan task 1.7): positive values
    /// move the view toward the document bottom, negative toward the top,
    /// matching the JS `scrollBy` direction. The stored offset is clamped to
    /// `[0, max_scroll_y()]`; a clamped no-op changes nothing. This is a
    /// view transform, not content state: it never marks `Document::dirty`
    /// (hosts re-present scrolls through a draw-only path), and it dispatches
    /// nothing (two-tier dispatch — the JS-visible scroll event is dispatched
    /// by the `JsEngine` scroll entries).
    pub fn scroll_by(&mut self, dy: f32) {
        if !dy.is_finite() {
            return;
        }
        self.scroll_y = (self.scroll_y + dy).clamp(0.0, self.max_scroll_y());
    }

    /// Scrolls to an absolute offset in logical pixels (the JS `scrollTo`
    /// semantic). Clamping matches `scroll_by`.
    pub fn scroll_to(&mut self, y: f32) {
        if !y.is_finite() {
            return;
        }
        self.scroll_by(y - self.scroll_y);
    }

    /// Estimate document-owned DOM storage without platform APIs.
    ///
    /// Includes arena capacity, owned strings, attribute/declaration vectors,
    /// the ID map, and deletion queue. Excludes the selector engine, atom
    /// tables, and allocator overhead.
    pub fn estimate_memory_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<Self>()
            .saturating_sub(std::mem::size_of::<taffy::TaffyTree<TextMeasureContext>>())
            + self.nodes.capacity() * (std::mem::size_of::<Node>() + std::mem::size_of::<u64>())
            + self.id_map.capacity() * std::mem::size_of::<(String, NodeId)>()
            + self.dead_nodes.capacity() * std::mem::size_of::<NodeId>();

        for (_, node) in self.nodes.iter() {
            match node {
                Node::Element(element) => {
                    bytes += element.attributes.capacity()
                            * std::mem::size_of::<(String, String)>()
                        + element.classes.capacity()
                        + element.cached_inline_styles.as_ref().map_or(0, |declarations| {
                            declarations.capacity()
                                * std::mem::size_of::<(PropertyName, StyleValue)>()
                        });
                    if let LocalName::Custom(tag) = &element.tag_name {
                        bytes += tag.capacity();
                    }
                    for (name, value) in &element.attributes {
                        bytes += name.capacity() + value.capacity();
                    }
                }
                Node::Text(text) => {
                    bytes += text.text.capacity();
                }
                Node::Comment(comment) => {
                    bytes += comment.text.capacity();
                }
                Node::Doctype(doctype) => {
                    for id in [&doctype.name, &doctype.public_id, &doctype.system_id]
                        .into_iter()
                        .flatten()
                    {
                        bytes += id.capacity();
                    }
                }
                Node::Root(_) => {}
            }
        }
        for id in self.id_map.keys() {
            bytes += id.capacity();
        }
        bytes
    }

    /// Portable estimate of the resource bytes currently stored on elements
    /// (implementation-plan task 1.26): successful fetches count their byte
    /// capacity, failures count their message capacity. Reported separately
    /// by hosts (`--mem`'s "stored resource bytes" line); it is not merged
    /// into `estimate_memory_bytes` and must not be summed into a fictitious
    /// allocator-exact total.
    pub fn stored_resource_bytes(&self) -> usize {
        self.nodes
            .iter()
            .filter_map(|(_, node)| match node {
                Node::Element(element) => element.resource.as_ref(),
                _ => None,
            })
            .map(|result| match result {
                Ok(bytes) => bytes.capacity(),
                Err(error) => error.message().len(),
            })
            .sum()
    }

    /// One post-parse discovery pass (implementation-plan task 1.26).
    ///
    /// Walks the arena in document order and hands every discovered
    /// subresource to the host loader with a fresh engine-issued
    /// `ResourceId`: `link[rel~=stylesheet]` href (kind Stylesheet),
    /// `script[src]` (Script), and `img[src]` (Image). Returns the number of
    /// requests issued. Skipped silently: `<template>` subtrees (inert per
    /// task 1.1), `data:` URLs (scheme support is 4.10), empty or missing
    /// `href`/`src` attributes, `srcset`-only images (candidate selection is
    /// 4.9 — an `img` with both `src` and `srcset` loads `src`), and `link`
    /// elements whose rel does not include a `stylesheet` token (matching is
    /// case-insensitive). Link `media`/`disabled` attributes are ignored:
    /// stylesheets load regardless until `@media` evaluation (task 2.9).
    /// There is no URL deduplication — duplicate hrefs issue duplicate
    /// requests, each completed exactly once.
    ///
    /// The host must complete each request through `resource_ready` only
    /// after this call returns; completing re-entrantly from inside
    /// `ResourceLoader::request` would double-borrow the document.
    pub fn discover_resources(&mut self, loader: &dyn crate::ResourceLoader) -> usize {
        let mut issued = 0usize;
        let mut stack = vec![self.root_id];

        while let Some(current) = stack.pop() {
            let Some(node) = self.nodes.get(current) else {
                continue;
            };
            let element = match node {
                Node::Element(data) => data,
                Node::Root(_) => {
                    push_children(&mut stack, self, current);
                    continue;
                }
                Node::Text(_) | Node::Comment(_) | Node::Doctype(_) => continue,
            };

            // Inert template contents are never used, so they are never loaded.
            if &*element.tag_name == "template" {
                continue;
            }
            push_children(&mut stack, self, current);

            let Some((kind, url)) = discover_candidate(element) else {
                continue;
            };
            if kind == crate::ResourceKind::Script && !self.scripting_enabled {
                continue;
            }

            let id = crate::ResourceId::new(self.next_resource_id);
            self.next_resource_id += 1;
            if kind == crate::ResourceKind::Stylesheet {
                self.pending_stylesheets += 1;
            }
            self.resources.insert(
                id,
                ResourceRequest {
                    element: current,
                    kind,
                },
            );
            loader.request(&url, kind, id);
            issued += 1;
        }
        issued
    }

    /// Complete one resource request (implementation-plan task 1.26).
    ///
    /// The host calls this exactly once per issued id, after discovery has
    /// returned. Completions for unknown or already-completed ids are
    /// ignored. A stylesheet completion decrements the outstanding-stylesheet
    /// count whether it succeeded or failed (fail-open: a failed stylesheet
    /// settles as rendered-unstyled). The result is stored on the issuing
    /// element when it still exists (the arena's generational check rejects
    /// freed indices); otherwise the bytes are dropped — the exactly-one-
    /// completion contract still holds and the counter still settles.
    pub fn resource_ready(&mut self, id: crate::ResourceId, result: Result<Vec<u8>, ResourceError>) {
        let Some(request) = self.resources.remove(&id) else {
            return;
        };
        if request.kind == crate::ResourceKind::Stylesheet {
            self.pending_stylesheets = self.pending_stylesheets.saturating_sub(1);
        }
        let element_live = if let Some(Node::Element(data)) = self.nodes.get_mut(request.element) {
            data.resource = Some(result);
            true
        } else {
            false
        };
        if request.kind == crate::ResourceKind::Script {
            if element_live {
                if self.script_states.get(&request.element) != Some(&ScriptState::Started) {
                    self.script_states.insert(request.element, ScriptState::Ready);
                    self.ready_dynamic_scripts.push(request.element);
                }
            } else {
                self.script_states.remove(&request.element);
            }
        }
    }

    /// Number of stylesheet requests still outstanding.
    pub fn pending_stylesheets(&self) -> usize {
        self.pending_stylesheets
    }

    /// True when every stylesheet discovered by the last
    /// `discover_resources` call has completed, successfully or not.
    ///
    /// Rendering gates on this. By the one-completion contract, once this is
    /// true no further stylesheet completion can arrive, so there is no
    /// re-style-on-late-completion path; late image/script completions store
    /// silently and never un-settle the document.
    pub fn stylesheets_settled(&self) -> bool {
        self.pending_stylesheets == 0
    }

    pub fn add_node(&mut self, node: Node) -> NodeId {
        self.dirty = true;
        let id = self.nodes.insert(node);
        if let Some(Node::Element(data)) = self.nodes.get(id) {
            // Preserve first occurrence per HTML spec — getElementById returns the
            // first element with a given ID, not the most recently added one.
            if let Some((_, id_val)) = data.attributes.iter().find(|(k, _)| &**k == "id") {
                self.id_map.entry(id_val.clone()).or_insert(id);
            }
        }
        id
    }

    pub fn remove_node(&mut self, id: NodeId) -> Option<Node> {
        self.dirty = true;
        
        let node_copy = self.nodes.get(id).cloned();

        // Unlink from parent and siblings; remove_child now handles cleanup
        // of detached subtrees with zero JS handles.
        if let Some(parent_id) = self.parent_of(id) {
            self.remove_child(parent_id, id);
        }

        node_copy
    }

    /// Recursively wipes a node and its descendants from the arena.
    /// Internal use only, assumes node is already detached from the root-connected tree.
    fn wipe_node_recursive(&mut self, id: NodeId) {
        let mut to_wipe = vec![id];
        while let Some(current_id) = to_wipe.pop() {
            let mut child = self.first_child_of(current_id);
            while let Some(c) = child {
                to_wipe.push(c);
                child = self.next_sibling_of(c);
            }

            if let Some(node) = self.nodes.remove(current_id) {
                if self.pending_input_change == Some(current_id) {
                    self.pending_input_change = None;
                }
                // Clean up the corresponding Taffy node to prevent unbounded leak
                let taffy_id = match &node {
                    Node::Element(d) => d.taffy_node,
                    Node::Text(d) => d.taffy_node,
                    Node::Comment(_) | Node::Doctype(_) => None,
                    Node::Root(d) => d.taffy_node,
                };
                if let Some(tid) = taffy_id {
                    let _ = self.taffy_tree.remove(tid);
                }

                if let Node::Element(data) = &node {
                    if let Some((_, id_val)) = data.attributes.iter().find(|(k, _)| &**k == "id") {
                        if self.id_map.get(id_val) == Some(&current_id) {
                            self.id_map.remove(id_val);
                        }
                    }
                }
            }
        }
    }

    /// Checks if a detached tree can be safely deleted.
    /// Returns true if no node in the tree (starting from `id`) has any active JS handles.
    pub fn can_wipe_detached_tree(&self, id: NodeId) -> bool {
        let mut stack = vec![id];
        while let Some(current_id) = stack.pop() {
            let node = match self.nodes.get(current_id) {
                Some(n) => n,
                None => continue,
            };

            let handles = match node {
                Node::Element(d) => d.js_handles,
                Node::Text(d) => d.js_handles,
                Node::Comment(d) => d.js_handles,
                Node::Doctype(d) => d.js_handles,
                Node::Root(d) => d.js_handles,
            };

            if handles > 0 {
                return false;
            }

            let mut child = self.first_child_of(current_id);
            while let Some(c) = child {
                stack.push(c);
                child = self.next_sibling_of(c);
            }
        }
        true
    }

    /// Invoked by the GC bridge when a JS NodeHandle is dropped.
    pub fn try_cleanup_node(&mut self, id: NodeId) {
        if let Some(node) = self.nodes.get_mut(id) {
            let handles = match node {
                Node::Element(d) => &mut d.js_handles,
                Node::Text(d) => &mut d.js_handles,
                Node::Comment(d) => &mut d.js_handles,
                Node::Doctype(d) => &mut d.js_handles,
                Node::Root(d) => &mut d.js_handles,
            };
            if *handles > 0 {
                *handles -= 1;
            }
            if *handles == 0 {
                self.dead_nodes.push(id);
            }
        }
    }

    /// Performs a batched sweep of potential dead nodes. 
    /// Should be called by the host application at the end of each frame.
    pub fn collect_garbage(&mut self) {
        let potential = std::mem::take(&mut self.dead_nodes);
        let mut detached_roots = std::collections::HashSet::new();

        for id in potential {
            if !self.nodes.contains(id) { continue; }
            
            // Find the "detached root" of this node branch
            let mut curr = id;
            while let Some(parent) = self.parent_of(curr) {
                curr = parent;
            }

            if curr != self.root_id {
                detached_roots.insert(curr);
            }
        }

        for root in detached_roots {
            if self.can_wipe_detached_tree(root) {
                self.wipe_node_recursive(root);
            }
        }

        let stale_scripts: Vec<NodeId> = self
            .script_states
            .keys()
            .filter(|node_id| !self.nodes.contains(**node_id))
            .copied()
            .collect();
        for node_id in stale_scripts {
            self.script_states.remove(&node_id);
        }
        let stale_inputs: Vec<NodeId> = self
            .input_values
            .keys()
            .filter(|node_id| !self.nodes.contains(**node_id))
            .copied()
            .collect();
        for node_id in stale_inputs {
            self.input_values.remove(&node_id);
        }
        if self
            .pending_input_change
            .is_some_and(|node_id| !self.nodes.contains(node_id))
        {
            self.pending_input_change = None;
        }
        let nodes = &self.nodes;
        self.candidate_scripts.retain(|node_id| nodes.contains(*node_id));
        self.ready_dynamic_scripts
            .retain(|node_id| nodes.contains(*node_id));
    }

    /// Rebuilds the internal stylesheet by collecting all currently attached `<style>` tags.
    ///
    /// **Design decision — full re-parse on `<style>` mutation:** When a `<style>` element
    /// is added or removed, this method walks the entire DOM, concatenates all `<style>` text,
    /// and re-parses from scratch. This is O(N) in DOM size but only triggers when
    /// `styles_dirty` is set (i.e., `<style>` tags change). For static HMI stylesheets,
    /// this happens once at parse time. Incremental stylesheet updates (add_rule/remove_rule)
    /// would require tracking which `<style>` element contributed which rules — significant
    /// complexity for a code path that is rarely exercised in the target use case.
    pub fn rebuild_styles(&mut self) {
        if !self.styles_dirty {
            return;
        }

        let mut all_css = String::new();
        let mut stack = vec![self.root_id];

        while let Some(id) = stack.pop() {
            if let Some(node) = self.nodes.get(id) {
                match node {
                    Node::Element(data) => {
                        if &*data.tag_name == "style" {
                            // Collect inner text from children
                            let mut child_id = data.first_child;
                            while let Some(c) = child_id {
                                if let Some(Node::Text(text_data)) = self.nodes.get(c) {
                                    all_css.push_str(&text_data.text);
                                }
                                child_id = self.next_sibling_of(c);
                            }
                        }

                        // Traverse children (reverse for stack)
                        let mut children = Vec::new();
                        let mut child_id = data.first_child;
                        while let Some(c) = child_id {
                            children.push(c);
                            child_id = self.next_sibling_of(c);
                        }
                        for c in children.into_iter().rev() {
                            stack.push(c);
                        }
                    }
                    Node::Root(data) => {
                        let mut children = Vec::new();
                        let mut child_id = data.first_child;
                        while let Some(c) = child_id {
                            children.push(c);
                            child_id = self.next_sibling_of(c);
                        }
                        for c in children.into_iter().rev() {
                            stack.push(c);
                        }
                    }
                    Node::Text(_) | Node::Comment(_) | Node::Doctype(_) => {}
                }
            }
        }

        self.stylesheet = crate::css::parse_stylesheet(&all_css);
        self.styles_dirty = false;
    }

    pub fn append_child(&mut self, parent_id: NodeId, child_id: NodeId) {
        // Cycle check: Ensure child_id is not an ancestor of parent_id
        let mut curr = Some(parent_id);
        while let Some(pid) = curr {
            if pid == child_id {
                return; // Cycle detected, abort append
            }
            curr = self.parent_of(pid);
        }

        self.dirty = true;
        
        // If we are appending a <style> tag, mark styles as dirty
        if let Some(Node::Element(data)) = self.nodes.get(child_id) {
            if &*data.tag_name == "style" {
                self.styles_dirty = true;
            }
        }

        // Detach from old parent WITHOUT wiping. Using `unlink_child` instead of
        // `remove_child` is critical — `remove_child` would wipe the node from the
        // arena if it has zero JS handles (use-after-free for parser-created nodes).
        if let Some(old_parent) = self.parent_of(child_id) {
            self.unlink_child(old_parent, child_id);
        }

        let old_last_child = match self.nodes.get_mut(parent_id) {
            Some(Node::Element(data)) => {
                let last = data.last_child;
                if data.first_child.is_none() {
                    data.first_child = Some(child_id);
                }
                data.last_child = Some(child_id);
                last
            }
            Some(Node::Root(root)) => {
                let last = root.last_child;
                if root.first_child.is_none() {
                    root.first_child = Some(child_id);
                }
                root.last_child = Some(child_id);
                last
            }
            _ => return,
        };

        if let Some(old_last) = old_last_child {
            self.set_next_sibling(old_last, Some(child_id));
        }

        self.set_prev_sibling(child_id, old_last_child);
        self.set_next_sibling(child_id, None);
        self.set_parent(child_id, Some(parent_id));
        if self.runtime_attached {
            self.note_script_candidates_in_subtree(child_id);
        }
    }

    /// Removes a child node from its parent. The node is unlinked from the tree
    /// and, if it has no JS handles, immediately wiped from the arena to prevent
    /// memory leaks. This is the public API for JS `removeChild`.
    pub fn remove_child(&mut self, parent_id: NodeId, child_id: NodeId) {
        self.dirty = true;

        // Clear focus when the focused node is the removed node or inside the
        // removed subtree (checked before the subtree is wiped; the plan pins
        // the removed-node case, and covering the subtree keeps the field
        // from dangling).
        if let Some(active) = self.active_element {
            if self.is_in_subtree(active, child_id) {
                self.active_element = None;
            }
        }
        if let Some(pending) = self.pending_input_change {
            if self.is_in_subtree(pending, child_id) {
                self.pending_input_change = None;
            }
        }

        // If we are removing a <style> tag, mark styles as dirty
        if let Some(Node::Element(data)) = self.nodes.get(child_id) {
            if &*data.tag_name == "style" {
                self.styles_dirty = true;
            }
        }

        self.unlink_child(parent_id, child_id);

        // Attempt to wipe the detached subtree if no JS handles reference it.
        // This prevents memory leaks for parser-created nodes removed via removeChild
        // that were never held by JS (and thus never trigger FinalizationRegistry).
        if child_id != self.root_id && self.can_wipe_detached_tree(child_id) {
            self.wipe_node_recursive(child_id);
        }
    }

    /// Unlinks a child from its parent's child list and the sibling chain.
    /// Performs pointer surgery only — does NOT wipe the node from the arena.
    /// Used by `append_child` to detach from old parent before re-linking.
    fn unlink_child(&mut self, parent_id: NodeId, child_id: NodeId) {        let prev = self.prev_sibling_of(child_id);
        let next = self.next_sibling_of(child_id);

        if let Some(parent) = self.nodes.get_mut(parent_id) {
            match parent {
                Node::Element(data) => {
                    if data.first_child == Some(child_id) {
                        data.first_child = next;
                    }
                    if data.last_child == Some(child_id) {
                        data.last_child = prev;
                    }
                }
                Node::Root(root) => {
                    if root.first_child == Some(child_id) {
                        root.first_child = next;
                    }
                    if root.last_child == Some(child_id) {
                        root.last_child = prev;
                    }
                }
                Node::Text(_) | Node::Comment(_) | Node::Doctype(_) => {}
            }
        }

        if let Some(p) = prev {
            self.set_next_sibling(p, next);
        }
        if let Some(n) = next {
            self.set_prev_sibling(n, prev);
        }

        self.set_parent(child_id, None);
        self.set_prev_sibling(child_id, None);
        self.set_next_sibling(child_id, None);
    }

    /// Detaches a node from its parent without wiping it from the arena.
    ///
    /// The HTML tree builder (adoption agency, foster parenting) detaches and
    /// later re-attaches nodes during parsing; `remove_child` would destroy
    /// such subtrees, so the parser path uses this pointer-only unlink.
    pub fn unlink_from_parent(&mut self, id: NodeId) {
        self.dirty = true;
        if let Some(parent_id) = self.parent_of(id) {
            self.unlink_child(parent_id, id);
        }
    }

    /// Inserts `child_id` as a sibling immediately before `sibling_id` under
    /// `parent_id`. The child is detached from any previous parent first.
    /// Used by the HTML tree builder's foster parenting path, which inserts
    /// content before a table element instead of inside it.
    pub fn insert_before_child(&mut self, parent_id: NodeId, sibling_id: NodeId, child_id: NodeId) {
        if self.parent_of(sibling_id) != Some(parent_id) {
            return;
        }

        self.dirty = true;

        if let Some(Node::Element(data)) = self.nodes.get(child_id) {
            if &*data.tag_name == "style" {
                self.styles_dirty = true;
            }
        }

        if let Some(old_parent) = self.parent_of(child_id) {
            self.unlink_child(old_parent, child_id);
        }

        let prev = self.prev_sibling_of(sibling_id);
        match self.nodes.get_mut(parent_id) {
            Some(Node::Element(data)) => {
                if data.first_child == Some(sibling_id) {
                    data.first_child = Some(child_id);
                }
            }
            Some(Node::Root(root)) => {
                if root.first_child == Some(sibling_id) {
                    root.first_child = Some(child_id);
                }
            }
            _ => return,
        }

        if let Some(prev) = prev {
            self.set_next_sibling(prev, Some(child_id));
        }
        self.set_prev_sibling(child_id, prev);
        self.set_next_sibling(child_id, Some(sibling_id));
        self.set_prev_sibling(sibling_id, Some(child_id));
        self.set_parent(child_id, Some(parent_id));
    }

    pub fn is_attached_to_root(&self, node_id: NodeId) -> bool {
        let mut current_id = node_id;
        while current_id != self.root_id {
            if let Some(parent_id) = self.parent_of(current_id) {
                current_id = parent_id;
            } else {
                return false;
            }
        }
        true
    }

    fn set_parent(&mut self, node_id: NodeId, parent: Option<NodeId>) {
        if let Some(node) = self.nodes.get_mut(node_id) {
            match node {
                Node::Element(data) => data.parent = parent,
                Node::Text(data) => data.parent = parent,
                Node::Comment(data) => data.parent = parent,
                Node::Doctype(data) => data.parent = parent,
                Node::Root(_) => {}
            }
        }
    }

    /// Get the parent of a node via O(1) in-node lookup.
    pub fn parent_of(&self, node_id: NodeId) -> Option<NodeId> {
        match self.nodes.get(node_id)? {
            Node::Element(data) => data.parent,
            Node::Text(data) => data.parent,
            Node::Comment(data) => data.parent,
            Node::Doctype(data) => data.parent,
            Node::Root(_) => None,
        }
    }

    /// Get the first child of a node via O(1) in-node lookup.
    pub fn first_child_of(&self, node_id: NodeId) -> Option<NodeId> {
        match self.nodes.get(node_id)? {
            Node::Element(data) => data.first_child,
            Node::Root(data) => data.first_child,
            Node::Text(_) | Node::Comment(_) | Node::Doctype(_) => None,
        }
    }

    /// Get the last child of a node.
    pub fn last_child_of(&self, node_id: NodeId) -> Option<NodeId> {
        match self.nodes.get(node_id)? {
            Node::Element(data) => data.last_child,
            Node::Root(data) => data.last_child,
            Node::Text(_) | Node::Comment(_) | Node::Doctype(_) => None,
        }
    }

    /// Get the next sibling of a node.
    pub fn next_sibling_of(&self, node_id: NodeId) -> Option<NodeId> {
        match self.nodes.get(node_id)? {
            Node::Element(data) => data.next_sibling,
            Node::Text(data) => data.next_sibling,
            Node::Comment(data) => data.next_sibling,
            Node::Doctype(data) => data.next_sibling,
            Node::Root(_) => None,
        }
    }

    /// Get the previous sibling of a node.
    pub fn prev_sibling_of(&self, node_id: NodeId) -> Option<NodeId> {
        match self.nodes.get(node_id)? {
            Node::Element(data) => data.prev_sibling,
            Node::Text(data) => data.prev_sibling,
            Node::Comment(data) => data.prev_sibling,
            Node::Doctype(data) => data.prev_sibling,
            Node::Root(_) => None,
        }
    }

    fn set_next_sibling(&mut self, node_id: NodeId, next: Option<NodeId>) {
        if let Some(node) = self.nodes.get_mut(node_id) {
            match node {
                Node::Element(data) => data.next_sibling = next,
                Node::Text(data) => data.next_sibling = next,
                Node::Comment(data) => data.next_sibling = next,
                Node::Doctype(data) => data.next_sibling = next,
                Node::Root(_) => {}
            }
        }
    }

    fn set_prev_sibling(&mut self, node_id: NodeId, prev: Option<NodeId>) {
        if let Some(node) = self.nodes.get_mut(node_id) {
            match node {
                Node::Element(data) => data.prev_sibling = prev,
                Node::Text(data) => data.prev_sibling = prev,
                Node::Comment(data) => data.prev_sibling = prev,
                Node::Doctype(data) => data.prev_sibling = prev,
                Node::Root(_) => {}
            }
        }
    }
    /// The propagation path for one dispatch: the target followed by its
    /// ancestors via O(1) parent pointers, ending at the arena root.
    ///
    /// The root is the document endpoint of the path: document-level
    /// listeners fire there, per phase and capture flag, in the task-1.5
    /// phased dispatcher. Computed once per dispatch by the JS bridge and
    /// handed to the polyfill; an invalid (freed) target yields a one-entry
    /// path that the dispatcher's force-wrap rejects.
    pub fn propagation_path(&self, target: NodeId) -> Vec<NodeId> {
        let mut path = Vec::new();
        let mut current = Some(target);
        while let Some(id) = current {
            path.push(id);
            current = self.parent_of(id);
        }
        path
    }

    // -----------------------------------------------------------------------
    // Focus model (implementation-plan task 1.6)
    // -----------------------------------------------------------------------

    /// The live value for one edited input, if it has received an edit.
    pub fn input_value(&self, node_id: NodeId) -> Option<&InputValue> {
        self.input_values.get(&node_id)
    }

    /// The number of inputs with live-value state.
    pub fn input_value_count(&self) -> usize {
        self.input_values.len()
    }

    /// The input currently awaiting a `change` commit, if any.
    pub fn pending_input_change(&self) -> Option<NodeId> {
        self.pending_input_change
    }

    /// The pending input when it has an uncommitted edit.
    pub fn pending_input_change_for_commit(&self) -> Option<NodeId> {
        let node_id = self.pending_input_change?;
        match self.input_values.get(&node_id) {
            Some(value) if value.dirty => Some(node_id),
            _ => None,
        }
    }

    /// Marks one committed input clean and clears its pending-change pointer.
    pub fn complete_input_change(&mut self, node_id: NodeId) {
        if self.pending_input_change == Some(node_id) {
            self.pending_input_change = None;
        }
        if let Some(value) = self.input_values.get_mut(&node_id) {
            value.dirty = false;
        }
    }

    /// Applies one key to a live text-input value.
    ///
    /// The value write and the resulting `input` event decision are one
    /// operation so a later committed-text path can reuse the same model.
    /// Value-only edits never mark the document dirty because controls do
    /// not render their values until task 5.1.
    pub fn edit_input_value(&mut self, node_id: NodeId, key: &crate::events::KeyData) -> InputEdit {
        if !self.is_attached_to_root(node_id) || !self.text_input_accepts_edits(node_id) {
            return InputEdit::Unchanged;
        }

        if key.key == "Backspace" {
            self.seed_input_value(node_id);
            let changed = self
                .input_values
                .get_mut(&node_id)
                .expect("seeded input value")
                .value
                .pop()
                .is_some();
            if !changed {
                return InputEdit::Unchanged;
            }
            let value = self
                .input_values
                .get_mut(&node_id)
                .expect("seeded input value");
            value.dirty = true;
            self.pending_input_change = Some(node_id);
            return InputEdit::Input(node_id);
        }

        let mut chars = key.key.chars();
        let Some(character) = chars.next() else {
            return InputEdit::Unchanged;
        };
        if chars.next().is_some() {
            return InputEdit::Unchanged;
        }
        self.append_input_character(node_id, character)
    }

    /// Appends a committed text chunk and returns its `input` event action.
    ///
    /// This is the reusable write unit for a later host-IME path. It owns
    /// seeding, capping, dirty state, and pending-change selection; the
    /// caller emits the returned bubbling `input` event.
    pub fn append_input_text(&mut self, node_id: NodeId, text: &str) -> InputEdit {
        self.append_input_text_inner(node_id, text)
    }

    fn append_input_character(&mut self, node_id: NodeId, character: char) -> InputEdit {
        let mut buffer = [0_u8; 4];
        let encoded = character.encode_utf8(&mut buffer);
        self.append_input_text_inner(node_id, encoded)
    }

    fn append_input_text_inner(&mut self, node_id: NodeId, text: &str) -> InputEdit {
        if text.is_empty()
            || !self.is_attached_to_root(node_id)
            || !self.text_input_accepts_edits(node_id)
        {
            return InputEdit::Unchanged;
        }
        self.seed_input_value(node_id);
        let value = self
            .input_values
            .get_mut(&node_id)
            .expect("seeded input value");
        if value.value.len().saturating_add(text.len()) > MAX_INPUT_VALUE_BYTES {
            return InputEdit::CapacityExceeded(node_id);
        }
        value.value.push_str(text);
        value.dirty = true;
        self.pending_input_change = Some(node_id);
        InputEdit::Input(node_id)
    }

    fn seed_input_value(&mut self, node_id: NodeId) {
        if self.input_values.contains_key(&node_id) {
            return;
        }
        let value = match self.nodes.get(node_id) {
            Some(Node::Element(data)) => data
                .attributes
                .iter()
                .find(|(key, _)| key == "value")
                .map(|(_, value)| value.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let value = if value.len() > MAX_INPUT_VALUE_BYTES {
            let mut cap = MAX_INPUT_VALUE_BYTES;
            while !value.is_char_boundary(cap) {
                cap -= 1;
            }
            let mut capped = String::with_capacity(cap);
            capped.push_str(&value[..cap]);
            capped.shrink_to_fit();
            capped
        } else {
            value
        };
        self.input_values.insert(
            node_id,
            InputValue {
                value,
                dirty: false,
            },
        );
    }

    fn text_input_accepts_edits(&self, node_id: NodeId) -> bool {
        let Some(Node::Element(data)) = self.nodes.get(node_id) else {
            return false;
        };
        if &*data.tag_name != "input" {
            return false;
        }
        if data
            .attributes
            .iter()
            .any(|(key, _)| key == "disabled" || key == "readonly")
        {
            return false;
        }
        let Some((_, input_type)) = data.attributes.iter().find(|(key, _)| key == "type") else {
            return true;
        };
        ["text", "password", "search", "tel", "email", "url"]
            .iter()
            .any(|candidate| input_type.eq_ignore_ascii_case(candidate))
    }

    /// The keyboard [`Event`] constructor helper with the engine-side target
    /// rule (plan task 1.4/1.6): the target is `active_element` when something
    /// is focused, else the arena root. `InputHal::key` uses this on the
    /// no-runtime path; `JsEngine::dispatch_keyboard` uses it for keydown and
    /// re-resolves the keyup target after default actions.
    pub fn keyboard_event(
        &self,
        key: crate::events::KeyData,
        modifiers: crate::events::Modifiers,
    ) -> crate::events::Event {
        let target = self.active_element.unwrap_or(self.root_id);
        crate::events::Event::keyboard(key, modifiers, target)
    }

    /// Whether the element is Tab-reachable (the focusable computation).
    ///
    /// Focusable: `a[href]` (an anchor without `href` is not focusable),
    /// `button`, `input`, `select`, `textarea`, or any element with a
    /// `tabindex` attribute except `tabindex="-1"` (programmatically
    /// focusable via [`Document::focus_node`], never Tab-reachable).
    /// Excluded: elements whose computed style is `display: none` or
    /// `visibility: hidden` (the spec's "being rendered" requirement;
    /// computed styles exist post-cascade, and `InputHal` runs only after
    /// settle). `tabindex`-value ordering is a documented limitation until
    /// plan task 1.29.
    fn is_focusable_element(&self, data: &ElementData) -> bool {
        if data.computed.display == DisplayKeyword::None {
            return false;
        }
        if data.computed.visibility != VisibilityKeyword::Visible {
            return false;
        }
        let tag: &str = &data.tag_name;
        if matches!(tag, "button" | "input" | "select" | "textarea") {
            return true;
        }
        if tag == "a" {
            return data.attributes.iter().any(|(key, _)| key == "href");
        }
        if data.attributes.iter().any(|(key, _)| key == "tabindex") {
            let tabindex = data
                .attributes
                .iter()
                .find(|(key, _)| key == "tabindex")
                .map(|(_, value)| value.clone())
                .unwrap_or_default();
            return tabindex != "-1";
        }
        false
    }

    /// The Tab-reachable focusable set in document order.
    ///
    /// Recomputed on every call (Tab traversal re-reads it at each keypress;
    /// stale lists are never cached). Inert `<template>` (and other inert
    /// raw-text) subtrees are skipped entirely, as are subtrees of
    /// `display: none` elements (an unrendered ancestor hides its whole
    /// subtree, mirroring `hit_test`'s skip; `visibility` needs no subtree
    /// rule because the cascade inherits it and descendants may re-show).
    pub fn focusable_elements(&self) -> Vec<NodeId> {
        let mut result = Vec::new();
        let mut stack = vec![(self.root_id, false)];
        while let Some((node_id, subtree_skipped)) = stack.pop() {
            let mut skip_subtree = subtree_skipped;
            match self.nodes.get(node_id) {
                Some(Node::Element(data)) => {
                    if data.computed.display == DisplayKeyword::None
                        || is_inert_element_name(&data.tag_name, self.scripting_enabled())
                    {
                        skip_subtree = true;
                    } else if !subtree_skipped && self.is_focusable_element(data) {
                        result.push(node_id);
                    }
                }
                Some(Node::Text(_)) | Some(Node::Comment(_)) | Some(Node::Doctype(_)) => {}
                Some(Node::Root(_)) | None => {}
            }
            let mut children = Vec::new();
            let mut child = self.first_child_of(node_id);
            while let Some(c) = child {
                children.push(c);
                child = self.next_sibling_of(c);
            }
            for c in children.into_iter().rev() {
                stack.push((c, skip_subtree));
            }
        }
        result
    }

    /// Programmatically focuses an element (`focus_node` input entry).
    ///
    /// An invalid or freed id (arena generational check) is a no-op, as is a
    /// non-element id. Focus changes mark the document dirty (repaint); focus
    /// ring painting arrives with tasks 2.4/2.5.
    pub fn focus_node(&mut self, id: NodeId) {
        if !matches!(self.nodes.get(id), Some(Node::Element(_))) {
            return;
        }
        if self.active_element != Some(id) {
            self.active_element = Some(id);
            self.dirty = true;
        }
    }

    /// Clears focus (the `blur` input entry). No-op when nothing is focused.
    pub fn blur(&mut self) {
        if self.active_element.is_some() {
            self.active_element = None;
            self.dirty = true;
        }
    }

    /// Sequential focus navigation: Tab moves focus forward, Shift-Tab
    /// backward among the focusable set, wrapping at both ends (last ->
    /// first, first -> last). With nothing focused (or a focused node that
    /// is no longer in the set), Tab focuses the first focusable and Shift-Tab
    /// the last; an empty focusable set is a no-op.
    pub fn traverse_focus(&mut self, forward: bool) {
        let list = self.focusable_elements();
        if list.is_empty() {
            return;
        }
        let position = self
            .active_element
            .and_then(|id| list.iter().position(|&n| n == id));
        let next = match position {
            Some(index) => {
                if forward {
                    list[(index + 1) % list.len()]
                } else {
                    list[(index + list.len() - 1) % list.len()]
                }
            }
            None => {
                if forward {
                    list[0]
                } else {
                    list[list.len() - 1]
                }
            }
        };
        if self.active_element != Some(next) {
            self.active_element = Some(next);
            self.dirty = true;
        }
    }

    /// Resolves a pointer-click hit (an element or a text node; `hit_test` is
    /// deepest-wins over all laid-out boxes) to the focus target: walking
    /// self + ancestors for the nearest focusable element (a `<strong>`
    /// inside `<a href>` resolves to the anchor; a text-node hit resolves via
    /// its parent element). `None` means no focusable ancestor: the click
    /// blurs to no-focus (our body-equivalent).
    pub fn focus_target_for_hit(&self, hit: NodeId) -> Option<NodeId> {
        let mut current = Some(hit);
        while let Some(id) = current {
            if let Some(Node::Element(data)) = self.nodes.get(id) {
                if self.is_focusable_element(data) {
                    return Some(id);
                }
            }
            current = self.parent_of(id);
        }
        None
    }

    /// True when `node` is `ancestor` or a descendant of it (parent-pointer
    /// walk; used to clear focus on subtree removal).
    fn is_in_subtree(&self, node: NodeId, ancestor: NodeId) -> bool {
        let mut current = Some(node);
        while let Some(id) = current {
            if id == ancestor {
                return true;
            }
            current = self.parent_of(id);
        }
        false
    }

    pub fn hit_test(&self, px: f32, py: f32) -> Option<NodeId> {
        let root_taffy = match self.nodes.get(self.root_id) {
            Some(Node::Root(r)) => r.taffy_node?,
            _ => return None,
        };

        let mut hit = None;
        let mut stack = vec![(self.root_id, root_taffy, 0.0, 0.0)];
        // Reusable scratch buffer to avoid per-node Vec allocation
        let mut children_buf = Vec::new();

        while let Some((node_id, taffy_id, offset_x, offset_y)) = stack.pop() {
            // Skip display:none elements — they have zero-size layouts but stale
            // non-zero layouts are possible if dirty wasn't propagated correctly.
            if let Some(Node::Element(data)) = self.nodes.get(node_id) {
                if data.computed.display == DisplayKeyword::None {
                    continue;
                }
            }

            if let Ok(layout) = self.taffy_tree.layout(taffy_id) {
                let abs_x = offset_x + layout.location.x;
                let abs_y = offset_y + layout.location.y;

                if px >= abs_x && px <= abs_x + layout.size.width &&
                   py >= abs_y && py <= abs_y + layout.size.height {

                    hit = Some(node_id);

                    children_buf.clear();
                    let mut child_id = self.first_child_of(node_id);
                    while let Some(c) = child_id {
                        children_buf.push(c);
                        child_id = self.next_sibling_of(c);
                    }

                    for c in &children_buf {
                        let c_taffy = match self.nodes.get(*c) {
                            Some(Node::Element(d)) => d.taffy_node,
                            Some(Node::Text(d)) => d.taffy_node,
                            _ => None,
                        };
                        if let Some(t) = c_taffy {
                            stack.push((*c, t, abs_x, abs_y));
                        }
                    }
                }
            }
        }

        hit
    }
}

/// Pushes an element's children so a stack walk visits them in document order.
fn push_children(stack: &mut Vec<NodeId>, document: &Document, element_id: NodeId) {
    let mut children = Vec::new();
    let mut child = document.first_child_of(element_id);
    while let Some(c) = child {
        children.push(c);
        child = document.next_sibling_of(c);
    }
    for c in children.into_iter().rev() {
        stack.push(c);
    }
}

/// Returns the (kind, url) a discovered element should request, if any.
fn discover_candidate(element: &ElementData) -> Option<(crate::ResourceKind, String)> {
    let attribute = |name: &str| {
        element
            .attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    };
    let (kind, url) = if &*element.tag_name == "link" {
        let rel = attribute("rel")?;
        if !rel
            .split_whitespace()
            .any(|token| token.eq_ignore_ascii_case("stylesheet"))
        {
            return None;
        }
        (crate::ResourceKind::Stylesheet, attribute("href")?)
    } else if &*element.tag_name == "script" {
        (crate::ResourceKind::Script, attribute("src")?)
    } else if &*element.tag_name == "img" {
        // srcset is ignored: with both present `src` loads, `srcset`-only
        // images wait for candidate selection in task 4.9.
        (crate::ResourceKind::Image, attribute("src")?)
    } else {
        return None;
    };
    if url.is_empty()
        || url
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        return None;
    }
    Some((kind, url.to_string()))
}

#[cfg(test)]
mod tests {
    use super::{Document, ReadyState, is_inert_element_name};

    #[test]
    fn noscript_is_inert_only_while_scripting_is_enabled() {
        assert!(is_inert_element_name("noscript", true));
        assert!(!is_inert_element_name("noscript", false));
        for name in ["template", "script", "style"] {
            assert!(is_inert_element_name(name, false), "{name} stays inert");
            assert!(is_inert_element_name(name, true), "{name} stays inert");
        }
        assert!(!is_inert_element_name("p", true));
        assert!(!is_inert_element_name("p", false));
    }

    #[test]
    fn ready_state_and_scripting_default_and_move() {
        let mut doc = Document::new();
        assert_eq!(doc.ready_state(), ReadyState::Loading);
        assert!(doc.scripting_enabled());

        doc.set_ready_state(ReadyState::Interactive);
        assert_eq!(doc.ready_state(), ReadyState::Interactive);
        doc.set_ready_state(ReadyState::Complete);
        assert_eq!(doc.ready_state(), ReadyState::Complete);

        doc.set_scripting_enabled(false);
        assert!(!doc.scripting_enabled());
    }

    #[test]
    fn add_detached_node_does_not_mark_dirty() {
        let mut doc = Document::new();
        doc.dirty = false;
        let id = doc.add_detached_node(super::Node::Element(super::ElementData::new(
            super::LocalName::new("span"),
        )));
        assert!(
            doc.nodes.get(id).is_some(),
            "the node is inserted into the arena"
        );
        assert!(
            !doc.dirty,
            "a detached node is invisible until appended: creation must not mark dirty"
        );
        assert!(
            !doc.id_map.contains_key("span"),
            "createElement'd nodes carry no attributes; the id map is untouched"
        );
    }
}
