use std::collections::HashSet;

use ponte_core::{AutoLayoutDirection, Edit, Guid, Rect};
use ponte_fig::FigDocument;

use crate::edit::in_layout;

/// The layers of a row or column when a drag of some of them starts, with the page-space bounds of the
/// others, so that the drop position does not flicker while those make room.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowSiblings {
    horizontal: bool,
    wraps: bool,
    order: Vec<Guid>,
    /// In that order too.
    dragged: Vec<Guid>,
    others: Vec<(Guid, Rect)>,
}

impl FlowSiblings {
    /// `None` when the first layer is not placed by a row or column. Those of other parents do not count.
    pub(crate) fn of(fig: &FigDocument, layers: &[Guid]) -> Option<Self> {
        let parent = in_layout(fig, fig.get_node(layers.first()?)?)?;
        let al = parent.auto_layout.as_ref()?;
        if al.direction == AutoLayoutDirection::Grid {
            return None;
        }
        let horizontal = al.direction == AutoLayoutDirection::Horizontal;
        let placed = parent.children.iter().filter_map(|c| fig.get_node(c)).filter(|n| n.in_flow());
        let order: Vec<Guid> = placed.clone().map(|n| n.guid).collect();
        Some(Self {
            horizontal,
            wraps: horizontal && al.wrap,
            dragged: order.iter().copied().filter(|g| layers.contains(g)).collect(),
            others: placed.filter(|n| !layers.contains(&n.guid)).map(|n| (n.guid, n.abs_bounds)).collect(),
            order,
        })
    }

    /// For layers that come from elsewhere: all those of `parent` but the `dragged` ones.
    pub(crate) fn inside(fig: &FigDocument, parent: Guid, dragged: &HashSet<Guid>) -> Option<Self> {
        let parent = fig.get_node(&parent)?;
        let al = parent.auto_layout.as_ref().filter(|al| al.direction != AutoLayoutDirection::Grid)?;
        let horizontal = al.direction == AutoLayoutDirection::Horizontal;
        let placed = parent.children.iter().filter_map(|c| fig.get_node(c));
        let others: Vec<(Guid, Rect)> =
            placed.filter(|n| n.in_flow() && !dragged.contains(&n.guid)).map(|n| (n.guid, n.abs_bounds)).collect();
        let order = others.iter().map(|(guid, _)| *guid).collect();
        Some(Self { horizontal, wraps: horizontal && al.wrap, order, dragged: Vec::new(), others })
    }

    /// The others that come after a point of the page, in their order.
    pub fn after(&self, x: f32, y: f32) -> Vec<Guid> {
        self.others[self.index_at(x, y)..].iter().map(|(guid, _)| *guid).collect()
    }

    /// How many of the others come before a layer whose center is at `(x, y)`.
    pub fn index_at(&self, x: f32, y: f32) -> usize {
        self.others
            .iter()
            .filter(|(_, r)| {
                if self.wraps && y < r.y {
                    false
                } else if self.wraps && y > r.bottom() {
                    true
                } else if self.horizontal {
                    r.center_x() < x
                } else {
                    r.center_y() < y
                }
            })
            .count()
    }

    /// The edits that bring the dragged layers together to `(x, y)`, in the order they had.
    pub fn edits_at(&self, x: f32, y: f32) -> Vec<Edit> {
        let next = self.others.get(self.index_at(x, y)).map(|(guid, _)| *guid);
        let mut order = self.order.clone();
        let mut put = |guid: Guid| {
            order.retain(|g| *g != guid);
            let index = order.iter().position(|g| Some(*g) == next).unwrap_or(order.len());
            order.insert(index, guid);
            Edit::Reorder { guid, index }
        };
        self.dragged.iter().map(|guid| put(*guid)).collect()
    }
}
