use ponte_core::{AutoLayoutDirection, Guid, Rect};
use ponte_fig::FigDocument;

use crate::edit::in_layout;

/// Page-space bounds of a layer's in-flow siblings, taken before a drag starts so that the drop
/// position does not flicker while the siblings make room.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowSiblings {
    horizontal: bool,
    wraps: bool,
    others: Vec<Rect>,
}

impl FlowSiblings {
    /// `None` when the layer is not placed by a row or column.
    pub(crate) fn of(fig: &FigDocument, guid: &Guid) -> Option<Self> {
        let parent = in_layout(fig, fig.get_node(guid)?)?;
        let al = parent.auto_layout.as_ref()?;
        if al.direction == AutoLayoutDirection::Grid {
            return None;
        }
        let horizontal = al.direction == AutoLayoutDirection::Horizontal;
        Some(Self {
            horizontal,
            wraps: horizontal && al.wrap,
            others: parent
                .children
                .iter()
                .filter(|c| *c != guid)
                .filter_map(|c| fig.get_node(c))
                .filter(|n| n.visible && !n.layout_child.absolute)
                .map(|n| n.abs_bounds)
                .collect(),
        })
    }

    /// Index for [`Edit::Reorder`](crate::Edit::Reorder) when the layer's center is at `(x, y)`.
    pub fn index_at(&self, x: f32, y: f32) -> usize {
        self.others
            .iter()
            .filter(|r| {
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
}
