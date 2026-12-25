use std::collections::HashMap;

use ponte_core::{AutoLayout, AutoLayoutDirection, DesignNode, Guid, Matrix2D};

/// Nodes nested deeper than this are treated as part of their parent's fixed content.
pub const MAX_LAYOUT_DEPTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Supported auto-layout container.
    Flex,
    /// Children follow their constraints.
    Frame,
    /// Bounds follow the children.
    Group,
    Text,
    /// Sized from outside. Includes instances, whose content belongs to their symbol.
    Leaf,
}

#[derive(Debug)]
pub(crate) struct Item<'a> {
    pub node: &'a DesignNode,
    pub kind: Kind,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub known: Option<KnownText>,
    /// Where Figma has the first baseline of a text, from the top of its lines.
    pub baseline: Option<f32>,
}

/// The box that Figma gave a text with the same letters and style. It counts instead of measuring
/// the text here, which is never exactly the same.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KnownText {
    /// The height is that of the text at this width.
    pub size: [f32; 2],
    /// Whether the width is that of the text too, not one that it was given.
    pub is_natural: bool,
}

impl Item<'_> {
    pub fn auto_layout(&self) -> Option<&AutoLayout> {
        match self.kind {
            Kind::Flex => self.node.auto_layout.as_ref(),
            _ => None,
        }
    }
}

/// Borrowed view of a document subtree, in parent-before-child order.
#[derive(Debug)]
pub struct LayoutTree<'a> {
    pub(crate) items: Vec<Item<'a>>,
    index: HashMap<Guid, usize>,
    pub(crate) unsupported: Vec<Guid>,
}

impl<'a> LayoutTree<'a> {
    /// Collect the subtree at `root`. Missing, repeated and too deeply nested nodes are skipped.
    pub fn new(root: Guid, get: impl Fn(&Guid) -> Option<&'a DesignNode>) -> Self {
        let mut tree = Self {
            items: Vec::new(),
            index: HashMap::new(),
            unsupported: Vec::new(),
        };
        let mut stack = vec![(root, None, 0usize)];
        while let Some((guid, parent, depth)) = stack.pop() {
            if tree.index.contains_key(&guid) {
                continue;
            }
            let Some(node) = get(&guid) else { continue };
            let idx = tree.items.len();
            let expand = node.node_type != "INSTANCE" && depth < MAX_LAYOUT_DEPTH;
            let kind = classify(node, expand);
            if expand
                && node
                    .auto_layout
                    .as_ref()
                    .is_some_and(|al| al.direction == AutoLayoutDirection::Grid)
            {
                tree.unsupported.push(guid);
            }
            tree.index.insert(guid, idx);
            tree.items.push(Item {
                node,
                kind,
                parent,
                children: Vec::new(),
                known: None,
                baseline: None,
            });
            if let Some(p) = parent {
                let siblings: &mut Vec<usize> = &mut tree.items[p].children;
                siblings.push(idx);
            }
            if expand {
                stack.extend(node.children.iter().rev().map(|c| (*c, Some(idx), depth + 1)));
            }
        }
        tree
    }

    /// Take the size of these texts from Figma where they fit it.
    pub fn with_known_texts(mut self, known: impl Fn(&DesignNode) -> Option<KnownText>) -> Self {
        for item in self.items.iter_mut().filter(|i| i.kind == Kind::Text) {
            item.known = known(item.node);
        }
        self
    }

    /// Take the first baseline of these texts from Figma instead of measuring it.
    pub fn with_known_baselines(mut self, known: impl Fn(&DesignNode) -> Option<f32>) -> Self {
        if self.uses_baselines() {
            for item in self.items.iter_mut().filter(|i| i.kind == Kind::Text) {
                item.baseline = known(item.node);
            }
        }
        self
    }

    /// Whether anything is aligned on a baseline. A container takes that of its first child, so then
    /// text anywhere may matter.
    pub(crate) fn uses_baselines(&self) -> bool {
        self.items.iter().any(|item| {
            let around = item.parent.and_then(|p| self.items[p].auto_layout());
            around.is_some_and(|al| item.node.cross_align(al) == "BASELINE")
        })
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(crate) fn find(&self, guid: Guid) -> Option<usize> {
        self.index.get(&guid).copied()
    }
}

fn classify(node: &DesignNode, expand: bool) -> Kind {
    if node.node_type == "TEXT" {
        return Kind::Text;
    }
    if !expand {
        return Kind::Leaf;
    }
    match node.auto_layout {
        Some(ref al) if al.direction != AutoLayoutDirection::Grid => Kind::Flex,
        // Grid children stay where they are, so they must not follow constraints either.
        Some(_) => Kind::Leaf,
        None if node.node_type == "GROUP" || node.resize_to_fit => Kind::Group,
        None if node.children.is_empty() => Kind::Leaf,
        None => Kind::Frame,
    }
}

/// Bounding box of a `w` by `h` box under the linear part of `t`: `(min_x, min_y, width, height)`.
pub(crate) fn linear_bounds(t: Matrix2D, w: f32, h: f32) -> (f32, f32, f32, f32) {
    let (ax, bx) = (t.m00 * w, t.m01 * h);
    let (ay, by) = (t.m10 * w, t.m11 * h);
    let min_x = ax.min(0.0) + bx.min(0.0);
    let min_y = ay.min(0.0) + by.min(0.0);
    (min_x, min_y, ax.abs() + bx.abs(), ay.abs() + by.abs())
}
