//! Session-layer data model and in-memory storage reference (task 0.20).
//!
//! These types describe state only. They do not capture a live document,
//! serialize bytes, persist to disk, or restore after a crash. Those behaviors
//! belong to the later session tasks. `MemoryStorage` exists to test the
//! versioned `StorageHal` contract without choosing a serialization format.

use crate::hal::{StorageError, StorageHal};

pub const SESSION_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct ScrollOffset {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FormControlState {
    pub name: String,
    pub value: String,
    pub checked: Option<bool>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct SessionSnapshot {
    pub url: String,
    pub scroll_offset: ScrollOffset,
    pub form_state: Vec<FormControlState>,
    pub history_stack: Vec<String>,
    /// Media position in seconds; `None` means no active media position.
    pub media_timestamp: Option<f64>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Session {
    pub tabs: Vec<SessionSnapshot>,
    pub active_tab: usize,
    /// True after a clean shutdown; false marks an unclean exit/crash.
    pub clean_exit_marker: bool,
}

impl Session {
    pub const SCHEMA_VERSION: u32 = SESSION_SCHEMA_VERSION;

    pub fn active_snapshot(&self) -> Option<&SessionSnapshot> {
        self.tabs.get(self.active_tab)
    }
}

/// Typed in-memory storage for contract tests and later host-side harnesses.
/// It is not persistent storage and performs no serialization.
#[derive(Debug, Default)]
pub struct MemoryStorage {
    session: Option<Session>,
}

impl MemoryStorage {
    pub fn new() -> Self {
        Self::default()
    }
}

impl StorageHal for MemoryStorage {
    fn load_session(&self) -> Result<Option<Session>, StorageError> {
        Ok(self.session.clone())
    }

    fn save_session(&mut self, session: Session) -> Result<(), StorageError> {
        self.session = Some(session);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FormControlState, MemoryStorage, ScrollOffset, Session, SessionSnapshot,
        SESSION_SCHEMA_VERSION,
    };
    use crate::hal::{StorageHal, STORAGE_HAL_API_VERSION};

    #[test]
    fn memory_storage_round_trips_complete_session_without_serde() {
        let mut storage = MemoryStorage::new();
        assert_eq!(storage.api_version(), STORAGE_HAL_API_VERSION);
        assert!(storage.load_session().expect("empty load").is_none());

        let session = Session {
            tabs: vec![
                SessionSnapshot {
                    url: "https://example.com/article".to_string(),
                    scroll_offset: ScrollOffset { x: 0.0, y: 420.0 },
                    form_state: vec![FormControlState {
                        name: "query".to_string(),
                        value: "inoda".to_string(),
                        checked: None,
                    }],
                    history_stack: vec![
                        "https://example.com/".to_string(),
                        "https://example.com/article".to_string(),
                    ],
                    media_timestamp: Some(12.5),
                },
                SessionSnapshot {
                    url: "https://example.com/login".to_string(),
                    scroll_offset: ScrollOffset::default(),
                    form_state: vec![FormControlState {
                        name: "remember".to_string(),
                        value: "on".to_string(),
                        checked: Some(true),
                    }],
                    history_stack: vec!["https://example.com/login".to_string()],
                    media_timestamp: None,
                },
            ],
            active_tab: 1,
            clean_exit_marker: false,
        };
        storage
            .save_session(session.clone())
            .expect("save session");
        let loaded = storage.load_session().expect("load session").expect("saved session");

        assert_eq!(loaded, session);
        assert_eq!(Session::SCHEMA_VERSION, SESSION_SCHEMA_VERSION);
        assert_eq!(
            loaded.active_snapshot().map(|tab| tab.url.as_str()),
            Some("https://example.com/login")
        );
        assert!(!loaded.clean_exit_marker);
    }

    #[test]
    fn saving_replaces_the_previous_session() {
        let mut storage = MemoryStorage::new();
        storage
            .save_session(Session {
                clean_exit_marker: true,
                ..Session::default()
            })
            .expect("save first");
        storage
            .save_session(Session {
                clean_exit_marker: false,
                ..Session::default()
            })
            .expect("save replacement");
        assert_eq!(
            storage
                .load_session()
                .expect("load")
                .map(|session| session.clean_exit_marker),
            Some(false)
        );
    }
}
