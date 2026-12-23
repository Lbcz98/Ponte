//! Keeps the outlines of boolean shapes in step with their operands.

use std::collections::HashMap;

use ponte_core::{boolean_shapes_around, why_not_combined, DesignNode, Guid, MAX_OPERANDS};
use ponte_fig::FigDocument;

use crate::derive::{self, Outline};

/// The boolean shapes that a layer is an operand of, from the inside out.
pub(crate) fn shapes_around(fig: &FigDocument, guid: Guid) -> Vec<Guid> {
    let node = fig.get_node(&guid);
    node.map_or_else(Vec::new, |n| {
        boolean_shapes_around(n, |g| fig.get_node(g)).iter().map(|s| s.guid).collect()
    })
}

/// What to do with the outline that `node` had as `base`. `originals` are the layers before their
/// edits.
pub(crate) fn outline(
    fig: &FigDocument,
    originals: &HashMap<Guid, DesignNode>,
    base: &DesignNode,
    node: &DesignNode,
) -> Outline {
    if node.is_boolean()
        && (is_combined_differently(base, node) || operands_changed(fig, originals, node))
        && node.boolean_operation.is_some()
        && why_not_combined(node, |g| fig.get_node(g)).is_none()
    {
        // The renderer works it out from the operands.
        return Outline::Redraw;
    }
    derive::outline(base, node)
}

fn is_combined_differently(base: &DesignNode, node: &DesignNode) -> bool {
    base.boolean_operation != node.boolean_operation || base.children != node.children
}

fn operands_changed(
    fig: &FigDocument,
    originals: &HashMap<Guid, DesignNode>,
    shape: &DesignNode,
) -> bool {
    let mut stack = shape.children.clone();
    for _ in 0..MAX_OPERANDS {
        let Some(node) = stack.pop().map(|g| fig.get_node(&g)) else { return false };
        let Some(node) = node else { continue };
        if let Some(old) = originals.get(&node.guid)
            && (old.transform != node.transform
                || !derive::same_size(old, node)
                || old.visible != node.visible
                || old.corner_radii != node.corner_radii
                || is_combined_differently(old, node))
        {
            return true;
        }
        if node.is_boolean() || node.is_group() {
            stack.extend(&node.children);
        }
    }
    true
}
