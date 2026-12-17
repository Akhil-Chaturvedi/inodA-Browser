# inoda-core

A minimal browser engine library written in Rust. It parses HTML into an arena-based DOM, applies CSS styles with specificity and inheritance, computes Flexbox/Grid layout via Taffy, renders through an abstract backend trait, and runs a subset of the Web API in an embedded QuickJS JavaScript runtime.

This is a library crate. It does not include a window, event loop, or GPU context -- those belong to the host application binary that depends on `inoda-core`.

## Status

Early development. The engine can parse simple pages, apply stylesheets, lay out content with Flexbox/Grid, and run basic JavaScript that reads and mutates the DOM. Significant gaps remain (see [Limitations](#limitations)).

## Dependencies

| Crate                | Version | Purpose                                           |
|----------------------|---------|---------------------------------------------------|
| `html5ever`          | 0.40    | WHATWG HTML5 tree construction (tokened into the arena via `TreeSink`) |
| `cssparser`          | 0.36    | Mozilla CSS tokenizer (same one Servo uses)       |
| `cosmic-text`        | 0.12    | Font shaping and wrapped text measurement         |
| `taffy`              | 0.15    | Flexbox, Grid, and block layout solver (floats/clear and RTL supported by the solver; not yet parsed from CSS) |
| `rquickjs`           | git-pinned | QuickJS JavaScript engine bindings (vendored engine: quickjs-ng 0.17.0) |
| `generational-arena` | 0.2     | Generational index arena for the DOM              |
| `string_cache`       | 0.11    | Atom string interning for HTML tag names          |
| `phf`                | 0.14    | Compile-time HTML tag-name set for `LocalName`    |
| `criterion`          | 0.5     | (dev) Benchmark harness for cascade / layout / JS |

## Module overview

```
src/
  lib.rs -- crate root, re-exports modules, integration tests
  dom/mod.rs -- generational arena DOM: Document, Node, ElementData, TextData, ComputedStyle, TextComputedStyle
  dom/dump.rs -- iterative HTML and per-node computed-style JSON diagnostics
   html/mod.rs -- public parse_html; drives the html5ever tree builder
   html/sink.rs -- TreeSink implementation over the arena Document
   hal.rs -- versioned HostHal/InputHal/StorageHal traits and validating Viewport value
   events.rs -- engine-side event state (Event, KeyData, Modifiers)
  session.rs -- session snapshot data model and non-persistent MemoryStorage
  css/mod.rs -- CSS parser, specificity, cascade, inheritance, shorthand expansion
  layout/mod.rs -- arena DOM -> TaffyTree builder, text buffer pre-population, dimension parsing
  layout/dump.rs -- absolute node-box and shaped text-run JSON diagnostics
  render/mod.rs -- Taffy layout + arena DOM -> renderer backend draw calls
  js/mod.rs -- QuickJS runtime with document.*, console.*, cooperative timers
```

### hal

`HostHal` is the versioned host-facing engine contract (`HOST_HAL_API_VERSION = 1`). `Document` implements its `set_viewport(width, height)` transition: zero dimensions are rejected, changed dimensions update the private viewport and mark rendering dirty, and identical dimensions are no-ops. The host passes `document.viewport()` to the next layout. Tests in `hal.rs` cover validation, no-op behavior, and `100vw`/`50vh` at 240x320, 320x240, and back.

`InputHal` (plan task 1.6, `INPUT_HAL_API_VERSION = 1`) is the versioned host input contract, implemented by `Document` in the same pattern. It remains the no-runtime path: `key(key, modifiers)` routes Tab/Shift-Tab through the focus model and builds the engine-side keyboard event for other keys, `pointer(x, y, modifiers)` receives **view coordinates** and translates them internally (adds `scroll_y` to `y` before the absolute-document-coordinate `hit_test`; callers never translate) and focuses the nearest focusable ancestor of the hit (or blurs when none exists), `focus_node(id)`/`blur()` manage focus with an arena generational check, and `scroll(delta)` (plan task 1.7) moves the document scroll offset through `Document::scroll_by` (positive delta = toward the document bottom, the `scrollBy` direction; clamped, never dirty, no JS events). Since task 1.10, a host with a script runtime calls `JsEngine::dispatch_keyboard` for keys instead of `InputHal::key`; `Document` still holds no `JsEngine` reference.

The focus model on `Document` keeps `active_element` (cleared when the focused node is removed), computes the Tab-reachable focusable set in document order (`a[href]`, `button`, `input`, `select`, `textarea`, any `tabindex` except `-1`, excluding `display: none`/`visibility: hidden` elements and inert/`display:none` subtrees; `tabindex`-value ordering is a documented limitation until task 1.29), and wraps Tab traversal at both ends. `document.activeElement` is exposed to JS (null when nothing is focused; browsers return `body` there -- the `body` getter is plan task 5.15). Focus ring painting arrives with tasks 2.4/2.5.

`StorageHal` is the separate typed session-storage contract (`STORAGE_HAL_API_VERSION = 1`) with `load_session` and `save_session`; it does not mandate a byte format.

`NavigationHal` (plan task 1.8, `NAVIGATION_HAL_API_VERSION = 1`) is the versioned host navigation contract, implemented by the host in the `StorageHal` pattern: `reload()` re-loads the current document and `assign(url)` loads `url`. The engine holds it behind `Option<Rc<RefCell<dyn NavigationHal>>>` on `JsEngine` (`set_navigation`; plan task 1.9a's `attach` takes it as a parameter and installs it before boot scripts run) so the script-facing navigation surface (`location.reload`/`assign`/`href` setter) reaches a live host callback. Hosts implement it re-entrancy-safe: a callback fired inside script execution only enqueues its request and returns; the host drains its queue between frames. With no callback installed, the JS entries log a warning and do nothing. Plan task 1.15 grows this concept into the fuller navigation callback and task 1.28 consolidates it into `HostHal`.

### session

`SessionSnapshot` stores URL, x/y scroll offset, ordered form-control state, URL history, and optional media timestamp in seconds. `Session` stores tabs, the active-tab index, and the clean-exit marker; the data-model version is `SESSION_SCHEMA_VERSION = 1`. `MemoryStorage` implements `StorageHal` by cloning typed values and is covered by complete-round-trip and replacement tests. It is not persistent storage. Live capture, serialization, disk storage, and crash restore are not implemented; the clean-exit field does not imply that RESUME works.

### resources

`ResourceLoader` (implementation-plan task 1.26) is the asynchronous, host-owned subresource contract; the engine performs no I/O and knows no transport. `Document::discover_resources(&mut doc, loader)` walks the arena once and calls `loader.request(url, kind, id)` per discovered subresource (`link[rel~=stylesheet]` href, `script[src]`, `img[src]`) with engine-issued `ResourceId`s (u64 counter from 1). The host completes each request through `Document::resource_ready(id, Result<Vec<u8>, ResourceError>)` after discovery returns — re-entrant completions inside `request()` would double-borrow the document. The contract is exactly one completion per request; unknown ids are ignored. Results store per element in `ElementData::resource`; `Document::stored_resource_bytes()` reports the stored byte capacity as a separate portable estimate. `Document::stylesheets_settled()` gates rendering: it is true once every discovered stylesheet completed, success or failure (fail-open); late image completions store silently, late script completions enter the dynamic script queue, and a completion for a freed element drops its bytes but still settles. Skipped: `<template>` subtrees, `data:` URLs, empty/missing attributes, `srcset`-only images, non-stylesheet `rel` tokens, and every `script[src]` when scripting is disabled (bytes that can never execute are never fetched). No deduplication, no byte caps, no timeouts. Applying fetched CSS is task 2.11, image decoding 4.x, URL resolution 1.13; script bytes are consumed by the task-1.9b boot and dynamic paths.

### dom

`generational_arena::Arena<Node>` indexed by `generational_arena::Index` (aliased as `NodeId`). Nodes are `Element(ElementData)`, `Text(TextData)`, `Comment(CommentData)`, `Doctype(DoctypeData)`, or `Root(RootData)`. The tree is wired as an intrusive linked list: each node stores `first_child`, `last_child`, `next_sibling`, `prev_sibling`, and `parent` pointers directly, giving O(1) traversal and mutation without allocating child vectors. Comments and doctypes never have children and are skipped by layout and rendering.

Tag names are stored as `LocalName`, which is either `Standard(DefaultAtom)` for known HTML elements (interned, pointer-equality comparison) or `Custom(String)` for custom element names. Known tags are resolved with a compile-time `phf` set (callers must pass ASCII-lowercase names, as the tokenizer and `createElement` already do). This prevents unbounded growth of the global intern pool from arbitrary names passed through `document.createElement`.

Attribute keys and values are stored as `String`. To prevent OOM attacks from unbounded attribute names, interning into the global `DefaultAtom` pool is intentionally avoided for attributes. For security, limits are enforced: `MAX_ATTRIBUTES` (32) per element during parsing and `setAttribute`, `MAX_ATTRIBUTE_VALUE_LEN` (16KB) per value. This ensures that memory consumption scales linearly with the DOM size and is fully reclaimed upon node destruction. IDs are also stored as `String` and indexed in an $O(1)$ `id_map`.

`ComputedStyle` is stored directly inside `ElementData` for optimal L1 cache locality. It uses local enums (`DisplayKeyword`, `FlexDirectionKeyword`, `AlignItemsKeyword`, `JustifyContentKeyword`, `FlexWrapKeyword`, `VisibilityKeyword`) rather than Taffy-native types. `TextData` uses a lightweight `TextComputedStyle` struct containing only `font_size` and `color`, since text nodes do not have box layout properties. Both styles are populated once by `css::compute_styles()` during the cascade; layout and rendering read from these resolved fields without scanning style tuples. Storage is inline to eliminate the CPU overhead of deep-hashing style objects for deduplication.

`Document` fields:
- `nodes: Arena<Node>` -- the arena
- `viewport: Viewport` (private) -- defaults to 240x320 and changes through `set_viewport`/`HostHal`
- `stylesheet: StyleSheet` -- persistent, merged in-place as `<style>` tags are parsed
- `id_map: HashMap<String, NodeId>` -- O(1) `getElementById` lookup
- `styles_dirty: bool` -- tracks if `<style>` tags were added or removed, triggering a clean stylesheet rebuild. Individual nodes also bear `styles_dirty` markers to skip cascade matching on unchanged subtrees.
- `dead_nodes: Vec<NodeId>` -- iterative deletion queue used by `remove_node` and batched by `collect_garbage()`.
- `active_element: Option<NodeId>` -- the focused element (`document.activeElement`), managed by the task-1.6 focus model and `InputHal`.
- `scroll_y: f32` (private; task 1.7) -- the document scroll offset, a view transform that never marks `dirty`. Moves only through the clamping `scroll_by`/`scroll_to` accessors (`[0, max_scroll_y()]`, the latter read from the taffy root layout post-pipeline); horizontal scrolling is locked at 0 for v1. `set_viewport` and `compute_layout` re-clamp it on resize.
- `url: String` (private; task 1.8) -- the host-set document URL string, exposed to scripts only through the `window.location` surface; state only (URL resolution is task 1.13), never marks `dirty`.
- `device_pixel_ratio: f32` (private; task 1.8) -- the ratio reported to scripts as `window.devicePixelRatio`, defaulting to 1.0 and set through the plain engine-level setter (no HAL entry yet).
- `script_states: HashMap<NodeId, ScriptState>` (private; task 1.9b) -- per-script execution state (`Candidate` -> `InFlight` -> `Ready` -> terminal `Started`), with the `candidate_scripts` and `ready_dynamic_scripts` FIFOs beside it. `runtime_attached` gates the document-layer insertion hooks, so parser insertions never become load candidates.
- `input_values: HashMap<NodeId, InputValue>` (private; task 1.10) -- one live value and dirty flag for each edited text input. Only edited fields receive an entry; the value is seeded from the `value` attribute and capped at an interim 4 KiB. `pending_input_change` identifies the one input eligible for a `change` commit.

Node deletion is iterative (queue-based) to avoid stack overflow on deeply nested trees. `dump_dom()` likewise uses an explicit event stack to serialize the current arena as indented HTML; it escapes text and attribute values, shows comments and the doctype like browser serialization, reconstructs `class`/inline-style storage only when no stored attribute already occupies that name, bounds indentation depth, and enforces a hard output cap. It is a diagnostic view of arena state, not a byte-faithful copy of the input HTML (see `dom/dump.rs` tests). `dump_styles()` emits document-order JSON for every root, element, text, comment, and doctype node: elements include every retained `ComputedStyle` field, text nodes include inherited font size and color, and `index:generation` IDs plus parent IDs support scripted joins with layout output. `Document::estimate_memory_bytes()` estimates arena and owned DOM allocations without platform APIs; selector/atom internals and allocator overhead are excluded.

### html

Runs html5ever 0.40's WHATWG HTML tree-construction algorithm against the arena through a `TreeSink` (`html/sink.rs`); tokens stream directly into arena nodes with no intermediate tree. This is the spec algorithm used by major browsers: implied `<html>`/`<head>`/`<body>`/`<tbody>` elements, foster parenting, the adoption agency algorithm for misnested formatting, `<li>`/`<p>` scoping, and raw-text `<script>`/`<style>`/`<noscript>` handling all follow the HTML standard. Adjacent sibling text nodes are concatenated per spec.

Comments are stored as `Node::Comment` and the doctype as `Node::Doctype`; both appear in `--dump-dom`. `<template>` contents are parsed as the template element's own children and are inert: layout and rendering skip the subtree, while dumps still show it. The same guard covers `script`, `style`, and `noscript` raw text (`dom::is_inert_element_name`): stored faithfully, visible in dumps, never laid out or drawn — the hardcoded UA `display: none` equivalent until the task-2.18 UA stylesheet. Attribute caps are enforced at the sink (32 attributes per element, 16 KB per value, first occurrence wins for duplicates). `<style>` text is collected in document order after parsing into `document.stylesheet` via `css::append_stylesheet()`. Known limitations: quirks mode and parse errors are accepted but not surfaced (host error channel is plan task 1.14), foreign content (`<svg>`/`<math>`) is stored as HTML-namespace local names without namespace-aware CSS or attribute semantics, and `head`/`title` text still lays out until task 2.18.

### css

- Parses CSS text into a `StyleSheet` containing pre-parsed `ComplexSelector` ASTs.
- Property values are parsed into typed `StyleValue` enums (`LengthPx`, `Percent`, `ViewportWidth`, `ViewportHeight`, `Em`, `Rem`, `Color`, `Keyword`, `Number`, `Auto`, `None`) during the cascade. Layout and rendering operate on these enum variants, not strings.
- Property names in `Declaration` use `PropertyName`, a strongly-typed enum (`Display`, `Width`, `MarginTop`, `FontSize`, etc.). `PropertyName::from_str` returns `Option<PropertyName>`; unrecognized property names return `None` and are discarded during the cascade. Layout-critical keyword values (e.g. `flex`, `column`, `stretch`) resolve to local enums (`DisplayKeyword`, `FlexDirectionKeyword`, etc.) in `ComputedStyle` during cascade, eliminating string matching in the layout engine. This makes property matching and application an integer comparison rather than a string deref and prevents unrecognized properties from silently corrupting the style tree.
- Specificity is computed as `(id_count, class_count, tag_count)` at parse time and stored on each `ComplexSelector`.
- Rules are stored in `HashMap<String, Vec<IndexedRule>>` buckets keyed by class and ID (plain `String`), and `HashMap<DefaultAtom, Vec<IndexedRule>>` keyed by tag (bounded set of known tag names; interning is safe here). Class and ID keys are not interned because they are uncontrolled user input. Each rule is indexed in **one** bucket only (ID, else first class on the subject compound, else tag, else universal). This produces no false negatives because `compute_styles` queries all class buckets for every class on the element via `split_whitespace()`, so a rule indexed under any class in the compound will be found regardless of class order on the element.
- `compute_styles()` performs an iterative stack-based traversal of the arena DOM, evaluating combinators (`>`, space, `+`, `~`) by walking arena parent and sibling pointers. Attribute selectors (`[attr]`, `[attr=value]`) are matched against `ElementData::attributes`. The cascade uses `data.classes.split_whitespace()` iteration alongside a stack-allocated rule bucket gathering via `SmallVec<[&[IndexedRule]; 8]>`. The traversal skips unchanged subtrees via `ancestor_attr_changed` and `styles_dirty` flags. It populates `ComputedStyle` on each node by matching against pre-parsed rules and resolving inheritance.
- Inherits `color` and `font-size` from parent. Values are copied directly from the parent's resolved style to avoid redundant allocations. Properties `font-family`, `font-weight`, `line-height`, `text-align`, and `visibility` are parsed and stored but not inherited -- they have no corresponding `ComputedStyle` fields and are silently discarded during the cascade.
- `font-size` expressed as `Em` multiplies against the parent's resolved `font_size`. `Rem` resolves against `Document.root_font_size` (defaults to 16px, configurable by the host). Both are resolved during the cascade; the result stored in `computed.font_size` is always absolute pixels.
- Expands `margin`, `padding` shorthands (1/2/3/4-value) and maps `background` to `background-color`.
- Inline `style=""` attributes are parsed via `cssparser`'s `DeclarationParser` trait (`InlineStyleParser`). `margin` and `padding` shorthands are expanded to their four longhand properties at parse time. `background` is mapped to `background-color`. Unrecognized properties are discarded. Inline declarations are applied after stylesheet rules (highest priority).
- `document.stylesheet` is persistent; `append_stylesheet()` dynamically merges rules from new `<style>` tags into the existing AST without a full re-parse. Rebuilds only occur if nodes are removed or styles are explicitly cleared.

### layout

Walks the arena DOM and builds a parallel `TaffyTree<TextMeasureContext>`. `prepare_text_buffers` performs HarfBuzz shaping in a pre-pass to calculate `max_intrinsic_width` and `min_intrinsic_width`. The buffer cache is caller-owned and persists across frames.

To ensure high performance in embedded HMIs, the layout engine performs work conditionally:
- **Structural Updates**: Taffy node children are only updated via `set_children` if a node is new or the `document.dirty` flag is set. This avoids expensive allocator thrashing in Taffy's edge arrays on every frame.
- **Text Measurement**: Intrinsic width calculation and shaping are only re-run if a node is new or its `layout_dirty` flag is set (e.g. after a text content change via JS).

The Taffy measure closure invokes `buffer.set_size()` and counts `layout_runs()` during the solver loop. `TextMeasureContext` stores the last definite width and line count so repeated measure probes at the same width skip redundant `set_size` and counting. Final shaping at resolved widths is performed by `finalize_text_measurements`.

`dump_layout()` is a read-only diagnostic that emits absolute node boxes and shaped text runs as JSON with the same node IDs as `dump_styles()`. Its origins match the renderer: ordinary children use their DOM parent origin and absolute children use the nearest positioned ancestor. Each run includes its line box, baseline, and source text. Nodes without a Taffy result have `box: null`, and display-none nodes remain in the output (see `layout/dump.rs` tests). `compute_layout_with_timings()` additionally reports buffer/tree build, Taffy solve, and final resolved-width shaping milliseconds; the existing `compute_layout()` API delegates to it unchanged. `estimate_taffy_bytes()` approximates public tree/node records, contexts, and child edges while excluding private SlotMap spare capacity, grid/detail allocations, and allocator overhead.

Layout properties are read from `computed` fields on each arena node.

Supported CSS properties mapped to Taffy:
- `display`: flex, grid, block, none
- `flex-direction`: row, column
- `width`, `height` with units: `px`, `%`, `vw`, `vh`, `em`, `rem`, `auto`
- `margin-*`, `padding-*`, `border-*-width` (including `auto` for margins)
- `align-items`, `justify-content`, `flex-wrap`, `flex-grow`, `flex-shrink`
- `row-gap`, `column-gap`
- `min-width`, `max-width`, `min-height`, `max-height`
- `position`: static, relative, absolute
- `top`, `right`, `bottom`, `left` (length, percentage, auto)
- `<img>` intrinsic sizing via `width`/`height` HTML attributes and Taffy `aspect_ratio`

Non-flex elements default to `flex-direction: column` to approximate block stacking.

**Containing block:** `position: absolute` resolves against the nearest positioned ancestor (Taffy 0.15 out-of-flow positioning pass), per the CSS spec. `position: fixed` is not parsed by the CSS layer; it would resolve against the viewport if wired.

Properties not wired: `overflow`, `z-index`, `float`, `clear`, `direction`.

### render

Iteratively walks the Taffy layout tree alongside the arena DOM using an explicit stack to avoid overflow on deep trees. Issues backend draw calls:
- Background rectangles (`background-color`)
- Border strokes (`border-color`)
- Text: calls `draw_glyphs` once per `LayoutRun` from `buffer.layout_runs()`, passing `run.glyphs` (a `&[LayoutGlyph]` slice borrowed directly from the pre-shaped buffer) and `abs_y + run.line_y` as the vertical position. No intermediate `Vec` is allocated in the render loop.

Draw properties are read directly from `ComputedStyle` fields on each arena node. There is no intermediate draw cache or separate text layout struct.

The `RendererBackend` trait requires `fill_rect`, `stroke_rect`, `draw_glyphs`, and `draw_image` (default no-op). `draw_glyphs` accepts pre-shaped geometric glyph slices; it does not receive the `FontSystem`, ensuring that hosts can implement hardware-accelerated drawing without a CPU-side shaping dependency. `draw_image` receives screen coordinates, dimensions, and the `src` URL; the host is responsible for decoding and blitting pixel data.

Color values use RGBA 4-channel tuples `(u8, u8, u8, u8)`. Parsing supports named colors (`red`, `green`, `blue`, `black`, `white`, `transparent`), 3/4/6/8-digit hex (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`), `rgb()`, `rgba()`, `hsl()`, and `hsla()` functional notation.

### js

Embeds QuickJS via `rquickjs`. `JsEngine` holds `Document` behind `Rc<RefCell<Document>>`. QuickJS is single-threaded; all DOM access is serialized through the `RefCell`.

Use `JsEngine::try_new(document) -> Result<JsEngine, JsEngineError>` so runtime/context/Web API registration failures return to the host instead of panicking. `execute_script` and `dispatch_event` return `Result` for evaluation and dispatch errors.

Pipeline attach (tasks 1.9a and 1.9b): `JsEngine::attach(document, navigation, resource_loader)` is the boot entry built on `try_new`. It installs the navigation callback and the host resource loader, moves `document.readyState` to `"interactive"`, snapshot-then-executes the eligible scripts in one merged document-order pass (tag `script`, `type` absent or a JS MIME compared ASCII case-insensitively; `module` and other types are skipped with a `console.warn` — no ESM), dispatches `DOMContentLoaded` at the document (bubbles), moves to `"complete"`, and dispatches `load` at the window. Inline scripts contribute their raw-text children; `src`-bearing scripts are external and read the bytes the resource pass stored on their element (one leading UTF-8 BOM stripped, the rest decoded lossily — charset handling is task 1.12); a missing or failed resource warns and skips. Template subtrees are inert (their scripts never execute and never load). `defer` and `async` are parsed and ignored for ordering: every parser-inserted script runs in document order before `DOMContentLoaded`. A throwing script is logged through the console sink, recorded in `JsEngine::boot_script_errors`, and boot continues (DCL/load still fire). With `Document::scripting_enabled` false, `attach` performs the state transitions and dispatches but executes nothing. `document.write`/`writeln` are no-ops with a `console.warn` (the post-parse execution model cannot reproduce parser-inserted writes).

Dynamic scripts (task 1.9b): the document owns a per-element state machine (`Candidate` -> `InFlight` -> `Ready` -> terminal `Started`) and two deterministic FIFOs. `Document::append_child` marks the `script[src]` elements of an inserted subtree and the JS `setAttribute` native marks a script after a successful `src` write; both are gated on a live runtime, so parser insertions never become load candidates and a scripting-off document never requests one. `JsEngine::pump` issues the targeted requests through the host loader, and the next pump executes the scripts whose bytes arrived — in completion order, the arrival order dynamic classic scripts use. Without a loader a candidate warns once and becomes terminal; it is never retried. The reachable insertion pattern today is `document.appendChild(document._documentRootRaw(), script)` — `document.body` and the element-level tree APIs belong to task 5.7 — so the dynamic path is engine-complete but not yet reachable by ordinary page code.

Event dispatch (tasks 1.4-1.5): the engine owns event state as `events::Event` (`event_type`, `target`, optional `key`, and `modifiers`) and computes the propagation path once per dispatch (`Document::propagation_path`, target -> root). `JsEngine::dispatch_event(event)` runs the JS-side phased walk -- capture (root -> target), target, bubble (target -> root) -- and returns a `DispatchResult` with those flags; `JsEngine::dispatch_click(x, y)` is the pointer producer (hit-test in view coordinates, then a `click` event; a miss dispatches nothing). Since task 1.10, `JsEngine::dispatch_keyboard(key, modifiers)` dispatches keydown at the focused element (or the arena root), runs the engine's default actions unless keydown is prevented, and then dispatches keyup at the target re-resolved after those actions. A throwing keydown or default-action listener is fail-open: the error reaches the host, the default action still runs, and the key counts as not prevented. A keyup listener error is logged by the engine and does not replace the already-computed keydown result. The `scroll` event (plan task 1.7) is dispatched by the `scrollTo`/`scrollBy` wrappers through the same path with the arena root as target, only when the offset actually changed, and is not cancelable. Listeners receive a spec-shaped event object (`type`, `target`, `currentTarget`, `key`, `code`, `keyCode`, `ctrlKey`/`altKey`/`shiftKey`/`metaKey`, `defaultPrevented`, `stopPropagation()`, `preventDefault()`); the dispatch target is force-wrapped so `event.target` is valid even for nodes the page never touched. `addEventListener(type, cb, {capture, once, passive})` and `removeEventListener(type, cb, capture)` are exposed on elements, on `document`, and on `window` (task 1.8); document-level listeners fire at the arena-root endpoint per their capture flag; each node's listeners run over a snapshot of the live list, `once` auto-removes, and `stopPropagation` skips remaining nodes and phases. Element listener stores are keyed by node identity (task 1.9a fix), so a listener registered by a boot script survives wrapper collection while the node lives; stores are pruned when emptied or when the node becomes unreachable (a documented residual: listeners on nodes removed from the DOM after their last wrapper died linger until engine teardown). Since task 1.8 the walk is wrapped by the window super-root endpoints: window capture listeners fire before the node capture walk and window bubble listeners after the node bubble walk (every dispatched node event reaches the window endpoints, so document `scroll` events reach window scroll listeners too), and `JsEngine::dispatch_window_event(type)` fires only window listeners (target = currentTarget = window; document-level listeners never see it).

The task-1.10 typing model is deliberately minimal. Enabled, editable `input` elements of type text, password, search, tel, email, or url accept single-character text and Backspace. `Document::append_input_text` owns seeding, capping, dirty state, pending selection, and the returned `input` event action so a later committed-text path can reuse the same write unit without adding a host-IME entry now. The live value is seeded from the `value` attribute and stored only for edited fields; typing never rewrites the attribute, emits `input` only for an actual change, and commits `change` on Enter, Tab-away, or a pointer path that changes focus through one pending input pointer. The pointer path captures the original hit target before the change listener runs, so the listener cannot retarget the click through a layout mutation. Value-only edits do not mark the document dirty because controls do not render their values until task 5.1. The interim per-field cap is 4 KiB pending task 1.16's budgeted cap. Current divergences are explicit: modifier keys do not emit their own events, `maxlength` is not enforced, `autofocus` is not honored, arrow keys still scroll while a text field is focused, passive listeners are stored but not enforced, and the JS `value` property does not exist until task 5.1. The `js::tests` keyboard cases cover dispatch, bubbling, failure, commit ordering, cleanup, and the cap.

Exposed globals:
- `window` -- immutable alias of `globalThis` (plan task 1.8); a script cannot overwrite it
- `console.log(msg)`, `console.warn(msg)`, `console.error(msg)` -- print to stdout
- `scrollY` -- getter property (plan task 1.7) over the document scroll offset
- `scrollTo(x, y)`, `scrollBy(x, y)` -- scroll to an absolute offset / by a delta; `x` is ignored (horizontal scrolling is locked at 0 for v1) and a clamped no-op fires no `scroll` event
- `innerWidth`, `innerHeight` -- getter properties (task 1.8) over the document viewport
- `devicePixelRatio` -- getter property (task 1.8) over the document device pixel ratio (default 1.0)
- `location` -- read-only getter (task 1.8) over the document URL state: `href` (getter; setter routes to the navigation callback), `hash` (getter; setter rewrites the hash part and fires a window-targeted `hashchange` with `oldURL`/`newURL` on change), `reload()`, and `assign(url)` route to the host's `NavigationHal`. Assigning to `location` itself is a silent no-op (divergence); fragment scroll-to-element waits for task 1.15
- `window.addEventListener(event, callback, options)` / `window.removeEventListener(event, callback, capture)` -- the window-level registries backed by the super-root dispatch endpoints
- `document.readyState` -- getter property (task 1.9a) over the attach pipeline's `"loading"`/`"interactive"`/`"complete"` transitions (scripts observe `"interactive"`, the post-parse divergence)
- `document.write(text)`, `document.writeln(text)` -- polyfill no-ops with a `console.warn` (task 1.9a)
- `document.getElementById(id)` -- returns a cached `NodeHandle` or null
- `document.querySelector(selector)` -- tag, class, and ID selectors only. Uses an $O(1)$ fast-path for exact `#id` selectors and falls back to an iterative traversal for class/tag queries. Returns a cached `NodeHandle` or null.
- `document.createElement(tagName)` -- creates a detached element in the arena, returns a cached `NodeHandle`
- `document.appendChild(parent, child)` -- appends child node, sets `document.dirty = true`
- `document.addEventListener(event, callback, options)` -- registers a callback on the document (`{capture, once, passive}` options, all defaulting false)
- `document.removeEventListener(event, callback, capture)` -- removes an exactly matching document callback
- `element.addEventListener(event, callback, options)` -- registers a callback on a specific element
- `element.removeEventListener(event, callback, capture)` -- removes an exactly matching element callback
- `setTimeout(callback, delay)` -- registers a one-shot cooperative timer; returns a timer ID
- `setInterval(callback, delay)` -- registers a repeating cooperative timer; returns a timer ID
- `clearTimeout(id)`, `clearInterval(id)` -- cancels a pending timer by ID

`NodeHandle` class methods:
- `handle.tagName` -- returns the tag name string via a lazy lookup in the arena prototype getter. No redundant string storage on the handle.
- `handle.getAttribute(key)` -- returns value or null
- `handle.setAttribute(key, value)` -- updates or inserts attribute, sets `document.dirty = true`
- `handle.removeChild(child)` -- detaches child from parent, sets `document.dirty = true`. If the detached subtree has no remaining JS handles, it is immediately wiped from the arena.

JavaScript object identity (`===`) is enforced via a `_wrapNode` WeakRef cache in the JS environment. Rust getters for traversals (e.g. `parentNode`, `firstChild`) are patched onto the `NodeHandle` prototype using closures that proxy through this cache. `__nodeRegistry` and `__ephemeralRegistry` are both `FinalizationRegistry` instances: the former removes the WeakRef map entry and calls `_garbageCollectNodeRaw` when a canonical wrapper is collected; the latter only calls `_garbageCollectNodeRaw` when an ephemeral duplicate raw wrapper from a cache hit is collected, so each `js_handles += 1` from raw getters is paired with exactly one GC-side decrement. `_garbageCollectNodeRaw` maps to `try_cleanup_node` in Rust. Nodes are queued in `dead_nodes` and permanently removed from the arena by `collect_garbage()` once they are both detached and unreferenced.

`NodeHandle` does not implement `Drop`. Nodes created via JavaScript persist in the arena until explicitly removed via `removeChild()`. When `removeChild()` detaches a subtree that has no remaining JS handles, the subtree is wiped from the arena immediately rather than waiting for `collect_garbage()`. This prevents QuickJS GC from invalidating arena slots for nodes that are still attached to the tree.

Timer callbacks are stored as `rquickjs::Persistent<Function>`. Pending timers are in a `BinaryHeap` sorted by `fire_at`. To prevent memory drift from cancelled timers, the heap is compacted when it expands beyond 128 items. Cancelled timer IDs are tracked in a `HashSet<u32>`; `pump()` skips popped timers whose IDs appear in the set. When an interval timer fires, a new `PendingTimer` is pushed with the next scheduled time. Rescheduled interval timers are collected into a separate local `Vec` before being pushed back to the heap; this prevents `setInterval(cb, 0)` from re-appearing at the top of the heap within the same `pump()` call and locking the loop.

`JsEngine::pump()` drains the script queues first (targeted requests for dynamic script candidates, then execution of the scripts whose bytes arrived), then executes pending JavaScript jobs (microtasks/promises) with a cap of `MAX_JOBS_PER_PUMP = 1024` to prevent infinite Promise chains from starving the host event loop. Returns `(u32, bool)`: the number of timers fired and whether pending jobs remain. Every 60 ticks, `document.collect_garbage()` is called to clear the batched deletion queue and prune script-state entries for freed nodes.

## Building

```
cargo build
```

## Benchmarking (Criterion)

```
cargo bench
cargo bench --bench cascade
cargo bench --bench layout_measure
cargo bench --bench js_roundtrip
```

Reports are written under `target/criterion/`. CI can use `cargo bench --no-run` to ensure bench targets compile without executing them.

## Testing

```
cargo test
```

Tests in `lib.rs` cover HTML parsing, CSS combinator matching, inline style shorthand expansion, unrecognized property discarding, display normalization, JS bridge round-trips, iterative DOM node deletion, whitespace text node preservation, JS infinite loop interruption, and attribute value security limits, plus the resource-scheduler tests (discovery skips, stylesheet-gated settlement with fail-open failure, unknown/duplicate completion handling, freed-element completions, stored-byte accounting, the A-2 corpus page whose external script runs and throws at boot, and a real fixture through the full async pipeline with a queue-then-deliver fake loader). `dom/dump.rs` tests HTML escaping, inline-style reconstruction, void elements, iterative deep serialization with bounded indentation, attribute deduplication, computed/inherited style values, and JSON string escaping. `layout/dump.rs` tests absolute boxes, shaped text-run geometry, hidden-node retention, and escaped text. Renderer tests pin both nearest-positioned containing-block resolution and global absolute origin when an unpositioned element intervenes. The separate `fuzz/` crate targets HTML and CSS parser robustness with fixture-derived seeds on Linux nightly CI. The memory test verifies that owned text increases the DOM estimate and a laid-out document produces a nonzero Taffy estimate.

## Limitations

This list is not exhaustive. The engine is a working skeleton, not a production browser.

- No networking or URL resolution (host-owned; URL joining is plan task 1.13). Subresource loading is asynchronous and host-owned via the `ResourceLoader` contract: fetched stylesheets are stored but not applied (task 2.11), fetched scripts are executed by the boot and dynamic paths (task 1.9b) with charset decoding still lossy (task 1.12), and fetched images are stored but not decoded (4.x).
- No `<video>`, `<canvas>`, or `<iframe>`. Text inputs have the task-1.10 keyboard event and append-only typing model, but controls do not render their values, expose a JS `value` property, or implement the full form model before tasks 5.1-5.3. `<img>` has layout support (intrinsic sizing); decoding is the host's responsibility.
- Inline formatting context is incomplete (no baseline alignment or float interaction).
- Font loading and fallback are backend-specific and must be provided by the host. The desktop shell supplies a deterministic three-face Noto database; see [`../inoda-desktop/src/fonts.rs`](../inoda-desktop/src/fonts.rs) and its Devanagari shaping test.
- `display: inline` and `inline-block` are parsed but treated identically to block.
- Layout properties `overflow`, `z-index`, `float`, `clear` are not wired to Taffy (the 0.15 solver implements float/clear; the CSS layer does not parse them yet). `position: absolute` resolves against the nearest positioned ancestor.
- No `@media`, `@import`, `@keyframes`, CSS variables, or `calc()`.
- Scrolling (task 1.7) is document-level only: no horizontal scrolling (locked at 0), no nested/element scrolling or scroll indicator (3.7), no `position: fixed`/`sticky` scroll compensation (3.10), no smooth/animated scrolling, no scroll restoration (`SessionSnapshot.scroll_offset` is consumed at 5.28), and no scroll-event coalescing.
- Selector matching supports `>` (child), space (descendant), `+` (next-sibling), `~` (subsequent-sibling) combinators and `[attr]`/`[attr=value]` attribute selectors, but not `:pseudo-class()` with arguments.
- Click targeting uses flat hit-testing on layout geometry (refinement is task 2.16); dispatched events propagate through the task-1.5 phased walk. Since 1.9a a runtime attaches to the pipeline when the document is scripted, so pages can register listeners at boot; listener stores are keyed by node identity, so boot-registered listeners survive wrapper collection while the node lives.
- `setTimeout` and `setInterval` fire only when the host calls `pump()`. There is no background thread.
- The host is responsible for detecting `document.dirty` and re-running the style/layout/render pipeline after JS mutations.

## License

See repository root for license information.
