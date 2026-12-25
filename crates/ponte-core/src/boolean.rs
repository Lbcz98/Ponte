use serde::{Deserialize, Serialize};

use crate::{DesignNode, Edit, Guid};

/// How a boolean shape combines the layers inside it, its operands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BooleanOperation {
    /// Everything inside any operand.
    Union,
    /// The lowest operand without the ones above it.
    Subtract,
    /// What is inside all operands.
    Intersect,
    /// What is inside an odd number of operands.
    Exclude,
}

impl BooleanOperation {
    pub const ALL: [Self; 4] = [Self::Union, Self::Subtract, Self::Intersect, Self::Exclude];

    pub fn label(self) -> &'static str {
        match self {
            Self::Union => "Union",
            Self::Subtract => "Subtract",
            Self::Intersect => "Intersect",
            Self::Exclude => "Exclude",
        }
    }
}

/// The most layers inside a boolean shape that are combined.
pub const MAX_OPERANDS: usize = 1_000;
/// The deepest that layers inside a boolean shape are looked for.
pub const MAX_NESTING: usize = 64;

impl DesignNode {
    pub fn is_boolean(&self) -> bool {
        self.node_type == "BOOLEAN_OPERATION"
    }
}

/// The boolean shapes that `node` is an operand of, from the inside out.
pub fn boolean_shapes_around<'a>(
    node: &DesignNode,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
) -> Vec<&'a DesignNode> {
    let mut around = Vec::new();
    let mut parent = node.parent;
    for _ in 0..MAX_NESTING {
        let Some(p) = parent.and_then(|g| get(&g)) else { break };
        if p.is_boolean() {
            around.push(p);
        } else if !p.is_group() {
            break;
        }
        parent = p.parent;
    }
    around
}

/// Why the outline of `shape` cannot be worked out from its operands, if it cannot. Hidden operands
/// count too, because they can be shown again.
pub fn why_not_combined<'a>(
    shape: &DesignNode,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
) -> Option<&'static str> {
    if shape.children.is_empty() {
        return Some("it has no layers");
    }
    let mut left = MAX_OPERANDS;
    let mut stack: Vec<(Guid, usize)> = shape.children.iter().map(|c| (*c, 1)).collect();
    while let Some((guid, depth)) = stack.pop() {
        if left == 0 {
            return Some("it has too many layers");
        }
        left -= 1;
        let Some(node) = get(&guid) else { continue };
        if node.is_boolean() || node.is_group() {
            if node.is_boolean() && node.boolean_operation.is_none() {
                return Some("it contains a boolean shape whose operation is not known");
            }
            if node.is_boolean() && node.children.is_empty() {
                return Some("it contains a boolean shape without layers");
            }
            if depth >= MAX_NESTING {
                return Some("its layers are too deeply nested");
            }
            stack.extend(node.children.iter().map(|c| (*c, depth + 1)));
            continue;
        }
        match node.node_type.as_str() {
            "TEXT" => return Some("it contains text"),
            "INSTANCE" => return Some("it contains a component"),
            "RECTANGLE" | "ROUNDED_RECTANGLE" | "ELLIPSE" => {}
            _ if !node.fill_geometry.is_empty()
                || !node.stroke_geometry.is_empty()
                || node.vector_network.is_some() => {}
            _ => return Some("it contains a layer without an outline"),
        }
    }
    None
}

/// Why `edit` would leave a boolean shape with an outline that is no longer right, if it would.
pub fn why_shape_is_fixed<'a>(
    edit: &Edit,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
) -> Option<String> {
    let node = get(&edit.guid())?;
    let changed = match edit {
        Edit::Boolean { .. } => {
            let mut shapes = vec![node];
            shapes.extend(boolean_shapes_around(node, &get));
            shapes
        }
        Edit::Move { .. }
        | Edit::Resize { .. }
        | Edit::Reorder { .. }
        | Edit::Text { .. }
        | Edit::Visible { .. }
        | Edit::CornerRadius { .. }
        | Edit::Sizing { .. }
        | Edit::TextStyle { .. }
        | Edit::Delete { .. }
        | Edit::Reparent { .. }
        | Edit::Ungroup { .. } => boolean_shapes_around(node, &get),
        // The layer is new, so it is not in a shape yet.
        Edit::Create { .. } | Edit::Place { .. } | Edit::Duplicate { .. } | Edit::Group { .. } => return None,
        Edit::Opacity { .. }
        | Edit::Fills { .. }
        | Edit::Spacing { .. }
        | Edit::Padding { .. }
        | Edit::Name { .. }
        | Edit::AutoLayout { .. }
        | Edit::Stroke { .. }
        | Edit::Clip { .. } => return None,
    };
    changed.into_iter().find_map(|shape| {
        let own_operation = matches!(edit, Edit::Boolean { .. }) && shape.guid == node.guid;
        let why = if shape.boolean_operation.is_none() && !own_operation {
            "its operation is not known"
        } else {
            why_not_combined(shape, &get)?
        };
        Some(format!("The boolean shape {} cannot be drawn again: {why}.", shape.guid))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn id(n: u32) -> Guid {
        Guid::new(1, n)
    }

    /// Shape 1 with group 2, which holds a layer of type `kind`.
    fn shape_with(kind: &str) -> HashMap<Guid, DesignNode> {
        let mut nodes = HashMap::new();
        for (n, parent, kind) in [(1, None, "BOOLEAN_OPERATION"), (2, Some(1), "GROUP"), (3, Some(2), kind)] {
            let mut node = DesignNode::empty(id(n), kind);
            node.parent = parent.map(id);
            node.children = if n < 3 { vec![id(n + 1)] } else { Vec::new() };
            node.boolean_operation = node.is_boolean().then_some(BooleanOperation::Union);
            nodes.insert(node.guid, node);
        }
        nodes
    }

    #[test]
    fn only_shapes_can_be_combined() {
        let fixed = |kind: &str| {
            let nodes = shape_with(kind);
            why_shape_is_fixed(&Edit::Move { guid: id(3), x: 1.0, y: 1.0 }, |g| nodes.get(g))
        };
        assert_eq!(fixed("RECTANGLE"), None);
        assert_eq!(fixed("ELLIPSE"), None);
        for kind in ["TEXT", "INSTANCE", "STAR", "FRAME"] {
            assert!(fixed(kind).is_some(), "{kind}");
        }
    }

    #[test]
    fn other_edits_of_an_operand_are_not_held_back() {
        let nodes = shape_with("TEXT");
        let why = |edit| why_shape_is_fixed(&edit, |g| nodes.get(g));
        assert_eq!(why(Edit::Opacity { guid: id(3), opacity: 0.5 }), None);
        // Moving the whole shape does not change its outline.
        assert_eq!(why(Edit::Move { guid: id(1), x: 1.0, y: 1.0 }), None);
        assert!(why(Edit::Boolean { guid: id(1), operation: BooleanOperation::Exclude }).is_some());
    }

    #[test]
    fn an_unknown_operation_can_be_set_but_not_worked_with() {
        let mut nodes = shape_with("RECTANGLE");
        nodes.get_mut(&id(1)).unwrap().boolean_operation = None;
        let why = |edit| why_shape_is_fixed(&edit, |g| nodes.get(g));
        assert!(why(Edit::Visible { guid: id(3), visible: false }).is_some());
        assert_eq!(why(Edit::Boolean { guid: id(1), operation: BooleanOperation::Union }), None);
    }

    #[test]
    fn a_shape_needs_layers_but_a_group_in_it_does_not() {
        let mut nodes = shape_with("RECTANGLE");
        nodes.get_mut(&id(2)).unwrap().children.clear();
        assert_eq!(why_not_combined(&nodes[&id(1)], |g| nodes.get(g)), None);
        nodes.get_mut(&id(1)).unwrap().children.clear();
        assert!(why_not_combined(&nodes[&id(1)], |g| nodes.get(g)).is_some());
    }

    #[test]
    fn cycles_end() {
        let mut nodes = shape_with("RECTANGLE");
        nodes.get_mut(&id(2)).unwrap().children = vec![id(2), id(1)];
        nodes.get_mut(&id(1)).unwrap().parent = Some(id(2));
        assert!(why_not_combined(&nodes[&id(1)], |g| nodes.get(g)).is_some());
        assert!(boolean_shapes_around(&nodes[&id(3)], |g| nodes.get(g)).len() <= MAX_NESTING);
    }
}
