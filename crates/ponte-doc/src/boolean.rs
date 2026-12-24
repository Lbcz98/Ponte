//! Keeps the outlines of boolean shapes in step with their operands.

use std::collections::HashMap;

use ponte_core::{boolean_shapes_around, why_not_combined, DesignNode, Guid, MAX_OPERANDS};
use ponte_fig::FigDocument;
use ponte_layout::turned_growth;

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
        && (is_combined_differently(originals, base, node) || operands_changed(fig, originals, node))
        && node.boolean_operation.is_some()
        && why_not_combined(node, |g| fig.get_node(g)).is_none()
    {
        // The renderer works it out from the operands, if those are right.
        if growth(fig, originals, base, node) != Growth::Skewed {
            return Outline::Redraw;
        }
    }
    derive::outline(base, node)
}

/// What happened to the operands of a shape since the file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Growth {
    /// More than that they grew with the shape.
    Edited,
    /// They only grew with it, so a copy that did not grow still looks as in the file.
    Even,
    /// The same, but a turned operand would have to be skewed for it, which layers cannot be. The
    /// outline of the file, scaled, is right where the operands are not.
    Skewed,
}

pub(crate) fn growth(
    fig: &FigDocument,
    originals: &HashMap<Guid, DesignNode>,
    base: &DesignNode,
    shape: &DesignNode,
) -> Growth {
    if is_combined_differently(originals, base, shape) || base.width <= 1e-3 || base.height <= 1e-3 {
        return Growth::Edited;
    }
    // Each edit of a drag rounds a little.
    let near = |new: f32, old: f32| (new - old).abs() <= 0.01 + old.abs() * 1e-4;
    let middle = |n: &DesignNode| {
        let (t, w, h) = (n.transform, n.width * 0.5, n.height * 0.5);
        [t.m02 + t.m00 * w + t.m01 * h, t.m12 + t.m10 * w + t.m11 * h]
    };
    let by = [shape.width / base.width, shape.height / base.height];
    let mut growth = Growth::Even;
    let mut stack: Vec<_> = shape.children.iter().map(|c| (*c, by)).collect();
    for _ in 0..MAX_OPERANDS {
        let Some((guid, by)) = stack.pop() else { return growth };
        let Some(node) = fig.get_node(&guid) else { continue };
        let old = originals.get(&guid).unwrap_or(node);
        let (was, is) = (old.transform, node.transform);
        let grown = turned_growth(was, by);
        let (from, to) = (middle(old), middle(node));
        if old.visible != node.visible
            || old.corner_radii != node.corner_radii
            || is_combined_differently(originals, old, node)
            || (was.m00, was.m01, was.m10, was.m11) != (is.m00, is.m01, is.m10, is.m11)
            || !near(to[0], from[0] * by[0])
            || !near(to[1], from[1] * by[1])
            || !near(node.width, old.width * grown[0])
            || !near(node.height, old.height * grown[1])
        {
            return Growth::Edited;
        }
        let is_square = |a: f32, b: f32| a.abs() <= 1e-3 || b.abs() <= 1e-3;
        if (by[0] - by[1]).abs() > 1e-3 * by[0].max(by[1])
            && !(is_square(was.m00, was.m10) && is_square(was.m01, was.m11))
        {
            growth = Growth::Skewed;
        }
        if node.is_boolean() || node.is_group() {
            stack.extend(node.children.iter().map(|c| (*c, grown)));
        }
    }
    Growth::Edited
}

fn is_combined_differently(
    originals: &HashMap<Guid, DesignNode>,
    base: &DesignNode,
    node: &DesignNode,
) -> bool {
    // The original of a duplicate has the layers that those of the duplicate were made from.
    let made_from = |c: &Guid| originals.get(c).map_or(*c, |o| o.guid);
    base.boolean_operation != node.boolean_operation
        || !base.children.iter().copied().eq(node.children.iter().map(made_from))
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
                || is_combined_differently(originals, old, node))
        {
            return true;
        }
        if node.is_boolean() || node.is_group() {
            stack.extend(&node.children);
        }
    }
    true
}
