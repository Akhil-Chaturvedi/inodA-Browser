//! Engine-side event state (implementation-plan tasks 1.4 and 1.10).
//!
//! `Event` is the value the engine owns for one dispatch. A producer builds
//! it, the JS dispatcher consumes it, and `JsEngine::DispatchResult` carries
//! the flags set by the JS-side walk (`default_prevented` and
//! `propagation_stopped`) back to Rust.
//!
//! **Dispatch split:** the engine owns the event state and propagation path;
//! the phase loop runs in the JS polyfill over the engine-provided path.
//! Listener invocation happens only through explicit `JsEngine` dispatch
//! entries; the `Document`-level input methods never construct a
//! `JsEngine`.
//!
//! The keyboard constructor helper resolves its target at the call site:
//! `InputHal::key` (task 1.6) passes `active_element`, falling back to the
//! arena root. Since task 1.10, `JsEngine::dispatch_keyboard` uses the same
//! rule for keydown and re-resolves the keyup target after default actions.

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
/// so it is stored as `event_type`. The JS-side dispatcher reports
/// `preventDefault()` and `stopPropagation()` through
/// `JsEngine::DispatchResult`; these value fields remain false for the
/// engine-produced event value.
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
    /// focused. `JsEngine::dispatch_keyboard` uses the same rule for keydown
    /// and re-resolves the keyup target after default actions.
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
