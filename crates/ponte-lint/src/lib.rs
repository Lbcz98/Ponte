//! Checks around an edit.
//!
//! * [`lint_edit`] runs before an edit is applied: does the layer exist, does the edit suit it,
//!   are the values valid, and do they match the design system?
//! * [`lint_geometry`] runs on laid-out layers: collapse, overflow, clipping, overlap, contrast.
//!
//! Findings name layers by GUID and never contain layer names or text.

mod geometry;
mod schema;

use ponte_core::{guid_as_text, Guid};
use serde::{Serialize, Serializer};

pub use geometry::{contrast_ratio, lint_geometry, GeometryOptions, TextFit};
pub use schema::lint_edit;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    /// The edit would fail, or the result is broken.
    Error,
    /// Worth a look, but may be intended.
    Warning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Rule {
    /// The layer does not exist.
    UnknownLayer,
    /// The edit does not suit this layer.
    NotApplicable,
    /// A value is not a number, or out of range.
    InvalidValue,
    /// The layer already has this value.
    NoEffect,
    /// The layer would stop hugging its content or filling its parent.
    Detaches,
    /// The value is not a design-system token.
    OffToken,
    /// The layer has content, but no width or no height.
    Collapsed,
    /// Content is larger than its box.
    Overflow,
    /// Content is cut off by a layer that clips.
    Clipped,
    /// Layers that should sit apart cover each other.
    Overlap,
    /// Text is hard to read on what lies behind it.
    LowContrast,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Finding {
    pub rule: Rule,
    pub severity: Severity,
    #[serde(serialize_with = "guid_as_text")]
    pub guid: Guid,
    /// The other layer involved, if any.
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "optional_guid")]
    pub related: Option<Guid>,
    pub message: String,
}

impl Finding {
    fn new(rule: Rule, severity: Severity, guid: Guid, message: impl Into<String>) -> Self {
        Self {
            rule,
            severity,
            guid,
            related: None,
            message: message.into(),
        }
    }

    fn with(mut self, related: Guid) -> Self {
        self.related = Some(related);
        self
    }
}

fn optional_guid<S: Serializer>(guid: &Option<Guid>, serializer: S) -> Result<S::Ok, S::Error> {
    match guid {
        Some(guid) => guid_as_text(guid, serializer),
        None => serializer.serialize_none(),
    }
}

/// Pixels with at most one decimal.
fn px(v: f32) -> String {
    let v = (v * 10.0).round() / 10.0;
    format!("{v}px")
}
