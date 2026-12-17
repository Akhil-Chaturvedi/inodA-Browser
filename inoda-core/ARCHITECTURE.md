# Architecture

This document describes the data flow and module boundaries inside `inoda-core`.

## Pipeline

```
HTML string
  |
  v
html::parse_html()          -- html5ever 0.40 WHATWG tree construction, streamed
   |                            into the arena through a TreeSink
  |                            <style> tag mutations set document.styles_dirty = true
  |
  v
Document::discover_resources() -- one arena walk hands link[rel=stylesheet] href,
   |                            script[src], and img[src] to the host's
   |                            ResourceLoader with engine-issued ResourceIds; the
   |                            host completes each through resource_ready after
   |                            discovery returns and the stylesheet set settles
   v
JsEngine::attach()          -- tasks 1.9a/1.9b, only when scripting is on AND the
   |                            parsed document contains <script> elements (script-less
   |                            pages skip this stage and never allocate a runtime):
   |                            Document::url is already set, the boot pass executes
   |                            eligible inline and external scripts in one merged
   |                            document-order pass (readyState "interactive"), then
   |                            dispatches DOMContentLoaded at the document, then
   |                            "complete" + the window-targeted load event; script
   |                            mutations mark Document::dirty for the content-dirt
   |                            rerender
   v
css::compute_styles()       -- iterative stack-based traversal (no recursion),
  |                            resolves specificity against StyleSheet hash-map buckets,
  |                            evaluates combinators by walking parent pointers,
  |                            assigns ComputedStyle inline to each ElementData/TextData
  |
  v
layout::compute_layout()    -- prepares text buffers in a pre-pass,
  |                            calculates max/min intrinsic widths (only if new or layout_dirty),
  |                            builds/synchronizes a TaffyTree from the arena DOM,
  |                            only updates children (set_children) if new or document.dirty,
  |                            performs accurate re-wrapping via buffer.set_size(),
  |                            resolves dimensions (px, %, vw, vh, em, rem, auto),
  |                            runs Taffy flexbox/grid solver -> positioned Layout tree
  v
render::draw_layout_tree()  -- iterative stack-based traversal (no recursion),
                                walks Taffy layout tree alongside the arena DOM,
                                reads ComputedStyle directly from each node,
                               issues draw calls: fill_rect (bg), stroke_rect (border),
                               draw_glyphs (text content)
```

`dom::dump_dom()` is a diagnostic side exit from the pipeline: it walks the arena with an explicit event stack and writes indented HTML without running style or layout. Text and attribute values are escaped, HTML void elements have no closing tag, and dedicated `class`/style storage is reconstructed only when no stored attribute already occupies that name. Indentation depth is bounded and a hard output cap prevents unbounded diagnostic allocation. The dump describes the current arena rather than original source bytes; the current parser has no comment/doctype nodes and does not retain raw script/style text as DOM children.

After `css::compute_styles()`, `dom::dump_styles()` emits one JSON object per root/element/text node in document order. `index:generation` IDs and parent IDs provide a stable join key for layout diagnostics. Element objects contain every field retained by `ComputedStyle`; text objects contain inherited `font-size` and `color`; the root has an empty style object. JSON strings and non-finite numbers are handled without a serialization dependency.

After `layout::compute_layout()`, `layout::dump_layout()` emits the same node identities with absolute `x`/`y`/`width`/`height` boxes and a `text_runs` array. Absolute children resolve against the nearest positioned ancestor exactly as in `render::draw_layout_tree()`; ordinary children accumulate their DOM parent origin. Each shaped run records its line box, baseline, and source text; non-text nodes have an empty run array. Nodes remain present with `box: null` if no Taffy layout is available, and display-none subtrees are not silently filtered.

`layout::compute_layout_with_timings()` returns the root plus `LayoutTimings` for three phases: buffer preparation/intrinsic shaping/tree construction (`build_ms`), Taffy solving including measure-closure shaping probes (`solver_ms`), and final resolved-width shaping (`shaping_ms`). `compute_layout()` remains a wrapper for callers that do not need timings; no phase or cache behavior changes.

`Document::estimate_memory_bytes()` counts arena capacity, owned strings, attribute/declaration vectors, the ID map, and deletion queue. `layout::estimate_taffy_bytes()` approximates the tree plus per-node style/two-layout/public-cache-record/link estimates, text contexts, and known edges. These are portable budget estimates, not allocator-exact totals: selector/atom internals, SlotMap spare capacity, grid/detail allocations, and allocator overhead are excluded. The desktop shell combines them with its glyph-cache estimate and optional Windows working-set sample.

## Resource loading (host-owned, asynchronous)

`ResourceLoader` (implementation-plan task 1.26) is the engine's only resource contract, and the engine sees no transport: HTTP/TLS, file access, caching, and URL resolution belong to the host. After parsing, the host calls `Document::discover_resources(&mut doc, loader)`; the engine walks the arena once in document order and calls `loader.request(url, kind, id)` per discovered subresource — `link[rel~=stylesheet]` href (`ResourceKind::Stylesheet`), `script[src]` (Script), and `img[src]` (Image) — with engine-issued `ResourceId`s (a u64 counter starting at 1; 0 is never issued). Skipped silently: `<template>` subtrees (inert per task 1.1), `data:` URLs (4.10), empty or missing attributes, `srcset`-only images (4.9), and non-stylesheet `rel` tokens; link `media`/`disabled` are ignored until `@media` (2.9). There is no deduplication: one request per element.

The host completes each request through `Document::resource_ready(id, Result<Vec<u8>, ResourceError>)` **after discovery returns** — re-entrant completions inside `request()` would double-borrow the document's `RefCell` and panic. The contract is exactly one completion per request; unknown or already-completed ids are ignored. Results are stored per element in `ElementData::resource` (no kind is stored; the tag provides context), and `Document::stored_resource_bytes()` reports the stored byte capacity (success byte capacity, failure message length) as a separate portable estimate.

**Rendering gate:** `Document` tracks the outstanding-stylesheet count; `stylesheets_settled()` is true once every discovered stylesheet has completed, success or failure (fail-open: a failed stylesheet settles as rendered-unstyled). Because of the one-completion contract, no stylesheet completion can arrive after settle, so there is no re-style-on-late-completion path; late image completions store silently, and late script completions enter the dynamic script queue. A completion whose element was freed mid-flight drops its bytes but still settles the counter (the arena's generational check rejects the stale index). No byte caps exist at this level (stylesheet caps are 2.26, script caps 1.16, image working-set 4.4) and there are no timeouts: settle is guaranteed by the contract, which the host honors for every discovered URL.

Scope boundary: fetching and storing only for CSS and images; script bytes are consumed by the task-1.9b boot and dynamic paths. Applying fetched CSS is 2.11, decoding images is 4.x, URL resolution (`url` crate, `<base href>`) is 1.13. The desktop shell consumes this contract immediately over local fixture paths, so the path is exercised end-to-end (`--mem`'s `stored_resource_bytes` shows A-1's fetched bytes). A scripting-off document skips `Script` discovery entirely: bytes that can never execute are never fetched.

## Script execution (inline, external, dynamic)

`JsEngine::attach(document, navigation, resource_loader)` is the pipeline attach point. The host sets the document URL and settles the resource pass **before** attaching, so external script bytes are stored on their elements when the boot pass reads them.

**Boot pass:** one arena-order walk collects the eligible scripts. Inline scripts contribute their raw-text children; `src`-bearing scripts are external and contribute the bytes stored by the resource pass (read at execution time, one leading UTF-8 BOM stripped, the rest decoded lossily because charset handling is task 1.12). Eligibility is `type` absent or a JavaScript MIME compared ASCII case-insensitively; `module` and other types are skipped with a warning (no ESM). A missing or failed resource warns and skips; a throwing script is caught at the boundary, recorded in `JsEngine::boot_script_errors`, and boot continues. Template subtrees are inert: their scripts are never collected, never fetched, and never executed — and a script later moved out of a template is treated as a fresh dynamic script. `defer` and `async` are parsed and ignored for ordering: every parser-inserted script runs in document order before `DOMContentLoaded` (`defer` matches the spec exactly, classic inherits the post-parse divergence, `async` diverges from arrival order).

**Dynamic path:** the document owns the state machine and the two FIFOs:

```
Document {
    runtime_attached: bool,          // set when a runtime is constructed (scripting on only)
    script_states: HashMap<NodeId, ScriptState>,  // Candidate -> InFlight -> Ready -> Started
    candidate_scripts: Vec<NodeId>,  // insertion order: requests
    ready_dynamic_scripts: Vec<NodeId>, // completion order: executions
}
```

`Document::append_child` marks the `script[src]` elements of an inserted subtree, and the JS `setAttribute` native marks a script after a successful `src` write; both are gated on `runtime_attached`, so parser insertions (which precede the runtime) never become load candidates and a scripting-off document never requests one. `JsEngine::pump` issues the targeted requests through the host loader, and the next pump executes the scripts whose bytes arrived — in completion order, which is the arrival order dynamic classic scripts use. `Started` is terminal: a script is never re-requested or re-executed, whether it succeeded, failed, or was skipped. The 60-tick garbage-collection sweep prunes state entries whose nodes no longer exist.

**Reachability caveat:** the JS surface can insert a node only through `document.appendChild(document._documentRootRaw(), node)` — `document.body` and the element-level tree APIs belong to task 5.7 — so the dynamic path is engine-complete but not yet reachable by ordinary page code.

## Host HAL and viewport contract

`hal::HostHal` is the versioned host-facing engine contract (`HOST_HAL_API_VERSION = 1`), deliberately minimal until the later callback-consolidation task. Its only current transition is `set_viewport(width, height)`, implemented by `Document`. `Viewport` defaults to 240x320 and rejects zero dimensions. A changed viewport updates private document state and marks the render dirty; an identical viewport is a no-op.

`hal::InputHal` (plan task 1.6, `INPUT_HAL_API_VERSION = 1`) is the versioned host input contract, implemented by `Document` in the same pattern. It remains the no-runtime path: `key(key, modifiers)` routes Tab/Shift-Tab through the focus model and builds the engine-side keyboard event (`Document::keyboard_event`, target = `active_element` else the arena root) for other keys; `pointer(x, y, modifiers)` sits on the `hit_test` contract in logical pixels and resolves click-to-focus (self + ancestors, nearest focusable; no focusable ancestor blurs); `focus_node(id)`/`blur()` manage focus with an arena generational check; `scroll(delta)` moves the view offset through `Document::scroll_by`. Since task 1.10, a host with a script runtime calls `JsEngine::dispatch_keyboard` for keys instead of `InputHal::key`, while `Document` continues to hold no `JsEngine` reference.

The focus model keeps `Document::active_element` (cleared when the focused node is removed, subtree-inclusive), computes the Tab-reachable focusable set in document order -- `a[href]`, `button`, `input`, `select`, `textarea`, any `tabindex` except `-1` (programmatically focusable, never Tab-reachable), excluding `display: none` / `visibility: hidden` elements, inert template/raw-text subtrees, and `display:none` subtrees; `tabindex`-value ordering is a documented limitation until task 1.29 -- and wraps Tab traversal at both ends, re-reading the set at each keypress. `document.activeElement` is exposed to JS (null when nothing is focused; browsers return `body` there -- the `body` getter is plan task 5.15). Focus ring painting arrives with tasks 2.4/2.5.

The host owns the subsequent layout/render call and passes `document.viewport()` dimensions to `compute_layout`. Viewport-relative CSS units therefore resolve against the new dimensions on the next layout, as demonstrated by the `100vw`/`50vh` portrait-landscape round-trip test in `hal.rs`. The desktop shell exercises the same trait for headless `--viewport WxH --screenshot` renders and interactive resizes; an interactive logical-size change currently re-runs the full file pipeline rather than pretending to be an incremental session-preserving relayout.

`hal::StorageHal` is a separate versioned (`STORAGE_HAL_API_VERSION = 1`) typed session-storage contract with `load_session` and `save_session`. `session::SessionSnapshot` contains URL, x/y scroll offset, ordered form-control state, URL history stack, and optional media timestamp in seconds. `session::Session` contains the tab vector, active-tab index, and clean-exit marker; `SESSION_SCHEMA_VERSION = 1` identifies the data model. `MemoryStorage` verifies typed save/load/replacement without choosing a byte format.

Phase 0 does not capture live session state, serialize it, persist it, or restore it after a crash. The clean-exit marker is only a field, not evidence that crash recovery works. Serialization and persistent host storage belong to the later Phase 5/6 session tasks; RESUME remains unimplemented until plan 6.18.

JavaScript execution is separate from the rendering pipeline. DOM nodes exposed to JS carry a `js_handles` reference count. QuickJS wrapper objects are tracked by a `FinalizationRegistry`; when GC'd, they decrement the `js_handles` count for the corresponding Rust arena node. `remove_child` proactively wipes detached subtrees that have zero JS handles; otherwise, detached nodes are reclaimed by the batched `collect_garbage()` sweep.

JS mutations set `document.dirty = true`. The host application is responsible for checking `dirty` and re-running `compute_styles`, `compute_layout`, and `draw_layout_tree` after JS mutations. Timer callbacks registered via `setTimeout` or `setInterval` fire only when the host calls `JsEngine::pump()`. `pump()` drains the script queues first (targeted requests for dynamic candidates, then execution of the scripts whose bytes arrived), then runs the QuickJS job queue with a cap of `MAX_JOBS_PER_PUMP = 1024` to prevent microtask starvation from infinite Promise chains. It returns `(u32, bool)`: the number of timers fired and whether pending jobs remain. Every 60 ticks, `document.collect_garbage()` is called to clear the deletion queue, prune script-state and live-input entries for freed nodes, and reclaim memory from detached, unreferenced nodes.

## Data structures

### Document (dom/mod.rs)

```
Document {
    nodes: Arena<Node>,              // generational_arena::Arena, indexed by NodeId
    root_id: NodeId,
    stylesheet: StyleSheet,          // persistent, updated when <style> tags are parsed
    id_map: HashMap<String, NodeId>, // O(1) getElementById lookup; first occurrence wins on duplicates
    dead_nodes: Vec<NodeId>,         // iterative deletion queue for remove_node
    dirty: bool,                     // set true by JS DOM mutations, cleared by host after re-render
    styles_dirty: bool,              // set true when <style> tags change, triggers rebuild
    taffy_tree: TaffyTree<TextMeasureContext>, // parallel layout tree, synced from arena DOM
    root_font_size: f32,             // configurable rem baseline, defaults to 16.0
    next_resource_id: u64,           // private; next ResourceId to issue (starts at 1, 0 never issued)
    resources: HashMap<ResourceId, ResourceRequest>, // private; in-flight id -> element and kind
    pending_stylesheets: usize,      // private; outstanding stylesheets; render gates on zero
    runtime_attached: bool,          // private; set when a script runtime is constructed
    script_states: HashMap<NodeId, ScriptState>, // private; per-script execution state
    candidate_scripts: Vec<NodeId>,  // private; insertion-ordered load candidates
    ready_dynamic_scripts: Vec<NodeId>, // private; completion-ordered ready scripts
    input_values: HashMap<NodeId, InputValue>, // private; live values for edited text inputs
    pending_input_change: Option<NodeId>, // private; input eligible for a change commit
}

Node = Element(ElementData) | Text(TextData) | Root(RootData)
NodeId = generational_arena::Index  // type alias

ElementData {
    tag_name: LocalName,                             // Standard(DefaultAtom) for HTML tags, Custom(String) for custom elements
    attributes: Vec<(String, String)>,
    classes: String,                                 // flat space-separated String; never interned to avoid global atom pool growth
    cached_inline_styles: Option<Vec<(PropertyName, StyleValue)>>, // O(1) style lookup
    parent:       Option<NodeId>,
    first_child:  Option<NodeId>,
    last_child:   Option<NodeId>,
    prev_sibling: Option<NodeId>,
    next_sibling: Option<NodeId>,
    computed: ComputedStyle,           // stored inline for cache locality
    taffy_node: Option<taffy::NodeId>, // cached Taffy node, cleaned up on node removal
    js_handles: usize,                // reference count for JS engine
    layout_dirty: bool,               // triggers text buffer re-shaping
    styles_dirty: bool,               // triggers subtree style invalidation in the cascade
    resource: Option<Result<Vec<u8>, ResourceError>>, // completed fetch (task 1.26); tag gives context
}

TextData {
    text: String,
    parent:       Option<NodeId>,
    prev_sibling: Option<NodeId>,
    next_sibling: Option<NodeId>,
    computed: TextComputedStyle,       // lightweight: only font_size and color
    taffy_node: Option<taffy::NodeId>, // cached Taffy node, cleaned up on node removal
    js_handles: usize,
    layout_dirty: bool,
    styles_dirty: bool,
}

RootData {
    first_child: Option<NodeId>,
    last_child:  Option<NodeId>,
    js_handles:  usize,
    taffy_node:  Option<taffy::NodeId>,  // cached Taffy node ID, same as Element/Text
}
```

Generational indices prevent ABA problems. The DOM tree is wired as an intrusive linked list; mutations do not allocate child vectors. Node deletion, rendering, and selector matching all use iterative stack-based traversals rather than recursion to avoid stack overflow on deep trees.

`LocalName` separates standard HTML tags (interned as `DefaultAtom`) from custom element names (heap-allocated `String`). This prevents unbounded growth of the global `DefaultAtom` intern pool when arbitrary custom element names are created from JavaScript.

`ElementData::classes` stores class tokens in a single space-separated `String`. CSS class names are uncontrolled user input (modern frameworks generate randomized names like `css-1x8g9u`); interning them as `DefaultAtom` would cause the global intern pool to grow unboundedly and never shrink. ID values and attribute keys are also stored as `String` for the same reason, preventing OOM attacks from unbounded attribute labels. Unrecognized keywords in `StyleValue` are whitelisted to prevent arbitrary string leakage into the atom pool. Hard limits enforced: `MAX_ATTRIBUTES = 32` per element, `MAX_ATTRIBUTE_VALUE_LEN = 16KB` per value.

### ComputedStyle (dom/mod.rs)

```rust
ComputedStyle {
    display: DisplayKeyword, // local enum: Block, Inline, InlineBlock, Flex, Grid, None, ListItem
    flex_direction: FlexDirectionKeyword, // local enum: Row, Column
    align_items: AlignItemsKeyword, // local enum: FlexStart, FlexEnd, Center, Baseline, Stretch
    justify_content: JustifyContentKeyword, // local enum: FlexStart, FlexEnd, Center, SpaceBetween, SpaceAround, SpaceEvenly
    flex_wrap: FlexWrapKeyword, // local enum: Wrap, WrapReverse, NoWrap
    width: StyleValue,
    height: StyleValue,
    min_width: StyleValue,
    max_width: StyleValue,
    min_height: StyleValue,
    max_height: StyleValue,
    margin: [StyleValue; 4], // top, right, bottom, left (inline for cache locality)
    padding: [StyleValue; 4],
    border_width: [StyleValue; 4],
    row_gap: StyleValue,
    column_gap: StyleValue,
    bg_color: Option<(u8, u8, u8, u8)>,
    border_color: Option<(u8, u8, u8, u8)>,
    font_size: f32, // absolute pixels, resolved during cascade
    color: (u8, u8, u8, u8),
    flex_grow: f32,
    flex_shrink: f32,
    position: PositionKeyword, // local enum: Static, Relative, Absolute
    inset: [StyleValue; 4],    // top, right, bottom, left (for positioned elements)
}
```

`TextData` uses a lightweight `TextComputedStyle` struct (only `font_size` and `color`) instead of the full `ComputedStyle`, since text nodes do not have box layout properties.

`ComputedStyle` is stored directly inside `ElementData`. It is populated once during `css::compute_styles()` and read by both `layout::compute_layout()` and `render::draw_layout_tree()`. Storage is inline to prioritize L1 cache locality and avoid the CPU overhead of deep-hashing styles for deduplication. There is no intermediate styled-node tree built per frame.

`StyleValue` is:

```
StyleValue = LengthPx(f32) | Percent(f32) | ViewportWidth(f32) | ViewportHeight(f32)
           | Em(f32) | Rem(f32) | Number(f32) | Keyword(DefaultAtom)
           | Color(u8, u8, u8, u8) | Auto | None
```

`Em` is stored as-is in most properties and resolved to absolute pixels during the cascade using the element's `font_size`. `Rem` is also stored as-is but resolves against `Document.root_font_size` (defaults to 16px, configurable by the host) rather than the element's font_size. For `font-size` itself, `Em` is resolved during the cascade by multiplying against the parent element's `font_size`; `Rem` resolves against `Document.root_font_size`.

### StyleSheet (css/mod.rs)

```
StyleSheet {
    by_id:    HashMap<String, Vec<IndexedRule>>,
    by_class: HashMap<String, Vec<IndexedRule>>,
    by_tag:   HashMap<DefaultAtom, Vec<IndexedRule>>,
    universal: Vec<IndexedRule>,
    next_rule_index: usize,
}

IndexedRule   { selector: ComplexSelector, declarations: Rc<Vec<Declaration>>, rule_index: usize }
ComplexSelector { last: CompoundSelector, ancestors: Vec<(Combinator, CompoundSelector)>, specificity: (u32, u32, u32) }
Combinator    = Descendant | Child | NextSibling | SubsequentSibling
Declaration   { name: PropertyName, value: StyleValue }
```

`PropertyName` is a strongly-typed enum covering all CSS properties the engine recognizes (`Display`, `Width`, `MarginTop`, `Color`, `FontSize`, `AlignItems`, `JustifyContent`, `FlexWrap`, `FlexGrow`, `FlexShrink`, `RowGap`, `ColumnGap`, `MinWidth`, `MaxWidth`, `MinHeight`, `MaxHeight`, `Position`, `Top`, `Right`, `Bottom`, `Left`, etc.). `PropertyName::from_str` returns `Option<Self>`; unknown property names return `None` and are discarded during cascade. There is no catch-all fallback variant -- previously, unrecognized names silently aliased to `LineHeight`, corrupting the style tree. Property matching during `compute_styles` is a direct integer comparison using pre-computed enum variants mapped to a fixed-size `[Option<StyleValue>; 41]` array. Layout-defining keywords resolve to local enums (`DisplayKeyword`, `FlexDirectionKeyword`, etc.) during the cascade; `build_taffy_node` converts these to Taffy types.

Selectors are pre-parsed into ASTs at stylesheet creation time. Specificity is computed once. Each rule is placed in a **single** hash-map bucket chosen from the subject compound: ID if present, else the **first** class simple selector in `parts`, else tag, else `universal` -- not duplicated per class. During style resolution, the cascade collects slices for the element's id, **each** class token (via `split_whitespace()`), tag, and universal rules, then merges them via a k-way pointer walk over pre-sorted slices. Because the cascade queries all class buckets for every class on the element, single-bucket indexing produces no false negatives: a rule indexed under class `btn` is found when the cascade looks up `by_class["btn"]` for any element that has `btn` in its class list, regardless of class order.

`StyleSheet` is stored persistently on `Document`. When HTML parsing encounters a `<style>` tag, `css::append_stylesheet()` merges the new rules into `document.stylesheet` in-place. This replaces the previous approach of collecting raw CSS text strings for batch parsing.

### PendingTimer (js/mod.rs)

```
PendingTimer {
    id:          u32,
    fire_at:     Instant,
    callback:    Persistent<Function<'static>>,  // rquickjs::Persistent
    is_interval: bool,
    delay_ms:    u64,
}
```

Timers are stored in a `std::collections::BinaryHeap` ordered by `fire_at` (min-heap via reversed `Ord`). Active timer IDs are tracked in an `active_timers` HashSet; `pump()` skips any popped timer whose ID is no longer in the set. When an interval timer fires, `pump()` reschedules it by pushing a new `PendingTimer` with `fire_at = now + delay_ms`. The `BinaryHeap` does not support in-place cancellation -- the active set approach avoids rebuilding the heap on `clearTimeout`. A maximum of `MAX_TIMERS = 256` concurrent active timers is enforced; `setTimeout`/`setInterval` return 0 if the limit is reached.

## Cascade and inheritance

`css::compute_styles()` performs an iterative stack-based traversal of the arena DOM. It skips cascade matching on unchanged subtrees by propagating an `ancestor_attr_changed` flag and checking `node.styles_dirty` to bypass matching via a `must_rematch` short-circuit on structurally clean nodes. For mutated elements it:

1. Looks up matching rules from `document.stylesheet` buckets (by ID, class, tag, universal). The `lists` collection is scoped as `SmallVec<[&[IndexedRule]; 8]>` to eliminate heap allocations per element while gathering static `stylesheet` bucket slices arrays. It maps classes by directly splitting `data.classes.split_whitespace()`.
2. Merges matched rules using a k-way specificity-ordered pointer walk.
3. Applies inline `style` attribute declarations last (highest priority).
4. Resolves the final property set against a fixed-size `[Option<StyleValue>; 41]` array using property bitmasks.
5. Assigns the resulting `ComputedStyle` directly to the node and marks `layout_dirty = true` if the style mathematically differed from its prior state.
6. Pushes children onto the traversal stack alongside property heredity vectors.

Inheritable properties (`color`, `font-size`, and `visibility` since plan task 1.6, which the focusable computation reads) are resolved during the cascade and stored in the `ComputedStyle`. Combinator evaluation (`>` child, space descendant, `+` next-sibling, `~` subsequent-sibling) walks arena parent and sibling pointers rather than maintaining a separate ancestor stack. Attribute selectors (`[attr]`, `[attr=value]`) are matched against `ElementData::attributes`.

## JavaScript bridge

`JsEngine` holds the `Document` inside `Rc<RefCell<Document>>`. DOM-mutating JS functions call `doc.dirty = true` after making changes.

**The window object (plan task 1.8):** `window` is an immutable alias of `globalThis` — a getter-only, non-configurable property a script cannot overwrite (the engine evals scripts in strict mode, so overwriting attempts throw; the binding still resolves). Window-level listener registration is pure JS over a `globalThis.__windowListeners` store with the same `{capture, once, passive}` option semantics as the element/document registries; no engine state backs it and registration never crosses the bridge.

**Navigation state:** `Document::url` (default empty) is the host-set document URL string, exposed only through `window.location` — a read-only getter over a polyfill object whose `href` getter/setter, `hash` getter/setter, `reload()`, and `assign(url)` sit on the `_location*Raw` state-only natives. `hash` set rewrites the URL's hash part engine-side (empty URL composes `#<hash>`; identical sets are no-ops) and the wrapper dispatches a window-targeted `hashchange` with `oldURL`/`newURL` only on change. Navigation requests route through the versioned `hal::NavigationHal` contract held as `Option<Rc<RefCell<dyn NavigationHal>>>` (`JsEngine::set_navigation`; the shared slot exists so init-time natives see later installations). With no callback installed, navigation entries log a warning and do nothing. Divergences: `window.location = url` assignment is a silent no-op, and fragment scroll-to-element on hash set waits for task 1.15.

JavaScript object identity (`===`) is enforced via a `_wrapNode` WeakRef cache. Rust traversals (e.g. `parentNode`, `firstChild`) and properties like `tagName` are patched onto the `NodeHandle` prototype as getters using closures that proxy through this cache and the arena. `__nodeRegistry` and `__ephemeralRegistry` are both `FinalizationRegistry` instances keyed by the raw `[u32 index, u64 generation]` array: canonical wrappers use the former (delete WeakRef map entry, then `_garbageCollectNodeRaw`); ephemeral duplicate raw wrappers created on cache hits use the latter (only `_garbageCollectNodeRaw`), pairing each `js_handles += 1` from raw getters with exactly one GC callback. `NodeHandle` itself contains no heap-allocated strings, only raw arena identifiers.

`JsEngine::pump()` drains the script queues first: it issues targeted requests for dynamic script candidates through the host `ResourceLoader` the engine holds, then executes the scripts whose bytes arrived (completion order). It then executes pending JavaScript jobs (microtasks/promises) with a cap of `MAX_JOBS_PER_PUMP = 1024` to prevent infinite Promise chains from starving the host event loop. It returns `(u32, bool)`: the number of timers fired and whether pending jobs remain (the host should call `pump()` again if `has_more` is true). Every 60 ticks, `document.collect_garbage()` is called to clear the batched deletion queue and prune script-state entries for freed nodes.

`NodeHandle` does not implement `Drop`. Nodes created by JavaScript persist in the arena until explicitly removed via `removeChild()`. When `removeChild()` detaches a subtree with zero JS handles, the subtree is wiped immediately rather than deferred to `collect_garbage()`. This prevents QuickJS garbage collection from triggering arena mutations on nodes that are still part of the tree.

## Event dispatch

The engine owns event state (`events::Event`: `event_type`, `target`, optional `key`, and `modifiers`) and the propagation path: `Document::propagation_path(target)` composes target -> root once per dispatch over O(1) parent pointers, with the arena root as the document endpoint. Producers build an `Event` and call `JsEngine::dispatch_event`, which hands the event plus the path to the embedded `_dispatchEvent` polyfill; it builds the spec-shaped event object listeners see, force-wraps the dispatch target through `_nodeFromKeyRaw` (so `event.target` is valid even when the page never touched the node), and returns the listener-set flags, which the engine surfaces as `DispatchResult`. The flags are the single trust boundary between the two sides: the phase loop lives in the polyfill, and an engine-side loop would need a listener-sink abstraction with no producer until scripts execute (task 1.9).

The polyfill walks capture (root -> parent-of-target), target, and bubble (parent-of-target -> root) phases, wrapped by the **window super-root endpoints** (plan task 1.8): window capture listeners fire before the node capture walk and window bubble listeners after the node bubble walk, with `currentTarget` bound to the window (`window === globalThis`; see the JavaScript bridge section). This uniform super-root rule sends every dispatched node event past the window endpoints — including the document-level `scroll` event, so window scroll listeners are live (spec-aligned for the current event set; a future event type that must not reach the window is the moment to add a `bubbles` flag to `events::Event`). At the target, capture and non-capture listeners fire in registration order; elsewhere the capture flag filters each phase. Document-level listeners fire at the root endpoint per their capture flag, with `currentTarget` bound per invocation (the `document` object there). Path nodes without a wrapper-cache entry are skipped: no listeners can exist on unwrapped nodes. Listener registries store `{callback, capture, once, passive}`; `addEventListener(type, cb, {capture, once, passive})` (or a boolean capture) registers, `removeEventListener(type, cb, capture)` removes on exact type + callback + capture match, `once` auto-removes when reached, and `passive` is stored but not enforced in v1; a passive keydown listener can currently cancel a default. Each node's listeners are invoked over a snapshot of the live list, so mid-dispatch additions and removals affect only later dispatches. **Listener lifetime (fixed in task 1.9a):** element listener stores live in a document-level JS map keyed by node identity, not on the collectible wrapper objects — before the fix, a listener registered by a boot script was lost with its wrapper whenever the page dropped the wrapper reference before the first event (the WeakRef cache is weak by design), which would have silently broken every chat page that registers listeners at boot and receives clicks later. Stores are pruned when they empty, and by the wrapper-finalization callback when the node becomes unreachable (detached with no JS handles, probed by `_nodeReachableRaw`); a documented residual: listeners on nodes removed from the DOM after their last wrapper died linger until engine teardown (bounded by their closures; delegated listeners on document/window — the dominant chat-app pattern — are unaffected). `stopPropagation` is observed between the window endpoints and phases exactly as between nodes — a root bubble `stopPropagation` prevents window bubble listeners, and a window listener's `stopPropagation` is terminal (`stopImmediatePropagation` is out of scope). Window-targeted dispatch is a separate entry: `JsEngine::dispatch_window_event(type)` (polyfill entry `document._dispatchWindowEvent(type, extraProps?)`, whose optional detail object `hashchange` uses for `oldURL`/`newURL`) fires only window listeners with target = currentTarget = window and target-phase semantics (capture and non-capture in registration order); document-level listeners do not see it — the window's propagation path is just the window (spec-correct). Dispatch happens through explicit `JsEngine` entries (`dispatch_click`, `dispatch_keyboard`, and the window-event entry), and runtime-attached pages can register listeners. PreventDefault observability and task 1.10's minimal typing defaults now exist; link activation remains owned by tasks 1.15/1.19.

## Keyboard events and text input (plan task 1.10)

`JsEngine::dispatch_keyboard(key, modifiers)` is the merged runtime keyboard entry. Keydown targets the focused element, or the arena root when nothing is focused. Unless keydown is default-prevented, the engine runs its default actions and then re-reads `active_element`, so a listener that removes the focused input cannot receive text afterward. Keyup is always dispatched and re-resolves its target after the default actions; a Tab focus move therefore makes keyup target the newly focused element. A keydown or default-action listener error is fail-open: the error reaches the host, the default action still runs, and the key counts as not prevented. A keyup listener error is logged by the engine and does not replace the already-computed keydown result, so a prevented key cannot accidentally re-enable scrolling. The desktop shell's extracted key handler logs the returned error with `inoda-desktop: {error}`, then applies the shell-owned scroll default only when keydown was not prevented. The scroll therefore runs after keyup, while browsers run it between keydown and keyup.

The typing model is an append-only seed of task 5.1's form model. `Document::input_values` stores one `InputValue { value, dirty }` only for a text input that received an edit. The first edit seeds `value` from the `value` attribute; typing never rewrites that attribute. `Document::append_input_text` owns seeding, capping, dirty state, pending selection, and the returned `input` event action so a later committed-text path can reuse the same write unit without adding a host-IME entry now. The `dirty` flag replaces a duplicated committed-value snapshot. A single `pending_input_change` pointer identifies the only input eligible for a `change` commit; removal clears that pointer, and the 60-tick garbage-collection sweep prunes live-value entries whose arena nodes are gone. The interim cap is 4 KiB per field pending task 1.16's budgeted cap; an over-cap insertion is dropped with an engine-owned console warning.

Enabled, editable `input` elements of type text, password, search, tel, email, or url accept a single-character text key or Backspace. An actual change emits a bubbling `input` event. Enter commits `change`; Tab commits before moving focus; the shell's pointer path commits after an actual focus change and before dispatching `click`, so clicking the already-focused input does not commit it. The pointer path captures the original hit target before the change listener runs, preventing a DOM mutation from retargeting the click. `input` and `change` carry no key or modifier data. Value-only changes do not mark `Document::dirty` because control values do not render until task 5.1; a listener's DOM mutation still marks it through the normal mutation path. Current boundaries are explicit: no caret, selection, textarea editing, IME, masking, `el.value`, `beforeinput`, `maxlength`, or `autofocus`; modifier keys do not emit their own events; arrow keys still scroll while a text field is focused; passive listeners are stored but not enforced, so a passive keydown listener can currently cancel a default. Tasks 5.1-5.3 own the form gaps, while passive enforcement remains an event-system limitation. The `js::tests` keyboard cases and the desktop runtime keyboard tests provide the evidence for dispatch, bubbling, failure, commit ordering, cleanup, and the cap.

## Positioning

The engine supports `position: static` (default), `position: relative`, and `position: absolute` with `top`, `right`, `bottom`, `left` inset properties. CSS `static`, `relative`, and `absolute` map one-to-one to Taffy's corresponding positions. Inset values apply only to non-static positions. Absolute positioning removes the element from normal flow.

**Containing block:** Taffy resolves an absolute child against its nearest positioned ancestor. The renderer and layout dump therefore maintain a containing-block origin stack: an ordinary child adds its parent's absolute origin, while an absolute child adds the nearest positioned ancestor's absolute origin (falling back to the root when no ancestor is positioned). This prevents an unpositioned intermediate element from translating an absolutely positioned descendant.

## Scrolling (view transform, plan task 1.7)

`Document` holds the document scroll offset (`scroll_y`, horizontal locked at 0 for v1 — a documented limitation). Scrolling is a **view transform, not content state**: `scroll_by`/`scroll_to` clamp to `[0, max_scroll_y()]` (`max(0, layout-root height - viewport height)` read from the taffy root layout post-pipeline) and never mark `Document::dirty` — `dirty` stays reserved for resize/focus/content changes. Layout is scroll-invariant.

**Render translation:** every draw path calls `draw_layout_tree` with `(0.0, -scroll_y)` — the initial render, the resize re-render, the content-dirt re-render, and the host's scroll re-present all render the current scroll position (a resize while scrolled keeps showing the same content region). The translation applies to the entire walk including absolutely-positioned children (they resolve against the root-offset base, so they scroll with the document); layout is unaffected. Glyph positions reach backends already in view space, so backend culling needs no changes.

**Pointer coordinate convention:** `hit_test` operates on absolute document coordinates, but input arrives in view coordinates. The entry points translate internally — `InputHal::pointer(x, y)` adds `scroll_y` to `y` before `hit_test` and `JsEngine::dispatch_click(x, y)` does the same against its document reference — so callers always pass view coordinates. Render translation is the mirror image (`-scroll_y` inside the draw walk); the two must never be conflated.

**Resize re-clamping:** `set_viewport` re-clamps the stored offset against the currently retained layout; `compute_layout` re-clamps again against the fresh layout, which is the only source of the current content height (a grow-resize can only be finalized there).

**Host re-present:** the desktop shell retains the root taffy id from the last full render and repaints scrolls through a draw-only path (fresh backend + white base fill + `draw_layout_tree` from the retained layout with the translation) because re-running layout per tick would cost a full pipeline pass on tall fixtures. Layout staleness is impossible because layout only changes through `render()`/`rerender()`, which refresh the retained id.

**Two-tier scroll event:** `Document::scroll_by` dispatches nothing (no runtime reference — the 1.6 entanglement rule). The JS-visible `scroll` event is dispatched by the `JsEngine` scroll wrappers: after `scrollTo`/`scrollBy` change the offset, the wrapper dispatches a non-cancelable `Event { type: "scroll", target: arena root }` through the standard dispatcher (document listeners fire at the root endpoint); clamped no-ops fire nothing, per change with no coalescing (a 1.9-era concern). Without a runtime attached to the pipeline, engine-side scrolling (`InputHal::scroll`) changes state and repaints but fires no JS events — documented, not simulated.

## Text measurement

The text render loop calls `buffer.layout_runs()` and invokes `draw_glyphs` once per `LayoutRun`, passing `run.glyphs` (a `&[LayoutGlyph]` slice borrowed directly from the buffer) and `run.line_y` as the vertical offset. `draw_layout_tree` does not pass the `FontSystem` to the `RendererBackend` trait. This architectural decoupling ensures that hosts employing hardware-accelerated GPU rasterization (e.g. wgpu atlas rendering) are not forced to maintain a dependency on the CPU-side `cosmic_text::FontSystem` that shaped the layout. No intermediate `Vec` is allocated during the render pass.

During `compute_layout_with_measure`, the measure closure calls `buffer.set_size()` and counts layout runs at the available width constraint. `TextMeasureContext` caches the last definite width and line count so repeated probes at the same width skip redundant work. After the layout solver finishes, `finalize_text_measurements` reshapes each buffer at its final resolved width if necessary. The renderer reads `LayoutGlyph` iterators directly from `buffer.layout_runs()`.

## Future Optimizations
The current architecture is tailored for embedded Linux / HMI devices with 64+ MB RAM. Future micro-optimizations may include:
- **SmallVec Attributes**: Changing `ElementData::attributes` from `Vec<(String, String)>` to `SmallVec<[(String, String); 4]>` to further reduce heap fragmentation.
- **Per-Document Atom Tables**: Interning class/ID names into a per-document arena table instead of hashing standard `String` allocations, allowing for pointer comparisons during the hot path of style cascade.

## HTML parsing

`html::parse_html` runs html5ever 0.40's WHATWG tree-construction algorithm
against the arena `Document` through a `TreeSink` implementation
(`html/sink.rs`). Tokens stream directly into the arena; there is no
intermediate tree. `Handle` is the arena `NodeId`, `Output` is `Document`, and
all sink methods operate on a `RefCell<Document>` because the tree builder
holds `&self`. This gives spec tree construction on arbitrary untrusted pages:
implied `<html>`/`<head>`/`<body>`/`<tbody>`, foster parenting, the adoption
agency algorithm, `<li>`/`<p>` scoping, and raw-text elements.

Adjacent sibling text nodes are concatenated per spec (spec: inserting
characters appends to the last text child), so node counts differ from the
retired html5gum builder. Comments are stored as `Node::Comment` and the
doctype as `Node::Doctype` (a child of the arena root); both are visible in
`--dump-dom` but have no layout or render behavior. `<template>` contents are
parsed as the template element's own children, and `script`/`style`/
`noscript` raw text is stored verbatim; all three (plus `noscript`'s
scripting-enabled raw text) are skipped by layout and rendering through
`dom::is_inert_element_name` — the hardcoded UA `display: none` equivalent
until task 2.18 adds a real UA stylesheet. Dumps still show their contents.

Attribute caps are enforced at the sink: first 32 attributes win
(`MAX_ATTRIBUTES`), values truncate at 16 KB on a char boundary
(`MAX_ATTRIBUTE_VALUE_LEN`), and duplicate attribute names keep the first
occurrence (the tokenizer reports the parse error; the sink keeps first).
Element names are kept in a parse-lifetime side table keyed by `NodeId` so
`elem_name` can report the real namespace (foreign content such as SVG/MathML
is tree-built correctly even though the arena stores HTML-namespace local
names); the table is dropped by `finish`. Quirks mode and parse errors are
accepted and ignored for now (no quirks CSS; the host error channel is plan
task 1.14). After `finish()`, style-element text is collected in document
order into `document.stylesheet` via `css::append_stylesheet()`.

## Thread safety

`JsEngine` uses `Rc<RefCell<Document>>`. QuickJS and `rquickjs` are single-threaded by design. `JsEngine` is not `Send`. All DOM access from JS callbacks is serialized through the `RefCell`. There are no mutexes or atomic operations in the engine core.
