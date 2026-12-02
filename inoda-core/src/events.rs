//! Engine-side event state (implementation-plan task 1.4).
//!
//! `Event` is the value the engine owns for one dispatch: the producer
//! (pointer hit-test today, `InputHal` keyboard entry from task 1.6) builds
//! it, the JS dispatcher consumes it, and the flags the JS-side walk sets
//! (`default_prevented`, `propagation_stopped`) are read back into it.
//!
//! **Dispatch split (pinned by the plan):** the engine owns the event state
//! and (from task 1.5) the propagation path; the phase loop runs in the JS
//! polyfill over the engine-provided path. Until a script runtime attaches
//! to the pipeline (task 1.9), listener invocation only happens through
//! explicit `JsEngine` dispatch entries; the `Document`-level input methods
//! never construct a `JsEngine`.
//!
//! The keyboard constructor helper resolves its target at the call site:
//! `InputHal::key` (task 1.6) passes `active_element`, falling back to the
//! arena root; the `JsEngine` keyboard dispatch entry arrives with 1.10.

use crate::dom::NodeId;

/// Key identification carried by keyboard events.
///
/// Mirrors the Web API triple: `key` is the produced-character string
/// (e.g. "Enter", "a"), `code` is the physical key string (e.g. "Enter",
/// "KeyA"), and `key_code` is the legacy numeric `keyCode`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyData {
    pub key: String,
    pub code: String,
    pub key_code: u32,
}

/// Modifier key state at event time (ctrl/alt/shift/meta).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

/// One dispatchable DOM event.
///
/// The task text names the type field `type`; Rust reserves that keyword,
/// so it is stored as `event_type`. `default_prevented` and
/// `propagation_stopped` start false and are only ever set by the JS-side
/// dispatcher (`preventDefault()` / `stopPropagation()`), which the engine
/// reads back after the walk.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub event_type: String,
    pub target: NodeId,
    pub key: Option<KeyData>,
    pub modifiers: Modifiers,
    pub default_prevented: bool,
    pub propagation_stopped: bool,
}

impl Event {
    /// Builds a pointer-style event with no key data and no modifiers held.
    pub fn new(event_type: impl Into<String>, target: NodeId) -> Self {
        Event {
            event_type: event_type.into(),
            target,
            key: None,
            modifiers: Modifiers::default(),
            default_prevented: false,
            propagation_stopped: false,
        }
    }

    /// Keyboard event constructor helper (plan task 1.4).
    ///
    /// The caller resolves the target: `InputHal::key` (task 1.6) passes
    /// `active_element`, falling back to the arena root when nothing is
    /// focused. The `JsEngine` keyboard dispatch entry arrives with 1.10;
    /// until then no keyboard event reaches JS from the pipeline.
    pub fn keyboard(key: KeyData, modifiers: Modifiers, target: NodeId) -> Self {
        Event {
            event_type: "keydown".to_string(),
            target,
            key: Some(key),
            modifiers,
            default_prevented: false,
            propagation_stopped: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Event, KeyData, Modifiers};
    use crate::dom::{Document, ElementData, LocalName, Node};
    use string_cache::DefaultAtom;

    fn element(doc: &mut Document, tag: &str) -> crate::dom::NodeId {
        doc.add_node(Node::Element(ElementData::new(LocalName::Standard(
            DefaultAtom::from(tag),
        ))))
    }

    #[test]
    fn new_event_defaults_and_fields() {
        let mut doc = Document::new();
        let id = element(&mut doc, "div");
        let event = Event::new("click", id);
        assert_eq!(event.event_type, "click");
        assert_eq!(event.target, id);
        assert_eq!(event.key, None);
        assert_eq!(event.modifiers, Modifiers::default());
        assert!(!event.default_prevented);
        assert!(!event.propagation_stopped);
    }

    #[test]
    fn keyboard_event_carries_key_and_modifiers() {
        let mut doc = Document::new();
        let target = element(&mut doc, "body");
        let key = KeyData {
            key: "Enter".to_string(),
            code: "Enter".to_string(),
            key_code: 13,
        };
        let modifiers = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let event = Event::keyboard(key, modifiers, target);
        assert_eq!(event.event_type, "keydown");
        assert_eq!(event.target, target);
        let carried = event.key.expect("keyboard event carries key data");
        assert_eq!((carried.key.as_str(), carried.code.as_str(), carried.key_code), ("Enter", "Enter", 13));
        assert!(event.modifiers.shift);
        assert!(!event.modifiers.ctrl);
        assert!(!event.default_prevented);
        assert!(!event.propagation_stopped);
    }
}
