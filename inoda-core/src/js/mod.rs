//! JavaScript execution module.
//!
//! Embeds QuickJS via `rquickjs`. Exposes a subset of the Web API:
//! - `console.log`, `console.warn`, `console.error` (print to stdout)
//! - `document.getElementById`, `document.querySelector` (return native `NodeHandle` objects)
//! - `document.createElement`, `document.appendChild` (mutate the arena DOM)
//! - `document.activeElement` (focused element or null; the task-1.6 focus model)
//! - `keydown`/`keyup` keyboard events plus text-input `input`/`change` events (task 1.10)
//! - `scrollY` (getter property), `scrollTo(x, y)`, `scrollBy(x, y)` (document scroll state; the scroll event dispatches through the standard path on change; plan task 1.7)
//! - `element.addEventListener` / `document.addEventListener` (listener registries with `{capture, once, passive}` options; invoked by the event dispatch below; element stores are keyed by node identity so they survive wrapper collection)
//! - `element.removeEventListener` / `document.removeEventListener` (exact type + callback + capture match)
//! - `setTimeout`, `setInterval` (cooperative timer queue via `pump()`)
//!
//! **The window object (plan task 1.8):** `window` is an immutable alias of
//! `globalThis` (a getter-only, non-configurable property — a script cannot
//! overwrite it; every existing global binding is reachable as `window.*`
//! with zero duplication). Window-level `addEventListener`/
//! `removeEventListener` are pure JS polyfills over a
//! `globalThis.__windowListeners` store with the same `{capture, once,
//! passive}` option semantics as the element/document registries — no engine
//! state, registration never crosses the bridge. Event dispatch extends the
//! task-1.5 phased walk with the **uniform super-root rule**: every
//! dispatched node event reaches the window endpoints — window capture
//! listeners fire before the node capture walk, window bubble listeners
//! after the node bubble walk, `currentTarget` bound to the window — so the
//! document-level `scroll` event reaches window scroll listeners too
//! (spec-aligned for the current event set; a future event type that must
//! not reach the window is the moment to add a `bubbles` flag to
//! `events::Event`). Window-targeted dispatch is separate:
//! `JsEngine::dispatch_window_event(type)` + polyfill entry
//! `document._dispatchWindowEvent(type, extraProps?)` fires only window
//! listeners (target-phase semantics: capture and non-capture in registration
//! order; document-level listeners never see it — the window's propagation
//! path is just the window), used for `load` (1.9a) and `hashchange`.
//!
//! **`window.location` (plan task 1.8):** a read-only getter over a polyfill
//! object; state stays engine-side in `Document::url` through the
//! `_location*Raw` natives. `href` reads the URL and its setter routes to
//! `NavigationHal::assign`; `hash` get/set rewrites the URL's hash part
//! engine-side (setting a hash on an empty URL composes `#<hash>`; an
//! identical set is a no-op) and dispatches a window-targeted `hashchange`
//! with `oldURL`/`newURL` only on change; `reload()`/`assign(url)` route to
//! the host's `NavigationHal` callback (`hal.rs`), installed via
//! `JsEngine::set_navigation`. With no callback installed the navigation
//! entries log a warning and do nothing (two-tier reality analog, not
//! simulated). Documented divergences: `window.location = url` assignment is
//! a silent no-op (browsers navigate on it — a legacy quirk; pages use
//! `location.href`/`assign`), and fragment scroll-to-element on hash set is
//! deferred to plan task 1.15. `innerWidth`/`innerHeight` are getter
//! properties over `Document::viewport()` and `devicePixelRatio` over the
//! `device_pixel_ratio` field (default 1.0; the desktop shell's 2x raster
//! scale is a rendering convenience, not a device property, and keeps 1.0).

//! DOM handles are exposed to JavaScript as native `NodeHandle` class instances
//! wrapping a `generational_arena::Index`. Methods include:
//! - `handle.tagName` (lazy lookup in arena, no redundant string storage)
//! - `handle.getAttribute(key)` (checks `classes` and `cached_inline_styles` for class/style)
//! - `handle.setAttribute(key, value)` (truncates at `MAX_ATTRIBUTE_VALUE_LEN` with UTF-8 safety)
//! - `handle.removeChild(child)`
//!
//! Each `NodeHandle` carries a `__nodeKey` property: a two-element JS array
//! `[u32 index, u64 generation]`. JavaScript object identity (`===`) is enforced
//! via a `_wrapNode` WeakRef cache in the JS environment. Two `FinalizationRegistry`
//! instances pair every `js_handles += 1` with a GC callback: `__nodeRegistry`
//! clears the WeakRef map entry for canonical wrappers; `__ephemeralRegistry`
//! handles duplicate raw wrappers discarded on cache hits. Both call
//! `_garbageCollectNodeRaw` (mapped to `try_cleanup_node` in Rust) to decrement
//! the handle count. Detached nodes are cleared from the arena by the batched
//! `collect_garbage()` sweep.
//!
//! **Event dispatch (tasks 1.4-1.5):** the engine owns the event state
//! (`events::Event`) and computes the propagation path once per dispatch
//! (`Document::propagation_path`, target -> root over O(1) parent pointers);
//! `JsEngine::dispatch_event` hands both to the JS-side `_dispatchEvent`
//! polyfill, which builds the spec-shaped event object listeners see
//! (`type`, `target`, `currentTarget`, `key`, `code`, `keyCode`,
//! `ctrlKey`/`altKey`/`shiftKey`/`metaKey`, `defaultPrevented`,
//! `stopPropagation()`, `preventDefault()`) and walks capture (root ->
//! target), target, and bubble (target -> root) phases. At the target,
//! capture and non-capture listeners fire in registration order; elsewhere
//! the capture flag filters. Document-level listeners fire at the arena-root
//! endpoint per their capture flag. The dispatch target is force-wrapped
//! (`_wrapNode` via `_nodeFromKeyRaw`) so `event.target` is valid even when
//! the page never touched the node. **Listener lifetime (fixed in task
//! 1.9a):** element listener stores live in `document.__nodeListeners` keyed
//! by node identity, not on the JS wrapper — wrappers are collectible
//! whenever the page drops them (the `_wrapNode` cache is weak by design),
//! and before the fix a boot-registered listener was lost with its wrapper
//! before the first event reached the node. Stores are pruned when they
//! empty, and by the `__nodeRegistry` callback when the node becomes
//! unreachable (detached with no JS handles — `_nodeReachableRaw`); a
//! documented residual: listeners on nodes removed from the DOM after their
//! last wrapper died, with no later wrapper revival, linger until engine
//! teardown (bounded by their closures; delegated listeners on
//! document/window — the dominant chat-app pattern — are unaffected).
//! Path nodes without a listener store are skipped. Each node's listeners
//! are invoked over a snapshot of the live list (mid-dispatch additions and
//! removals affect only later dispatches); `once` entries auto-remove;
//! `stopPropagation` skips remaining nodes and phases
//! (`stopImmediatePropagation` is out of scope); the flags read back as
//! [`DispatchResult`].
//!
//! **Keyboard events and text input (plan task 1.10):**
//! `JsEngine::dispatch_keyboard` dispatches keydown at the focused element
//! (or the arena root), runs the default actions when keydown is not
//! prevented, then dispatches keyup at the target re-resolved after those
//! actions. A throwing keydown or default-action listener is fail-open: the
//! error reaches the host, the default action still runs, and the key counts
//! as not prevented. A keyup listener error is logged by the engine and does
//! not replace the already-computed keydown result. The
//! engine's minimal typing model accepts single-character text and
//! Backspace in enabled, editable `input` elements of type text, password,
//! search, tel, email, or url. It appends to a live value seeded from the
//! `value` attribute, emits `input` only for an actual change, and commits
//! `change` on Enter, Tab-away, or a pointer path that changes focus, through one pending
//! input pointer. Value-only edits do not mark the document dirty because
//! control values are not rendered until task 5.1. The live value is capped
//! at an interim 4 KiB per field pending task 1.16's budgeted cap. Current
//! divergences are explicit: modifier keys do not emit their own events,
//! `maxlength` is not enforced, `autofocus` is not honored, arrow keys still
//! scroll while a text field is focused, passive listeners are stored but not
//! enforced, and the JS `value` property does
//! not exist until task 5.1. The `js::tests` keyboard cases cover dispatch,
//! bubbling, failure, commit ordering, cleanup, and the cap.
//!
//! **Scrolling (plan task 1.7):** `scrollY` is a getter property over the
//! `_scrollYRaw` native, and `scrollTo(x, y)`/`scrollBy(x, y)` are globals
//! over the `_scrollToRaw`/`_scrollByRaw` natives (x ignored — horizontal
//! scrolling is locked at 0 for v1). The natives are state-only and report
//! whether the offset changed; the JS wrappers dispatch a non-cancelable
//! `scroll` event through `document._dispatchEvent` with the arena root as
//! target only on change (clamped no-ops fire nothing; no coalescing in v1).
//! Engine-side scrolling (`InputHal::scroll`) dispatches no JS events — the
//! documented two-tier split; the tiers merge when a runtime attaches (1.9).
//!
//! **Script execution, inline + external + dynamic (plan tasks 1.9a and
//! 1.9b):** [`JsEngine::attach`] is the pipeline attach point (the shell's
//! runtime integration; `try_new` stays the bare primitive): it installs the
//! host navigation callback and the host resource loader before boot scripts
//! run, moves `document.readyState` to `"interactive"`, snapshot-then-
//! executes the eligible scripts in one merged document-order pass, dispatches
//! `DOMContentLoaded` at the document (bubbles — window bubble listeners
//! fire), moves to `"complete"`, and dispatches `load` at the window
//! (window-targeted; document-level listeners never see it). Eligibility:
//! tag `script`, `type` absent or `text/javascript`/`application/javascript`
//! compared ASCII case-insensitively — anything else, including `module`, is
//! skipped with a `console.warn` (no ESM). A `src`-bearing script is
//! external: its bytes are read at execution time from the element's stored
//! resource (the task-1.26 loader pass), a leading UTF-8 BOM is stripped,
//! other bytes are decoded lossily (charset handling is task 1.12), and a
//! missing or failed resource warns and skips. Template subtrees are inert:
//! their scripts never execute and never load, and a script moved out of a
//! template later is treated as a fresh dynamic script.
//!
//! `defer` and `async` are parsed and ignored for ordering: every
//! parser-inserted script (classic, `defer`, `async`) runs in document order
//! before `DOMContentLoaded`. That matches `defer` exactly; classic scripts
//! inherit the post-parse divergence documented above; `async` diverges from
//! the spec's arrival order (unreproducible when every byte is delivered
//! before the boot pass).
//!
//! **Dynamic scripts:** the document owns a per-element state machine
//! (`Candidate` → `InFlight` → `Ready` → terminal `Started`) plus two
//! deterministic FIFOs. The insertion hooks live in the document layer:
//! `Document::append_child` marks `script[src]` elements in the inserted
//! subtree, and the `setAttribute` native marks a script after a successful
//! `src` write. `JsEngine::pump` issues the targeted requests, and the next
//! pump executes the scripts whose bytes arrived — in completion order, which
//! is the arrival order dynamic classic scripts use. The hooks are gated on a
//! live runtime (`Document::runtime_attached`), so parser insertions never
//! become load candidates and a scripting-off document never requests one.
//! Without a loader a candidate warns once and becomes terminal; it is never
//! retried. Dynamic script errors are logged through the console sink and
//! the drain continues (the `boot_script_errors` field stays boot-scoped).
//! Reachability caveat: the JS surface can insert a node only through
//! `document.appendChild(document._documentRootRaw(), node)` — `document.body`
//! and the element-level tree APIs belong to task 5.7 — so the dynamic path
//! is engine-complete but not yet reachable by ordinary page code.
//!
//! A throwing script is caught at the boundary: logged through the console
//! sink, recorded in `JsEngine::boot_script_errors`, boot continues, and
//! DCL/load still fire (uncaught errors don't halt parsing; `window.onerror`
//! is 1.14). `document.write`/`writeln` are polyfill no-ops with a
//! `console.warn` (the post-parse execution model cannot reproduce
//! parser-inserted writes). Mutation-dirty completeness: `appendChild` and
//! `removeChild` mark `Document::dirty` through the Document layer (content
//! changed = the 1.6 content-dirt rerender path), while `createElement`
//! does not (`add_detached_node` — a detached node is invisible until
//! appended).
//!
//! **Design decision — `Rc<RefCell<Document>>`:** The Document is held behind
//! `Rc<RefCell<Document>>` rather than `Arc<Mutex<Document>>` because QuickJS is
//! single-threaded. All JS operations are synchronous and serialized through the
//! RefCell borrow. Reentrancy (a JS callback triggering another borrow) would panic,
//! but the cooperative event loop architecture prevents this: `pump()` fires one
//! callback at a time, and the click/keyboard entries borrow for target
//! resolution or state mutation, release, then borrow for JS execution. No
//! callback can overlap with another borrow.
//!
//! **Design decision — dual FinalizationRegistry:** `__nodeRegistry` and
//! `__ephemeralRegistry` pair every `js_handles += 1` with exactly one GC decrement.
//! Per the JS spec, FinalizationRegistry callbacks are not guaranteed to fire. The
//! `collect_garbage()` sweep (called every 60 pump ticks) handles nodes where GC
//! callbacks were missed. This is adequate for embedded HMI where DOM mutations are
//! infrequent and memory pressure is bounded by the small document size.
//!
//! Initialization is fallible: use [`JsEngine::try_new`] and handle [`JsEngineError`].
//! Every `js_handles += 1` from a raw DOM getter must be paired with exactly one
//! `FinalizationRegistry` callback (`__nodeRegistry` for canonical wrappers,
//! `__ephemeralRegistry` for discarded duplicate wrappers on `_wrapNode` cache hits).

use crate::dom::{Document, NodeId};
use rquickjs::class::{Trace, Tracer};
use rquickjs::function::This;
use rquickjs::{Context, Persistent, Runtime};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

/// One script scheduled by the boot pass (plan task 1.9b).
#[derive(Debug)]
enum BootScript {
    Inline(String),
    External(NodeId),
}

/// Collects the eligible parser-inserted scripts in arena creation order
/// (creation-order iteration is document order for parser output).
///
/// Template subtrees are inert and are skipped entirely. A `src`-bearing
/// script is collected as an external script and its inline text is ignored;
/// an inline script contributes the concatenation of its raw-text children.
/// The `type` attribute must be absent or a JavaScript MIME compared ASCII
/// case-insensitively (`text/javascript`, `application/javascript`).
fn collect_boot_scripts(doc: &Document) -> Vec<BootScript> {
    let mut scripts = Vec::new();
    for (node_id, node) in doc.nodes.iter() {
        let crate::dom::Node::Element(data) = node else {
            continue;
        };
        if &*data.tag_name != "script" || doc.is_in_template_subtree(node_id) {
            continue;
        }
        if !doc.script_type_is_eligible(node_id) {
            let mime = data
                .attributes
                .iter()
                .find(|(key, _)| key == "type")
                .map(|(_, value)| value.as_str())
                .unwrap_or("");
            println!(
                "[JS console.warn] skipping <script type=\"{mime}\"> (node \
                 index:generation {}:{}): not a supported JS MIME type; ESM is out of scope",
                node_id.into_raw_parts().0,
                node_id.into_raw_parts().1
            );
            continue;
        }
        if data.attributes.iter().any(|(key, _)| key == "src") {
            scripts.push(BootScript::External(node_id));
            continue;
        }
        let mut source = String::new();
        let mut child = doc.first_child_of(node_id);
        while let Some(child_id) = child {
            if let Some(crate::dom::Node::Text(text)) = doc.nodes.get(child_id) {
                source.push_str(&text.text);
            }
            child = doc.next_sibling_of(child_id);
        }
        scripts.push(BootScript::Inline(source));
    }
    scripts
}

/// Decodes stored script bytes for execution. A leading UTF-8 BOM is removed;
/// other bytes are decoded lossily because charset handling is plan task 1.12.
fn decode_script_bytes(bytes: &[u8]) -> String {
    let bytes = bytes
        .strip_prefix(&[0xEF, 0xBB, 0xBF][..])
        .unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

/// Errors from QuickJS runtime setup, Web API registration, dispatch, or script evaluation.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum JsEngineError {
    RuntimeInit(String),
    ContextInit(String),
    WebApiInit(String),
    DispatchFailed(String),
    ScriptEval(String),
}

impl std::fmt::Display for JsEngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JsEngineError::RuntimeInit(s) => write!(f, "QuickJS runtime init failed: {s}"),
            JsEngineError::ContextInit(s) => write!(f, "QuickJS context init failed: {s}"),
            JsEngineError::WebApiInit(s) => write!(f, "Web API registration failed: {s}"),
            JsEngineError::DispatchFailed(s) => write!(f, "Event dispatch failed: {s}"),
            JsEngineError::ScriptEval(s) => write!(f, "Script evaluation failed: {s}"),
        }
    }
}

impl std::error::Error for JsEngineError {}

fn js_try<T>(r: rquickjs::Result<T>, ctx: &'static str) -> Result<T, JsEngineError> {
    r.map_err(|e| JsEngineError::WebApiInit(format!("{ctx}: {e:?}")))
}

/// Builds a `NodeHandle` for an arbitrary arena node, bumping its
/// `js_handles` count (paired with a FinalizationRegistry callback by
/// `_wrapNode`). The arena's generational check rejects freed/stale ids;
/// non-nodes and absent ids return None. Shared by the dispatch force-wrap
/// path (`_nodeFromKeyRaw`) and the `activeElement` getter.
fn take_handle(doc: &mut Document, node_id: NodeId) -> Option<NodeHandle> {
    let live = match doc.nodes.get_mut(node_id) {
        Some(crate::dom::Node::Element(d)) => {
            d.js_handles += 1;
            true
        }
        Some(crate::dom::Node::Text(d)) => {
            d.js_handles += 1;
            true
        }
        Some(crate::dom::Node::Comment(d)) => {
            d.js_handles += 1;
            true
        }
        Some(crate::dom::Node::Doctype(d)) => {
            d.js_handles += 1;
            true
        }
        Some(crate::dom::Node::Root(d)) => {
            d.js_handles += 1;
            true
        }
        None => false,
    };
    if live {
        Some(NodeHandle::from_node_id(node_id))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// NodeHandle: an opaque JS class wrapping a generational_arena::Index.
// ---------------------------------------------------------------------------

/// A handle to a native DOM node exposed to JavaScript.
/// The `NodeHandle` caches the NodeId structurally explicitly bypassing Drop.
/// Actual memory lifecycles are resolved exclusively via explicit `removeChild()`
/// bindings and JS QuickJS `FinalizationRegistry` background mappings.
#[rquickjs::class]
#[derive(Clone, Debug)]
pub struct NodeHandle {
    pub index: u32,
    pub generation: u64,
}

#[rquickjs::methods]
impl NodeHandle {
    #[qjs(get, rename = "__nodeKey")]
    pub fn node_key<'js>(&self, ctx: rquickjs::Ctx<'js>) -> rquickjs::Result<rquickjs::Array<'js>> {
        let arr = rquickjs::Array::new(ctx)?;
        arr.set(0, self.index)?;
        arr.set(1, self.generation)?;
        Ok(arr)
    }
}

impl NodeHandle {
    pub fn from_node_id(id: NodeId) -> Self {
        let (index, generation) = id.into_raw_parts();
        NodeHandle {
            index: index as u32,
            generation,
        }
    }

    pub fn to_node_id(&self) -> NodeId {
        NodeId::from_raw_parts(self.index as usize, self.generation)
    }
}

impl<'js> Trace<'js> for NodeHandle {
    fn trace<'a>(&self, _tracer: Tracer<'a, 'js>) {
        // No JS values to trace; NodeHandle only contains plain integers and a weak ref.
    }
}

// NodeHandle intentionally omits a `Drop` trait implementation.
// Nodes created by JavaScript live in the Rust Arena until explicitly removed via `removeChild()`.
// Automatically calling `remove_node` on drop causes ABA memory corruption if a JS wrapper
// goes out of scope while the node is still attached or referenced elsewhere.
unsafe impl<'js> rquickjs::JsLifetime<'js> for NodeHandle {
    type Changed<'to> = NodeHandle;
}

// ---------------------------------------------------------------------------
// Timer queue
// ---------------------------------------------------------------------------

use std::cmp::Ordering;

/// Maximum number of concurrent timers (setTimeout/setInterval).
/// Prevents timer queue exhaustion on malicious scripts.
pub const MAX_TIMERS: usize = 256;

/// A pending timer entry storing a persistent JS callback.
struct PendingTimer {
    id: u32,
    fire_at: Instant,
    callback: Persistent<rquickjs::Function<'static>>,
    is_interval: bool,
    delay_ms: u64,
}

impl PartialEq for PendingTimer {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for PendingTimer {}

impl PartialOrd for PendingTimer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PendingTimer {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse order for min-heap behavior based on fire_at
        other
            .fire_at
            .cmp(&self.fire_at)
            .then_with(|| other.id.cmp(&self.id))
    }
}

/// Wrapper around the QuickJS Runtime and Context.
pub struct JsEngine {
    #[allow(dead_code)]
    runtime: Runtime,
    context: Context,
    pub document: Rc<RefCell<Document>>,
    /// Monotonically increasing timer ID counter.
    next_timer_id: Rc<Cell<u32>>,
    /// Min-Heap of pending timers waiting to fire.
    pending_timers: Rc<RefCell<std::collections::BinaryHeap<PendingTimer>>>,
    /// Track active timers natively preventing runaway intervals.
    active_timers: Rc<RefCell<std::collections::HashSet<u32>>>,
    /// Track iterations for deterministic QuickJS garbage collection.
    pump_ticks: Rc<Cell<u32>>,
    /// Track start time of the current JS execution block to prevent infinite loops.
    last_start_time: Rc<Cell<Option<Instant>>>,
    /// Uncaught script errors surfaced during the task-1.9a boot (one entry
    /// per throwing script, the same text the console sink printed).
    /// Boot continues past a throwing script and DCL/load still fire, so
    /// this is the host-observable record of what was dropped. Empty for
    /// `try_new` and for clean boots. Dynamic script errors are logged but
    /// not recorded here: this field is boot-scoped.
    pub boot_script_errors: Vec<String>,
    /// Host resource loader used for targeted dynamic script requests
    /// (plan task 1.9b). The engine holds the shared handle so the pump can
    /// issue requests without an arena walk; the host completes them through
    /// `Document::resource_ready` after the request returns.
    resource_loader: Option<Rc<dyn crate::ResourceLoader>>,
    /// Host navigation callback slot (plan task 1.8): the natives created at
    /// init capture this shared cell, so a host can install the callback any
    /// time before scripts run (`set_navigation`; the task-1.9a `attach`
    /// takes it as a parameter and sets it before boot). The engine-facing
    /// value is `Option<Rc<RefCell<dyn NavigationHal>>>` (the sanctioned
    /// single-threaded Rc/RefCell idiom); the outer shared cell exists so the
    /// init-time closures see later installations. Unset -> the reload/assign
    /// entries log a warning and do nothing (documented two-tier reality
    /// analog, not simulated).
    navigation: Rc<RefCell<Option<Rc<RefCell<dyn crate::hal::NavigationHal>>>>>,
}

/// Flags the JS-side dispatcher read back after one event walk.
///
/// The polyfill's walk owns these flags (listeners set them through
/// `preventDefault()` / `stopPropagation()`); the engine trusts them as the
/// single trust boundary between the two sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DispatchResult {
    pub default_prevented: bool,
    pub propagation_stopped: bool,
}

impl JsEngine {
    /// Pointer-click producer: hit-tests the logical coordinates and
    /// dispatches a `click` [`Event`] targeted at the hit node. A miss
    /// (no element hit) dispatches nothing and reports both flags unset;
    /// the current hit-test contract is unchanged (task 2.16 refines it).
    ///
    /// Callers pass **view coordinates** (plan task 1.7 convention,
    /// completed here by task 1.9a): the entry adds the current scroll
    /// offset to `y` internally before the absolute-document-coordinate
    /// `hit_test`, mirroring `InputHal::pointer`. At scroll 0 the
    /// translation is an identity, so pre-1.9a behavior is unchanged.
    pub fn dispatch_click(&self, x: f32, y: f32) -> Result<DispatchResult, JsEngineError> {
        let hit = {
            let doc = self.document.borrow();
            doc.hit_test(x, y + doc.scroll_y())
        };
        match hit {
            Some(node_id) => self.dispatch_event(crate::events::Event::new("click", node_id)),
            None => Ok(DispatchResult::default()),
        }
    }

    /// Dispatches one key press through the task-1.10 keyboard path.
    ///
    /// The keydown target is the focused element, or the arena root when
    /// nothing is focused. Unless keydown is default-prevented, the engine
    /// runs its minimal text-input default actions. Keyup is always
    /// dispatched and re-resolves its target after the default actions, so a
    /// Tab focus move makes keyup target the newly focused element.
    pub fn dispatch_keyboard(
        &self,
        key: crate::events::KeyData,
        modifiers: crate::events::Modifiers,
    ) -> Result<DispatchResult, JsEngineError> {
        let keydown_event = {
            let doc = self.document.borrow();
            doc.keyboard_event(key.clone(), modifiers)
        };
        let (keydown_result, mut first_error) = match self.dispatch_event(keydown_event) {
            Ok(result) => (result, None),
            Err(error) => (DispatchResult::default(), Some(error)),
        };

        if !keydown_result.default_prevented {
            if let Err(error) = self.run_keyboard_default_actions(&key, modifiers) {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }

        let keyup_event = {
            let doc = self.document.borrow();
            let mut event = doc.keyboard_event(key.clone(), modifiers);
            event.event_type = "keyup".to_string();
            event
        };
        if let Err(error) = self.dispatch_event(keyup_event) {
            println!("[JS console.error] keyup dispatch failed: {error}");
        }

        match first_error {
            Some(error) => Err(error),
            None => Ok(keydown_result),
        }
    }

    fn run_keyboard_default_actions(
        &self,
        key: &crate::events::KeyData,
        modifiers: crate::events::Modifiers,
    ) -> Result<(), JsEngineError> {
        if modifiers.ctrl || modifiers.alt || modifiers.meta {
            return Ok(());
        }

        match key.key.as_str() {
            "Tab" => {
                let change_result = self.flush_input_change_result();
                {
                    let mut doc = self.document.borrow_mut();
                    doc.traverse_focus(!modifiers.shift);
                }
                change_result.map(|_| ())
            }
            "Enter" => self.flush_input_change_result().map(|_| ()),
            _ => self.apply_text_input_key(key),
        }
    }

    fn apply_text_input_key(&self, key: &crate::events::KeyData) -> Result<(), JsEngineError> {
        let target = {
            let doc = self.document.borrow();
            doc.active_element
        };
        let Some(target) = target else {
            return Ok(());
        };
        let edit = {
            let mut doc = self.document.borrow_mut();
            doc.edit_input_value(target, key)
        };
        match edit {
            crate::dom::InputEdit::Unchanged => Ok(()),
            crate::dom::InputEdit::CapacityExceeded(node_id) => {
                self.console_warn(&format!(
                    "input value limit of {} bytes reached; insertion ignored (node {})",
                    crate::dom::MAX_INPUT_VALUE_BYTES,
                    node_id.into_raw_parts().0
                ));
                Ok(())
            }
            crate::dom::InputEdit::Input(node_id) => self
                .dispatch_event(crate::events::Event::new("input", node_id))
                .map(|_| ()),
        }
    }

    /// Commits the pending dirty input with a bubbling `change` event.
    ///
    /// Returns whether a pending change was committed. A listener error is
    /// reported through the console sink; the commit state is still cleared
    /// so the same edit is not replayed on every later flush.
    pub fn flush_input_change(&self) -> bool {
        match self.flush_input_change_result() {
            Ok(fired) => fired,
            Err(error) => {
                println!("[JS console.error] change dispatch failed: {error}");
                true
            }
        }
    }

    fn flush_input_change_result(&self) -> Result<bool, JsEngineError> {
        let target = {
            let doc = self.document.borrow();
            doc.pending_input_change_for_commit()
        };
        let Some(target) = target else {
            return Ok(false);
        };
        let result = self.dispatch_event(crate::events::Event::new("change", target));
        {
            let mut doc = self.document.borrow_mut();
            doc.complete_input_change(target);
        }
        result.map(|_| true)
    }

    fn console_warn(&self, message: &str) {
        println!("[JS console.warn] {message}");
    }

    /// Event-shaped dispatch entry: computes the propagation path engine-side
    /// (`Document::propagation_path`, target -> root over O(1) parent
    /// pointers) and hands the [`Event`] plus the path to the JS-side phased
    /// dispatcher, which walks capture (root -> target), target, and bubble
    /// (target -> root) phases.
    ///
    /// The dispatch target is force-wrapped (`_wrapNode`) at dispatch start so
    /// ancestor listeners always read a valid `event.target` even when the
    /// page never touched that node; path nodes without a wrapper-cache entry
    /// are skipped (no listeners can exist on unwrapped nodes). The polyfill
    /// returns its `default_prevented` / `propagation_stopped` flags and both
    /// are surfaced here. Failures are returned so the host can log or ignore
    /// them; they are non-fatal for the engine.
    pub fn dispatch_event(&self, event: crate::events::Event) -> Result<DispatchResult, JsEngineError> {
        let path = {
            let doc = self.document.borrow();
            doc.propagation_path(event.target)
        };
        self.last_start_time.set(Some(Instant::now()));
        let res = self.context.with(|ctx| -> Result<DispatchResult, JsEngineError> {
            let globals = ctx.globals();
            let doc_obj = js_try(globals.get::<_, rquickjs::Object>("document"), "document")?;
            let dispatch_func =
                js_try(doc_obj.get::<_, rquickjs::Function>("_dispatchEvent"), "_dispatchEvent")?;

            let descriptor = js_try(rquickjs::Object::new(ctx.clone()), "event descriptor")?;
            js_try(descriptor.set("type", event.event_type.clone()), "event type")?;
            let (idx, generation) = event.target.into_raw_parts();
            let key_pair = js_try(rquickjs::Array::new(ctx.clone()), "event key pair")?;
            js_try(key_pair.set(0, idx as u64), "event key idx")?;
            js_try(key_pair.set(1, generation), "event key gen")?;
            js_try(descriptor.set("target", key_pair), "event target")?;
            let path_arr = js_try(rquickjs::Array::new(ctx.clone()), "event path array")?;
            for (position, node_id) in path.iter().enumerate() {
                let (idx, generation) = node_id.into_raw_parts();
                let pair = js_try(rquickjs::Array::new(ctx.clone()), "path key pair")?;
                js_try(pair.set(0, idx as u64), "path idx")?;
                js_try(pair.set(1, generation), "path gen")?;
                js_try(path_arr.set(position, pair), "path entry")?;
            }
            js_try(descriptor.set("path", path_arr), "event path")?;
            match &event.key {
                Some(key) => {
                    let key_obj = js_try(rquickjs::Object::new(ctx.clone()), "event key object")?;
                    js_try(key_obj.set("key", key.key.clone()), "event key string")?;
                    js_try(key_obj.set("code", key.code.clone()), "event code")?;
                    js_try(key_obj.set("keyCode", key.key_code), "event keyCode")?;
                    js_try(descriptor.set("key", key_obj), "event key data")?;
                }
                None => {
                    js_try(
                        descriptor.set("key", rquickjs::Value::new_null(ctx.clone())),
                        "event key null",
                    )?;
                }
            }
            let modifiers = js_try(rquickjs::Object::new(ctx.clone()), "event modifiers")?;
            js_try(modifiers.set("ctrl", event.modifiers.ctrl), "event ctrl")?;
            js_try(modifiers.set("alt", event.modifiers.alt), "event alt")?;
            js_try(modifiers.set("shift", event.modifiers.shift), "event shift")?;
            js_try(modifiers.set("meta", event.modifiers.meta), "event meta")?;
            js_try(descriptor.set("modifiers", modifiers), "event modifiers set")?;

            let result = js_try(
                dispatch_func.call::<_, rquickjs::Object>((descriptor,)),
                "_triggerEvent call",
            )?;
            let default_prevented =
                js_try(result.get::<_, bool>("default_prevented"), "default_prevented")?;
            let propagation_stopped =
                js_try(result.get::<_, bool>("propagation_stopped"), "propagation_stopped")?;
            Ok(DispatchResult {
                default_prevented,
                propagation_stopped,
            })
        });
        self.last_start_time.set(None);
        res
    }

    /// Window-targeted dispatch (plan task 1.8): the event's target and
    /// currentTarget are both the window and propagation is the window's
    /// listener store only, with target-phase semantics (capture and
    /// non-capture listeners fire in registration order). Document-level
    /// listeners do not fire — the window's propagation path is just the
    /// window (spec-correct). The engine-side entry stays type-only (`load`
    /// has no detail); the JS-side `document._dispatchWindowEvent(type,
    /// extraProps?)` entry accepts the optional detail object used by
    /// `hashchange`. Needed by 1.9a's `load`.
    pub fn dispatch_window_event(
        &self,
        event_type: impl Into<String>,
    ) -> Result<DispatchResult, JsEngineError> {
        self.last_start_time.set(Some(Instant::now()));
        let res = self.context.with(|ctx| -> Result<DispatchResult, JsEngineError> {
            let globals = ctx.globals();
            let doc_obj = js_try(globals.get::<_, rquickjs::Object>("document"), "document")?;
            let dispatch_func = js_try(
                doc_obj.get::<_, rquickjs::Function>("_dispatchWindowEvent"),
                "_dispatchWindowEvent",
            )?;
            let result = js_try(
                dispatch_func.call::<_, rquickjs::Object>((event_type.into(),)),
                "_dispatchWindowEvent call",
            )?;
            let default_prevented =
                js_try(result.get::<_, bool>("default_prevented"), "default_prevented")?;
            let propagation_stopped =
                js_try(result.get::<_, bool>("propagation_stopped"), "propagation_stopped")?;
            Ok(DispatchResult {
                default_prevented,
                propagation_stopped,
            })
        });
        self.last_start_time.set(None);
        res
    }

    /// Fallible constructor. Prefer this in production so OOM / init failures surface to the host.
    pub fn try_new(document: Document) -> Result<Self, JsEngineError> {
        let runtime = Runtime::new()
            .map_err(|e| JsEngineError::RuntimeInit(format!("{e:?}")))?;
        let context = Context::full(&runtime)
            .map_err(|e| JsEngineError::ContextInit(format!("{e:?}")))?;
        let mut document = document;
        document.mark_runtime_attached();

        let last_start_time: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        {
            let last_start = last_start_time.clone();
            runtime.set_interrupt_handler(Some(Box::new(move || {
                if let Some(start) = last_start.get() {
                    if start.elapsed().as_millis() >= 500 {
                        return true; // Interrupt!
                    }
                }
                false
            })));
        }

        let engine = JsEngine {
            runtime,
            context,
            document: Rc::new(RefCell::new(document)),
            next_timer_id: Rc::new(Cell::new(1)),
            pending_timers: Rc::new(RefCell::new(std::collections::BinaryHeap::new())),
            active_timers: Rc::new(RefCell::new(std::collections::HashSet::new())),
            pump_ticks: Rc::new(Cell::new(0)),
            last_start_time,
            navigation: Rc::new(RefCell::new(None)),
            boot_script_errors: Vec::new(),
            resource_loader: None,
        };

        engine.init_web_api()?;
        Ok(engine)
    }

    /// Installs the host navigation callback (plan task 1.8). The task-1.9a
    /// `attach` calls this from its parameter before boot scripts run, so a
    /// boot-time `location.reload()` reaches a live callback. Replaces any
    /// previously installed callback (a host installs one runtime per
    /// document).
    pub fn set_navigation(&self, navigation: Rc<RefCell<dyn crate::hal::NavigationHal>>) {
        *self.navigation.borrow_mut() = Some(navigation);
    }

    /// Installs the host resource loader used for targeted dynamic script
    /// requests (plan task 1.9b). The task-1.9b `attach` calls this from its
    /// parameter before boot scripts run, so a boot-time insertion reaches a
    /// live loader. Without a loader, dynamic candidates warn once and become
    /// terminal; they are never retried.
    pub fn set_resource_loader(&mut self, loader: Option<Rc<dyn crate::ResourceLoader>>) {
        self.resource_loader = loader;
    }

    /// Takes the installed navigation callback out of its shared slot.
    /// Cloning the `Rc` keeps the engine-side slot untouched; the clone is
    /// dropped before any JS callback can run (no native holds a borrow
    /// across a callback — the established re-entrancy rule).
    fn navigation_callback(
        slot: &Rc<RefCell<Option<Rc<RefCell<dyn crate::hal::NavigationHal>>>>>,
    ) -> Option<Rc<RefCell<dyn crate::hal::NavigationHal>>> {
        slot.borrow().clone()
    }

    /// Boot entry — the pipeline attach point (plan tasks 1.9a and 1.9b),
    /// built on [`JsEngine::try_new`], which stays the bare primitive.
    /// Stores the navigation callback (so a boot-time `location.reload()`
    /// reaches a live callback) and the resource loader (so a boot-time
    /// script insertion reaches a live loader), moves the document to
    /// [`ReadyState::Interactive`], executes the eligible inline and
    /// external scripts (see [`collect_boot_scripts`]) in one merged
    /// document-order pass when scripting is enabled, dispatches
    /// `DOMContentLoaded` at the document (the arena root; bubbles, so
    /// window bubble listeners fire), moves to [`ReadyState::Complete`],
    /// and dispatches `load` at the window via
    /// [`JsEngine::dispatch_window_event`] (window-targeted; document-level
    /// listeners never see it — the window's propagation path is just the
    /// window).
    ///
    /// External scripts consume the bytes stored by the task-1.26 resource
    /// pass at execution time. A missing or failed resource warns and skips;
    /// a leading UTF-8 BOM is stripped; other bytes are decoded lossily
    /// because charset handling is plan task 1.12. `defer` and `async` are
    /// parsed but ignored for ordering: every parser-inserted script runs in
    /// document order before DCL. Template subtrees are inert and never
    /// execute.
    ///
    /// A throwing script is caught at this boundary (`execute_script`
    /// surfaces it as `JsEngineError::ScriptEval` and prints nothing
    /// itself): it is logged through the console sink, recorded in
    /// [`JsEngine::boot_script_errors`], and boot continues with the next
    /// script; DCL/load still fire (spec: uncaught errors don't halt
    /// parsing; `window.onerror` is plan task 1.14). The interrupt handler
    /// composes: an infinite-loop boot script trips the interrupt, surfaces
    /// as `ScriptEval`, and boot continues. Scripting off: the state
    /// transitions and DCL/load dispatches happen, but nothing executes
    /// (spec-faithful; harmless without listeners). Divergence: scripts
    /// execute post-parse, so they observe `readyState === "interactive"`
    /// (the spec's mid-parse `"loading"` execution model is not reproducible
    /// in a one-shot parser — and `document.write` is ignored anyway).
    pub fn attach(
        document: Document,
        navigation: Option<Rc<RefCell<dyn crate::hal::NavigationHal>>>,
        resource_loader: Option<Rc<dyn crate::ResourceLoader>>,
    ) -> Result<Self, JsEngineError> {
        let scripting_enabled = document.scripting_enabled();
        let mut engine = JsEngine::try_new(document)?;
        if let Some(navigation) = navigation {
            engine.set_navigation(navigation);
        }
        engine.set_resource_loader(resource_loader);
        engine
            .document
            .borrow_mut()
            .set_ready_state(crate::dom::ReadyState::Interactive);

        if scripting_enabled {
            // Snapshot first, then execute: collect the eligible scripts in
            // one pass before any of them runs, so a script that mutates the
            // tree mid-boot (e.g. removing a later script element) cannot
            // desync the walk. Inline and external scripts share the same
            // document-order pass. Every non-template script is marked
            // terminal before execution, so a parser script that a boot
            // script re-inserts is never re-requested or re-executed.
            let scripts = {
                let doc = engine.document.borrow();
                collect_boot_scripts(&doc)
            };
            engine.document.borrow_mut().mark_boot_scripts_started();
            for script in scripts {
                let external_node = match &script {
                    BootScript::External(node_id) => Some(*node_id),
                    BootScript::Inline(_) => None,
                };
                let source = match script {
                    BootScript::Inline(source) => Ok(source),
                    BootScript::External(node_id) => {
                        let doc = engine.document.borrow();
                        if !doc.script_type_is_eligible(node_id) {
                            Err("not a supported JS MIME type".to_string())
                        } else {
                            match doc.nodes.get(node_id) {
                                Some(crate::dom::Node::Element(data)) => match &data.resource {
                                    Some(Ok(bytes)) => Ok(decode_script_bytes(bytes)),
                                    Some(Err(error)) => {
                                        Err(format!("resource load failed: {error}"))
                                    }
                                    None => Err("no stored resource bytes".to_string()),
                                },
                                None => {
                                    Err("element was removed before execution".to_string())
                                }
                                _ => Err("element is no longer a script element".to_string()),
                            }
                        }
                    }
                };
                match source {
                    Ok(source) => {
                        if let Err(error) = engine.execute_script(&source) {
                            println!(
                                "[JS console.error] uncaught error in script during boot: {error}"
                            );
                            engine.boot_script_errors.push(error.to_string());
                        }
                    }
                    Err(reason) => {
                        let (index, generation) = external_node
                            .map(|node_id| node_id.into_raw_parts())
                            .unwrap_or((0, 0));
                        println!(
                            "[JS console.warn] skipping external <script> (node \
                             index:generation {index}:{generation}): {reason}"
                        );
                    }
                }
            }
        }

        // DOMContentLoaded at the document endpoint (the arena root): the
        // phased dispatcher fires document listeners there and the window
        // super-root endpoints fire window listeners around the walk.
        // Borrow discipline: read root_id in its own borrow and drop it
        // before the dispatch (no document borrow held across a JS
        // callback).
        let root_id = engine.document.borrow().root_id;
        if let Err(error) = engine.dispatch_event(crate::events::Event::new(
            "DOMContentLoaded",
            root_id,
        )) {
            println!("[JS console.error] DOMContentLoaded dispatch failed during boot: {error}");
        }
        engine
            .document
            .borrow_mut()
            .set_ready_state(crate::dom::ReadyState::Complete);
        if let Err(error) = engine.dispatch_window_event("load") {
            println!("[JS console.error] load dispatch failed during boot: {error}");
        }
        Ok(engine)
    }

    /// Exposes Rust functions to the JavaScript global object
    fn init_web_api(&self) -> Result<(), JsEngineError> {
        let doc_ref = self.document.clone();
        let timer_id_counter = self.next_timer_id.clone();
        let pending_timers = self.pending_timers.clone();
        let active_timers = self.active_timers.clone();

        self.context.with(|ctx| -> Result<(), JsEngineError> {
            let globals = ctx.globals();

            // Register the NodeHandle class prototype
            js_try(rquickjs::Class::<NodeHandle>::define(&globals), "Class::define NodeHandle")?;
            let proto = js_try(
                rquickjs::Class::<NodeHandle>::prototype(&ctx),
                "Class::prototype NodeHandle",
            )?
            .ok_or_else(|| {
                JsEngineError::WebApiInit("Class::prototype NodeHandle returned None".into())
            })?;

            let tag_name_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |This(this): This<rquickjs::Class<'_, NodeHandle>>| -> String {
                        let doc = doc_ref.borrow();
                        let node_id = this.borrow().to_node_id();
                        match doc.nodes.get(node_id) {
                            Some(crate::dom::Node::Element(data)) => data.tag_name.to_string(),
                            _ => String::new(),
                        }
                    }
                }),
                "Function _tagNameRaw",
            )?;
            js_try(
                proto.set("_tagNameRaw", tag_name_func),
                "proto _tagNameRaw",
            )?;

            // Item 4: getAttribute now checks class/style dedicated fields
            let get_attr_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |This(this): This<rquickjs::Class<'_, NodeHandle>>,
                          attr: String|
                          -> Option<String> {
                        let doc = doc_ref.borrow();
                        let node_id = this.borrow().to_node_id();
                        if let Some(crate::dom::Node::Element(data)) = doc.nodes.get(node_id) {
                            // Check dedicated class field first
                            if attr == "class" {
                                if !data.classes.is_empty() {
                                    return Some(data.classes.clone());
                                }
                                return None;
                            }
                            // Check dedicated style field
                            if attr == "style" {
                                if let Some(inline) = &data.cached_inline_styles {
                                    let reconstructed: String = inline
                                        .iter()
                                        .map(|(name, val)| {
                                            let val_str = match val {
                                                crate::dom::StyleValue::LengthPx(n) => {
                                                    format!("{}px", n)
                                                }
                                                crate::dom::StyleValue::Percent(n) => {
                                                    format!("{}%", n)
                                                }
                                                crate::dom::StyleValue::Keyword(k) => {
                                                    k.to_string()
                                                }
                                                crate::dom::StyleValue::Color(r, g, b, a) => {
                                                    if *a == 255 {
                                                        format!("#{:02x}{:02x}{:02x}", r, g, b)
                                                    } else {
                                                        format!(
                                                            "rgba({},{},{},{})",
                                                            r,
                                                            g,
                                                            b,
                                                            *a as f32 / 255.0
                                                        )
                                                    }
                                                }
                                                crate::dom::StyleValue::Auto => "auto".to_string(),
                                                crate::dom::StyleValue::Number(n) => n.to_string(),
                                                crate::dom::StyleValue::Em(n) => format!("{}em", n),
                                                crate::dom::StyleValue::Rem(n) => {
                                                    format!("{}rem", n)
                                                }
                                                crate::dom::StyleValue::ViewportWidth(n) => {
                                                    format!("{}vw", n)
                                                }
                                                crate::dom::StyleValue::ViewportHeight(n) => {
                                                    format!("{}vh", n)
                                                }
                                                crate::dom::StyleValue::None => "none".to_string(),
                                            };
                                            format!(
                                                "{}:{}",
                                                crate::dom::PropertyName::as_str(*name),
                                                val_str
                                            )
                                        })
                                        .collect::<Vec<_>>()
                                        .join(";");
                                    if !reconstructed.is_empty() {
                                        return Some(reconstructed);
                                    }
                                }
                                return None;
                            }
                            // Fall through to attributes vector for all other keys
                            for (k, v) in &data.attributes {
                                if k == &attr {
                                    return Some(v.clone());
                                }
                            }
                        }
                        None
                    }
                }),
                "Function getAttribute",
            )?;
            js_try(
                proto.set("getAttribute", get_attr_func),
                "proto getAttribute",
            )?;

            let set_attr_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |This(this): This<rquickjs::Class<'_, NodeHandle>>,
                          key: String,
                          mut value: String| {
                        // Item 3: Safe UTF-8 truncation — avoid splitting multi-byte characters
                        if value.len() > crate::dom::MAX_ATTRIBUTE_VALUE_LEN {
                            let mut cap = crate::dom::MAX_ATTRIBUTE_VALUE_LEN;
                            while !value.is_char_boundary(cap) {
                                cap -= 1;
                            }
                            value.truncate(cap);
                        }
                        let mut doc = doc_ref.borrow_mut();
                        let node_id = this.borrow().to_node_id();
                        let is_src = key == "src";
                        let mut old_id = None;
                        let mut is_class = false;
                        let mut is_style = false;
                        let mut attribute_written = false;

                        if let Some(crate::dom::Node::Element(data)) = doc.nodes.get(node_id) {
                            if key == "class" {
                                is_class = true;
                            } else if key == "style" {
                                is_style = true;
                            } else if key == "id" {
                                for (k, v) in &data.attributes {
                                    if k == "id" {
                                        old_id = Some(v.clone());
                                        break;
                                    }
                                }
                            }
                        }

                        if is_class {
                            if let Some(crate::dom::Node::Element(data)) =
                                doc.nodes.get_mut(node_id)
                            {
                                data.classes = value.clone();

                                // Also update attributes vector for consistency with getAttribute
                                let mut found = false;
                                for (k, v) in data.attributes.iter_mut() {
                                    if k == "class" {
                                        *v = value.clone();
                                        found = true;
                                        break;
                                    }
                                }
                                if !found {
                                    data.attributes
                                        .push(("class".to_string(), value.clone()));
                                }
                            }
                        } else if is_style {
                            let decls = crate::css::parse_inline_declarations(&value);
                            if let Some(crate::dom::Node::Element(data)) =
                                doc.nodes.get_mut(node_id)
                            {
                                data.cached_inline_styles =
                                    Some(decls.into_iter().map(|d| (d.name, d.value)).collect());

                                // Also update attributes vector
                                let mut found = false;
                                for (k, v) in data.attributes.iter_mut() {
                                    if k == "style" {
                                        *v = value.clone();
                                        found = true;
                                        break;
                                    }
                                }
                                if !found {
                                    data.attributes
                                        .push(("style".to_string(), value.clone()));
                                }
                            }
                        } else {
                            if key == "id" {
                                if let Some(oid) = old_id {
                                    doc.id_map.remove(&oid);
                                }
                                doc.id_map.insert(value.clone(), node_id);
                            }

                            if let Some(crate::dom::Node::Element(data)) =
                                doc.nodes.get_mut(node_id)
                            {
                                let mut found = false;
                                for (k, v) in data.attributes.iter_mut() {
                                    if k == &key {
                                        *v = value.clone();
                                        found = true;
                                        break;
                                    }
                                }
                                if !found && data.attributes.len() < crate::dom::MAX_ATTRIBUTES {
                                    data.attributes.push((key, value));
                                    attribute_written = true;
                                } else if found {
                                    attribute_written = true;
                                }
                            }
                        }

                        if let Some(crate::dom::Node::Element(data)) = doc.nodes.get_mut(node_id) {
                            data.styles_dirty = true;
                        }

                        if is_src && attribute_written {
                            doc.note_script_candidate(node_id);
                        }

                        doc.dirty = true;
                    }
                }),
                "Function setAttribute",
            )?;
            js_try(
                proto.set("setAttribute", set_attr_func),
                "proto setAttribute",
            )?;

            let remove_child_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |This(this): This<rquickjs::Class<'_, NodeHandle>>,
                          child: rquickjs::Class<'_, NodeHandle>| {
                        let mut doc = doc_ref.borrow_mut();
                        let parent_id = this.borrow().to_node_id();
                        let child_id = child.borrow().to_node_id();
                        doc.remove_child(parent_id, child_id);
                    }
                }),
                "Function removeChild",
            )?;
            js_try(
                proto.set("removeChild", remove_child_func),
                "proto removeChild",
            )?;

            let parent_node_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |This(this): This<rquickjs::Class<'_, NodeHandle>>| -> Option<NodeHandle> {
                        let mut doc = doc_ref.borrow_mut();
                        let node_id = this.borrow().to_node_id();
                        if let Some(parent_id) = doc.parent_of(node_id) {
                            if let Some(node) = doc.nodes.get_mut(parent_id) {
                                match node {
                                        crate::dom::Node::Element(d) => d.js_handles += 1,
                                        crate::dom::Node::Text(d) => d.js_handles += 1,
                                        crate::dom::Node::Comment(d) => d.js_handles += 1,
                                        crate::dom::Node::Doctype(d) => d.js_handles += 1,
                                        crate::dom::Node::Root(d) => d.js_handles += 1,
                                    }
                                return Some(NodeHandle::from_node_id(parent_id));
                            }
                        }
                        None
                    }
                }),
                "Function _parentNodeRaw",
            )?;
            js_try(
                proto.set("_parentNodeRaw", parent_node_func),
                "proto _parentNodeRaw",
            )?;

            let first_child_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |This(this): This<rquickjs::Class<'_, NodeHandle>>| -> Option<NodeHandle> {
                        let mut doc = doc_ref.borrow_mut();
                        let node_id = this.borrow().to_node_id();
                        if let Some(child_id) = doc.first_child_of(node_id) {
                            if let Some(node) = doc.nodes.get_mut(child_id) {
                                match node {
                                        crate::dom::Node::Element(d) => d.js_handles += 1,
                                        crate::dom::Node::Text(d) => d.js_handles += 1,
                                        crate::dom::Node::Comment(d) => d.js_handles += 1,
                                        crate::dom::Node::Doctype(d) => d.js_handles += 1,
                                        crate::dom::Node::Root(d) => d.js_handles += 1,
                                    }
                                return Some(NodeHandle::from_node_id(child_id));
                            }
                        }
                        None
                    }
                }),
                "Function _firstChildRaw",
            )?;
            js_try(
                proto.set("_firstChildRaw", first_child_func),
                "proto _firstChildRaw",
            )?;

            let next_sibling_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |This(this): This<rquickjs::Class<'_, NodeHandle>>| -> Option<NodeHandle> {
                        let mut doc = doc_ref.borrow_mut();
                        let node_id = this.borrow().to_node_id();
                        if let Some(sibling_id) = doc.next_sibling_of(node_id) {
                            if let Some(node) = doc.nodes.get_mut(sibling_id) {
                                match node {
                                        crate::dom::Node::Element(d) => d.js_handles += 1,
                                        crate::dom::Node::Text(d) => d.js_handles += 1,
                                        crate::dom::Node::Comment(d) => d.js_handles += 1,
                                        crate::dom::Node::Doctype(d) => d.js_handles += 1,
                                        crate::dom::Node::Root(d) => d.js_handles += 1,
                                    }
                                return Some(NodeHandle::from_node_id(sibling_id));
                            }
                        }
                        None
                    }
                }),
                "Function _nextSiblingRaw",
            )?;
            js_try(
                proto.set("_nextSiblingRaw", next_sibling_func),
                "proto _nextSiblingRaw",
            )?;

            // --- console object ---
            let console_obj = js_try(rquickjs::Object::new(ctx.clone()), "console Object::new")?;

            let log_func = js_try(
                rquickjs::Function::new(ctx.clone(), |msg: String| {
                    println!("[JS console.log] {}", msg);
                }),
                "console.log",
            )?;
            js_try(console_obj.set("log", log_func), "console set log")?;

            let warn_func = js_try(
                rquickjs::Function::new(ctx.clone(), |msg: String| {
                    println!("[JS console.warn] {}", msg);
                }),
                "console.warn",
            )?;
            js_try(console_obj.set("warn", warn_func), "console set warn")?;

            let error_func = js_try(
                rquickjs::Function::new(ctx.clone(), |msg: String| {
                    println!("[JS console.error] {}", msg);
                }),
                "console.error",
            )?;
            js_try(console_obj.set("error", error_func), "console set error")?;

            js_try(globals.set("console", console_obj), "globals console")?;

            // --- document object ---
            let document_obj =
                js_try(rquickjs::Object::new(ctx.clone()), "document Object::new")?;

            // Native lookup helpers; wrapped below with JS-side identity cache
            let get_by_id_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |id: String| -> Option<NodeHandle> {
                        let mut doc = doc_ref.borrow_mut();
                        if let Some(&node_id) = doc.id_map.get(&id) {
                            if let Some(crate::dom::Node::Element(data)) =
                                doc.nodes.get_mut(node_id)
                            {
                                data.js_handles += 1;
                                return Some(NodeHandle::from_node_id(node_id));
                            }
                        }
                        None
                    }
                }),
                "Function _getElementByIdRaw",
            )?;

            js_try(
                document_obj.set("_getElementByIdRaw", get_by_id_func),
                "document _getElementByIdRaw",
            )?;

            // querySelector: returns a NodeHandle JS object or null
            let query_selector_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |selector: String| -> Option<NodeHandle> {
                        let mut doc = doc_ref.borrow_mut();
                        let root_id = doc.root_id;

                        fn matches_selector(selector: &str, data: &crate::dom::ElementData) -> bool {
                            if selector.starts_with('.') {
                                let class_name = &selector[1..];
                                data.classes.split_whitespace().any(|c| c == class_name)
                            } else if selector.starts_with('#') {
                                let id_name = &selector[1..];
                                data.attributes
                                    .iter()
                                    .any(|(k, v)| &**k == "id" && v == id_name)
                            } else {
                                &*data.tag_name == selector
                            }
                        }

                        fn find_iterative(
                            doc: &crate::dom::Document,
                            root: crate::dom::NodeId,
                            selector: &str,
                        ) -> Option<crate::dom::NodeId> {
                            // Depth-first search using an explicit stack
                            let mut stack = vec![root];
                            while let Some(current) = stack.pop() {
                                if let Some(node) = doc.nodes.get(current) {
                                    if let crate::dom::Node::Element(data) = node {
                                        if matches_selector(selector, data) {
                                            return Some(current);
                                        }
                                    }

                                    // Push children in reverse order so first child is popped first
                                    let mut children_to_push = Vec::new();
                                    let mut child = doc.first_child_of(current);
                                    while let Some(c) = child {
                                        children_to_push.push(c);
                                        child = doc.next_sibling_of(c);
                                    }
                                    for c in children_to_push.into_iter().rev() {
                                        stack.push(c);
                                    }
                                }
                            }
                            None
                        }

                        if selector.starts_with('#') {
                            let id_name = &selector[1..];
                            if let Some(&node_id) = doc.id_map.get(id_name) {
                                if let Some(node) = doc.nodes.get_mut(node_id) {
                                    match node {
                                        crate::dom::Node::Element(d) => d.js_handles += 1,
                                        crate::dom::Node::Text(d) => d.js_handles += 1,
                                        crate::dom::Node::Comment(d) => d.js_handles += 1,
                                        crate::dom::Node::Doctype(d) => d.js_handles += 1,
                                        crate::dom::Node::Root(d) => d.js_handles += 1,
                                    }
                                    return Some(NodeHandle::from_node_id(node_id));
                                }
                            }
                            return None;
                        }

                        if let Some(node_id) = find_iterative(&doc, root_id, &selector) {
                            if let Some(node) = doc.nodes.get_mut(node_id) {
                                match node {
                                        crate::dom::Node::Element(d) => d.js_handles += 1,
                                        crate::dom::Node::Text(d) => d.js_handles += 1,
                                        crate::dom::Node::Comment(d) => d.js_handles += 1,
                                        crate::dom::Node::Doctype(d) => d.js_handles += 1,
                                        crate::dom::Node::Root(d) => d.js_handles += 1,
                                    }
                            }
                            return Some(NodeHandle::from_node_id(node_id));
                        }
                        None
                    }
                }),
                "Function _querySelectorRaw",
            )?;

            js_try(
                document_obj.set("_querySelectorRaw", query_selector_func),
                "document _querySelectorRaw",
            )?;

            // addEventListener is implemented via JS polyfill on the Prototype now

            // createElement: creates an unattached node, returns a NodeHandle JS object
            let create_element_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |tag_name: String| -> NodeHandle {
                        let mut doc = doc_ref.borrow_mut();
                        let safe_tag = tag_name.to_lowercase();
                        let local_name = crate::dom::LocalName::new(&safe_tag);

                        let mut data = crate::dom::ElementData::new(local_name.clone());
                        data.js_handles = 1; // Start with 1 as we return it to JS
                        // Mutation-dirty rule (plan task 1.9a): a detached
                        // node is invisible until appended, so creation
                        // alone must not trigger the content-dirt re-render;
                        // appendChild/removeChild mark dirty through the
                        // Document layer.
                        let index = doc.add_detached_node(crate::dom::Node::Element(data));
                        drop(doc);

                        NodeHandle::from_node_id(index)
                    }
                }),
                "Function _createElementRaw",
            )?;
            js_try(
                document_obj.set("_createElementRaw", create_element_func),
                "document _createElementRaw",
            )?;

            // appendChild: accepts two NodeHandle objects (no string parsing)
            let append_child_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |parent_cls: rquickjs::Class<'_, NodeHandle>,
                          child_cls: rquickjs::Class<'_, NodeHandle>| {
                        let parent_id = parent_cls.borrow().to_node_id();
                        let child_id = child_cls.borrow().to_node_id();
                        let mut doc = doc_ref.borrow_mut();
                        doc.append_child(parent_id, child_id);
                    }
                }),
                "Function appendChild",
            )?;
            js_try(
                document_obj.set("appendChild", append_child_func),
                "document appendChild",
            )?;

            // _garbageCollectNodeRaw: invoked natively by JS FinalizationRegistry.
            // Returns true when the registry record should be treated as
            // processed (always: the decrement is queued; the batched sweep
            // reclaims later), so the JS-side callback can gate its listener
            // store pruning on the reachability probe below.
            let gc_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |node_key: rquickjs::Array<'_>| -> bool {
                        if let (Ok(idx), Ok(gen_val)) =
                            (node_key.get::<u32>(0), node_key.get::<u64>(1))
                        {
                            let node_id = NodeId::from_raw_parts(idx as usize, gen_val);
                            let mut doc = doc_ref.borrow_mut();
                            doc.try_cleanup_node(node_id);
                            true
                        } else {
                            false
                        }
                    }
                }),
                "Function _garbageCollectNodeRaw",
            )?;
            js_try(
                document_obj.set("_garbageCollectNodeRaw", gc_func),
                "document _garbageCollectNodeRaw",
            )?;

            // _nodeReachableRaw (plan task 1.9a listener-lifetime fix): true
            // when the node still exists and is reachable — connected to the
            // arena root, or still JS-referenced (js_handles > 0, so a
            // detached node could be re-attached). The __nodeRegistry
            // callback prunes a node's listener store exactly when this
            // turns false: listeners die with unreachable nodes (browser
            // semantics) but survive wrapper death while the node lives.
            let node_reachable_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |idx: u32, gen_val: u64| -> bool {
                        let node_id = NodeId::from_raw_parts(idx as usize, gen_val);
                        let doc = doc_ref.borrow();
                        let js_handles = match doc.nodes.get(node_id) {
                            Some(node) => match node {
                                crate::dom::Node::Element(data) => data.js_handles,
                                crate::dom::Node::Text(data) => data.js_handles,
                                crate::dom::Node::Comment(data) => data.js_handles,
                                crate::dom::Node::Doctype(data) => data.js_handles,
                                crate::dom::Node::Root(data) => data.js_handles,
                            },
                            None => return false,
                        };
                        if js_handles > 0 {
                            return true;
                        }
                        let mut current = Some(node_id);
                        while let Some(id) = current {
                            if id == doc.root_id {
                                return true;
                            }
                            current = doc.parent_of(id);
                        }
                        false
                    }
                }),
                "Function _nodeReachableRaw",
            )?;
            js_try(
                document_obj.set("_nodeReachableRaw", node_reachable_func),
                "document _nodeReachableRaw",
            )?;

            // _nodeFromKeyRaw: builds a fresh NodeHandle for an arbitrary arena
            // node, used by the dispatcher's force-wrap path so a dispatch target
            // the page never touched still produces a valid event.target. The
            // arena's generational check rejects freed/stale ids; every handle
            // returned bumps js_handles and is paired with a FinalizationRegistry
            // callback by _wrapNode.
            let node_from_key_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |idx: u32, generation: u64| -> Option<NodeHandle> {
                        let node_id = NodeId::from_raw_parts(idx as usize, generation);
                        let mut doc = doc_ref.borrow_mut();
                        take_handle(&mut doc, node_id)
                    }
                }),
                "Function _nodeFromKeyRaw",
            )?;
            js_try(
                document_obj.set("_nodeFromKeyRaw", node_from_key_func),
                "document _nodeFromKeyRaw",
            )?;

            // _activeElementRaw: backs the document.activeElement getter
            // (task 1.6 focus model). Returns null when nothing is focused
            // (browsers report body there; the body getter is plan 5.15).
            let active_element_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move || -> Option<NodeHandle> {
                        let mut doc = doc_ref.borrow_mut();
                        let active = doc.active_element;
                        let active = active?;
                        take_handle(&mut doc, active)
                    }
                }),
                "Function _activeElementRaw",
            )?;
            js_try(
                document_obj.set("_activeElementRaw", active_element_func),
                "document _activeElementRaw",
            )?;

            // Document readiness (plan task 1.9a): a state-only native over
            // the attach pipeline's ready_state transitions; the JS wrapper
            // exposes it as the document.readyState getter property.
            let ready_state_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move || -> &'static str {
                        let doc = doc_ref.borrow();
                        match doc.ready_state() {
                            crate::dom::ReadyState::Loading => "loading",
                            crate::dom::ReadyState::Interactive => "interactive",
                            crate::dom::ReadyState::Complete => "complete",
                        }
                    }
                }),
                "Function _readyStateRaw",
            )?;
            js_try(
                document_obj.set("_readyStateRaw", ready_state_func),
                "document _readyStateRaw",
            )?;

            // Scroll natives (plan task 1.7): state-only bridges over the
            // Document scroll offset. _scrollToRaw/_scrollByRaw return whether
            // the offset actually changed (the JS wrappers dispatch the
            // scroll event only on change; clamped no-ops fire nothing).
            // _documentRootRaw hands out the arena-root handle so the JS
            // wrapper can dispatch through the standard _dispatchEvent path
            // with target = arena root (document endpoint).
            let scroll_y_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move || -> f32 {
                        let doc = doc_ref.borrow();
                        doc.scroll_y()
                    }
                }),
                "Function _scrollYRaw",
            )?;
            js_try(
                document_obj.set("_scrollYRaw", scroll_y_func),
                "document _scrollYRaw",
            )?;
            let scroll_to_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |y: f32| -> bool {
                        let mut doc = doc_ref.borrow_mut();
                        let before = doc.scroll_y();
                        doc.scroll_to(y);
                        doc.scroll_y() != before
                    }
                }),
                "Function _scrollToRaw",
            )?;
            js_try(
                document_obj.set("_scrollToRaw", scroll_to_func),
                "document _scrollToRaw",
            )?;
            let scroll_by_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |dy: f32| -> bool {
                        let mut doc = doc_ref.borrow_mut();
                        let before = doc.scroll_y();
                        doc.scroll_by(dy);
                        doc.scroll_y() != before
                    }
                }),
                "Function _scrollByRaw",
            )?;
            js_try(
                document_obj.set("_scrollByRaw", scroll_by_func),
                "document _scrollByRaw",
            )?;
            let document_root_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move || -> Option<NodeHandle> {
                        let mut doc = doc_ref.borrow_mut();
                        let root = doc.root_id;
                        take_handle(&mut doc, root)
                    }
                }),
                "Function _documentRootRaw",
            )?;
            js_try(
                document_obj.set("_documentRootRaw", document_root_func),
                "document _documentRootRaw",
            )?;

            // Window/viewport natives (plan task 1.8): state-only bridges over
            // the existing Document viewport accessor and the new device
            // pixel ratio field. The JS wrappers expose them as getter
            // properties on window === globalThis.
            let inner_width_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move || -> u32 {
                        let doc = doc_ref.borrow();
                        doc.viewport().width
                    }
                }),
                "Function _innerWidthRaw",
            )?;
            js_try(
                document_obj.set("_innerWidthRaw", inner_width_func),
                "document _innerWidthRaw",
            )?;
            let inner_height_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move || -> u32 {
                        let doc = doc_ref.borrow();
                        doc.viewport().height
                    }
                }),
                "Function _innerHeightRaw",
            )?;
            js_try(
                document_obj.set("_innerHeightRaw", inner_height_func),
                "document _innerHeightRaw",
            )?;
            let device_pixel_ratio_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move || -> f32 {
                        let doc = doc_ref.borrow();
                        doc.device_pixel_ratio()
                    }
                }),
                "Function _devicePixelRatioRaw",
            )?;
            js_try(
                document_obj.set("_devicePixelRatioRaw", device_pixel_ratio_func),
                "document _devicePixelRatioRaw",
            )?;

            // Location natives (plan task 1.8): state-only bridges over
            // Document::url. _locationSetHashRaw rewrites the hash part
            // engine-side and reports whether anything changed (like the
            // scroll natives); the JS wrapper builds and dispatches the
            // window-targeted hashchange event on change only. Setting a
            // hash on an empty URL composes the URL to #<hash> (state-only);
            // an identical set is a no-op. _locationAssignRaw/
            // _locationReloadRaw route to the NavigationHal callback when
            // installed; without one they log a warning and do nothing
            // (documented two-tier reality analog).
            let location_href_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move || -> String {
                        let doc = doc_ref.borrow();
                        doc.url().to_string()
                    }
                }),
                "Function _locationHrefRaw",
            )?;
            js_try(
                document_obj.set("_locationHrefRaw", location_href_func),
                "document _locationHrefRaw",
            )?;
            let location_assign_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let navigation = self.navigation.clone();
                    move |url: String| {
                        match JsEngine::navigation_callback(&navigation) {
                            Some(callback) => callback.borrow_mut().assign(&url),
                            None => println!(
                                "[JS console.warn] location navigation to \"{url}\" ignored: \
                                 no navigation callback attached"
                            ),
                        }
                    }
                }),
                "Function _locationAssignRaw",
            )?;
            js_try(
                document_obj.set("_locationAssignRaw", location_assign_func),
                "document _locationAssignRaw",
            )?;
            let location_reload_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let navigation = self.navigation.clone();
                    move || {
                        match JsEngine::navigation_callback(&navigation) {
                            Some(callback) => callback.borrow_mut().reload(),
                            None => println!(
                                "[JS console.warn] location.reload() ignored: \
                                 no navigation callback attached"
                            ),
                        }
                    }
                }),
                "Function _locationReloadRaw",
            )?;
            js_try(
                document_obj.set("_locationReloadRaw", location_reload_func),
                "document _locationReloadRaw",
            )?;
            let location_set_hash_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |hash: String| -> bool {
                        let mut doc = doc_ref.borrow_mut();
                        let url = doc.url().to_string();
                        let fragment = hash.strip_prefix('#').unwrap_or(&hash);
                        let base = url.split('#').next().unwrap_or("");
                        let next = if fragment.is_empty() {
                            base.to_string()
                        } else {
                            format!("{base}#{fragment}")
                        };
                        if next == url {
                            false
                        } else {
                            doc.set_url(&next);
                            true
                        }
                    }
                }),
                "Function _locationSetHashRaw",
            )?;
            js_try(
                document_obj.set("_locationSetHashRaw", location_set_hash_func),
                "document _locationSetHashRaw",
            )?;
            js_try(globals.set("document", document_obj), "globals document")?;

            // The dispatcher polyfill is event-shaped (task 1.4) and phased
            // (task 1.5): the engine owns the Event state and computes the
            // propagation path once per dispatch; _dispatchEvent builds the
            // spec-shaped event object listeners see, force-wraps the target,
            // walks capture (root -> target) / target / bubble (target -> root)
            // over the engine-provided path, and returns the listener-set flags
            // for the engine to read back. Document-level listeners fire at the
            // arena-root endpoint of the path, per their capture flag.
            let _: () = js_try(
                ctx.eval(
                    r#"
                    document.__nodeCache = new Map();
                    // Per-node listener stores (plan task 1.9a listener-
                    // lifetime fix): keyed by node identity (the BigInt
                    // mapKey), not by the JS wrapper object. A wrapper can
                    // be collected whenever the page drops its reference
                    // (the _wrapNode cache is weak by design), but listeners
                    // belong to the NODE: they must survive wrapper death
                    // while the node lives, or boot-registered listeners
                    // would vanish before the first event reaches them.
                    // Stores are deleted when they empty, and by the
                    // __nodeRegistry callback when the node becomes
                    // unreachable (detached with no JS handles).
                    document.__nodeListeners = new Map();
                    document.__nodeRegistry = new FinalizationRegistry(key => {
                        let mapKey = BigInt(key[0]) | (BigInt(key[1]) << 32n);
                        document.__nodeCache.delete(mapKey);
                        let freed = document._garbageCollectNodeRaw(key);
                        if (freed === true
                            && document._nodeReachableRaw(key[0], key[1]) === false) {
                            document.__nodeListeners.delete(mapKey);
                        }
                    });
                    document.__ephemeralRegistry = new FinalizationRegistry(key => {
                        document._garbageCollectNodeRaw(key);
                    });

                    document._wrapNode = function(rawNode) {
                        if (!rawNode) return null;
                        let keyPair = rawNode.__nodeKey; // [idx, gen]
                        let mapKey = BigInt(keyPair[0]) | (BigInt(keyPair[1]) << 32n);
                        let cachedRef = document.__nodeCache.get(mapKey);
                        if (cachedRef) {
                            let cachedObj = cachedRef.deref();
                            if (cachedObj) {
                                document.__ephemeralRegistry.register(rawNode, keyPair);
                                return cachedObj;
                            }
                        }
                        document.__nodeCache.set(mapKey, new WeakRef(rawNode));
                        document.__nodeRegistry.register(rawNode, keyPair);
                        return rawNode;
                    };

                    document._forceWrapNode = function(keyPair) {
                        let mapKey = BigInt(keyPair[0]) | (BigInt(keyPair[1]) << 32n);
                        let cachedRef = document.__nodeCache.get(mapKey);
                        if (cachedRef) {
                            let cachedObj = cachedRef.deref();
                            if (cachedObj) return cachedObj;
                        }
                        let raw = document._nodeFromKeyRaw(keyPair[0], keyPair[1]);
                        if (!raw) return null;
                        return document._wrapNode(raw);
                    };

                    document.getElementById = function(id) {
                        return this._wrapNode(this._getElementByIdRaw(id));
                    };
                    document.querySelector = function(selector) {
                        return this._wrapNode(this._querySelectorRaw(selector));
                    };
                    document.createElement = function(tag) {
                        return this._wrapNode(this._createElementRaw(tag));
                    };

                    document._listenerOptions = function(options) {
                        if (options === undefined || options === null) {
                            return { capture: false, once: false, passive: false };
                        }
                        if (typeof options === "boolean") {
                            return { capture: options, once: false, passive: false };
                        }
                        return {
                            capture: options.capture === true,
                            once: options.once === true,
                            passive: options.passive === true,
                        };
                    };
                    document._makeListener = function(options, cb) {
                        let parsed = document._listenerOptions(options);
                        return {
                            callback: cb,
                            capture: parsed.capture,
                            once: parsed.once,
                            passive: parsed.passive,
                        };
                    };
                    document.addEventListener = function(eventType, cb, options) {
                        this.__listeners = this.__listeners || {};
                        this.__listeners[eventType] = this.__listeners[eventType] || [];
                        this.__listeners[eventType].push(document._makeListener(options, cb));
                    };
                    document.removeEventListener = function(eventType, cb, capture) {
                        if (!this.__listeners || !this.__listeners[eventType]) return;
                        let wantCapture = (typeof capture === "boolean")
                            ? capture
                            : !!(capture && capture.capture === true);
                        this.__listeners[eventType] = this.__listeners[eventType].filter(
                            function(entry) {
                                return !(entry.callback === cb && entry.capture === wantCapture);
                            }
                        );
                    };

                    // document.activeElement (task 1.6 focus model): the focused
                    // element wrapper, or null when nothing is focused (browsers
                    // return body there; the body getter is plan task 5.15).
                    // Element focus()/blur() bindings are plan task 5.2.
                    Object.defineProperty(document, "activeElement", {
                        get() {
                            return document._wrapNode(document._activeElementRaw());
                        }
                    });

                    // document.readyState (plan task 1.9a): a getter property
                    // over the attach pipeline's state transitions --
                    // "loading" -> "interactive" (before inline scripts
                    // execute) -> "complete" (after DOMContentLoaded).
                    // Post-parse execution means scripts observe
                    // "interactive" (documented divergence).
                    Object.defineProperty(document, "readyState", {
                        get() { return document._readyStateRaw(); }
                    });

                    // document.write / document.writeln (plan task 1.9a):
                    // polyfill no-ops. The post-parse execution model cannot
                    // reproduce parser-inserted writes (the tree is already
                    // built), so the DOM stays unchanged; warned, not
                    // simulated.
                    document.write = function() {
                        console.warn("document.write ignored: parser-inserted writes are out of scope");
                    };
                    document.writeln = function() {
                        console.warn("document.writeln ignored: parser-inserted writes are out of scope");
                    };

                    // Scrolling (plan task 1.7): globals over the document
                    // scroll state. scrollTo/scrollBy take (x, y); x is ignored
                    // (horizontal scrolling is locked at 0 for v1, a documented
                    // limitation) and non-finite y is a no-op. The scroll event
                    // dispatches through the standard dispatcher with the arena
                    // root as target (the document endpoint), only when the
                    // offset actually changed -- clamped no-ops fire nothing,
                    // per-change with no coalescing (documented; coalescing is
                    // a 1.9-era concern). The event is not cancelable: the
                    // dispatcher flags are ignored, so preventDefault has no
                    // effect on it. Without a script runtime attached to the
                    // pipeline, engine-side scrolling fires no JS events
                    // (two-tier dispatch reality).
                    globalThis.scrollTo = function(x, y) {
                        if (document._scrollToRaw(Number(y))) document._dispatchScrollEvent();
                    };
                    globalThis.scrollBy = function(x, y) {
                        if (document._scrollByRaw(Number(y))) document._dispatchScrollEvent();
                    };
                    // The scroll bindings live on window === globalThis
                    // (plan task 1.8 defines `window` as an immutable alias
                    // of globalThis below).
                    Object.defineProperty(globalThis, "scrollY", {
                        get() { return document._scrollYRaw(); }
                    });
                    document._dispatchScrollEvent = function() {
                        let root = document._documentRootRaw();
                        if (!root) return;
                        let keyPair = root.__nodeKey;
                        document._dispatchEvent({
                            type: "scroll",
                            target: keyPair,
                            path: [keyPair],
                            key: null,
                            modifiers: { ctrl: false, alt: false, shift: false, meta: false },
                        });
                    };

                    document._dispatchEvent = function(descriptor) {
                        let target = document._forceWrapNode(descriptor.target);
                        if (!target) {
                            return { default_prevented: false, propagation_stopped: false };
                        }
                        let event = {
                            type: descriptor.type,
                            target: target,
                            currentTarget: target,
                            key: descriptor.key ? descriptor.key.key : undefined,
                            code: descriptor.key ? descriptor.key.code : undefined,
                            keyCode: descriptor.key ? descriptor.key.keyCode : undefined,
                            ctrlKey: descriptor.modifiers.ctrl,
                            altKey: descriptor.modifiers.alt,
                            shiftKey: descriptor.modifiers.shift,
                            metaKey: descriptor.modifiers.meta,
                            defaultPrevented: false,
                            preventDefault: function() { this.defaultPrevented = true; },
                            stopPropagation: function() { this.__propagationStopped = true; },
                        };

                        // path is target -> root (engine-computed); the root is
                        // the document endpoint whose listener store lives on
                        // the document object itself.
                        let path = descriptor.path;
                        let rootKeyPair = path[path.length - 1];
                        let rootMapKey = BigInt(rootKeyPair[0]) | (BigInt(rootKeyPair[1]) << 32n);

                        // Returns { store, node } for a path node: the listener
                        // store plus the object bound as this/currentTarget
                        // (the document object at the root endpoint, a wrapper
                        // elsewhere). Since the task-1.9a listener-lifetime
                        // fix, element stores live in document.__nodeListeners
                        // keyed by node identity, so a node with listeners is
                        // never skipped just because its page-side wrapper was
                        // collected: the store's existence triggers a
                        // force-wrap for currentTarget. Nodes without a store
                        // are skipped (no listeners can exist).
                        function listenerHolderFor(mapKey, pair) {
                            if (mapKey === rootMapKey) {
                                return { store: document.__listeners, node: document };
                            }
                            let store = document.__nodeListeners.get(mapKey);
                            if (!store) return null;
                            let wrapper = document._forceWrapNode(pair);
                            if (!wrapper) return null;
                            return { store: store, node: wrapper };
                        }

                        // Invokes one node's phase listeners over a snapshot of
                        // the live list: additions and removals made during this
                        // dispatch affect only later dispatches. At the target,
                        // capture and non-capture listeners fire in registration
                        // order; elsewhere the capture flag filters per phase.
                        // once entries are removed from the live store when
                        // reached. stopPropagation is observed between nodes and
                        // phases by the walk below; the current node's remaining
                        // listeners still run (stopImmediatePropagation is out
                        // of scope).
                        function invokeNode(pair, phase) {
                            let mapKey = BigInt(pair[0]) | (BigInt(pair[1]) << 32n);
                            let holder = listenerHolderFor(mapKey, pair);
                            if (!holder || !holder.store || !holder.store[event.type]) return;
                            let snapshot = holder.store[event.type].slice();
                            for (let entry of snapshot) {
                                if (phase === "capture" && !entry.capture) continue;
                                if (phase === "bubble" && entry.capture) continue;
                                if (entry.once) {
                                    let live = holder.store[event.type];
                                    let at = live.indexOf(entry);
                                    if (at !== -1) live.splice(at, 1);
                                    if (live.length === 0) {
                                        // Mirror removeEventListener's
                                        // delete-on-empty so once registries
                                        // do not linger on the node store.
                                        delete holder.store[event.type];
                                        if (holder.store !== document.__listeners
                                            && Object.keys(holder.store).length === 0) {
                                            document.__nodeListeners.delete(mapKey);
                                        }
                                    }
                                }
                                event.currentTarget = holder.node;
                                entry.callback.call(holder.node, event);
                            }
                        }

                        function done() {
                            return {
                                default_prevented: event.defaultPrevented,
                                propagation_stopped: !!event.__propagationStopped,
                            };
                        }

                        // Invokes one window phase (plan task 1.8) over a
                        // snapshot of the live window list: capture entries
                        // in the capture phase, non-capture entries in the
                        // bubble phase (the same flag filter as node phases;
                        // window-targeted dispatches use the target-phase
                        // helper below instead). currentTarget is the window
                        // (=== globalThis); once entries are removed from the
                        // live store when reached.
                        function invokeWindow(phase) {
                            let store = globalThis.__windowListeners;
                            if (!store || !store[event.type]) return;
                            let snapshot = store[event.type].slice();
                            for (let entry of snapshot) {
                                if (phase === "capture" && !entry.capture) continue;
                                if (phase === "bubble" && entry.capture) continue;
                                if (entry.once) {
                                    let live = store[event.type];
                                    let at = live.indexOf(entry);
                                    if (at !== -1) live.splice(at, 1);
                                }
                                event.currentTarget = globalThis;
                                entry.callback.call(globalThis, event);
                            }
                        }

                        // Capture: the window super-root listens first
                        // (plan task 1.8, uniform super-root rule: every
                        // dispatched node event reaches the window endpoints,
                        // before the node path in capture and after it in
                        // bubble), then root -> parent-of-target.
                        invokeWindow("capture");
                        if (event.__propagationStopped) return done();
                        for (let i = path.length - 1; i >= 1; i--) {
                            invokeNode(path[i], "capture");
                            if (event.__propagationStopped) return done();
                        }
                        // Target: all listeners in registration order.
                        invokeNode(path[0], "target");
                        if (event.__propagationStopped) return done();
                        // Bubble: parent-of-target -> root (document endpoint).
                        for (let i = 1; i < path.length; i++) {
                            invokeNode(path[i], "bubble");
                            if (event.__propagationStopped) return done();
                        }
                        // Bubble: the window super-root listens last (plan
                        // task 1.8). A root bubble stopPropagation above
                        // already returned, so a stopped walk never reaches
                        // the window endpoints.
                        invokeWindow("bubble");
                        return done();
                    };

                    // ---- window object (plan task 1.8) ----

                    // window is an immutable alias of globalThis: a getter
                    // property (non-configurable) that cannot be overwritten
                    // or deleted, matching browsers. The invariant
                    // window === globalThis holds; every existing global
                    // binding (document, scrollY, scrollTo, scrollBy,
                    // console, timers) is reachable as window.* with zero
                    // duplication.
                    Object.defineProperty(globalThis, "window", {
                        get: function() { return globalThis; }
                    });

                    // Window-level listener registry: pure JS, mirroring
                    // document.__listeners over a globalThis.__windowListeners
                    // store with the same {capture, once, passive} option
                    // semantics (registration never crosses the bridge).
                    // `passive` is stored for parity but is not enforced in v1;
                    // a passive keydown listener can currently cancel defaults.
                    window.addEventListener = function(eventType, cb, options) {
                        globalThis.__windowListeners = globalThis.__windowListeners || {};
                        globalThis.__windowListeners[eventType] =
                            globalThis.__windowListeners[eventType] || [];
                        globalThis.__windowListeners[eventType].push(
                            document._makeListener(options, cb)
                        );
                    };
                    window.removeEventListener = function(eventType, cb, capture) {
                        if (!globalThis.__windowListeners || !globalThis.__windowListeners[eventType]) return;
                        let wantCapture = (typeof capture === "boolean")
                            ? capture
                            : !!(capture && capture.capture === true);
                        globalThis.__windowListeners[eventType] =
                            globalThis.__windowListeners[eventType].filter(
                                function(entry) {
                                    return !(entry.callback === cb && entry.capture === wantCapture);
                                }
                            );
                    };

                    // Window-targeted dispatch entry (plan task 1.8): target
                    // = currentTarget = window; propagation is the window
                    // listener store only, with target-phase semantics
                    // (capture and non-capture listeners fire in registration
                    // order). Document-level listeners do not fire: the
                    // window's propagation path is just the window
                    // (spec-correct). The optional extraProps object is
                    // merged into the built event (undefined-tolerant) so
                    // hashchange can carry oldURL/newURL; the engine-side
                    // dispatch_window_event entry stays type-only.
                    document._dispatchWindowEvent = function(type, extraProps) {
                        let event = {
                            type: type,
                            target: globalThis,
                            currentTarget: globalThis,
                            key: undefined,
                            code: undefined,
                            keyCode: undefined,
                            ctrlKey: false,
                            altKey: false,
                            shiftKey: false,
                            metaKey: false,
                            defaultPrevented: false,
                            preventDefault: function() { this.defaultPrevented = true; },
                            stopPropagation: function() { this.__propagationStopped = true; },
                        };
                        if (extraProps !== undefined && extraProps !== null) {
                            for (let name in extraProps) event[name] = extraProps[name];
                        }
                        let store = globalThis.__windowListeners;
                        if (store && store[type]) {
                            let snapshot = store[type].slice();
                            for (let entry of snapshot) {
                                if (entry.once) {
                                    let live = store[type];
                                    let at = live.indexOf(entry);
                                    if (at !== -1) live.splice(at, 1);
                                }
                                event.currentTarget = globalThis;
                                entry.callback.call(globalThis, event);
                            }
                        }
                        return {
                            default_prevented: event.defaultPrevented,
                            propagation_stopped: !!event.__propagationStopped,
                        };
                    };

                    // Viewport getters (plan task 1.8): getter properties over
                    // the state-only natives reading Document::viewport() and
                    // the device pixel ratio field (default 1.0; the desktop
                    // shell's 2x raster scale is a rendering convenience, not
                    // a device property).
                    Object.defineProperty(globalThis, "innerWidth", {
                        get: function() { return document._innerWidthRaw(); }
                    });
                    Object.defineProperty(globalThis, "innerHeight", {
                        get: function() { return document._innerHeightRaw(); }
                    });
                    Object.defineProperty(globalThis, "devicePixelRatio", {
                        get: function() { return document._devicePixelRatioRaw(); }
                    });

                    // window.location (plan task 1.8): a read-only getter over
                    // a polyfill object; state stays engine-side through the
                    // _location*Raw natives. Browsers navigate on
                    // `window.location = url` (a legacy quirk); v1 assignment
                    // is a silent no-op (documented divergence; pages use
                    // location.href/assign). The hash getter returns the
                    // suffix including '#', "" when absent; the hash setter
                    // lets the native rewrite the hash part of the URL and
                    // dispatches a window-targeted hashchange with
                    // oldURL/newURL string properties only on change
                    // (identical sets fire nothing). Fragment
                    // scroll-to-element on hash set is deferred to plan task
                    // 1.15 (documented divergence).
                    var __location = {
                        get href() { return document._locationHrefRaw(); },
                        set href(value) { document._locationAssignRaw(String(value)); },
                        get hash() {
                            let url = document._locationHrefRaw();
                            let at = url.indexOf('#');
                            return at === -1 ? "" : url.slice(at);
                        },
                        set hash(value) {
                            let old = document._locationHrefRaw();
                            if (document._locationSetHashRaw(String(value))) {
                                document._dispatchWindowEvent('hashchange', {
                                    oldURL: old,
                                    newURL: document._locationHrefRaw(),
                                });
                            }
                        },
                        reload: function() { document._locationReloadRaw(); },
                        assign: function(url) { document._locationAssignRaw(String(url)); },
                    };
                    Object.defineProperty(globalThis, "location", {
                        get: function() { return __location; }
                    });
                    "#,
                ),
                "ctx.eval bootstrap",
            )?;

            let patch_func: rquickjs::Function = js_try(
                ctx.eval(
                    r#"
                    (function(proto) {
                        Object.defineProperty(proto, "parentNode", { get() { return document._wrapNode(this._parentNodeRaw()); } });
                        Object.defineProperty(proto, "firstChild", { get() { return document._wrapNode(this._firstChildRaw()); } });
                        Object.defineProperty(proto, "nextSibling", { get() { return document._wrapNode(this._nextSiblingRaw()); } });
                        Object.defineProperty(proto, "tagName", { get() { return this._tagNameRaw(); } });
                        proto.addEventListener = function(eventType, cb, options) {
                            let mapKey = BigInt(this.__nodeKey[0]) | (BigInt(this.__nodeKey[1]) << 32n);
                            let store = document.__nodeListeners.get(mapKey);
                            if (!store) {
                                store = {};
                                document.__nodeListeners.set(mapKey, store);
                            }
                            store[eventType] = store[eventType] || [];
                            store[eventType].push(document._makeListener(options, cb));
                        };
                        proto.removeEventListener = function(eventType, cb, capture) {
                            let mapKey = BigInt(this.__nodeKey[0]) | (BigInt(this.__nodeKey[1]) << 32n);
                            let store = document.__nodeListeners.get(mapKey);
                            if (!store || !store[eventType]) return;
                            let wantCapture = (typeof capture === "boolean")
                                ? capture
                                : !!(capture && capture.capture === true);
                            store[eventType] = store[eventType].filter(
                                function(entry) {
                                    return !(entry.callback === cb && entry.capture === wantCapture);
                                }
                            );
                            if (store[eventType].length === 0) {
                                delete store[eventType];
                                if (Object.keys(store).length === 0) {
                                    document.__nodeListeners.delete(mapKey);
                                }
                            }
                        };
                    })
                    "#,
                ),
                "ctx.eval prototype patch",
            )?;
            js_try(
                patch_func.call::<_, ()>((proto.clone(),)),
                "patch_func.call",
            )?;

            // --- setTimeout with Persistent<Function> storage ---
            let set_timeout_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let timer_id_counter = timer_id_counter.clone();
                    let pending_timers = pending_timers.clone();
                    let active_timers = active_timers.clone();
                    move |cb: Persistent<rquickjs::Function<'static>>, delay: i32| -> u32 {
                        // Enforce MAX_TIMERS limit to prevent timer queue exhaustion
                        if active_timers.borrow().len() >= MAX_TIMERS {
                            return 0; // Return 0 to indicate failure (like standard browsers)
                        }
                        let timer_id = timer_id_counter.get();
                        timer_id_counter.set(timer_id + 1);
                    
                        active_timers.borrow_mut().insert(timer_id);
                    
                        let delay_ms = delay.max(0) as u64;
                        let fire_at = Instant::now() + std::time::Duration::from_millis(delay_ms);
                    
                        pending_timers.borrow_mut().push(PendingTimer {
                            id: timer_id,
                            fire_at,
                            callback: cb,
                            is_interval: false,
                            delay_ms,
                        });
                    
                        timer_id
                    }
                }),
                "setTimeout",
            )?;

            let set_interval_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let timer_id_counter = timer_id_counter.clone();
                    let pending_timers = pending_timers.clone();
                    let active_timers = active_timers.clone();
                    move |cb: Persistent<rquickjs::Function<'static>>, delay: i32| -> u32 {
                        // Enforce MAX_TIMERS limit to prevent timer queue exhaustion
                        if active_timers.borrow().len() >= MAX_TIMERS {
                            return 0; // Return 0 to indicate failure (like standard browsers)
                        }
                        let timer_id = timer_id_counter.get();
                        timer_id_counter.set(timer_id + 1);
                    
                        active_timers.borrow_mut().insert(timer_id);
                    
                        let delay_ms = delay.max(0) as u64;
                        let fire_at = Instant::now() + std::time::Duration::from_millis(delay_ms);
                    
                        pending_timers.borrow_mut().push(PendingTimer {
                            id: timer_id,
                            fire_at,
                            callback: cb,
                            is_interval: true,
                            delay_ms,
                        });
                    
                        timer_id
                    }
                }),
                "setInterval",
            )?;

            let clear_timer_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let active_timers = active_timers.clone();
                    move |id: u32| {
                        active_timers.borrow_mut().remove(&id);
                    }
                }),
                "clearTimer",
            )?;

            js_try(
                globals.set("setTimeout", set_timeout_func),
                "globals setTimeout",
            )?;
            js_try(
                globals.set("setInterval", set_interval_func),
                "globals setInterval",
            )?;
            js_try(
                globals.set("clearTimeout", clear_timer_func.clone()),
                "globals clearTimeout",
            )?;
            js_try(
                globals.set("clearInterval", clear_timer_func),
                "globals clearInterval",
            )?;
            Ok(())
        })
    }

    /// Maximum number of pending JS jobs executed per `pump()` call.
    /// Prevents microtask starvation from infinite Promise chains.
    const MAX_JOBS_PER_PUMP: usize = 1024;

    /// Issues targeted resource requests for dynamic script candidates.
    ///
    /// The candidate FIFO is drained in insertion order. A candidate without
    /// an installed loader, or one whose type or source stopped being
    /// eligible, warns once and becomes terminal; it is never retried.
    fn drain_script_candidates(&self) {
        let candidates = {
            let mut doc = self.document.borrow_mut();
            doc.take_script_candidates()
        };
        if candidates.is_empty() {
            return;
        }
        let loader = self.resource_loader.clone();
        for node_id in candidates {
            let mut doc = self.document.borrow_mut();
            if !doc.script_state_is(node_id, crate::dom::ScriptState::Candidate) {
                continue;
            }
            if !doc.nodes.contains(node_id) {
                doc.forget_script(node_id);
                continue;
            }
            if !doc.script_type_is_eligible(node_id) {
                doc.mark_script_started(node_id);
                let (index, generation) = node_id.into_raw_parts();
                println!(
                    "[JS console.warn] dynamic <script> (node index:generation \
                     {index}:{generation}) skipped: not a supported JS MIME type"
                );
                continue;
            }
            let Some(loader) = loader.clone() else {
                doc.mark_script_started(node_id);
                let (index, generation) = node_id.into_raw_parts();
                println!(
                    "[JS console.warn] dynamic <script> (node index:generation \
                     {index}:{generation}) ignored: no resource loader attached"
                );
                continue;
            };
            if !doc.request_script_resource(node_id, loader.as_ref()) {
                doc.mark_script_started(node_id);
                let (index, generation) = node_id.into_raw_parts();
                println!(
                    "[JS console.warn] dynamic <script> (node index:generation \
                     {index}:{generation}) ignored: source is no longer eligible"
                );
            }
        }
    }

    /// Executes dynamic scripts whose resource completions have arrived.
    ///
    /// The ready FIFO is drained in completion order, which is the arrival
    /// order dynamic classic scripts use. The document borrow is dropped
    /// before every evaluation, and an execution failure is logged without
    /// stopping the drain.
    fn drain_ready_dynamic_scripts(&self) {
        let ready = {
            let mut doc = self.document.borrow_mut();
            doc.take_ready_dynamic_scripts()
        };
        for node_id in ready {
            let outcome: Result<String, String> = {
                let mut doc = self.document.borrow_mut();
                if !doc.script_state_is(node_id, crate::dom::ScriptState::Ready) {
                    continue;
                }
                if !doc.nodes.contains(node_id) {
                    doc.forget_script(node_id);
                    continue;
                }
                let result = if !doc.script_type_is_eligible(node_id) {
                    Err("not a supported JS MIME type".to_string())
                } else {
                    match doc.nodes.get(node_id) {
                        Some(crate::dom::Node::Element(data)) => match &data.resource {
                            Some(Ok(bytes)) => Ok(decode_script_bytes(bytes)),
                            Some(Err(error)) => Err(format!("resource load failed: {error}")),
                            None => Err("no stored resource bytes".to_string()),
                        },
                        None => Err("element was removed before execution".to_string()),
                        _ => Err("element is no longer a script element".to_string()),
                    }
                };
                doc.mark_script_started(node_id);
                result
            };
            match outcome {
                Ok(source) => {
                    if let Err(error) = self.execute_script(&source) {
                        println!("[JS console.error] uncaught error in dynamic script: {error}");
                    }
                }
                Err(reason) => {
                    let (index, generation) = node_id.into_raw_parts();
                    println!(
                        "[JS console.warn] dynamic <script> (node index:generation \
                         {index}:{generation}) skipped: {reason}"
                    );
                }
            }
        }
    }

    /// Pump the timer queue. Fires all expired timers whose delay has elapsed.
    /// Returns (number of timers fired, whether pending JS jobs remain).
    /// The host application should call this on each iteration of its event loop.
    pub fn pump(&self) -> (u32, bool) {
        self.drain_script_candidates();
        self.drain_ready_dynamic_scripts();
        let now = Instant::now();
        let mut expired = Vec::new();
        let mut rescheduled = Vec::new();
        {
            let mut timers = self.pending_timers.borrow_mut();
            let mut active = self.active_timers.borrow_mut();

            // Periodic compaction to prevent memory drift from cancelled timers
            if timers.len() > 128 {
                let mut v = std::mem::take(&mut *timers).into_vec();
                v.retain(|t| active.contains(&t.id));
                *timers = std::collections::BinaryHeap::from(v);
            }

            while let Some(top) = timers.peek() {
                if top.fire_at <= now {
                    let timer = timers.pop().unwrap();
                    if !active.contains(&timer.id) {
                        continue;
                    }

                    if !timer.is_interval {
                        active.remove(&timer.id);
                    }

                    expired.push(timer.callback.clone());

                    if timer.is_interval {
                        rescheduled.push(PendingTimer {
                            id: timer.id,
                            fire_at: now + std::time::Duration::from_millis(timer.delay_ms),
                            callback: timer.callback,
                            is_interval: true,
                            delay_ms: timer.delay_ms,
                        });
                    }
                } else {
                    break;
                }
            }
        }

        let count = expired.len() as u32;
        for persistent_cb in expired {
            self.last_start_time.set(Some(Instant::now()));
            self.context.with(|ctx| {
                if let Ok(func) = persistent_cb.restore(&ctx) {
                    let _: Result<(), _> = func.call::<(), ()>(());
                }
            });
            self.last_start_time.set(None);
        }

        // Re-queue intervals
        if !rescheduled.is_empty() {
            let mut timers = self.pending_timers.borrow_mut();
            for t in rescheduled {
                timers.push(t);
            }
        }

        // Only sweep every 60 ticks to avoid blocking the event loop
        let ticks = self.pump_ticks.get() + 1;
        self.pump_ticks.set(ticks);
        if ticks >= 60 {
            // Document batched GC handle cleanup
            self.document.borrow_mut().collect_garbage();
            self.pump_ticks.set(0);
        }

        self.last_start_time.set(Some(Instant::now()));
        let mut job_count = 0usize;
        let mut has_more = false;
        while let Ok(true) = self.runtime.execute_pending_job() {
            job_count += 1;
            if job_count >= Self::MAX_JOBS_PER_PUMP {
                has_more = true;
                break;
            }
        }
        self.last_start_time.set(None);

        (count, has_more)
    }

    /// Returns true if there are pending timers that haven't fired yet.
    pub fn has_pending_timers(&self) -> bool {
        let timers = self.pending_timers.borrow();
        !timers.is_empty()
    }

    /// Evaluates a JavaScript string. After successful [`JsEngine::try_new`], this is the
    /// primary API for running scripts; failures surface as [`JsEngineError::ScriptEval`].
    pub fn execute_script(&self, script: &str) -> Result<String, JsEngineError> {
        self.last_start_time.set(Some(Instant::now()));
        let res = self.context.with(|ctx| {
            let result = ctx
                .eval::<rquickjs::Value, _>(script)
                .map_err(|e| JsEngineError::ScriptEval(format!("{e:?}")))?;
            if let Ok(s) = result.get::<rquickjs::String>() {
                Ok(s.to_string().unwrap_or_else(|_| "Error formatting string".to_string()))
            } else if let Ok(i) = result.get::<i32>() {
                Ok(i.to_string())
            } else if let Ok(f) = result.get::<f64>() {
                Ok(f.to_string())
            } else if let Ok(b) = result.get::<bool>() {
                Ok(b.to_string())
            } else if result.is_undefined() {
                Ok("undefined".into())
            } else if result.is_null() {
                Ok("null".into())
            } else {
                Ok("[Object/Unsupported]".into())
            }
        });
        self.last_start_time.set(None);
        res
    }
}

#[cfg(test)]
mod tests {
    use super::{DispatchResult, JsEngine};
    use crate::dom::{Document, Node, NodeId};
    use crate::events::{Event, KeyData, Modifiers};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn find_element(doc: &Document, tag: &str) -> NodeId {
        doc.nodes
            .iter()
            .find_map(|(id, node)| match node {
                Node::Element(data) if &*data.tag_name == tag => Some(id),
                _ => None,
            })
            .unwrap_or_else(|| panic!("element <{tag}> not found"))
    }

    /// Reads a global set by a listener; keeps assertions in Rust.
    fn read_global(engine: &JsEngine, name: &str) -> String {
        engine
            .execute_script(&format!("String(globalThis.{name})"))
            .expect("read global")
    }

    fn key_data(key: &str) -> KeyData {
        KeyData {
            key: key.to_string(),
            code: key.to_string(),
            key_code: 0,
        }
    }

    fn focus_id(engine: &JsEngine, id: &str) -> NodeId {
        let node_id = {
            let doc = engine.document.borrow();
            *doc.id_map
                .get(id)
                .unwrap_or_else(|| panic!("missing id {id}"))
        };
        engine.document.borrow_mut().focus_node(node_id);
        node_id
    }

    /// Records every resource request without touching the document.
    #[derive(Default)]
    struct RecordingLoader {
        requests: RefCell<Vec<(String, crate::ResourceKind, crate::ResourceId)>>,
    }

    impl RecordingLoader {
        fn requests(&self) -> Vec<(String, crate::ResourceKind, crate::ResourceId)> {
            self.requests.borrow().clone()
        }

        fn script_urls(&self) -> Vec<String> {
            self.requests
                .borrow()
                .iter()
                .filter(|(_, kind, _)| *kind == crate::ResourceKind::Script)
                .map(|(url, _, _)| url.clone())
                .collect()
        }
    }

    impl crate::ResourceLoader for RecordingLoader {
        fn request(&self, url: &str, kind: crate::ResourceKind, id: crate::ResourceId) {
            self.requests
                .borrow_mut()
                .push((url.to_string(), kind, id));
        }
    }

    /// Completes the request recorded for one URL.
    fn deliver(
        loader: &RecordingLoader,
        document: &mut Document,
        url: &str,
        result: Result<Vec<u8>, crate::ResourceError>,
    ) {
        let id = loader
            .requests()
            .into_iter()
            .find(|(request_url, _, _)| request_url == url)
            .map(|(_, _, id)| id)
            .expect("recorded request");
        document.resource_ready(id, result);
    }

    /// Builds a document whose parser-inserted external script already has
    /// stored bytes, then attaches the runtime with the shared loader.
    fn attach_with_external(
        html: &str,
        url: &str,
        bytes: &[u8],
    ) -> (JsEngine, Rc<RecordingLoader>) {
        let mut document = crate::html::parse_html(html);
        let loader = Rc::new(RecordingLoader::default());
        document.discover_resources(loader.as_ref());
        deliver(&loader, &mut document, url, Ok(bytes.to_vec()));
        let loader_dyn: Rc<dyn crate::ResourceLoader> = loader.clone();
        let engine = JsEngine::attach(document, None, Some(loader_dyn)).expect("attach");
        (engine, loader)
    }

    fn find_script_with_src(document: &Document, src: &str) -> NodeId {
        document
            .nodes
            .iter()
            .find_map(|(id, node)| match node {
                Node::Element(data)
                    if &*data.tag_name == "script"
                        && data
                            .attributes
                            .iter()
                            .any(|(key, value)| key == "src" && value == src) =>
                {
                    Some(id)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("script with src {src} not found"))
    }

    #[test]
    fn dispatch_event_delivers_event_object_fields_and_force_wraps_target() {
        // The page registers only a document listener and never touches the
        // target node, so the dispatcher must force-wrap it for event.target.
        let doc = crate::html::parse_html("<body><p>target</p></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script(
                "document.addEventListener('click', function(e) {\
                    globalThis.__seen = [\
                        e.type,\
                        e.target.tagName,\
                        String(e.target === e.currentTarget),\
                        String(e.currentTarget === document),\
                        String(e.key), String(e.code), String(e.keyCode),\
                        String(e.ctrlKey), String(e.altKey),\
                        String(e.shiftKey), String(e.metaKey),\
                        String(e.defaultPrevented),\
                        typeof e.preventDefault, typeof e.stopPropagation\
                    ].join('|');\
                });",
            )
            .expect("register document listener");

        let p_id = {
            let doc = engine.document.borrow();
            find_element(&doc, "p")
        };
        let result = engine
            .dispatch_event(Event::new("click", p_id))
            .expect("dispatch");
        assert!(!result.default_prevented);
        assert!(!result.propagation_stopped);
        assert_eq!(
            read_global(&engine, "__seen"),
            "click|p|false|true|undefined|undefined|undefined|false|false|false|false|false|function|function"
        );
    }

    #[test]
    fn dispatch_event_surfaces_prevent_default_and_stop_propagation() {
        let doc = crate::html::parse_html("<body><p>target</p></body>");
        let p_id = {
            let doc_ref = &doc;
            find_element(doc_ref, "p")
        };
        let engine = JsEngine::try_new(doc).expect("try_new");

        // Neither flag: listener runs but sets nothing.
        engine
            .execute_script(
                "document.addEventListener('click', function(e) { globalThis.__ran = 'ran'; });",
            )
            .expect("register listener");
        let result = engine.dispatch_event(Event::new("click", p_id)).expect("dispatch");
        assert_eq!(read_global(&engine, "__ran"), "ran");
        assert_eq!(result, DispatchResult::default());

        // preventDefault is observable engine-side after the walk.
        engine
            .execute_script(
                "document.addEventListener('cancel', function(e) { e.preventDefault(); });",
            )
            .expect("register listener");
        let result = engine.dispatch_event(Event::new("cancel", p_id)).expect("dispatch");
        assert!(result.default_prevented);
        assert!(!result.propagation_stopped);

        // stopPropagation skips the document-level phase but is still surfaced.
        engine
            .execute_script(
                "document.addEventListener('stop', function(e) { globalThis.__docFired = 'no'; e.stopPropagation(); });\
                 document.addEventListener('stop', function(e) { globalThis.__docFired = 'yes'; });\
                 var __stopTarget = document.querySelector('p');\
                 __stopTarget.addEventListener('stop', function(e) { globalThis.__targetFired = 'yes'; e.stopPropagation(); });",
            )
            .expect("register listeners");
        engine
            .execute_script("globalThis.__docFired = 'unset'; globalThis.__targetFired = 'unset';")
            .expect("reset flags");
        let result = engine.dispatch_event(Event::new("stop", p_id)).expect("dispatch");
        assert!(result.propagation_stopped);
        assert!(!result.default_prevented);
        assert_eq!(read_global(&engine, "__targetFired"), "yes");
        assert_eq!(read_global(&engine, "__docFired"), "unset");
    }

    #[test]
    fn dispatch_click_resolves_target_through_hit_test_and_ignores_misses() {
        let mut doc = crate::html::parse_html(
            "<html><body><div id=\"a\"><p id=\"b\">hit</p></div></body></html>",
        );
        let stylesheet = crate::css::StyleSheet::default();
        crate::css::compute_styles(&mut doc, &stylesheet);
        let mut fonts = cosmic_text::FontSystem::new();
        let mut buffers = std::collections::HashMap::new();
        crate::layout::compute_layout(&mut doc, 240.0, 320.0, &mut fonts, &mut buffers);
        let engine = JsEngine::try_new(doc).expect("try_new");

        // Box center of the paragraph, read from the computed layout.
        let (cx, cy) = {
            let doc = engine.document.borrow();
            let p_id = *doc.id_map.get("b").expect("p id");
            let p_taffy = match doc.nodes.get(p_id) {
                Some(Node::Element(data)) => data.taffy_node.expect("p taffy node"),
                _ => panic!("p is not an element"),
            };
            let layout = doc.taffy_tree.layout(p_taffy).expect("p layout");
            (
                layout.location.x + layout.size.width / 2.0,
                layout.location.y + layout.size.height / 2.0,
            )
        };

        engine
            .execute_script(
                "var __b = document.getElementById('b');\
                 __b.addEventListener('click', function(e) {\
                    globalThis.__hit = String(e.target === __b) + '|' + e.target.tagName + '|' + String(e.currentTarget === __b);\
                 });\
                 document.addEventListener('click', function(e) {\
                    globalThis.__docTarget = e.target.tagName;\
                 });",
            )
            .expect("register listeners");

        let result = engine.dispatch_click(cx, cy).expect("dispatch click");
        assert!(!result.default_prevented);
        assert!(!result.propagation_stopped);
        assert_eq!(read_global(&engine, "__hit"), "true|p|true");
        assert_eq!(read_global(&engine, "__docTarget"), "p");

        // A miss dispatches nothing: no listeners run, both flags stay unset.
        let result = engine.dispatch_click(10000.0, 10000.0).expect("dispatch miss");
        assert_eq!(result, DispatchResult::default());
        assert_eq!(read_global(&engine, "__docTarget"), "p");
    }

    // ---- Scrolling bindings (plan task 1.7) ----

    /// A tall document (its spacer carries text; empty elements collapse in
    /// the current layout), styled and laid out before the engine takes it.
    fn scroll_engine() -> JsEngine {
        let mut doc = crate::html::parse_html(
            "<html><body><div style=\"height:500px\">spacer</div></body></html>",
        );
        let stylesheet = doc.stylesheet.clone();
        crate::css::compute_styles(&mut doc, &stylesheet);
        let mut fonts = cosmic_text::FontSystem::new();
        let mut buffers = std::collections::HashMap::new();
        crate::layout::compute_layout(&mut doc, 240.0, 320.0, &mut fonts, &mut buffers);
        JsEngine::try_new(doc).expect("try_new")
    }

    #[test]
    fn scroll_y_is_a_getter_property_over_document_state() {
        let engine = scroll_engine();

        // scrollY reads the live document state.
        assert_eq!(read_global(&engine, "scrollY"), "0");
        {
            let mut doc = engine.document.borrow_mut();
            doc.scroll_by(120.0);
        }
        assert_eq!(read_global(&engine, "scrollY"), "120");

        // It is a getter property (spec-shaped), not a plain data field: the
        // descriptor exposes a getter and no setter, and assigning (strict
        // mode throws, sloppy mode ignores) never overwrites the live state.
        engine
            .execute_script(
                "let d = Object.getOwnPropertyDescriptor(globalThis, 'scrollY');\
                 globalThis.__shape = String(typeof d.get) + '|' + String(d.set === undefined);\
                 try { globalThis.scrollY = 5; } catch (e) {}",
            )
            .expect("descriptor probe");
        assert_eq!(read_global(&engine, "__shape"), "function|true");
        assert_eq!(read_global(&engine, "scrollY"), "120");
    }

    #[test]
    fn scroll_to_and_scroll_by_clamp_like_the_document_state() {
        let engine = scroll_engine();
        let max = {
            let doc = engine.document.borrow();
            doc.max_scroll_y()
        };
        assert!(max > 0.0, "the fixture must be scrollable");

        engine.execute_script("scrollTo(99, 100.0);").expect("scrollTo");
        assert_eq!(read_global(&engine, "scrollY"), "100");
        engine.execute_script("scrollBy(7, -30.0);").expect("scrollBy");
        assert_eq!(read_global(&engine, "scrollY"), "70");

        // Overshoot clamps at both ends.
        engine.execute_script("scrollTo(0, 1e9);").expect("scrollTo bottom");
        assert_eq!(read_global(&engine, "scrollY"), format!("{max}"));
        engine.execute_script("scrollBy(0, -1e9);").expect("scrollBy top");
        assert_eq!(read_global(&engine, "scrollY"), "0");

        // x is ignored (horizontal locked at 0 for v1).
        engine.execute_script("scrollTo(500, 10.0);").expect("scrollTo with x");
        assert_eq!(read_global(&engine, "scrollY"), "10");
    }

    #[test]
    fn scroll_event_reaches_document_listeners_on_change_only() {
        let engine = scroll_engine();

        engine
            .execute_script(
                "globalThis.__fires = 0;\
                 globalThis.__last = '';\
                 document.addEventListener('scroll', function(e) {\
                    globalThis.__fires += 1;\
                    globalThis.__last = e.type + '|' + String(e.target === \
                        document._wrapNode(document._documentRootRaw())) + '|'\
                        + String(e.currentTarget === document) + '|'\
                        + String(e.defaultPrevented === false);\
                 });",
            )
            .expect("register listener");

        // An in-range change fires exactly one event per call (no coalescing).
        engine.execute_script("scrollBy(0, 40.0);").expect("scrollBy");
        assert_eq!(read_global(&engine, "__fires"), "1");
        assert_eq!(
            read_global(&engine, "__last"),
            "scroll|true|true|true",
            "type | target is the arena-root wrapper | currentTarget is document | not default-prevented"
        );

        // A clamp that changes the offset is still a change (40 -> 0): fires.
        engine.execute_script("scrollBy(0, -100.0);").expect("clamped scrollBy");
        assert_eq!(read_global(&engine, "__fires"), "2");

        // Clamped no-ops (already at the top, or already at the bottom) and
        // non-finite requests fire nothing.
        engine.execute_script("scrollBy(0, -100.0);").expect("no-op at top");
        engine.execute_script("scrollTo(0, 1e9);").expect("clamp to bottom");
        assert_eq!(read_global(&engine, "__fires"), "3");
        engine.execute_script("scrollTo(0, 1e9);").expect("same-value scrollTo");
        engine.execute_script("scrollTo(0, undefined);").expect("non-finite y");
        engine.execute_script("scrollBy(0, 1e9);").expect("no-op at bottom");
        assert_eq!(read_global(&engine, "__fires"), "3");
    }

    #[test]
    fn scroll_event_is_not_cancelable() {
        let engine = scroll_engine();

        engine
            .execute_script(
                "globalThis.__prevented = 'unset';\
                 document.addEventListener('scroll', function(e) {\
                    e.preventDefault();\
                    globalThis.__prevented = String(e.defaultPrevented);\
                 });",
            )
            .expect("register listener");
        engine.execute_script("scrollBy(0, 10.0);").expect("scrollBy");
        // The listener observes its own preventDefault flag (the polyfill's
        // event object), but the scroll offset still moved: preventDefault
        // has no effect on the scroll event.
        assert_eq!(read_global(&engine, "__prevented"), "true");
        let scroll_y = {
            let doc = engine.document.borrow();
            doc.scroll_y()
        };
        assert_eq!(scroll_y, 10.0);
    }

    #[test]
    fn keyboard_event_dispatch_carries_key_fields_and_modifiers() {
        let doc = crate::html::parse_html("<body><p>target</p></body>");
        let p_id = find_element(&doc, "p");
        let engine = JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script(
                "document.addEventListener('keydown', function(e) {\
                    globalThis.__key = [\
                        e.type, e.key, e.code, String(e.keyCode),\
                        String(e.ctrlKey), String(e.altKey),\
                        String(e.shiftKey), String(e.metaKey),\
                        e.target.tagName\
                    ].join('|');\
                });",
            )
            .expect("register listener");

        let event = Event::keyboard(
            KeyData {
                key: "A".to_string(),
                code: "KeyA".to_string(),
                key_code: 65,
            },
            Modifiers {
                ctrl: true,
                shift: true,
                ..Modifiers::default()
            },
            p_id,
        );
        let result = engine.dispatch_event(event).expect("dispatch key event");
        assert!(!result.default_prevented);
        assert!(!result.propagation_stopped);
        assert_eq!(
            read_global(&engine, "__key"),
            "keydown|A|KeyA|65|true|false|true|false|p"
        );
    }

    #[test]
    fn keyboard_dispatch_bubbles_from_focused_input_to_window() {
        let doc =
            crate::html::parse_html("<body><div id=\"wrap\"><input id=\"field\"></div></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        focus_id(&engine, "field");
        engine
            .execute_script(
                "globalThis.__order = [];\
                 var field = document.getElementById('field');\
                 field.addEventListener('keydown', function(e) {\
                     globalThis.__order.push('field');\
                     globalThis.__key = [e.type, e.key, e.code, String(e.keyCode),\
                         String(e.ctrlKey), String(e.altKey), String(e.shiftKey),\
                         String(e.metaKey), String(e.target === field)].join('|');\
                 });\
                 document.getElementById('wrap').addEventListener('keydown', function() {\
                     globalThis.__order.push('wrap');\
                 });\
                 document.addEventListener('keydown', function() {\
                     globalThis.__order.push('document');\
                 });\
                 window.addEventListener('keydown', function() {\
                     globalThis.__order.push('window');\
                 });",
            )
            .expect("register keyboard listeners");

        let result = engine
            .dispatch_keyboard(
                KeyData {
                    key: "A".to_string(),
                    code: "KeyA".to_string(),
                    key_code: 65,
                },
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Modifiers::default()
                },
            )
            .expect("dispatch keyboard");
        assert!(!result.default_prevented);
        assert_eq!(
            read_global(&engine, "__order"),
            "field,wrap,document,window"
        );
        assert_eq!(
            read_global(&engine, "__key"),
            "keydown|A|KeyA|65|true|false|true|false|true"
        );
    }

    #[test]
    fn prevented_keydown_skips_insertion_but_still_dispatches_keyup() {
        let doc = crate::html::parse_html("<body><input id=\"field\"></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        let field = focus_id(&engine, "field");
        engine
            .execute_script(
                "globalThis.__events = [];\
                 var field = document.getElementById('field');\
                 field.addEventListener('keydown', function(e) {\
                     globalThis.__events.push('down:' + e.key + ':' + e.code);\
                     e.preventDefault();\
                 });\
                 field.addEventListener('keyup', function(e) {\
                     globalThis.__events.push('up:' + e.key + ':' + e.code);\
                 });",
            )
            .expect("register keyboard listeners");

        let result = engine
            .dispatch_keyboard(
                KeyData {
                    key: "a".to_string(),
                    code: "KeyA".to_string(),
                    key_code: 65,
                },
                Modifiers::default(),
            )
            .expect("dispatch keyboard");
        assert!(result.default_prevented);
        assert_eq!(read_global(&engine, "__events"), "down:a:KeyA,up:a:KeyA");
        assert!(engine.document.borrow().input_value(field).is_none());
    }

    #[test]
    fn keyup_listener_error_does_not_discard_keydown_prevention() {
        let doc = crate::html::parse_html("<body><input id=\"field\"></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        focus_id(&engine, "field");
        engine
            .execute_script(
                "document.getElementById('field').addEventListener('keydown', function(e) {\
                     e.preventDefault();\
                 });\
                 document.getElementById('field').addEventListener('keyup', function() {\
                     throw new Error('keyup failed');\
                 });",
            )
            .expect("register keyboard listeners");

        let result = engine
            .dispatch_keyboard(key_data("ArrowDown"), Modifiers::default())
            .expect("keyup errors are reported without replacing the keydown result");
        assert!(result.default_prevented);
    }

    #[test]
    fn tab_keyup_targets_the_newly_focused_element() {
        let doc = crate::html::parse_html(
            "<body><input id=\"first\"><button id=\"second\">next</button></body>",
        );
        let engine = JsEngine::try_new(doc).expect("try_new");
        focus_id(&engine, "first");
        engine
            .execute_script(
                "globalThis.__keyups = [];\
                 document.getElementById('first').addEventListener('keyup', function() {\
                     globalThis.__keyups.push('first');\
                 });\
                 document.getElementById('second').addEventListener('keyup', function() {\
                     globalThis.__keyups.push('second');\
                 });",
            )
            .expect("register keyup listeners");

        engine
            .dispatch_keyboard(key_data("Tab"), Modifiers::default())
            .expect("dispatch Tab");
        assert_eq!(read_global(&engine, "__keyups"), "second");
        assert_eq!(
            engine.document.borrow().active_element,
            Some(
                *engine
                    .document
                    .borrow()
                    .id_map
                    .get("second")
                    .expect("second")
            )
        );
    }

    #[test]
    fn throwing_keydown_listener_is_fail_open_and_default_action_still_runs() {
        let doc = crate::html::parse_html("<body><input id=\"field\"></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        let field = focus_id(&engine, "field");
        engine
            .execute_script(
                "document.addEventListener('keydown', function() {\
                     throw new Error('listener failed');\
                 });",
            )
            .expect("register throwing listener");

        let result = engine.dispatch_keyboard(key_data("a"), Modifiers::default());
        assert!(result.is_err(), "the listener error must reach the caller");
        let doc = engine.document.borrow();
        let value = doc.input_value(field).expect("default action ran");
        assert_eq!(value.value, "a");
        assert!(value.dirty);
        assert_eq!(doc.pending_input_change(), Some(field));
    }

    #[test]
    fn keydown_listener_can_remove_the_focused_input_before_default_action() {
        let doc = crate::html::parse_html("<body><input id=\"field\"></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        focus_id(&engine, "field");
        engine
            .execute_script(
                "document.addEventListener('keydown', function() {\
                     var field = document.getElementById('field');\
                     field.parentNode.removeChild(field);\
                 });",
            )
            .expect("register removing listener");

        engine
            .dispatch_keyboard(key_data("a"), Modifiers::default())
            .expect("dispatch keyboard");
        let doc = engine.document.borrow();
        assert_eq!(doc.active_element, None);
        assert_eq!(doc.input_value_count(), 0);
        assert_eq!(doc.pending_input_change(), None);
    }

    #[test]
    fn committed_text_chunk_reuses_the_live_input_write_unit() {
        let doc = crate::html::parse_html("<body><input id=\"field\"></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        let field = focus_id(&engine, "field");
        let edit = engine
            .document
            .borrow_mut()
            .append_input_text(field, "ab");
        assert_eq!(edit, crate::dom::InputEdit::Input(field));
        let doc = engine.document.borrow();
        let value = doc.input_value(field).expect("live value");
        assert_eq!(value.value, "ab");
        assert!(value.dirty);
        assert_eq!(doc.pending_input_change(), Some(field));
    }

    #[test]
    fn typing_appends_seed_and_backspace_is_char_safe() {
        let doc = crate::html::parse_html("<body><input id=\"field\" value=\"é\"></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        let field = focus_id(&engine, "field");
        engine
            .execute_script(
                "globalThis.__inputs = 0;\
                 document.getElementById('field').addEventListener('input', function() {\
                     globalThis.__inputs += 1;\
                 });",
            )
            .expect("register input listener");

        engine
            .dispatch_keyboard(key_data("ü"), Modifiers::default())
            .expect("type non-ASCII character");
        engine
            .dispatch_keyboard(key_data("Backspace"), Modifiers::default())
            .expect("backspace");
        engine
            .dispatch_keyboard(key_data("Backspace"), Modifiers::default())
            .expect("backspace");
        engine
            .dispatch_keyboard(key_data("Backspace"), Modifiers::default())
            .expect("no-op backspace");
        engine
            .dispatch_keyboard(key_data("Delete"), Modifiers::default())
            .expect("delete");

        assert_eq!(read_global(&engine, "__inputs"), "3");
        let doc = engine.document.borrow();
        let value = doc.input_value(field).expect("live value");
        assert_eq!(value.value, "");
        assert!(value.dirty);
        let attribute = match doc.nodes.get(field) {
            Some(Node::Element(data)) => data
                .attributes
                .iter()
                .find(|(key, _)| key == "value")
                .map(|(_, value)| value.as_str()),
            _ => None,
        };
        assert_eq!(
            attribute,
            Some("é"),
            "typing must not mutate the value attribute"
        );
    }

    #[test]
    fn value_only_edits_do_not_mark_the_document_dirty() {
        let doc = crate::html::parse_html("<body><input id=\"field\"></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        focus_id(&engine, "field");
        engine.document.borrow_mut().dirty = false;

        engine
            .dispatch_keyboard(key_data("a"), Modifiers::default())
            .expect("type value");
        assert!(
            !engine.document.borrow().dirty,
            "the value is not rendered until task 5.1"
        );

        engine
            .execute_script(
                "document.getElementById('field').addEventListener('input', function() {\
                     this.setAttribute('data-counted', 'yes');\
                 });",
            )
            .expect("register mutating listener");
        engine
            .dispatch_keyboard(key_data("b"), Modifiers::default())
            .expect("type value with listener");
        assert!(
            engine.document.borrow().dirty,
            "a listener mutation still marks the document dirty"
        );
    }

    #[test]
    fn enter_commits_one_change_event() {
        let doc = crate::html::parse_html("<body><input id=\"field\"></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        focus_id(&engine, "field");
        engine
            .execute_script(
                "globalThis.__inputs = 0; globalThis.__changes = 0;\
                 globalThis.__change = '';\
                 var field = document.getElementById('field');\
                 field.addEventListener('input', function() { globalThis.__inputs += 1; });\
                 field.addEventListener('change', function(e) {\
                     globalThis.__changes += 1;\
                     globalThis.__change = [String(e.target === field),\
                         String(e.key), String(e.ctrlKey)].join('|');\
                 });",
            )
            .expect("register input and change listeners");

        engine
            .dispatch_keyboard(key_data("a"), Modifiers::default())
            .expect("type value");
        engine
            .dispatch_keyboard(key_data("Enter"), Modifiers::default())
            .expect("commit with Enter");
        engine
            .dispatch_keyboard(key_data("Enter"), Modifiers::default())
            .expect("commit again");

        assert_eq!(read_global(&engine, "__inputs"), "1");
        assert_eq!(read_global(&engine, "__changes"), "1");
        assert_eq!(read_global(&engine, "__change"), "true|undefined|false");
        let doc = engine.document.borrow();
        assert_eq!(doc.pending_input_change(), None);
        assert!(
            !doc.input_value(*doc.id_map.get("field").expect("field"))
                .expect("live value")
                .dirty
        );
    }

    #[test]
    fn tab_commits_change_before_moving_focus() {
        let doc = crate::html::parse_html(
            "<body><input id=\"field\"><button id=\"next\">next</button></body>",
        );
        let engine = JsEngine::try_new(doc).expect("try_new");
        focus_id(&engine, "field");
        engine
            .execute_script(
                "globalThis.__activeDuringChange = 'unset';\
                 document.addEventListener('change', function() {\
                     var field = document.getElementById('field');\
                     globalThis.__activeDuringChange = String(document.activeElement === field);\
                 });",
            )
            .expect("register change listener");

        engine
            .dispatch_keyboard(key_data("a"), Modifiers::default())
            .expect("type value");
        engine
            .dispatch_keyboard(key_data("Tab"), Modifiers::default())
            .expect("Tab away");

        assert_eq!(read_global(&engine, "__activeDuringChange"), "true");
        assert_eq!(
            engine.document.borrow().active_element,
            Some(*engine.document.borrow().id_map.get("next").expect("next"))
        );
    }

    #[test]
    fn flush_input_change_commits_only_the_pending_input() {
        let doc = crate::html::parse_html("<body><input id=\"first\"><input id=\"second\"></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script(
                "globalThis.__changes = [];\
                 document.addEventListener('change', function(e) {\
                     globalThis.__changes.push(e.target.getAttribute('id'));\
                 });",
            )
            .expect("register change listener");

        focus_id(&engine, "first");
        engine
            .dispatch_keyboard(key_data("a"), Modifiers::default())
            .expect("type first");
        engine.document.borrow_mut().blur();
        assert!(engine.flush_input_change());
        assert!(!engine.flush_input_change());

        focus_id(&engine, "second");
        engine
            .dispatch_keyboard(key_data("b"), Modifiers::default())
            .expect("type second");
        assert!(engine.flush_input_change());
        assert!(!engine.flush_input_change());

        assert_eq!(read_global(&engine, "__changes"), "first,second");
    }

    #[test]
    fn modifier_chords_and_ineligible_targets_do_not_type() {
        let doc = crate::html::parse_html(
            "<body><input id=\"text\" type=\"TEXT\" maxlength=\"2\">\
             <input id=\"password\" type=\"password\">\
             <input id=\"checkbox\" type=\"checkbox\">\
             <input id=\"disabled\" disabled>\
             <input id=\"readonly\" readonly>\
             <input id=\"number\" type=\"number\">\
             <a id=\"link\" href=\"#\">link</a></body>",
        );
        let engine = JsEngine::try_new(doc).expect("try_new");
        let text = focus_id(&engine, "text");

        for modifiers in [
            Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
            Modifiers {
                alt: true,
                ..Modifiers::default()
            },
            Modifiers {
                meta: true,
                ..Modifiers::default()
            },
        ] {
            engine
                .dispatch_keyboard(key_data("a"), modifiers)
                .expect("dispatch modifier chord");
        }
        assert!(engine.document.borrow().input_value(text).is_none());

        engine
            .dispatch_keyboard(
                key_data("a"),
                Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
            )
            .expect("type shifted text");
        engine
            .dispatch_keyboard(key_data("b"), Modifiers::default())
            .expect("type second character");
        engine
            .dispatch_keyboard(key_data("c"), Modifiers::default())
            .expect("type beyond maxlength");
        assert_eq!(
            engine
                .document
                .borrow()
                .input_value(text)
                .expect("text value")
                .value,
            "abc",
            "maxlength is deliberately unenforced in task 1.10"
        );

        for id in ["checkbox", "disabled", "readonly", "number", "link"] {
            focus_id(&engine, id);
            engine
                .dispatch_keyboard(key_data("x"), Modifiers::default())
                .expect("dispatch to ineligible target");
        }
        let password = focus_id(&engine, "password");
        engine
            .dispatch_keyboard(key_data("x"), Modifiers::default())
            .expect("type password");
        assert_eq!(
            engine
                .document
                .borrow()
                .input_value(password)
                .expect("password value")
                .value,
            "x"
        );
        assert_eq!(engine.document.borrow().input_value_count(), 2);
    }

    #[test]
    fn input_value_cap_drops_the_insertion() {
        let seed = "a".repeat(crate::dom::MAX_INPUT_VALUE_BYTES * 2);
        let doc = crate::html::parse_html(&format!(
            "<body><input id=\"field\" value=\"{seed}\"></body>"
        ));
        let engine = JsEngine::try_new(doc).expect("try_new");
        let field = focus_id(&engine, "field");
        engine
            .execute_script(
                "globalThis.__inputs = 0;\
                 document.getElementById('field').addEventListener('input', function() {\
                     globalThis.__inputs += 1;\
                 });\
                 globalThis.__pageWarnCalled = false;\
                 globalThis.console.warn = function() {\
                     globalThis.__pageWarnCalled = true;\
                     throw new Error('page warning override must not run');\
                 };",
            )
            .expect("register input listener");

        engine
            .dispatch_keyboard(key_data("b"), Modifiers::default())
            .expect("dispatch over-cap insertion");
        assert_eq!(read_global(&engine, "__inputs"), "0");
        assert_eq!(read_global(&engine, "__pageWarnCalled"), "false");
        let doc = engine.document.borrow();
        let value = doc.input_value(field).expect("seeded value");
        assert_eq!(value.value.len(), crate::dom::MAX_INPUT_VALUE_BYTES);
        assert!(value.value.capacity() <= crate::dom::MAX_INPUT_VALUE_BYTES);
        assert!(!value.dirty);
    }

    #[test]
    fn removed_input_value_is_pruned_by_the_gc_sweep() {
        let doc = crate::html::parse_html("<body><input id=\"field\"></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        let field = focus_id(&engine, "field");
        engine
            .document
            .borrow_mut()
            .edit_input_value(field, &key_data("a"));
        {
            let mut doc = engine.document.borrow_mut();
            let parent = doc.parent_of(field).expect("input parent");
            doc.remove_child(parent, field);
        }
        {
            let doc = engine.document.borrow();
            assert_eq!(doc.input_value_count(), 1);
            assert_eq!(doc.pending_input_change(), None);
        }
        for _ in 0..60 {
            engine.pump();
        }
        assert_eq!(engine.document.borrow().input_value_count(), 0);
    }

    #[test]
    fn dispatch_target_with_freed_node_id_reports_unset_flags() {
        let doc = crate::html::parse_html("<body><p>target</p></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script(
                "document.addEventListener('click', function(e) { globalThis.__ran = 'yes'; });",
            )
            .expect("register listener");
        // A stale generational id (freshly constructed) never resolves to a
        // wrapper; the walk is skipped and both flags stay unset.
        let stale = NodeId::from_raw_parts(9999, 9999);
        let result = engine.dispatch_event(Event::new("click", stale)).expect("dispatch");
        assert_eq!(result, DispatchResult::default());
        assert_eq!(read_global(&engine, "__ran"), "undefined");
    }

    #[test]
    fn propagation_path_is_target_then_ancestors_to_root() {
        // Engine-side path composition with no JS involved: O(1) parent
        // pointer walks from the target to the arena root.
        let doc = crate::html::parse_html("<body><div id=\"wrap\"><p id=\"deep\">x</p></div></body>");
        let p_id = *doc.id_map.get("deep").expect("p id");
        let path = doc.propagation_path(p_id);
        assert_eq!(path.first().copied(), Some(p_id));
        assert_eq!(path.last().copied(), Some(doc.root_id));

        // The path is the exact parent chain: p -> div -> body -> html -> root.
        let mut expected = Vec::new();
        let mut current = Some(p_id);
        while let Some(id) = current {
            expected.push(id);
            current = doc.parent_of(id);
        }
        assert_eq!(path, expected);
        assert_eq!(path.len(), 5, "p, div, body, html, root");
        let div_id = *doc.id_map.get("wrap").expect("div id");
        assert_eq!(path[1], div_id);

        // The root itself is a one-entry path ending at itself.
        let root_path = doc.propagation_path(doc.root_id);
        assert_eq!(root_path, vec![doc.root_id]);
    }

    #[test]
    fn phased_dispatch_walks_capture_target_bubble_in_order() {
        let doc = crate::html::parse_html("<body><div id=\"wrap\"><p id=\"deep\">x</p></div></body>");
        let p_id = *doc.id_map.get("deep").expect("p id");
        let engine = JsEngine::try_new(doc).expect("try_new");

        // Only div and p are wrapped (getElementById); body and html stay
        // unwrapped, proving unwrapped path nodes neither break the walk nor
        // need wrappers. The document endpoint uses document.__listeners.
        engine
            .execute_script(
                "globalThis.__order = [];\
                 function push(label) { return function(e) { globalThis.__order.push(label); }; }\
                 document.addEventListener('go', push('docC'), { capture: true });\
                 document.addEventListener('go', push('docB'));\
                 var div = document.getElementById('wrap');\
                 div.addEventListener('go', push('divC'), { capture: true });\
                 div.addEventListener('go', push('divB'));\
                 var p = document.getElementById('deep');\
                 p.addEventListener('go', push('pC'), { capture: true });\
                 p.addEventListener('go', push('pT1'));\
                 p.addEventListener('go', push('pT2'));",
            )
            .expect("register listeners");

        let result = engine
            .dispatch_event(Event::new("go", p_id))
            .expect("dispatch");
        assert!(!result.default_prevented);
        assert!(!result.propagation_stopped);
        assert_eq!(
            read_global(&engine, "__order"),
            "docC,divC,pC,pT1,pT2,divB,docB"
        );

        // An ancestor listener always reads the (force-wrapped) target.
        engine
            .execute_script(
                "globalThis.__tgt = 'unset';\
                 document.addEventListener('probe', function(e) {\
                    globalThis.__tgt = (e.target === p ? 'p-wrapper' : 'other') + '|' + e.target.tagName + '|' + String(e.currentTarget === document);\
                 });",
            )
            .expect("register probe");
        engine.dispatch_event(Event::new("probe", p_id)).expect("dispatch probe");
        assert_eq!(read_global(&engine, "__tgt"), "p-wrapper|p|true");
    }

    #[test]
    fn listener_options_capture_once_passive_and_exact_match_removal() {
        let doc = crate::html::parse_html("<body><p id=\"x\">x</p></body>");
        let p_id = *doc.id_map.get("x").expect("p id");
        let engine = JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script(
                "globalThis.__log = [];\
                 var p = document.getElementById('x');\
                 p.addEventListener('ping', function() { globalThis.__log.push('once'); }, { once: true });\
                 p.addEventListener('ping', function() { globalThis.__log.push('stay'); });\
                 document.addEventListener('ping', function() { globalThis.__log.push('docOnce'); }, { once: true });",
            )
            .expect("register listeners");

        engine.dispatch_event(Event::new("ping", p_id)).expect("dispatch 1");
        assert_eq!(read_global(&engine, "__log"), "once,stay,docOnce");
        engine.dispatch_event(Event::new("ping", p_id)).expect("dispatch 2");
        assert_eq!(read_global(&engine, "__log"), "once,stay,docOnce,stay");

        // passive is accepted and stored but not enforced in v1; a passive
        // capture listener still runs in the capture phase.
        engine
            .execute_script(
                "globalThis.__log = [];\
                 p.addEventListener('act', function() { globalThis.__log.push('passive-bubble'); }, { passive: true });\
                 document.addEventListener('act', function() { globalThis.__log.push('passive-capture'); }, { passive: true, capture: true });",
            )
            .expect("register passive listeners");
        engine.dispatch_event(Event::new("act", p_id)).expect("dispatch act");
        assert_eq!(read_global(&engine, "__log"), "passive-capture,passive-bubble");

        // removeEventListener matches exactly on (type, callback, capture):
        // a capture-registered callback survives a non-capture removal.
        engine
            .execute_script(
                "globalThis.__log = [];\
                 var cap = function() { globalThis.__log.push('cap'); };\
                 var bub = function() { globalThis.__log.push('bub'); };\
                 p.addEventListener('rm', cap, { capture: true });\
                 p.addEventListener('rm', bub);\
                 p.removeEventListener('rm', cap, false);\
                 p.removeEventListener('rm', bub, { capture: false });",
            )
            .expect("register and partially remove");
        engine.dispatch_event(Event::new("rm", p_id)).expect("dispatch rm 1");
        assert_eq!(read_global(&engine, "__log"), "cap");

        // Removing with the matching capture flag takes it out.
        engine
            .execute_script(
                "p.removeEventListener('rm', cap, true);\
                 globalThis.__log = [];",
            )
            .expect("remove capture listener");
        engine.dispatch_event(Event::new("rm", p_id)).expect("dispatch rm 2");
        assert_eq!(read_global(&engine, "__log"), "");
    }

    #[test]
    fn mid_dispatch_additions_and_removals_affect_only_later_dispatches() {
        let doc = crate::html::parse_html("<body><p id=\"x\">x</p></body>");
        let p_id = *doc.id_map.get("x").expect("p id");
        let engine = JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script(
                "globalThis.__log = [];\
                 var b = function() { globalThis.__log.push('B'); };\
                 var c = function() { globalThis.__log.push('C'); };\
                 document.addEventListener('m', function() {\
                    globalThis.__log.push('A');\
                    document.removeEventListener('m', b);\
                    document.addEventListener('m', c);\
                 });\
                 document.addEventListener('m', b);",
            )
            .expect("register listeners");

        // The per-node snapshot: A and B fire this dispatch, C does not.
        engine.dispatch_event(Event::new("m", p_id)).expect("dispatch 1");
        assert_eq!(read_global(&engine, "__log"), "A,B");

        // Later dispatches see the removal and the addition.
        engine.dispatch_event(Event::new("m", p_id)).expect("dispatch 2");
        assert_eq!(read_global(&engine, "__log"), "A,B,A,C");
    }

    #[test]
    fn stop_propagation_skips_remaining_nodes_but_not_current_node_listeners() {
        let doc = crate::html::parse_html("<body><div id=\"wrap\"><p id=\"deep\">x</p></div></body>");
        let p_id = *doc.id_map.get("deep").expect("p id");
        let engine = JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script(
                "globalThis.__log = [];\
                 var div = document.getElementById('wrap');\
                 var p = document.getElementById('deep');\
                 document.addEventListener('s', function() { globalThis.__log.push('docC'); }, { capture: true });\
                 div.addEventListener('s', function(e) {\
                    globalThis.__log.push('divC1');\
                    e.stopPropagation();\
                 }, { capture: true });\
                 div.addEventListener('s', function() { globalThis.__log.push('divC2'); }, { capture: true });\
                 p.addEventListener('s', function() { globalThis.__log.push('pC'); }, { capture: true });\
                 p.addEventListener('s', function() { globalThis.__log.push('pT'); });\
                 div.addEventListener('s', function() { globalThis.__log.push('divB'); });\
                 document.addEventListener('s', function() { globalThis.__log.push('docB'); });",
            )
            .expect("register listeners");

        // The stopping capture listener on div: its same-node sibling capture
        // listener still runs; the target phase and every bubble node do not.
        let result = engine.dispatch_event(Event::new("s", p_id)).expect("dispatch");
        assert!(result.propagation_stopped);
        assert!(!result.default_prevented);
        assert_eq!(read_global(&engine, "__log"), "docC,divC1,divC2");

        // stopPropagation during the target phase: same-node listeners
        // complete, then every remaining node (bubble) is skipped.
        engine
            .execute_script(
                "globalThis.__log = [];\
                 p.addEventListener('s2', function(e) {\
                    globalThis.__log.push('pT1');\
                    e.stopPropagation();\
                 });\
                 p.addEventListener('s2', function() { globalThis.__log.push('pT2'); });\
                 div.addEventListener('s2', function() { globalThis.__log.push('divB'); });\
                 document.addEventListener('s2', function() { globalThis.__log.push('docB'); });",
            )
            .expect("register s2 listeners");
        let result = engine.dispatch_event(Event::new("s2", p_id)).expect("dispatch s2");
        assert!(result.propagation_stopped);
        assert_eq!(read_global(&engine, "__log"), "pT1,pT2");
    }

    #[test]
    fn active_element_exposes_focused_wrapper_or_null() {
        let doc = crate::html::parse_html("<body><a id=\"link\" href=\"#\">x</a></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script(
                "globalThis.__active = 'unset';\
                 function __probe() {\
                    var active = document.activeElement;\
                    globalThis.__active = active === null ? 'null' : String(active === document.getElementById('link'));\
                 }",
            )
            .expect("register probe");

        // Nothing focused: null (browsers return body; the body getter is 5.15).
        engine.execute_script("__probe();").expect("probe");
        assert_eq!(read_global(&engine, "__active"), "null");

        // Focused engine-side via the focus model: the same wrapper identity
        // the page's getElementById returns (canonical _wrapNode cache).
        {
            let mut doc = engine.document.borrow_mut();
            let link = *doc.id_map.get("link").expect("link id");
            doc.focus_node(link);
        }
        engine.execute_script("__probe();").expect("probe");
        assert_eq!(read_global(&engine, "__active"), "true");
    }

    // ---- Window object (plan task 1.8) ----

    /// Records NavigationHal calls as `"reload"` / `"assign:<url>"` strings.
    #[derive(Default)]
    struct RecordingNavigation {
        calls: std::cell::RefCell<Vec<String>>,
    }

    impl crate::hal::NavigationHal for RecordingNavigation {
        fn reload(&mut self) {
            self.calls.borrow_mut().push("reload".to_string());
        }
        fn assign(&mut self, url: &str) {
            self.calls
                .borrow_mut()
                .push(format!("assign:{url}"));
        }
    }

    #[test]
    fn window_is_an_immutable_alias_of_global_this() {
        let doc = crate::html::parse_html("<body><p>x</p></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");

        engine
            .execute_script(
                "globalThis.__probe = 'kept';\
                 globalThis.__shape = 'unset';\
                 try { window = {}; } catch (e) { globalThis.__threw = 'threw'; }\
                 let d = Object.getOwnPropertyDescriptor(globalThis, 'window');\
                 globalThis.__shape = [\
                     String(window === globalThis),\
                     String(window === window),\
                     String(globalThis.__probe),\
                     String(typeof d.get) + '|' + String(d.set === undefined) + '|'\
                         + String(d.configurable),\
                     String(window.document === document),\
                     String(typeof window.scrollTo) + '|' + String(typeof window.setTimeout) + '|'\
                         + String(typeof window.console),\
                 ].join('|');",
            )
            .expect("probe window alias");

        // The invariant holds after the overwrite attempt. Pinned: rquickjs
        // evals in strict mode (EvalOptions::default strict = true), so the
        // assignment to the getter-only non-configurable property throws
        // (sloppy mode would silently ignore it — the binding still resolves
        // either way, which is the pinned assertion).
        assert_eq!(read_global(&engine, "__threw"), "threw");
        assert_eq!(
            read_global(&engine, "__shape"),
            "true|true|kept|function|true|false|true|function|function|object"
        );
    }

    #[test]
    fn window_endpoints_surround_the_node_phases_in_order() {
        let doc = crate::html::parse_html("<body><p id=\"x\">x</p></body>");
        let p_id = *doc.id_map.get("x").expect("p id");
        let engine = JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script(
                "globalThis.__order = [];\
                 function push(label) { return function() { globalThis.__order.push(label); }; }\
                 window.addEventListener('go', push('winC'), { capture: true });\
                 window.addEventListener('go', push('winB'));\
                 document.addEventListener('go', push('docC'), { capture: true });\
                 document.addEventListener('go', push('docB'));\
                 var p = document.getElementById('x');\
                 p.addEventListener('go', push('pT'));",
            )
            .expect("register listeners");

        let result = engine
            .dispatch_event(Event::new("go", p_id))
            .expect("dispatch");
        assert!(!result.default_prevented);
        assert!(!result.propagation_stopped);

        // Uniform super-root rule: window capture fires before the root
        // capture listener, window bubble fires after the root bubble
        // listener.
        assert_eq!(read_global(&engine, "__order"), "winC,docC,pT,docB,winB");

        // A window listener reads currentTarget === window and the same
        // spec-shaped event object.
        engine
            .execute_script(
                "globalThis.__win = 'unset';\
                 window.addEventListener('probe', function(e) {\
                    globalThis.__win = [\
                        String(this === window),\
                        String(e.currentTarget === window),\
                        String(e.target.tagName),\
                        String(typeof e.stopPropagation),\
                    ].join('|');\
                 });",
            )
            .expect("register probe");
        engine
            .dispatch_event(Event::new("probe", p_id))
            .expect("dispatch probe");
        assert_eq!(read_global(&engine, "__win"), "true|true|p|function");
    }

    #[test]
    fn stop_propagation_observations_between_window_endpoints_and_phases() {
        let doc = crate::html::parse_html("<body><p id=\"x\">x</p></body>");
        let p_id = *doc.id_map.get("x").expect("p id");
        let engine = JsEngine::try_new(doc).expect("try_new");

        // A root bubble stopPropagation prevents window bubble listeners.
        engine
            .execute_script(
                "globalThis.__log = [];\
                 window.addEventListener('s', function() { globalThis.__log.push('winB'); });\
                 document.addEventListener('s', function(e) {\
                    globalThis.__log.push('docB');\
                    e.stopPropagation();\
                 });",
            )
            .expect("register root stop");
        let result = engine
            .dispatch_event(Event::new("s", p_id))
            .expect("dispatch");
        assert!(result.propagation_stopped);
        assert_eq!(read_global(&engine, "__log"), "docB");

        // A window listener's stopPropagation is terminal: nothing after it
        // fires (here the window capture stops the whole walk).
        engine
            .execute_script(
                "globalThis.__log = [];\
                 window.addEventListener('s2', function(e) {\
                    globalThis.__log.push('winC');\
                    e.stopPropagation();\
                 }, { capture: true });\
                 document.addEventListener('s2', function() { globalThis.__log.push('docC'); });\
                 document.getElementById('x').addEventListener('s2', function() {\
                    globalThis.__log.push('pT');\
                 });\
                 window.addEventListener('s2', function() { globalThis.__log.push('winB'); });",
            )
            .expect("register window stop");
        let result = engine
            .dispatch_event(Event::new("s2", p_id))
            .expect("dispatch");
        assert!(result.propagation_stopped);
        assert_eq!(read_global(&engine, "__log"), "winC");
    }

    #[test]
    fn once_and_exact_removal_work_at_window_level() {
        let doc = crate::html::parse_html("<body><p id=\"x\">x</p></body>");
        let p_id = *doc.id_map.get("x").expect("p id");
        let engine = JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script(
                "globalThis.__log = [];\
                 var once = function() { globalThis.__log.push('once'); };\
                 var stay = function() { globalThis.__log.push('stay'); };\
                 window.addEventListener('ping', once, { once: true });\
                 window.addEventListener('ping', stay);\
                 window.addEventListener('ping', once, { once: true });",
            )
            .expect("register listeners");

        engine
            .dispatch_event(Event::new("ping", p_id))
            .expect("dispatch 1");
        // Two once entries share one callback but are distinct registry
        // entries; the snapshot fires them in registration order
        // (once, stay, once) and removes each when reached.
        assert_eq!(read_global(&engine, "__log"), "once,stay,once");
        engine
            .dispatch_event(Event::new("ping", p_id))
            .expect("dispatch 2");
        assert_eq!(read_global(&engine, "__log"), "once,stay,once,stay");

        // Exact (type, callback, capture) removal: the capture-registered
        // twin survives a non-capture removal.
        engine
            .execute_script(
                "globalThis.__log = [];\
                 var cap = function() { globalThis.__log.push('cap'); };\
                 var bub = function() { globalThis.__log.push('bub'); };\
                 window.addEventListener('rm', cap, { capture: true });\
                 window.addEventListener('rm', bub);\
                 window.removeEventListener('rm', cap, false);\
                 window.removeEventListener('rm', bub, { capture: false });",
            )
            .expect("register and partially remove");
        engine
            .dispatch_event(Event::new("rm", p_id))
            .expect("dispatch rm 1");
        assert_eq!(read_global(&engine, "__log"), "cap");
        engine
            .execute_script("window.removeEventListener('rm', cap, true); globalThis.__log = [];")
            .expect("remove capture listener");
        engine
            .dispatch_event(Event::new("rm", p_id))
            .expect("dispatch rm 2");
        assert_eq!(read_global(&engine, "__log"), "");
    }

    #[test]
    fn scroll_event_reaches_a_window_bubble_listener() {
        // Regression guard for the 1.7 document-listener behavior under the
        // uniform super-root rule: document scroll events reach window
        // listeners in browsers, so window-level scroll listeners become
        // live as a side effect of the rule (documented in the log).
        let engine = scroll_engine();

        engine
            .execute_script(
                "globalThis.__docFires = 0;\
                 globalThis.__winFires = 0;\
                 globalThis.__winAtDoc = 'unset';\
                 document.addEventListener('scroll', function() {\
                    globalThis.__docFires += 1;\
                    globalThis.__winAtDoc = String(globalThis.__winFires);\
                 });\
                 window.addEventListener('scroll', function(e) {\
                    globalThis.__winFires += 1;\
                 });",
            )
            .expect("register listeners");

        engine.execute_script("scrollBy(0, 40.0);").expect("scrollBy");
        assert_eq!(read_global(&engine, "__docFires"), "1");
        assert_eq!(read_global(&engine, "__winFires"), "1");
        // The window bubble listener runs after the document (root) bubble
        // listener, so the document listener observed zero window fires.
        assert_eq!(read_global(&engine, "__winAtDoc"), "0");

        // Clamped no-ops fire nothing on either tier.
        engine.execute_script("scrollBy(0, -100.0);").expect("scroll");
        engine.execute_script("scrollBy(0, -100.0);").expect("no-op");
        assert_eq!(read_global(&engine, "__docFires"), "2");
        assert_eq!(read_global(&engine, "__winFires"), "2");
    }

    #[test]
    fn dispatch_window_event_reaches_window_listeners_only() {
        let doc = crate::html::parse_html("<body><p id=\"x\">x</p></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script(
                "globalThis.__log = [];\
                 document.addEventListener('load', function(e) {\
                    globalThis.__log.push('doc:' + e.currentTarget);  \
                 }, { capture: true });\
                 document.addEventListener('load', function() { globalThis.__log.push('docB'); });\
                 window.addEventListener('load', function(e) {\
                    globalThis.__log.push([\
                        String(e.target === window),\
                        String(e.currentTarget === window),\
                        String(e.type),\
                    ].join('|'));\
                 });",
            )
            .expect("register listeners");

        let result = engine
            .dispatch_window_event("load")
            .expect("dispatch window event");
        assert!(!result.default_prevented);
        assert!(!result.propagation_stopped);

        // The window's propagation path is just the window: document-level
        // listeners (capture and bubble) do not see the event.
        assert_eq!(read_global(&engine, "__log"), "true|true|load");
    }

    #[test]
    fn inner_width_and_height_track_the_document_viewport() {
        let doc = crate::html::parse_html("<body><p>x</p></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        assert_eq!(read_global(&engine, "innerWidth"), "240");
        assert_eq!(read_global(&engine, "innerHeight"), "320");

        crate::hal::HostHal::set_viewport(&mut *engine.document.borrow_mut(), 320, 240)
            .expect("viewport");
        assert_eq!(read_global(&engine, "innerWidth"), "320");
        assert_eq!(read_global(&engine, "innerHeight"), "240");

        // They are getter properties, not data fields.
        engine
            .execute_script(
                "let d = Object.getOwnPropertyDescriptor(globalThis, 'innerWidth');\
                 globalThis.__shape = String(typeof d.get) + '|' + String(d.set === undefined);",
            )
            .expect("descriptor probe");
        assert_eq!(read_global(&engine, "__shape"), "function|true");
    }

    #[test]
    fn device_pixel_ratio_defaults_to_one_and_tracks_the_setter() {
        let doc = crate::html::parse_html("<body><p>x</p></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        assert_eq!(read_global(&engine, "devicePixelRatio"), "1");

        engine
            .document
            .borrow_mut()
            .set_device_pixel_ratio(2.0);
        assert_eq!(read_global(&engine, "devicePixelRatio"), "2");
    }

    #[test]
    fn location_href_reads_document_url_and_setter_routes_to_callback() {
        let mut doc = crate::html::parse_html("<body><p>x</p></body>");
        doc.set_url("page.html");
        let engine = JsEngine::try_new(doc).expect("try_new");
        assert_eq!(
            engine.execute_script("location.href").expect("href"),
            "page.html"
        );

        let nav = Rc::new(RefCell::new(RecordingNavigation::default()));
        engine.set_navigation(nav.clone());
        engine
            .execute_script("location.href = 'other.html';")
            .expect("href set");
        assert_eq!(nav.borrow().calls.borrow().clone(), vec!["assign:other.html"]);

        // The href setter routes through assign semantics only; the URL
        // state itself changes when the host loads the assigned document.
        assert_eq!(
            engine.execute_script("location.href").expect("href"),
            "page.html"
        );
    }

    #[test]
    fn hash_set_fires_window_hashchange_with_old_and_new_urls() {
        let mut doc = crate::html::parse_html("<body><p>x</p></body>");
        doc.set_url("page.html");
        let engine = JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script(
                "globalThis.__events = [];\
                 window.addEventListener('hashchange', function(e) {\
                    globalThis.__events.push([\
                        e.oldURL, e.newURL,\
                        String(e.target === window),\
                        String(e.currentTarget === window),\
                    ].join('|'));\
                 });",
            )
            .expect("register hashchange listener");

        engine.execute_script("location.hash = '#section';").expect("hash set");
        assert_eq!(read_global(&engine, "__events"), "page.html|page.html#section|true|true");

        // An identical set fires nothing.
        engine.execute_script("location.hash = '#section';").expect("same hash");
        assert_eq!(read_global(&engine, "__events"), "page.html|page.html#section|true|true");

        // The hash getter returns the suffix including '#'; a leading '#'
        // in the assigned value is normalized away.
        assert_eq!(
            engine.execute_script("location.hash").expect("hash get"),
            "#section"
        );
        engine.execute_script("location.hash = 'other';").expect("bare hash set");
        assert_eq!(read_global(&engine, "__events"), "page.html|page.html#section|true|true,page.html#section|page.html#other|true|true");

        // Setting the empty hash removes the fragment (and fires when the
        // fragment existed).
        engine.execute_script("location.hash = '';").expect("empty hash");
        assert_eq!(
            engine.execute_script("location.href").expect("href"),
            "page.html"
        );
        assert_eq!(read_global(&engine, "__events").split(',').count(), 3);
    }

    #[test]
    fn hash_set_on_empty_url_composes_the_fragment() {
        let doc = crate::html::parse_html("<body><p>x</p></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        engine
            .execute_script(
                "globalThis.__events = [];\
                 window.addEventListener('hashchange', function(e) {\
                    globalThis.__events.push(e.oldURL + '>' + e.newURL);\
                 });",
            )
            .expect("register hashchange listener");

        engine.execute_script("location.hash = '#top';").expect("hash set");
        assert_eq!(
            engine.execute_script("location.href").expect("href"),
            "#top"
        );
        assert_eq!(read_global(&engine, "__events"), ">#top");
    }

    #[test]
    fn reload_and_assign_deliver_exact_callback_args() {
        let doc = crate::html::parse_html("<body><p>x</p></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        let nav = Rc::new(RefCell::new(RecordingNavigation::default()));
        engine.set_navigation(nav.clone());

        engine.execute_script("location.reload();").expect("reload");
        engine
            .execute_script("location.assign('next.html');")
            .expect("assign");
        assert_eq!(
            nav.borrow().calls.borrow().clone(),
            vec!["reload".to_string(), "assign:next.html".to_string()]
        );
    }

    #[test]
    fn unset_navigation_callback_warns_and_noops() {
        let mut doc = crate::html::parse_html("<body><p>x</p></body>");
        doc.set_url("page.html");
        let engine = JsEngine::try_new(doc).expect("try_new");

        // No callback installed: the entries must not panic and must not
        // change engine state (the warning goes to the console sink).
        engine.execute_script("location.reload();").expect("reload");
        engine
            .execute_script("location.assign('other.html');")
            .expect("assign");
        engine
            .execute_script("location.href = 'other.html';")
            .expect("href set");
        engine
            .execute_script("location.hash = '#x';")
            .expect("hash set");
        assert_eq!(
            engine.execute_script("location.href").expect("href"),
            "page.html#x",
            "hash stays state-only; navigation entries are no-ops"
        );
    }

    // ---- Script execution, inline (plan task 1.9a) ----

    #[test]
    fn attach_boot_order_is_scripts_then_dcl_then_load() {
        let doc = crate::html::parse_html(
            "<body>\
             <script>\
             globalThis.__order = ['s1'];\
             document.addEventListener('DOMContentLoaded', function() {\
                globalThis.__order.push('dcl');\
             });\
             window.addEventListener('load', function() {\
                globalThis.__order.push('load');\
             });\
             </script>\
             <script>globalThis.__order.push('s2');</script>\
             </body>",
        );
        let engine = JsEngine::attach(doc, None, None).expect("attach");

        // Script 1 registers the listeners, script 2 runs before DCL fires,
        // DCL fires before load.
        assert_eq!(read_global(&engine, "__order"), "s1,s2,dcl,load");
    }

    #[test]
    fn attach_scripts_observe_interactive_and_post_state_is_complete() {
        let doc = crate::html::parse_html(
            "<body><script>globalThis.__rsDuringBoot = document.readyState;</script></body>",
        );
        let engine = JsEngine::attach(doc, None, None).expect("attach");

        // Post-parse execution divergence: scripts run after the tree is
        // built, so they observe "interactive", never "loading".
        assert_eq!(read_global(&engine, "__rsDuringBoot"), "interactive");
        assert_eq!(
            engine
                .execute_script("document.readyState")
                .expect("readyState"),
            "complete"
        );
    }

    #[test]
    fn attach_dcl_targets_the_document_endpoint_and_reaches_window_listeners() {
        let doc = crate::html::parse_html(
            "<body>\
             <script>\
             globalThis.__dcl = [];\
             document.addEventListener('DOMContentLoaded', function(e) {\
                globalThis.__dcl.push(\
                    'doc:' + String(e.currentTarget === document) + ':'\
                    + String(e.target === document._wrapNode(document._documentRootRaw()))\
                );\
             });\
             window.addEventListener('DOMContentLoaded', function(e) {\
                globalThis.__dcl.push(\
                    'win:' + String(e.currentTarget === window) + ':'\
                    + String(e.target === document._wrapNode(document._documentRootRaw()))\
                );\
             });\
             </script>\
             </body>",
        );
        let engine = JsEngine::attach(doc, None, None).expect("attach");

        // DCL dispatches at the document (the arena root): the document
        // listener sees currentTarget === document with the document-endpoint
        // target, and the window bubble listener fires after it (bubbles).
        assert_eq!(read_global(&engine, "__dcl"), "doc:true:true,win:true:true");
    }

    #[test]
    fn attach_load_targets_the_window_and_document_listeners_do_not_see_it() {
        let doc = crate::html::parse_html(
            "<body>\
             <script>\
             globalThis.__load = [];\
             document.addEventListener('load', function() {\
                globalThis.__load.push('docCapture');\
             }, { capture: true });\
             document.addEventListener('load', function() {\
                globalThis.__load.push('docBubble');\
             });\
             window.addEventListener('load', function(e) {\
                globalThis.__load.push(\
                    'win:' + String(e.target === window) + ':'\
                    + String(e.currentTarget === window)\
                );\
             });\
             </script>\
             </body>",
        );
        let engine = JsEngine::attach(doc, None, None).expect("attach");

        // load dispatches at the window via dispatch_window_event: target =
        // currentTarget = window, and document-level listeners (capture and
        // bubble) never fire — the window's propagation path is just the
        // window (spec-correct).
        assert_eq!(read_global(&engine, "__load"), "win:true:true");
    }

    #[test]
    fn attach_throwing_script_does_not_halt_boot() {
        // Pinned observability choice: the boot's uncaught-error record is
        // the `JsEngine::boot_script_errors` field (the same error text is
        // printed through the console sink; Rust tests cannot capture
        // stdout, so the field is the asserted observable).
        let doc = crate::html::parse_html(
            "<body>\
             <script>globalThis.__ran = ['s1']; throw new Error('boom');</script>\
             <script>globalThis.__ran.push('s2');</script>\
             <script>document.addEventListener('DOMContentLoaded', function() {\
                globalThis.__ran.push('dcl');\
             });</script>\
             </body>",
        );
        let engine = JsEngine::attach(doc, None, None).expect("attach");

        // The throwing script's earlier work stands; the later scripts and
        // DCL still run.
        assert_eq!(read_global(&engine, "__ran"), "s1,s2,dcl");
        assert_eq!(
            engine.boot_script_errors.len(),
            1,
            "one uncaught script error recorded; boot continued"
        );
        assert_eq!(
            engine
                .execute_script("document.readyState")
                .expect("readyState"),
            "complete",
            "DCL/load still fire past a throwing script"
        );
    }

    #[test]
    fn attach_executes_stored_external_bytes_and_skips_ineligible_types() {
        let (engine, loader) = attach_with_external(
            "<body>\
             <script>globalThis.__ran = ['inline'];</script>\
             <script src=\"external.js\"></script>\
             <script type=\"module\">globalThis.__ran.push('module-ran');</script>\
             <script type=\"text/plain\">globalThis.__ran.push('plain-ran');</script>\
             <script type=\"TEXT/JAVASCRIPT\">globalThis.__caseRan = 'case-ran';</script>\
             </body>",
            "external.js",
            b"globalThis.__ran.push('external');",
        );

        // The stored bytes now execute; module and non-JS MIME are skipped
        // with a console.warn; the JS MIME comparison is ASCII
        // case-insensitive.
        assert_eq!(read_global(&engine, "__ran"), "inline,external");
        assert_eq!(read_global(&engine, "__caseRan"), "case-ran");
        assert!(
            engine.boot_script_errors.is_empty(),
            "skips are not errors"
        );
        assert_eq!(loader.script_urls(), vec!["external.js".to_string()]);
    }

    // ---- Script execution, external + dynamic (plan task 1.9b) ----

    #[test]
    fn attach_runs_inline_external_inline_in_document_order() {
        let (engine, _loader) = attach_with_external(
            "<body>\
             <script>globalThis.__order = ['inline-1'];</script>\
             <script src=\"external.js\"></script>\
             <script>globalThis.__order.push('inline-2');</script>\
             </body>",
            "external.js",
            b"globalThis.__order.push('external');",
        );

        assert_eq!(read_global(&engine, "__order"), "inline-1,external,inline-2");
    }

    #[test]
    fn classic_defer_and_async_scripts_run_before_dcl_in_document_order() {
        let mut document = crate::html::parse_html(
            "<body>\
             <script>globalThis.__order = [];</script>\
             <script defer src=\"defer.js\"></script>\
             <script async src=\"async.js\"></script>\
             <script>globalThis.__order.push('inline');\
             document.addEventListener('DOMContentLoaded', function() {\
                globalThis.__order.push('dcl');\
             });</script>\
             </body>",
        );
        let loader = Rc::new(RecordingLoader::default());
        document.discover_resources(loader.as_ref());
        deliver(
            &loader,
            &mut document,
            "defer.js",
            Ok(b"globalThis.__order.push('defer');".to_vec()),
        );
        deliver(
            &loader,
            &mut document,
            "async.js",
            Ok(b"globalThis.__order.push('async');".to_vec()),
        );
        let loader_dyn: Rc<dyn crate::ResourceLoader> = loader.clone();
        let engine = JsEngine::attach(document, None, Some(loader_dyn)).expect("attach");

        // defer, async and classic scripts all run in document order before
        // DOMContentLoaded; the attributes are parsed and ignored for order.
        assert_eq!(
            read_global(&engine, "__order"),
            "defer,async,inline,dcl"
        );
    }

    #[test]
    fn external_script_failure_warns_and_boot_continues() {
        let mut document = crate::html::parse_html(
            "<body>\
             <script src=\"missing.js\"></script>\
             <script>globalThis.__after = 'ran';</script>\
             <script>document.addEventListener('DOMContentLoaded', function() {\
                globalThis.__dcl = 'dcl';\
             });\
             window.addEventListener('load', function() { globalThis.__load = 'load'; });\
             </script>\
             </body>",
        );
        let loader = Rc::new(RecordingLoader::default());
        document.discover_resources(loader.as_ref());
        deliver(
            &loader,
            &mut document,
            "missing.js",
            Err(crate::ResourceError::Failed("missing".to_string())),
        );
        let loader_dyn: Rc<dyn crate::ResourceLoader> = loader.clone();
        let engine = JsEngine::attach(document, None, Some(loader_dyn)).expect("attach");

        assert_eq!(read_global(&engine, "__after"), "ran");
        assert_eq!(read_global(&engine, "__dcl"), "dcl");
        assert_eq!(read_global(&engine, "__load"), "load");
        assert!(engine.boot_script_errors.is_empty());
    }

    #[test]
    fn external_script_throw_records_boot_error_and_boot_continues() {
        let mut document = crate::html::parse_html(
            "<body>\
             <script src=\"boom.js\"></script>\
             <script>globalThis.__after = 'ran';</script>\
             <script>document.addEventListener('DOMContentLoaded', function() {\
                globalThis.__dcl = 'dcl';\
             });</script>\
             </body>",
        );
        let loader = Rc::new(RecordingLoader::default());
        document.discover_resources(loader.as_ref());
        deliver(
            &loader,
            &mut document,
            "boom.js",
            Ok(b"throw new Error('boom');".to_vec()),
        );
        let loader_dyn: Rc<dyn crate::ResourceLoader> = loader.clone();
        let engine = JsEngine::attach(document, None, Some(loader_dyn)).expect("attach");

        assert_eq!(
            engine.boot_script_errors.len(),
            1,
            "the throwing external script is recorded at the boot boundary"
        );
        assert_eq!(read_global(&engine, "__after"), "ran");
        assert_eq!(read_global(&engine, "__dcl"), "dcl");
    }

    #[test]
    fn external_script_leading_bom_is_stripped() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(b"globalThis.__bom = 'ran';");
        let (engine, _loader) = attach_with_external(
            "<body><script src=\"bom.js\"></script></body>",
            "bom.js",
            &bytes,
        );

        assert_eq!(read_global(&engine, "__bom"), "ran");
    }

    #[test]
    fn external_script_detached_but_alive_still_executes() {
        let mut document = crate::html::parse_html("<body><script src=\"external.js\"></script></body>");
        let loader = Rc::new(RecordingLoader::default());
        document.discover_resources(loader.as_ref());
        deliver(
            &loader,
            &mut document,
            "external.js",
            Ok(b"globalThis.__detached = 'ran';".to_vec()),
        );
        let script_id = find_script_with_src(&document, "external.js");
        document.unlink_from_parent(script_id);
        let loader_dyn: Rc<dyn crate::ResourceLoader> = loader.clone();
        let engine = JsEngine::attach(document, None, Some(loader_dyn)).expect("attach");

        // The snapshot decides what runs; the live element decides what
        // bytes. A detached-but-alive element still holds its bytes.
        assert_eq!(read_global(&engine, "__detached"), "ran");
    }

    #[test]
    fn parser_scripts_are_never_load_candidates() {
        let (engine, loader) = attach_with_external(
            "<body><script src=\"external.js\"></script></body>",
            "external.js",
            b"globalThis.__count = (globalThis.__count || 0) + 1;",
        );

        assert_eq!(loader.requests().len(), 1, "one discovery request");
        for _ in 0..5 {
            engine.pump();
        }
        assert_eq!(
            loader.requests().len(),
            1,
            "the pump must not re-request parser scripts"
        );
        assert_eq!(read_global(&engine, "__count"), "1");
    }

    #[test]
    fn parser_script_moved_by_a_boot_script_is_not_re_requested() {
        let (engine, loader) = attach_with_external(
            "<body>\
             <script>document.appendChild(document._documentRootRaw(), document.getElementById('ext'));</script>\
             <script id=\"ext\" src=\"external.js\"></script>\
             </body>",
            "external.js",
            b"globalThis.__count = (globalThis.__count || 0) + 1;",
        );

        assert_eq!(loader.requests().len(), 1);
        for _ in 0..3 {
            engine.pump();
        }
        assert_eq!(
            loader.requests().len(),
            1,
            "a moved parser script stays terminal"
        );
        assert_eq!(read_global(&engine, "__count"), "1");
    }

    #[test]
    fn module_parser_script_is_never_fetched_by_the_pump() {
        let (engine, loader) = attach_with_external(
            "<body><script type=\"module\" src=\"module.js\"></script></body>",
            "module.js",
            b"globalThis.__module = 'ran';",
        );

        assert_eq!(loader.requests().len(), 1, "only the discovery request");
        for _ in 0..5 {
            engine.pump();
        }
        assert_eq!(loader.requests().len(), 1);
        assert_eq!(read_global(&engine, "__module"), "undefined");
    }

    #[test]
    fn dynamic_script_insert_is_requested_and_executed() {
        let document = crate::html::parse_html("<body></body>");
        let loader = Rc::new(RecordingLoader::default());
        let loader_dyn: Rc<dyn crate::ResourceLoader> = loader.clone();
        let engine = JsEngine::attach(document, None, Some(loader_dyn)).expect("attach");

        engine
            .execute_script(
                "globalThis.__dynamic = 'not-run';\
                 globalThis.__s = document.createElement('script');\
                 globalThis.__s.setAttribute('src', 'dynamic.js');\
                 document.appendChild(document._documentRootRaw(), globalThis.__s);",
            )
            .expect("insert dynamic script");
        engine.pump();
        assert_eq!(loader.script_urls(), vec!["dynamic.js".to_string()]);

        deliver(
            &loader,
            &mut engine.document.borrow_mut(),
            "dynamic.js",
            Ok(b"globalThis.__dynamic = 'ran'; globalThis.__rs = document.readyState;".to_vec()),
        );
        engine.pump();
        assert_eq!(read_global(&engine, "__dynamic"), "ran");
        assert_eq!(
            read_global(&engine, "__rs"),
            "complete",
            "dynamic scripts run post-load"
        );

        // Re-setting src and re-appending an executed script never starts a
        // second load.
        engine
            .execute_script(
                "globalThis.__s.setAttribute('src', 'dynamic.js');\
                 document.appendChild(document._documentRootRaw(), globalThis.__s);",
            )
            .expect("re-arm the executed script");
        engine.pump();
        assert_eq!(
            loader.script_urls().len(),
            1,
            "an executed script is terminal"
        );
    }

    #[test]
    fn detached_dynamic_script_executes_on_delivery() {
        let document = crate::html::parse_html("<body></body>");
        let loader = Rc::new(RecordingLoader::default());
        let loader_dyn: Rc<dyn crate::ResourceLoader> = loader.clone();
        let engine = JsEngine::attach(document, None, Some(loader_dyn)).expect("attach");

        // A detached script with a src is a load candidate; it executes when
        // its bytes arrive even though it was never inserted into the tree.
        engine
            .execute_script(
                "globalThis.__detached = document.createElement('script');\
                 globalThis.__detached.setAttribute('src', 'detached.js');",
            )
            .expect("create detached script");
        engine.pump();
        assert_eq!(loader.script_urls(), vec!["detached.js".to_string()]);

        deliver(
            &loader,
            &mut engine.document.borrow_mut(),
            "detached.js",
            Ok(b"globalThis.__ran = 'yes';".to_vec()),
        );
        engine.pump();
        assert_eq!(read_global(&engine, "__ran"), "yes");
    }

    #[test]
    fn dynamic_scripts_execute_in_completion_order() {
        let document = crate::html::parse_html("<body></body>");
        let loader = Rc::new(RecordingLoader::default());
        let loader_dyn: Rc<dyn crate::ResourceLoader> = loader.clone();
        let engine = JsEngine::attach(document, None, Some(loader_dyn)).expect("attach");

        engine
            .execute_script(
                "globalThis.__order = [];\
                 var a = document.createElement('script');\
                 a.setAttribute('src', 'a.js');\
                 document.appendChild(document._documentRootRaw(), a);\
                 var b = document.createElement('script');\
                 b.setAttribute('src', 'b.js');\
                 document.appendChild(document._documentRootRaw(), b);",
            )
            .expect("insert dynamic scripts");
        engine.pump();
        assert_eq!(loader.script_urls(), vec!["a.js".to_string(), "b.js".to_string()]);

        deliver(
            &loader,
            &mut engine.document.borrow_mut(),
            "b.js",
            Ok(b"globalThis.__order.push('b');".to_vec()),
        );
        deliver(
            &loader,
            &mut engine.document.borrow_mut(),
            "a.js",
            Ok(b"globalThis.__order.push('a');".to_vec()),
        );
        engine.pump();
        assert_eq!(read_global(&engine, "__order"), "b,a");
    }

    #[test]
    fn dynamic_script_inserted_through_a_subtree_is_requested_once() {
        let document = crate::html::parse_html("<body></body>");
        let loader = Rc::new(RecordingLoader::default());
        let loader_dyn: Rc<dyn crate::ResourceLoader> = loader.clone();
        let engine = JsEngine::attach(document, None, Some(loader_dyn)).expect("attach");

        engine
            .execute_script(
                "var d = document.createElement('div');\
                 var s = document.createElement('script');\
                 s.setAttribute('src', 'nested.js');\
                 document.appendChild(d, s);\
                 document.appendChild(document._documentRootRaw(), d);",
            )
            .expect("insert subtree");
        engine.pump();
        assert_eq!(loader.script_urls(), vec!["nested.js".to_string()]);
    }

    #[test]
    fn dynamic_script_failure_is_terminal_and_is_not_retried() {
        let document = crate::html::parse_html("<body></body>");
        let loader = Rc::new(RecordingLoader::default());
        let loader_dyn: Rc<dyn crate::ResourceLoader> = loader.clone();
        let engine = JsEngine::attach(document, None, Some(loader_dyn)).expect("attach");

        engine
            .execute_script(
                "globalThis.__s = document.createElement('script');\
                 globalThis.__s.setAttribute('src', 'broken.js');\
                 document.appendChild(document._documentRootRaw(), globalThis.__s);",
            )
            .expect("insert dynamic script");
        engine.pump();
        assert_eq!(loader.script_urls().len(), 1);

        deliver(
            &loader,
            &mut engine.document.borrow_mut(),
            "broken.js",
            Err(crate::ResourceError::Failed("broken".to_string())),
        );
        engine.pump();
        let script_id = find_script_with_src(&engine.document.borrow(), "broken.js");
        assert_eq!(
            engine.document.borrow().script_state(script_id),
            Some(crate::dom::ScriptState::Started),
            "a failed dynamic script is terminal"
        );

        // Re-setting src and moving the script must not start a new load.
        engine
            .execute_script(
                "globalThis.__s.setAttribute('src', 'broken.js');\
                 document.appendChild(document._documentRootRaw(), globalThis.__s);",
            )
            .expect("move script");
        engine.pump();
        assert_eq!(loader.script_urls().len(), 1, "no retry after failure");
    }

    #[test]
    fn dynamic_script_without_a_loader_becomes_terminal() {
        let document = crate::html::parse_html("<body></body>");
        let engine = JsEngine::attach(document, None, None).expect("attach");

        engine
            .execute_script(
                "var s = document.createElement('script');\
                 s.setAttribute('src', 'x.js');\
                 document.appendChild(document._documentRootRaw(), s);",
            )
            .expect("insert dynamic script");
        engine.pump();
        let script_id = find_script_with_src(&engine.document.borrow(), "x.js");
        assert_eq!(
            engine.document.borrow().script_state(script_id),
            Some(crate::dom::ScriptState::Started)
        );
        engine.pump();
        assert_eq!(
            engine.document.borrow().script_state(script_id),
            Some(crate::dom::ScriptState::Started),
            "the unset-loader warning is terminal, not repeated"
        );
    }

    #[test]
    fn scripting_off_discovery_issues_no_script_requests() {
        let mut document = crate::html::parse_html(
            "<body>\
             <link rel=\"stylesheet\" href=\"style.css\">\
             <script src=\"script.js\"></script>\
             <img src=\"image.png\">\
             </body>",
        );
        document.set_scripting_enabled(false);
        let loader = Rc::new(RecordingLoader::default());
        document.discover_resources(loader.as_ref());

        let kinds: Vec<crate::ResourceKind> = loader
            .requests()
            .into_iter()
            .map(|(_, kind, _)| kind)
            .collect();
        assert!(!kinds.contains(&crate::ResourceKind::Script));
        assert!(kinds.contains(&crate::ResourceKind::Stylesheet));
        assert!(kinds.contains(&crate::ResourceKind::Image));
    }

    #[test]
    fn scripting_off_dynamic_insertion_issues_no_request() {
        let mut document = crate::html::parse_html("<body></body>");
        document.set_scripting_enabled(false);
        let loader = Rc::new(RecordingLoader::default());
        let loader_dyn: Rc<dyn crate::ResourceLoader> = loader.clone();
        let engine = JsEngine::attach(document, None, Some(loader_dyn)).expect("attach");

        engine
            .execute_script(
                "var s = document.createElement('script');\
                 s.setAttribute('src', 'x.js');\
                 document.appendChild(document._documentRootRaw(), s);",
            )
            .expect("insert dynamic script");
        engine.pump();
        assert!(loader.requests().is_empty());
    }

    #[test]
    fn template_scripts_are_inert_and_never_fetched() {
        let mut document = crate::html::parse_html(
            "<body><template>\
             <script>globalThis.__template = 'ran';</script>\
             <script src=\"template.js\"></script>\
             </template></body>",
        );
        let loader = Rc::new(RecordingLoader::default());
        document.discover_resources(loader.as_ref());
        assert!(
            loader.script_urls().is_empty(),
            "discovery skips template subtrees"
        );
        let loader_dyn: Rc<dyn crate::ResourceLoader> = loader.clone();
        let engine = JsEngine::attach(document, None, Some(loader_dyn)).expect("attach");

        assert_eq!(read_global(&engine, "__template"), "undefined");
        engine.pump();
        assert!(loader.script_urls().is_empty());

        // A src write on a template-resident script marks no candidate.
        let template_script = find_script_with_src(&engine.document.borrow(), "template.js");
        engine
            .document
            .borrow_mut()
            .note_script_candidate(template_script);
        engine.pump();
        assert!(loader.script_urls().is_empty());
    }

    #[test]
    fn script_state_entries_are_pruned_after_the_gc_sweep() {
        let (engine, _loader) = attach_with_external(
            "<body><script src=\"external.js\"></script></body>",
            "external.js",
            b"",
        );
        let script_id = find_script_with_src(&engine.document.borrow(), "external.js");
        assert!(engine.document.borrow().script_state(script_id).is_some());

        engine.document.borrow_mut().remove_node(script_id);
        for _ in 0..60 {
            engine.pump();
        }
        assert_eq!(
            engine.document.borrow().script_state_count(),
            0,
            "the 60-tick sweep prunes states for freed nodes"
        );
    }

    #[test]
    fn dynamic_script_freed_before_completion_is_dropped() {
        let document = crate::html::parse_html("<body></body>");
        let loader = Rc::new(RecordingLoader::default());
        let engine = JsEngine::try_new(document).expect("try_new");

        let script_id = {
            let mut doc = engine.document.borrow_mut();
            let mut data = crate::dom::ElementData::new(crate::dom::LocalName::Standard(
                string_cache::DefaultAtom::from("script"),
            ));
            data.attributes.push(("src".to_string(), "gone.js".to_string()));
            let id = doc.add_detached_node(Node::Element(data));
            let root_id = doc.root_id;
            doc.append_child(root_id, id);
            id
        };
        {
            let mut doc = engine.document.borrow_mut();
            assert!(doc.request_script_resource(script_id, loader.as_ref()));
        }

        engine.document.borrow_mut().remove_node(script_id);
        let id = loader.requests()[0].2;
        engine
            .document
            .borrow_mut()
            .resource_ready(id, Ok(b"globalThis.__ghost = 'ran';".to_vec()));
        engine.pump();

        assert_eq!(read_global(&engine, "__ghost"), "undefined");
        assert_eq!(engine.document.borrow().script_state(script_id), None);
    }

    #[test]
    fn page_without_scripts_never_touches_the_script_queues() {
        let document = crate::html::parse_html("<body><p>x</p></body>");
        let loader = Rc::new(RecordingLoader::default());
        let loader_dyn: Rc<dyn crate::ResourceLoader> = loader.clone();
        let engine = JsEngine::attach(document, None, Some(loader_dyn)).expect("attach");

        engine.pump();
        assert!(loader.requests().is_empty());
        assert_eq!(engine.document.borrow().script_state_count(), 0);
    }

    #[test]
    fn document_write_and_writeln_are_noops() {
        let doc = crate::html::parse_html("<body><p id=\"x\">x</p></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");
        let before = engine.document.borrow().nodes.len();

        engine
            .execute_script(
                "document.write('<p>injected</p>'); document.writeln('more');",
            )
            .expect("document.write calls");
        let after = engine.document.borrow().nodes.len();
        assert_eq!(after, before, "the DOM stays unchanged");
        assert!(
            engine
                .execute_script("document.querySelector('injected') === null")
                .expect("probe")
                == "true",
            "no injected element exists"
        );
    }

    #[test]
    fn scripting_off_attach_executes_nothing_but_fires_the_lifecycle() {
        let mut doc = crate::html::parse_html(
            "<body>\
             <script>globalThis.__ran = 'ran';</script>\
             <script>window.addEventListener('DOMContentLoaded', function() {\
                globalThis.__lifecycle = 'dcl-ran';\
             });</script>\
             </body>",
        );
        doc.set_scripting_enabled(false);
        let engine = JsEngine::attach(doc, None, None).expect("attach");

        // Nothing executed: no globals, no listeners (so the DCL dispatch
        // was harmless), and the state transitions still ran to Complete.
        assert_eq!(read_global(&engine, "__ran"), "undefined");
        assert_eq!(read_global(&engine, "__lifecycle"), "undefined");
        assert_eq!(
            engine
                .execute_script("document.readyState")
                .expect("readyState"),
            "complete"
        );
    }

    #[test]
    fn attach_boot_snapshot_does_not_desync_when_a_script_removes_a_later_script() {
        let doc = crate::html::parse_html(
            "<body>\
             <script>\
             var later = document.getElementById('later');\
             later.parentNode.removeChild(later);\
             </script>\
             <script id=\"later\">globalThis.__removedStillRan = 'yes';</script>\
             </body>",
        );
        let engine = JsEngine::attach(doc, None, None).expect("attach");

        // Snapshot-then-execute: the boot collected both sources before any
        // ran, so removing the later script element mid-boot cannot desync
        // the walk and the collected source still executes (the rule pinned
        // in the plan for parser-inserted inline scripts).
        assert_eq!(read_global(&engine, "__removedStillRan"), "yes");
    }

    #[test]
    fn bridge_mutations_mark_dirty_but_creation_does_not() {
        let doc = crate::html::parse_html("<body><p id=\"x\">x</p></body>");
        let engine = JsEngine::try_new(doc).expect("try_new");

        // appendChild marks the document dirty (content changed).
        engine.document.borrow_mut().dirty = false;
        engine
            .execute_script(
                "document.appendChild(document._documentRootRaw(), document.createElement('div'));",
            )
            .expect("appendChild");
        assert!(engine.document.borrow().dirty);

        // removeChild marks the document dirty.
        engine.document.borrow_mut().dirty = false;
        engine
            .execute_script(
                "var x = document.getElementById('x');\
                 x.parentNode.removeChild(x);",
            )
            .expect("removeChild");
        assert!(engine.document.borrow().dirty);

        // createElement does not (a detached node is invisible until
        // appended).
        engine.document.borrow_mut().dirty = false;
        engine
            .execute_script("document.createElement('span');")
            .expect("createElement");
        assert!(!engine.document.borrow().dirty);
    }

    #[test]
    fn dispatch_click_translates_view_coordinates_by_scroll() {
        // Regression test for the 1.7-documented convention (verified gap:
        // dispatch_click hit-tested raw view coordinates). Scrolled
        // document, view coordinates must hit the element under the cursor.
        let mut words = String::new();
        for _ in 0..200 {
            words.push_str("lorem ipsum ");
        }
        let mut doc = crate::html::parse_html(&format!(
            "<html><body><div style=\"height:500px\">spacer</div>\
             <p id=\"b\">hit</p><p>{words}</p></body></html>"
        ));
        let stylesheet = doc.stylesheet.clone();
        crate::css::compute_styles(&mut doc, &stylesheet);
        let mut fonts = cosmic_text::FontSystem::new();
        let mut buffers = std::collections::HashMap::new();
        crate::layout::compute_layout(&mut doc, 240.0, 320.0, &mut fonts, &mut buffers);
        doc.scroll_to(400.0);
        let engine = JsEngine::try_new(doc).expect("try_new");

        // Absolute box center of the paragraph, read from the computed
        // layout (the fixture mirrors the 1.7 pointer test: the paragraph
        // sits directly below the 500 px spacer).
        let (cx, cy_abs) = {
            let doc = engine.document.borrow();
            let p_id = *doc.id_map.get("b").expect("p id");
            let p_taffy = match doc.nodes.get(p_id) {
                Some(Node::Element(data)) => data.taffy_node.expect("p taffy node"),
                _ => panic!("p is not an element"),
            };
            let layout = doc.taffy_tree.layout(p_taffy).expect("p layout");
            (
                layout.location.x + layout.size.width / 2.0,
                layout.location.y + layout.size.height / 2.0,
            )
        };
        assert!(
            cy_abs > 500.0,
            "the fixture must place the target below the scrolled-away spacer"
        );

        engine
            .execute_script(
                "var __b = document.getElementById('b');\
                 __b.addEventListener('click', function(e) {\
                    globalThis.__hit = String(e.target === __b);\
                 });",
            )
            .expect("register listener");

        // View coordinates (absolute y minus the scroll offset): the entry
        // translates internally, so the click lands on the paragraph.
        let result = engine
            .dispatch_click(cx, cy_abs - 400.0)
            .expect("dispatch click");
        assert!(!result.default_prevented);
        assert_eq!(read_global(&engine, "__hit"), "true");
    }
}
