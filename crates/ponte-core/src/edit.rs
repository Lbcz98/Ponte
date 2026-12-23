use serde::{Deserialize, Serialize};

use crate::boolean::BooleanOperation;
use crate::types::{guid_as_text, CornerRadii, Guid, Paint};

/// One change to a document, described by its outcome so that it can be written as JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    /// Position in the parent's coordinate space. Not available for children that auto-layout
    /// places: use [`Edit::Reorder`].
    Move {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        x: f32,
        y: f32,
    },
    /// Set the size. An axis whose size changes stops hugging its content or filling its parent.
    Resize {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        width: f32,
        height: f32,
    },
    /// Move a child to `index` among the visible in-flow children of its auto-layout parent.
    Reorder {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        index: usize,
    },
    Text {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        text: String,
    },
    Visible {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        visible: bool,
    },
    Opacity {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        opacity: f32,
    },
    CornerRadius {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        radii: CornerRadii,
    },
    Fills {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        fills: Vec<Paint>,
    },
    /// Space between the children of an auto-layout container. May be negative.
    Spacing {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        spacing: f32,
    },
    /// Padding of an auto-layout container: `[top, right, bottom, left]`.
    Padding {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        padding: [f32; 4],
    },
    /// How a boolean shape combines its operands.
    Boolean {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        operation: BooleanOperation,
    },
}

/// The largest position, size or spacing an edit may set, in pixels. Sums of such numbers stay
/// numbers, which sums of the largest numbers a file can hold do not.
pub const MAX_LENGTH: f32 = 1_000_000.0;

impl Edit {
    pub fn guid(&self) -> Guid {
        match self {
            Edit::Move { guid, .. }
            | Edit::Resize { guid, .. }
            | Edit::Reorder { guid, .. }
            | Edit::Text { guid, .. }
            | Edit::Visible { guid, .. }
            | Edit::Opacity { guid, .. }
            | Edit::CornerRadius { guid, .. }
            | Edit::Fills { guid, .. }
            | Edit::Spacing { guid, .. }
            | Edit::Padding { guid, .. }
            | Edit::Boolean { guid, .. } => *guid,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_names_layers_as_text() {
        let edit = Edit::Padding {
            guid: Guid::new(1, 2),
            padding: [1.0, 2.0, 3.0, 4.0],
        };
        let json = serde_json::to_string(&edit).unwrap();
        assert_eq!(json, r#"{"op":"padding","guid":"1:2","padding":[1.0,2.0,3.0,4.0]}"#);
        assert_eq!(serde_json::from_str::<Edit>(&json).unwrap(), edit);
        let parts = r#"{"op":"padding","guid":{"session_id":1,"local_id":2},"padding":[1,2,3,4]}"#;
        assert_eq!(serde_json::from_str::<Edit>(parts).unwrap(), edit);
        assert!(serde_json::from_str::<Edit>(r#"{"op":"visible","guid":"x","visible":true}"#).is_err());
    }
}
