//! Versioned host-facing engine contracts (task 0.19).
//!
//! `HostHal` is deliberately minimal so later host callbacks can be
//! consolidated without an unversioned breaking change. The desktop and custom
//! OS hosts call the same viewport transition implemented by `Document`.
//! `StorageHal` is the separate versioned typed-session storage contract;
//! Phase 0 does not prescribe serialization or persistence.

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
        assert_eq!(document.api_version(), HOST_HAL_API_VERSION);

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
}
