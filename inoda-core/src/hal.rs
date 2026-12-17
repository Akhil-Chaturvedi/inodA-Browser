//! Versioned host-facing engine contracts (task 0.19).
//!
//! `HostHal` is deliberately minimal so later host callbacks can be
//! consolidated without an unversioned breaking change. The desktop and custom
//! OS hosts call the same viewport transition implemented by `Document`.
//! `StorageHal` is the separate versioned typed-session storage contract;
//! Phase 0 does not prescribe serialization or persistence.
//!
//! `NavigationHal` (task 1.8) is the versioned host navigation contract,
//! implemented by the host in the `StorageHal` pattern (not by `Document`):
//! `reload()` re-loads the current document and `assign(url)` loads `url`.
//! The engine holds it behind `Option<Rc<RefCell<dyn NavigationHal>>>` on
//! `JsEngine` (`set_navigation`; the task-1.9a `attach` takes it as a
//! parameter and installs it before boot scripts run) so script-facing
//! navigation state (`location.reload`/`assign`/`href` setter) reaches a live
//! host callback. Hosts implement it re-entrancy-safe: a callback fired
//! inside script execution must only enqueue its request and return; the
//! host's event loop drains the queue between frames (the desktop shell pins
//! that drain point). With no callback installed, the JS entries log a
//! warning and do nothing — the documented two-tier reality analog, not
//! simulated. Plan task 1.15 grows this concept into the fuller
//! `NavigationCallback` and task 1.28 consolidates it into `HostHal`.
//!
//! `InputHal` (task 1.6) is the versioned host input contract, implemented by
//! `Document` in the same pattern as `HostHal`. Since task 1.10, hosts with a
//! script runtime route keys through `JsEngine::dispatch_keyboard`, which
//! merges the engine and JavaScript tiers: keydown/keyup reach listeners,
//! text-input defaults run unless keydown is prevented, and the host gates
//! its scroll default on the keydown result. Hosts without a runtime keep
//! the `InputHal::key` path unchanged: Tab moves focus and other key events
//! remain engine-state-only. The entry-point shape (key/pointer/focus/scroll)
//! stays compatible with the T9 keypad vocabulary the OS shell will map later
//! (see `.brain/re/` SYNTHESIS 3.1 and the 1.29 spatial-navigation design).
//! Since task 1.7, `scroll(delta)` moves the document scroll offset (a view
//! transform: no dirty, no JS events) and `pointer` receives view
//! coordinates and translates them internally before `hit_test`.

pub const HOST_HAL_API_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
}

impl Viewport {
    pub const DESKTOP_DEFAULT: Self = Self {
        width: 240,
        height: 320,
    };

    pub const fn new(width: u32, height: u32) -> Result<Self, ViewportError> {
        if width == 0 || height == 0 {
            return Err(ViewportError::ZeroSize);
        }
        Ok(Self { width, height })
    }
}

impl Default for Viewport {
    fn default() -> Self {
        Self::DESKTOP_DEFAULT
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewportError {
    ZeroSize,
}

impl std::fmt::Display for ViewportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ZeroSize => write!(formatter, "viewport width and height must be nonzero"),
        }
    }
}

impl std::error::Error for ViewportError {}

pub trait HostHal {
    fn api_version(&self) -> u32 {
        HOST_HAL_API_VERSION
    }

    /// Apply a host viewport transition and invalidate the document render.
    fn set_viewport(&mut self, width: u32, height: u32) -> Result<(), ViewportError>;
}

impl HostHal for crate::dom::Document {
    fn set_viewport(&mut self, width: u32, height: u32) -> Result<(), ViewportError> {
        crate::dom::Document::set_viewport(self, width, height)
    }
}

pub const INPUT_HAL_API_VERSION: u32 = 1;

/// Versioned host input contract (plan task 1.6), implemented by `Document`.
///
/// This trait remains the no-runtime path: entries produce `Event` state and
/// engine-side side effects (focus, traversal) with no JS invocation. Since
/// task 1.10, a host with a runtime calls `JsEngine::dispatch_keyboard` for
/// keys instead of `InputHal::key`; `Document` deliberately holds no
/// `JsEngine` reference.
pub trait InputHal {
    fn api_version(&self) -> u32 {
        INPUT_HAL_API_VERSION
    }

    /// Delivers one key press on the no-runtime path. Tab moves focus
    /// (Shift-Tab backward) among the focusable set; other keys build the
    /// engine-side keyboard event (`Document::keyboard_event`, target =
    /// `active_element` else the arena root) and mark nothing dirty.
    /// Runtime hosts use `JsEngine::dispatch_keyboard` for the merged path.
    fn key(&mut self, key: crate::events::KeyData, modifiers: crate::events::Modifiers);

    /// Delivers one pointer click in **view coordinates** (logical pixels):
    /// the entry adds the current scroll offset to `y` internally before the
    /// absolute-document-coordinate `hit_test` (plan task 1.7 convention —
    /// callers never translate). Sits directly on the existing
    /// `Document::hit_test(px, py) -> Option<NodeId>` contract: `None` (no
    /// element hit) means no event and no state change; a hit resolves the
    /// focus target (self + ancestors, nearest focusable) and focuses it, or
    /// blurs when no focusable ancestor exists. Pointer interaction beyond
    /// click semantics extends when a plan task adds it (hit-testing
    /// refinement is 2.16; activation is 1.19).
    fn pointer(&mut self, x: f32, y: f32, modifiers: crate::events::Modifiers);

    /// Programmatically focuses an element; invalid or freed ids (arena
    /// generational check) are a no-op.
    fn focus_node(&mut self, id: crate::dom::NodeId);

    /// Clears focus.
    fn blur(&mut self);

    /// Scroll request in logical pixels (plan task 1.7): routes to
    /// `Document::scroll_by`, so positive deltas move the view toward the
    /// document bottom and negative toward the top (the JS `scrollBy`
    /// direction); the offset clamps to `[0, max_scroll_y()]` and a clamped
    /// no-op changes nothing. Hosts translate their own scroll sources
    /// (wheel orientation, page/line steps) into this semantic before the
    /// call. Never marks `Document::dirty` — scrolling is a view transform;
    /// it dispatches no JS events (two-tier dispatch).
    fn scroll(&mut self, delta: f32);
}

impl InputHal for crate::dom::Document {
    fn key(&mut self, key: crate::events::KeyData, modifiers: crate::events::Modifiers) {
        if key.key == "Tab" {
            self.traverse_focus(!modifiers.shift);
            return;
        }
        // Other keys build engine-side event state on the no-runtime path.
        // Runtime hosts use JsEngine::dispatch_keyboard for JS dispatch.
        let _ = self.keyboard_event(key, modifiers);
    }

    fn pointer(&mut self, x: f32, y: f32, _modifiers: crate::events::Modifiers) {
        // View -> document coordinate translation (plan task 1.7): hit_test
        // operates on absolute document coordinates, input arrives in view
        // coordinates, and the entry points translate internally so callers
        // never do. Render translation is the mirror image (-scroll_y inside
        // the draw walk); the two must never be conflated.
        let hit = self.hit_test(x, y + self.scroll_y());
        match hit.map(|node| self.focus_target_for_hit(node)) {
            Some(Some(target)) => self.focus_node(target),
            Some(None) => self.blur(),
            None => {}
        }
    }

    fn focus_node(&mut self, id: crate::dom::NodeId) {
        crate::dom::Document::focus_node(self, id)
    }

    fn blur(&mut self) {
        crate::dom::Document::blur(self)
    }

    fn scroll(&mut self, delta: f32) {
        self.scroll_by(delta);
    }
}

pub const NAVIGATION_HAL_API_VERSION: u32 = 1;

/// Versioned host navigation contract (plan task 1.8), implemented by the
/// host in the `StorageHal` pattern. Held by `JsEngine` as
/// `Option<Rc<RefCell<dyn NavigationHal>>>` and reached only through the
/// `location` JS surface. Re-entrancy rule (pinned): a callback fired inside
/// script execution or timer dispatch only enqueues its request and returns
/// immediately — no pipeline work (parse, style, layout, render) may run
/// inside the call; the host drains its queue between frames.
pub trait NavigationHal {
    fn api_version(&self) -> u32 {
        NAVIGATION_HAL_API_VERSION
    }

    /// Re-loads the current document (a fresh load; the desktop shell resets
    /// scroll to 0 — restoration is plan task 5.28).
    fn reload(&mut self);

    /// Loads `url` as a new document. URL resolution is the host's business
    /// (engine task 1.13); the desktop shell treats the string as a file
    /// path.
    fn assign(&mut self, url: &str);
}

pub const STORAGE_HAL_API_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageError {
    pub message: String,
}

impl StorageError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for StorageError {}

/// Versioned typed session storage implemented by the host.
///
/// Session values cross the trait without a mandated byte format. Persistent
/// hosts may choose serialization later; Phase 0 supplies only this contract
/// and the in-memory reference implementation.
pub trait StorageHal {
    fn api_version(&self) -> u32 {
        STORAGE_HAL_API_VERSION
    }

    fn load_session(&self) -> Result<Option<crate::session::Session>, StorageError>;
    fn save_session(&mut self, session: crate::session::Session) -> Result<(), StorageError>;
}

#[cfg(test)]
mod tests {
    use super::{HostHal, Viewport, HOST_HAL_API_VERSION};
    use crate::{css, html, layout};
    use cosmic_text::FontSystem;
    use std::collections::HashMap;

    #[test]
    fn viewport_contract_round_trips_portrait_and_landscape() {
        let mut document = html::parse_html(
            "<div style=\"width:100vw;height:50vh\">viewport</div>",
        );
        let stylesheet = document.stylesheet.clone();
        css::compute_styles(&mut document, &stylesheet);
        assert_eq!(HostHal::api_version(&document), HOST_HAL_API_VERSION);

        let mut fonts = FontSystem::new();
        let mut buffers = HashMap::new();
        let mut dimensions = |document: &mut crate::dom::Document| {
            layout::compute_layout(
                document,
                document.viewport().width as f32,
                document.viewport().height as f32,
                &mut fonts,
                &mut buffers,
            );
            let (_, node) = document
                .nodes
                .iter()
                .find(|(_, node)| {
                    matches!(node, crate::dom::Node::Element(element) if &*element.tag_name == "div")
                })
                .expect("div node");
            let crate::dom::Node::Element(element) = node else {
                unreachable!()
            };
            let layout = document
                .taffy_tree
                .layout(element.taffy_node.expect("taffy node"))
                .expect("layout");
            (layout.size.width, layout.size.height)
        };

        assert_eq!(dimensions(&mut document), (240.0, 160.0));
        document.dirty = false;
        document
            .set_viewport(320, 240)
            .expect("landscape viewport");
        assert!(document.dirty);
        assert_eq!(document.viewport(), Viewport::new(320, 240).unwrap());
        assert_eq!(dimensions(&mut document), (320.0, 120.0));
        document
            .set_viewport(240, 320)
            .expect("portrait viewport");
        assert_eq!(dimensions(&mut document), (240.0, 160.0));
    }

    #[test]
    fn viewport_rejects_zero_and_skips_noop_invalidation() {
        let mut document = crate::dom::Document::new();
        let original = document.viewport();
        assert!(document.set_viewport(0, 320).is_err());
        assert!(document.set_viewport(240, 0).is_err());
        assert_eq!(document.viewport(), original);

        document.dirty = false;
        document
            .set_viewport(original.width, original.height)
            .expect("unchanged viewport");
        assert!(!document.dirty);
    }

    // ---- InputHal + focus model (plan task 1.6); pure Document-level ----

    use super::InputHal;
    use crate::dom::{Document, NodeId};
    use crate::events::{KeyData, Modifiers};

    fn focus_test_document() -> Document {
        html::parse_html(
            "<body>\
             <a id=\"link\" href=\"#\">link</a>\
             <a id=\"bare\">bare</a>\
             <button id=\"btn\">b</button>\
             <input id=\"in\">\
             <select id=\"sel\"></select>\
             <textarea id=\"ta\"></textarea>\
             <div id=\"tab0\" tabindex=\"0\">t0</div>\
             <div id=\"tabneg\" tabindex=\"-1\">tn</div>\
             <template><button id=\"tplbtn\">t</button></template>\
             <div id=\"hidden\" style=\"display:none\"><a id=\"hiddenlink\" href=\"#\">h</a></div>\
             <div id=\"vinvis\" style=\"visibility:hidden\"><a id=\"vlink\" href=\"#\">v</a></div>\
             <div id=\"plain\"><strong id=\"strong\">s</strong></div>\
             </body>",
        )
    }

    fn id_of(document: &Document, name: &str) -> NodeId {
        *document.id_map.get(name).expect(name)
    }

    fn styled(document: &mut Document) {
        let stylesheet = document.stylesheet.clone();
        css::compute_styles(document, &stylesheet);
    }

    #[test]
    fn focusable_set_follows_tag_href_tabindex_and_rendered_rules() {
        let mut document = focus_test_document();
        styled(&mut document);
        let names: Vec<String> = document
            .focusable_elements()
            .into_iter()
            .map(|id| {
                // Recover the id attribute for readable assertions.
                match document.nodes.get(id) {
                    Some(crate::dom::Node::Element(data)) => data
                        .attributes
                        .iter()
                        .find(|(k, _)| k == "id")
                        .map(|(_, v)| v.clone())
                        .unwrap_or_else(|| data.tag_name.to_string()),
                    _ => String::new(),
                }
            })
            .collect();
        assert_eq!(
            names,
            vec!["link", "btn", "in", "sel", "ta", "tab0"],
            "a[href], button/input/select/textarea, tabindex>=0 are focusable; \
             bare anchors and tabindex=-1 are not; template and hidden subtrees are skipped"
        );
    }

    #[test]
    fn tab_traversal_wraps_and_starts_from_empty_focus() {
        let mut document = focus_test_document();
        styled(&mut document);
        let link = id_of(&document, "link");
        let btn = id_of(&document, "btn");
        let ta = id_of(&document, "ta");
        let tab0 = id_of(&document, "tab0");
        let tabneg = id_of(&document, "tabneg");

        // From empty focus: Tab -> first, Shift-Tab -> last.
        document.traverse_focus(true);
        assert_eq!(document.active_element, Some(link));
        document.blur();
        document.traverse_focus(false);
        assert_eq!(document.active_element, Some(tab0));

        // Forward walk with wrap-around: link -> ... -> tab0 -> link.
        document.focus_node(link);
        document.traverse_focus(true);
        assert_eq!(document.active_element, Some(btn));
        document.focus_node(tab0);
        document.traverse_focus(true);
        assert_eq!(document.active_element, Some(link), "last -> first wraps");

        // Backward walk with wrap-around: link -> tab0 -> ta.
        document.focus_node(link);
        document.traverse_focus(false);
        assert_eq!(document.active_element, Some(tab0), "first -> last wraps");
        document.traverse_focus(false);
        assert_eq!(document.active_element, Some(ta));

        // tabindex="-1" is never Tab-reachable but is programmatically focusable.
        document.focus_node(tabneg);
        assert_eq!(document.active_element, Some(tabneg));
        document.traverse_focus(true);
        assert_ne!(document.active_element, Some(tabneg));

        // Traversal re-reads the set; an empty focusable set is a no-op.
        let mut empty = Document::new();
        empty.traverse_focus(true);
        assert_eq!(empty.active_element, None);
        empty.traverse_focus(false);
        assert_eq!(empty.active_element, None);
    }

    #[test]
    fn input_hal_key_routes_tab_and_leaves_other_keys_untouched() {
        let mut document = focus_test_document();
        styled(&mut document);
        let link = id_of(&document, "link");
        let btn = id_of(&document, "btn");

        document.focus_node(link);
        document.dirty = false;
        InputHal::key(
            &mut document,
            KeyData { key: "Tab".to_string(), code: "Tab".to_string(), key_code: 9 },
            Modifiers::default(),
        );
        assert_eq!(document.active_element, Some(btn));
        assert!(document.dirty, "focus change marks the document dirty");

        document.dirty = false;
        InputHal::key(
            &mut document,
            KeyData { key: "Tab".to_string(), code: "Tab".to_string(), key_code: 9 },
            Modifiers { shift: true, ..Modifiers::default() },
        );
        assert_eq!(document.active_element, Some(link), "Shift-Tab goes backward");
        assert!(document.dirty);

        // Other keys build engine-side event state on the no-runtime path
        // and mark nothing dirty.
        document.dirty = false;
        InputHal::key(
            &mut document,
            KeyData { key: "Enter".to_string(), code: "Enter".to_string(), key_code: 13 },
            Modifiers::default(),
        );
        assert_eq!(document.active_element, Some(link));
        assert!(!document.dirty);
    }

    #[test]
    fn keyboard_event_resolves_target_active_element_else_root() {
        let mut document = focus_test_document();
        styled(&mut document);
        let key = KeyData { key: "a".to_string(), code: "KeyA".to_string(), key_code: 65 };

        let event = document.keyboard_event(key.clone(), Modifiers::default());
        assert_eq!(event.target, document.root_id, "nothing focused -> arena root");

        let link = id_of(&document, "link");
        document.focus_node(link);
        let event = document.keyboard_event(key, Modifiers::default());
        assert_eq!(event.target, link, "focused -> active_element");
        assert_eq!(event.event_type, "keydown");
    }

    #[test]
    fn pointer_click_focuses_nearest_focusable_or_blurs() {
        let mut document = focus_test_document();
        styled(&mut document);
        let mut fonts = FontSystem::new();
        let mut buffers = HashMap::new();
        layout::compute_layout(&mut document, 240.0, 320.0, &mut fonts, &mut buffers);

        let link = id_of(&document, "link");
        let strong = id_of(&document, "strong");

        // Absolute box center: taffy reports each box relative to its parent,
        // so the walk sums ancestor locations (all nodes here are static
        // in-flow, matching hit_test's offset accumulation).
        let center_of = |document: &Document, node: NodeId| {
            let taffy_id = match document.nodes.get(node) {
                Some(crate::dom::Node::Element(data)) => data.taffy_node.expect("taffy node"),
                _ => panic!("not an element"),
            };
            let box_layout = document.taffy_tree.layout(taffy_id).expect("layout");
            let mut x = box_layout.location.x + box_layout.size.width / 2.0;
            let mut y = box_layout.location.y + box_layout.size.height / 2.0;
            let mut ancestor = document.parent_of(node);
            while let Some(parent) = ancestor {
                if let Some(crate::dom::Node::Element(data)) = document.nodes.get(parent) {
                    if let Some(parent_taffy) = data.taffy_node {
                        if let Ok(parent_layout) = document.taffy_tree.layout(parent_taffy) {
                            x += parent_layout.location.x;
                            y += parent_layout.location.y;
                        }
                    }
                }
                ancestor = document.parent_of(parent);
            }
            (x, y)
        };

        // Click on the anchor's text (a text-node hit) resolves to the anchor.
        let (lx, ly) = center_of(&document, link);
        InputHal::pointer(&mut document, lx, ly, Modifiers::default());
        assert_eq!(document.active_element, Some(link));

        // A <strong> inside a non-focusable div has no focusable ancestor:
        // the click blurs to no-focus.
        document.focus_node(link);
        let (sx, sy) = center_of(&document, strong);
        InputHal::pointer(&mut document, sx, sy, Modifiers::default());
        assert_eq!(
            document.active_element,
            None,
            "no focusable ancestor clears focus"
        );

        // A miss (no element hit) changes nothing.
        document.focus_node(link);
        InputHal::pointer(&mut document, 5000.0, 5000.0, Modifiers::default());
        assert_eq!(document.active_element, Some(link));
    }

    #[test]
    fn focus_node_rejects_invalid_ids_and_removal_clears_focus() {
        let mut document = focus_test_document();
        styled(&mut document);
        let link = id_of(&document, "link");

        // Invalid (stale generational) id: no-op.
        let stale = NodeId::from_raw_parts(9999, 9999);
        InputHal::focus_node(&mut document, stale);
        assert_eq!(document.active_element, None);

        document.focus_node(link);
        assert_eq!(document.active_element, Some(link));

        // Blur clears; a second blur is a no-op.
        InputHal::blur(&mut document);
        assert_eq!(document.active_element, None);
        document.dirty = false;
        InputHal::blur(&mut document);
        assert!(!document.dirty);

        // Removing the focused node clears focus (subtree-inclusive).
        document.focus_node(link);
        document.remove_node(link);
        assert_eq!(
            document.active_element,
            None,
            "node removal clears a dangling active_element"
        );
    }

    #[test]
    fn input_hal_contract_version_matches() {
        let mut document = focus_test_document();
        styled(&mut document);
        assert_eq!(InputHal::api_version(&document), super::INPUT_HAL_API_VERSION);
        // Pre-layout there is no scrollable range, so the scroll entry is a
        // clamped no-op here: it touches no focus state and marks nothing
        // dirty (scrolling is a view transform, not content state).
        document.dirty = false;
        InputHal::scroll(&mut document, 42.0);
        assert_eq!(document.active_element, None);
        assert_eq!(document.scroll_y(), 0.0);
        assert!(!document.dirty);
    }

    // ---- Scrolling v1 (plan task 1.7); pure Document-level ----

    /// A tall document: a 500 px spacer, a focusable anchor, then a long
    /// paragraph so the content exceeds the 240x320 viewport. (The spacer
    /// carries text because empty elements collapse to zero-height boxes in
    /// the current layout.)
    fn scroll_test_document() -> Document {
        let mut words = String::new();
        for _ in 0..200 {
            words.push_str("lorem ipsum ");
        }
        html::parse_html(&format!(
            "<body><div style=\"height:500px\">spacer</div>\
             <a id=\"link\" href=\"#\">link</a>\
             <p>{words}</p></body>"
        ))
    }

    fn scroll_layout(document: &mut Document, width: f32, height: f32) {
        let stylesheet = document.stylesheet.clone();
        css::compute_styles(document, &stylesheet);
        let mut fonts = FontSystem::new();
        let mut buffers = HashMap::new();
        layout::compute_layout(document, width, height, &mut fonts, &mut buffers);
    }

    #[test]
    fn scroll_clamps_at_both_ends_and_fresh_documents_start_at_zero() {
        let mut document = scroll_test_document();
        assert_eq!(document.scroll_y(), 0.0, "fresh Document starts at 0");
        scroll_layout(&mut document, 240.0, 320.0);

        let max = document.max_scroll_y();
        assert!(max > 0.0, "the fixture is taller than the viewport");

        document.scroll_by(1.0e9);
        assert_eq!(document.scroll_y(), max, "bottom clamp");

        document.scroll_by(-1.0e9);
        assert_eq!(document.scroll_y(), 0.0, "top clamp");

        document.scroll_to(50.0);
        assert_eq!(document.scroll_y(), 50.0, "absolute scroll_to");
        document.scroll_to(-10.0);
        assert_eq!(document.scroll_y(), 0.0, "scroll_to clamps at the top");
        document.scroll_to(max + 10.0);
        assert_eq!(document.scroll_y(), max, "scroll_to clamps at the bottom");

        // Non-finite requests are ignored (defensive; no panic, no change).
        document.scroll_to(f32::NAN);
        assert_eq!(document.scroll_y(), max);
    }

    #[test]
    fn scroll_is_a_view_transform_and_never_marks_dirty() {
        let mut document = scroll_test_document();
        scroll_layout(&mut document, 240.0, 320.0);
        document.dirty = false;

        document.scroll_by(120.0);
        assert_eq!(document.scroll_y(), 120.0);
        assert!(!document.dirty, "scroll must not mark the document dirty");

        document.scroll_by(-30.0);
        assert_eq!(document.scroll_y(), 90.0);
        assert!(!document.dirty);

        // An in-range scroll_to that lands on the current offset is a no-op.
        document.scroll_to(90.0);
        assert_eq!(document.scroll_y(), 90.0);
        assert!(!document.dirty);
    }

    #[test]
    fn viewport_resize_reclamps_the_stored_offset() {
        let mut document = scroll_test_document();
        scroll_layout(&mut document, 240.0, 320.0);
        document.scroll_to(1.0e9);
        assert_eq!(document.scroll_y(), document.max_scroll_y());

        // Grow the viewport: the retained (pre-resize) layout proves the
        // stored offset out of range for the taller viewport already, so
        // set_viewport clamps it; the fresh layout agrees here.
        crate::hal::HostHal::set_viewport(&mut document, 240, 640).expect("viewport");
        assert!(
            document.scroll_y() <= document.max_scroll_y(),
            "set_viewport must clamp against the retained layout"
        );

        // A width grow reflows the text shorter than the pre-resize layout
        // could know: the pre-clamp cannot finalize this (the retained
        // layout's max is larger than the fresh one), so the post-pipeline
        // clamp in compute_layout must lower the offset.
        let mut reflow = scroll_test_document();
        scroll_layout(&mut reflow, 240.0, 320.0);
        reflow.scroll_to(1.0e9);
        let narrow_max = reflow.scroll_y();
        crate::hal::HostHal::set_viewport(&mut reflow, 960, 320).expect("viewport");
        assert_eq!(reflow.scroll_y(), narrow_max, "pre-clamp uses the retained layout");
        scroll_layout(&mut reflow, 960.0, 320.0);
        assert!(
            reflow.scroll_y() < narrow_max,
            "the fresh (wider, shorter) layout must finalize the clamp"
        );
        assert_eq!(reflow.scroll_y(), reflow.max_scroll_y());
    }

    #[test]
    fn input_hal_scroll_routes_to_scroll_by() {
        let mut document = scroll_test_document();
        scroll_layout(&mut document, 240.0, 320.0);
        let max = document.max_scroll_y();
        document.dirty = false;

        InputHal::scroll(&mut document, 100.0);
        assert_eq!(document.scroll_y(), 100.0);
        InputHal::scroll(&mut document, -40.0);
        assert_eq!(document.scroll_y(), 60.0);
        InputHal::scroll(&mut document, 1.0e9);
        assert_eq!(document.scroll_y(), max);
        assert!(!document.dirty, "scroll must not mark the document dirty");
    }

    #[test]
    fn input_hal_pointer_translates_view_coordinates_by_scroll() {
        let mut document = scroll_test_document();
        scroll_layout(&mut document, 240.0, 320.0);

        // The anchor sits directly below the 500 px spacer. At scroll 400,
        // view y=110 points at absolute y=510 -- inside the anchor. Without
        // the internal translation, view (5, 110) would land in the spacer
        // (absolute y=110) and blur instead of focusing.
        document.scroll_to(400.0);
        assert!(document.hit_test(5.0, 510.0).is_some(), "absolute probe hits the anchor");
        InputHal::pointer(&mut document, 5.0, 110.0, Modifiers::default());
        assert_eq!(
            document.active_element,
            Some(id_of(&document, "link")),
            "pointer at view coordinates must hit the element under the cursor"
        );

        // A view point over the spacer (no focusable ancestor) blurs, proving
        // the translation also moves misses into the scrolled-away region.
        InputHal::pointer(&mut document, 5.0, 10.0, Modifiers::default());
        assert_eq!(document.active_element, None);
    }
}
