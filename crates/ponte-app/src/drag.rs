//! Dragging the selected layers on the canvas.

use ponte_core::{Guid, Matrix2D};
use ponte_doc::{Document, Edit, FlowSiblings};

use crate::app::world_delta_to_parent_local;

/// Layers that are being dragged, as they were before it started.
pub struct Drag {
    /// Where the pointer was, on the page.
    from: (f32, f32),
    moved: Vec<Moved>,
    /// Layers that auto-layout places, by the parent that does. Dragging them changes their order.
    reordered: Vec<Reordered>,
}

struct Moved {
    guid: Guid,
    x: f32,
    y: f32,
    parent_xf: Matrix2D,
}

struct Reordered {
    siblings: FlowSiblings,
    /// The middle of the layer that shows where they go.
    center: (f32, f32),
}

impl Drag {
    /// `layers` are not inside each other. `None` if none of them can be dragged.
    pub fn new(doc: &Document, layers: &[Guid], pressed: Guid, from: (f32, f32)) -> Option<Self> {
        let mut drag = Self { from, moved: Vec::new(), reordered: Vec::new() };
        let mut rows: Vec<(Guid, Vec<Guid>)> = Vec::new();
        for node in layers.iter().filter_map(|g| doc.get_node(g)) {
            let guid = node.guid;
            if !doc.is_placed_by_layout(&guid) {
                let parent_xf = doc.parent_world_transform(&guid);
                drag.moved.push(Moved { guid, x: node.transform.m02, y: node.transform.m12, parent_xf });
            } else if let Some(parent) = node.parent {
                match rows.iter_mut().find(|(p, _)| *p == parent) {
                    Some((_, row)) => row.push(guid),
                    None => rows.push((parent, vec![guid])),
                }
            }
        }
        for (_, row) in rows {
            let leading = if row.contains(&pressed) { pressed } else { row[0] };
            // Grid containers cannot be reordered yet.
            if let Some(siblings) = doc.flow_siblings(&row)
                && let Some(node) = doc.get_node(&leading)
            {
                let b = node.abs_bounds;
                drag.reordered.push(Reordered { siblings, center: (b.center_x(), b.center_y()) });
            }
        }
        (!drag.moved.is_empty() || !drag.reordered.is_empty()).then_some(drag)
    }

    /// The edits that bring the layers along when the pointer is at `(x, y)` on the page. They are
    /// always for the same layers in the same order. None for the tiny movements of a click.
    pub fn edits_at(&self, x: f32, y: f32) -> Vec<Edit> {
        let (dx, dy) = (x - self.from.0, y - self.from.1);
        if dx.abs() <= 0.25 && dy.abs() <= 0.25 {
            return Vec::new();
        }
        let moved = self.moved.iter().map(|layer| {
            let (dx, dy) = world_delta_to_parent_local(layer.parent_xf, dx, dy);
            Edit::Move { guid: layer.guid, x: layer.x + dx, y: layer.y + dy }
        });
        let reordered = self.reordered.iter().flat_map(|row| row.siblings.edits_at(row.center.0 + dx, row.center.1 + dy));
        moved.chain(reordered).collect()
    }
}
