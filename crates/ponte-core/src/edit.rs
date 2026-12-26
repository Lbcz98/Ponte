use serde::{Deserialize, Serialize};

use crate::boolean::BooleanOperation;
use crate::settings::{LayoutSettings, SizeSettings, StrokeSettings, TextSettings};
use crate::types::{guid_as_text, CornerRadii, Guid, Paint};

/// One change to a document, described by its outcome so that it can be written as JSON.
// There are never many of them, so a new layer does not have to be in a box.
#[allow(clippy::large_enum_variant)]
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
    Name {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        name: String,
    },
    /// Turn the auto-layout of a frame on or off, or change it. The size stays unless it follows the
    /// content. Turned on, the children are placed in their order, the lowest first.
    AutoLayout {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        layout: LayoutSettings,
    },
    /// Let the sides of a layer follow its content or its parent, or stop that at the size it has. A
    /// parent that follows its content stops doing so where nothing but filling layers is left.
    Sizing {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        sizing: SizeSettings,
    },
    Stroke {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        stroke: StrokeSettings,
    },
    /// Whether a frame cuts off what is outside of it.
    Clip {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        clips: bool,
    },
    TextStyle {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        style: TextSettings,
    },
    /// Add a layer. `guid` comes from `Document::new_guid`.
    Create {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        #[serde(serialize_with = "guid_as_text")]
        parent: Guid,
        /// Position among all children of the parent, the lowest first. On top of them if missing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        layer: NewLayer,
    },
    /// Place a linked instance of a main component held by the design.
    Place {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        #[serde(serialize_with = "guid_as_text")]
        component: Guid,
        #[serde(serialize_with = "guid_as_text")]
        parent: Guid,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        x: f32,
        y: f32,
    },
    /// Add a copy of the layer `of` with everything inside it, at the same place. The layers inside
    /// get the GUIDs that follow `guid`.
    Duplicate {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        #[serde(serialize_with = "guid_as_text")]
        of: Guid,
    },
    /// Remove a layer with everything inside it. A group or boolean shape that would be left empty
    /// goes too. Copies of a main component keep showing it.
    Delete {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
    },
    /// Move a layer into `parent`, which may be the one it is in. Its corner stays at the same place
    /// on the page, but in a turned parent it turns too. A group or boolean shape that would be left
    /// empty is removed.
    Reparent {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        #[serde(serialize_with = "guid_as_text")]
        parent: Guid,
        /// Position among the other children of the parent, the lowest first. On top of them if
        /// missing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    /// Put layers that are not inside each other into a new group, or a boolean shape with an
    /// `operation`. It takes the place of the topmost one, and nothing moves on the page. `guid`
    /// comes from `Document::new_guid`.
    Group {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
        #[serde(serialize_with = "guids_as_text")]
        layers: Vec<Guid>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation: Option<BooleanOperation>,
    },
    /// Put what is inside a group or boolean shape in its place, and remove it. Nothing moves on the
    /// page.
    Ungroup {
        #[serde(serialize_with = "guid_as_text")]
        guid: Guid,
    },
}

fn guids_as_text<S: serde::Serializer>(guids: &[Guid], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(guids.iter().map(Guid::to_string))
}

/// The kinds of layers that can be created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerKind {
    Frame,
    Rectangle,
    Ellipse,
    Text,
}

/// A layer to create. What is missing is as in a new layer in Figma.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewLayer {
    pub kind: LayerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Position in the parent's coordinate space, unless auto-layout places the layer.
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    /// A text or a container without a width is as wide as its content, and one without a height as
    /// high, unless `sizing` says something else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fills: Option<Vec<Paint>>,
    /// Only for a text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Only for a text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<TextSettings>,
    /// Only for a frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<LayoutSettings>,
    /// Only for a frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clips: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sizing: Option<SizeSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<StrokeSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radii: Option<CornerRadii>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
}

impl NewLayer {
    pub fn new(kind: LayerKind) -> Self {
        Self {
            kind,
            name: None,
            x: 0.0,
            y: 0.0,
            width: None,
            height: None,
            fills: None,
            text: None,
            style: None,
            layout: None,
            clips: None,
            sizing: None,
            stroke: None,
            radii: None,
            opacity: None,
        }
    }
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
            | Edit::Boolean { guid, .. }
            | Edit::Name { guid, .. }
            | Edit::AutoLayout { guid, .. }
            | Edit::Sizing { guid, .. }
            | Edit::Stroke { guid, .. }
            | Edit::Clip { guid, .. }
            | Edit::TextStyle { guid, .. }
            | Edit::Create { guid, .. }
            | Edit::Place { guid, .. }
            | Edit::Duplicate { guid, .. }
            | Edit::Delete { guid }
            | Edit::Reparent { guid, .. }
            | Edit::Group { guid, .. }
            | Edit::Ungroup { guid } => *guid,
        }
    }

    /// Whether the edit adds or removes layers, or moves one to another parent.
    pub fn is_structural(&self) -> bool {
        matches!(
            self,
            Edit::Create { .. }
                | Edit::Place { .. }
                | Edit::Duplicate { .. }
                | Edit::Delete { .. }
                | Edit::Reparent { .. }
                | Edit::Group { .. }
                | Edit::Ungroup { .. }
        )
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

    #[test]
    fn a_group_names_its_layers_as_text() {
        let layers = vec![Guid::new(1, 3), Guid::new(1, 4)];
        let edit = Edit::Group { guid: Guid::new(1, 2), layers, operation: None };
        let json = serde_json::to_string(&edit).unwrap();
        assert_eq!(json, r#"{"op":"group","guid":"1:2","layers":["1:3","1:4"]}"#);
        assert_eq!(serde_json::from_str::<Edit>(&json).unwrap(), edit);
    }

    #[test]
    fn a_new_layer_only_needs_its_kind() {
        let json = r#"{"op":"create","guid":"1:2","parent":"1:1","layer":{"kind":"text","text":"Hi"}}"#;
        let layer = NewLayer { text: Some("Hi".into()), ..NewLayer::new(LayerKind::Text) };
        let edit = Edit::Create { guid: Guid::new(1, 2), parent: Guid::new(1, 1), index: None, layer };
        assert_eq!(serde_json::from_str::<Edit>(json).unwrap(), edit);
        let written = serde_json::to_string(&edit).unwrap();
        assert_eq!(serde_json::from_str::<Edit>(&written).unwrap(), edit);
        let odd = json.replace("text\":\"Hi", "color\":\"red");
        assert!(serde_json::from_str::<Edit>(&odd).is_err());
    }
}
