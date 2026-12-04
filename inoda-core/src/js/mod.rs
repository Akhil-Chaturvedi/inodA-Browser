//! JavaScript execution module.
//!
//! Embeds QuickJS via `rquickjs`. Exposes a subset of the Web API:
//! - `console.log`, `console.warn`, `console.error` (print to stdout)
//! - `document.getElementById`, `document.querySelector` (return native `NodeHandle` objects)
//! - `document.createElement`, `document.appendChild` (mutate the arena DOM)
//! - `document.activeElement` (focused element or null; the task-1.6 focus model)
//! - `scrollY` (getter property), `scrollTo(x, y)`, `scrollBy(x, y)` (document scroll state; the scroll event dispatches through the standard path on change; plan task 1.7)
//! - `element.addEventListener` / `document.addEventListener` (listener registries with `{capture, once, passive}` options; invoked by the event dispatch below)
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
//! the page never touched the node; path nodes without a wrapper-cache entry
//! are skipped. Each node's listeners are invoked over a snapshot of the
//! live list (mid-dispatch additions and removals affect only later
//! dispatches); `once` entries auto-remove; `stopPropagation` skips
//! remaining nodes and phases (`stopImmediatePropagation` is out of scope);
//! the flags read back as [`DispatchResult`]. Keyboard events reach JS with
//! 1.10 (the engine-side keyboard constructor lives in
//! `events::Event::keyboard` for task 1.6).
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
//! **Design decision — `Rc<RefCell<Document>>`:** The Document is held behind
//! `Rc<RefCell<Document>>` rather than `Arc<Mutex<Document>>` because QuickJS is
//! single-threaded. All JS operations are synchronous and serialized through the
//! RefCell borrow. Reentrancy (a JS callback triggering another borrow) would panic,
//! but the cooperative event loop architecture prevents this: `pump()` fires one
//! callback at a time, and `dispatch_click` borrows for the hit-test, releases,
//! then borrows for JS execution. No callback can overlap with another borrow.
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
    pub fn dispatch_click(&self, x: f32, y: f32) -> Result<DispatchResult, JsEngineError> {
        let hit = {
            let doc = self.document.borrow();
            doc.hit_test(x, y)
        };
        match hit {
            Some(node_id) => self.dispatch_event(crate::events::Event::new("click", node_id)),
            None => Ok(DispatchResult::default()),
        }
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

    /// Takes the installed navigation callback out of its shared slot.
    /// Cloning the `Rc` keeps the engine-side slot untouched; the clone is
    /// dropped before any JS callback can run (no native holds a borrow
    /// across a callback — the established re-entrancy rule).
    fn navigation_callback(
        slot: &Rc<RefCell<Option<Rc<RefCell<dyn crate::hal::NavigationHal>>>>>,
    ) -> Option<Rc<RefCell<dyn crate::hal::NavigationHal>>> {
        slot.borrow().clone()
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
                        let mut old_id = None;
                        let mut is_class = false;
                        let mut is_style = false;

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
                                }
                            }
                        }

                        if let Some(crate::dom::Node::Element(data)) = doc.nodes.get_mut(node_id) {
                            data.styles_dirty = true;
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
                        let index = doc.add_node(crate::dom::Node::Element(data));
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

            // _garbageCollectNodeRaw: invoked natively by JS FinalizationRegistry
            let gc_func = js_try(
                rquickjs::Function::new(ctx.clone(), {
                    let doc_ref = doc_ref.clone();
                    move |node_key: rquickjs::Array<'_>| {
                        if let (Ok(idx), Ok(gen_val)) =
                            (node_key.get::<u32>(0), node_key.get::<u64>(1))
                        {
                            let node_id = NodeId::from_raw_parts(idx as usize, gen_val);
                            let mut doc = doc_ref.borrow_mut();
                            doc.try_cleanup_node(node_id);
                        }
                    }
                }),
                "Function _garbageCollectNodeRaw",
            )?;
            js_try(
                document_obj.set("_garbageCollectNodeRaw", gc_func),
                "document _garbageCollectNodeRaw",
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
                    document.__nodeRegistry = new FinalizationRegistry(key => {
                        let mapKey = BigInt(key[0]) | (BigInt(key[1]) << 32n);
                        document.__nodeCache.delete(mapKey);
                        document._garbageCollectNodeRaw(key);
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
                        // (the document object at the root endpoint, the cached
                        // wrapper elsewhere). Path nodes without a wrapper-cache
                        // entry are skipped: no listeners can exist on unwrapped
                        // nodes. The target was force-wrapped above, so it is
                        // never skipped.
                        function listenerHolderFor(mapKey) {
                            if (mapKey === rootMapKey) {
                                return { store: document.__listeners, node: document };
                            }
                            let cachedRef = document.__nodeCache.get(mapKey);
                            if (!cachedRef) return null;
                            let wrapper = cachedRef.deref();
                            if (!wrapper) return null;
                            return { store: wrapper.__listeners, node: wrapper };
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
                            let holder = listenerHolderFor(mapKey);
                            if (!holder || !holder.store || !holder.store[event.type]) return;
                            let snapshot = holder.store[event.type].slice();
                            for (let entry of snapshot) {
                                if (phase === "capture" && !entry.capture) continue;
                                if (phase === "bubble" && entry.capture) continue;
                                if (entry.once) {
                                    let live = holder.store[event.type];
                                    let at = live.indexOf(entry);
                                    if (at !== -1) live.splice(at, 1);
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
                    // `passive` is stored for parity; nothing to opt out of
                    // in v1.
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
                            this.__listeners = this.__listeners || {};
                            this.__listeners[eventType] = this.__listeners[eventType] || [];
                            this.__listeners[eventType].push(document._makeListener(options, cb));
                        };
                        proto.removeEventListener = function(eventType, cb, capture) {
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

    /// Pump the timer queue. Fires all expired timers whose delay has elapsed.
    /// Returns (number of timers fired, whether pending JS jobs remain).
    /// The host application should call this on each iteration of its event loop.
    pub fn pump(&self) -> (u32, bool) {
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

        // passive is accepted and stored (default-action machinery is later);
        // a passive capture listener still runs in the capture phase.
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
}
