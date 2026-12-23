use std::collections::BTreeSet;

use ponte_core::{guid_as_text, AutoLayoutDirection, BooleanOperation, CornerRadii, DesignNode, Guid, Paint, PonteError, Result};
use serde::Serialize;
use serde_json::json;

/// The most layers that a plugin gets at once.
pub const MAX_LAYERS: usize = 5000;
const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;

/// A layer as a plugin sees it. The names are those of the edits, and other programs depend on
/// them: add fields, but do not rename or remove any. A copy of a component comes without the layers
/// that it shows, because those are in the component.
#[derive(Debug, Clone, Serialize)]
pub struct Layer<'a> {
    #[serde(serialize_with = "guid_as_text")]
    pub guid: Guid,
    /// Missing for the layers that the user chose. The others come after their parent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// As Figma calls it, such as `FRAME` or `TEXT`.
    #[serde(rename = "type")]
    pub kind: &'a str,
    pub name: &'a str,
    /// In the parent.
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub visible: bool,
    pub opacity: f32,
    pub radii: CornerRadii,
    pub fills: &'a [Paint],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_layout: Option<Layout>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<BooleanOperation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Layout {
    pub direction: AutoLayoutDirection,
    pub spacing: f32,
    /// `[top, right, bottom, left]`.
    pub padding: [f32; 4],
}

impl<'a> Layer<'a> {
    fn new(node: &'a DesignNode, parent: Option<Guid>) -> Self {
        Self {
            guid: node.guid,
            parent: parent.map(|guid| guid.to_string()),
            kind: &node.node_type,
            name: &node.name,
            x: node.transform.m02,
            y: node.transform.m12,
            width: node.width,
            height: node.height,
            visible: node.visible,
            opacity: node.opacity,
            radii: node.corner_radii,
            fills: &node.fills,
            text: node.text.as_deref(),
            auto_layout: node.auto_layout.as_ref().map(|layout| Layout {
                direction: layout.direction,
                spacing: layout.spacing,
                padding: layout.padding,
            }),
            operation: node.boolean_operation,
        }
    }
}

/// The layers and everything in them, each once, in the order of the design.
pub(crate) fn collect<'a>(roots: &[Guid], get: impl Fn(&Guid) -> Option<&'a DesignNode>) -> Result<Vec<Layer<'a>>> {
    if let Some(missing) = roots.iter().find(|guid| get(guid).is_none()) {
        return Err(PonteError::NodeNotFound(missing.to_string()));
    }
    // One that is in another comes with it.
    let is_inside = |root: &Guid| {
        let mut seen = BTreeSet::from([*root]);
        let mut parent = get(root).and_then(|node| node.parent);
        while let Some(guid) = parent.filter(|guid| seen.insert(*guid)) {
            if roots.contains(&guid) {
                return true;
            }
            parent = get(&guid).and_then(|node| node.parent);
        }
        false
    };
    let mut open: Vec<(Guid, Option<Guid>)> =
        roots.iter().rev().filter(|root| !is_inside(root)).map(|guid| (*guid, None)).collect();
    let mut seen = BTreeSet::new();
    let mut layers = Vec::new();
    while let Some((guid, parent)) = open.pop() {
        let Some(node) = get(&guid).filter(|_| seen.insert(guid)) else { continue };
        if layers.len() == MAX_LAYERS {
            return Err(PonteError::LimitExceeded(format!("a plugin gets at most {MAX_LAYERS} layers: choose fewer")));
        }
        layers.push(Layer::new(node, parent));
        open.extend(node.children.iter().rev().map(|child| (*child, Some(guid))));
    }
    Ok(layers)
}

pub(crate) fn write(layers: &[Layer], options: &str) -> Result<Vec<u8>> {
    let input = serde_json::to_vec(&json!({ "version": 1, "options": options, "layers": layers }))?;
    if input.len() > MAX_INPUT_BYTES {
        return Err(PonteError::LimitExceeded("these layers are too large for a plugin: choose fewer".into()));
    }
    Ok(input)
}
