//! Versioned host-facing engine contracts (task 0.19).
//!
//! `HostHal` is deliberately minimal so later host callbacks can be
//! consolidated without an unversioned breaking change. The desktop and custom
//! OS hosts call the same viewport transition implemented by `Document`.
//! `StorageHal` is the separate versioned typed-session storage contract;
//! Phase 0 does not prescribe serialization or persistence.
//!
//! `InputHal` (task 1.6) is the versioned host input contract, implemented by
//! `Document` in the same pattern as `HostHal`. Until a script runtime
//! attaches to the pipeline (task 1.9), the input entries produce engine-side
//! state only (focus, traversal); JS listener invocation happens exclusively
//! through `JsEngine` dispatch entries, so it simply does not occur from this
//! path (documented two-tier dispatch reality, not simulated). The
//! entry-point shape (key/pointer/focus/scroll) is kept compatible with the
//! T9 keypad vocabulary the OS shell will map later (see `.brain/re/`
//! SYNTHESIS 3.1 and the 1.29 spatial-navigation design).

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
/// Two-tier dispatch reality (pinned): these entries produce `Event` state and
/// engine-side side effects (focus, traversal) with no JS invocation; JS
/// listener invocation happens only through `JsEngine` entries (click today;
/// keyboard at 1.10). Tasks 1.9/1.10 merge the tiers when a runtime attaches
/// to the pipeline. `Document` deliberately holds no `JsEngine` reference.
pub trait InputHal {
    fn api_version(&self) -> u32 {
        INPUT_HAL_API_VERSION
    }

    /// Delivers one key press. Tab moves focus (Shift-Tab backward) among the
    /// focusable set; other keys build the engine-side keyboard event
    /// (`Document::keyboard_event`, target = `active_element` else the arena
    /// root) whose JS dispatch is task 1.10 and whose default actions are
    /// 1.19 -- they update engine state only and mark nothing dirty.
    fn key(&mut self, key: crate::events::KeyData, modifiers: crate::events::Modifiers);

    /// Delivers one pointer click in logical pixels. Sits directly on the
    /// existing `Document::hit_test(px, py) -> Option<NodeId>` contract:
    /// `None` (no element hit) means no event and no state change; a hit
    /// resolves the focus target (self + ancestors, nearest focusable) and
    /// focuses it, or blurs when no focusable ancestor exists. Pointer
    /// interaction beyond click semantics extends when a plan task adds it
    /// (hit-testing refinement is 2.16; activation is 1.19).
    fn pointer(&mut self, x: f32, y: f32, modifiers: crate::events::Modifiers);

    /// Programmatically focuses an element; invalid or freed ids (arena
    /// generational check) are a no-op.
    fn focus_node(&mut self, id: crate::dom::NodeId);

    /// Clears focus.
    fn blur(&mut self);

    /// Scroll request in logical pixels. Contract-only in task 1.6: the
    /// engine scroll behavior (offset, clamping, render translation) is
    /// task 1.7, so the value is accepted and unhandled there.
    fn scroll(&mut self, delta: f32);
}

impl InputHal for crate::dom::Document {
    fn key(&mut self, key: crate::events::KeyData, modifiers: crate::events::Modifiers) {
        if key.key == "Tab" {
            self.traverse_focus(!modifiers.shift);
            return;
        }
        // Other keys: build the engine-side event state; consumption arrives
        // with 1.10 (JS dispatch) and 1.19 (default actions).
        let _ = self.keyboard_event(key, modifiers);
    }

    fn pointer(&mut self, x: f32, y: f32, _modifiers: crate::events::Modifiers) {
        let hit = self.hit_test(x, y);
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

    fn scroll(&mut self, _delta: f32) {
        // Accepted but unhandled: engine scrolling is plan task 1.7.
    }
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

        // Other keys update engine state only (the keyboard event is built,
        // nothing consumes it yet) and mark nothing dirty.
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
        // The scroll entry is contract-only in this task (1.7 owns behavior):
        // accepted, marks nothing dirty, touches no state.
        document.dirty = false;
        InputHal::scroll(&mut document, 42.0);
        assert_eq!(document.active_element, None);
        assert!(!document.dirty);
    }
}
