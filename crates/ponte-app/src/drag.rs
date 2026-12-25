//! Dragging the selected layers on the canvas.

use std::collections::{HashMap, HashSet};

use ponte_core::{why_not_movable, AutoLayoutDirection, Guid, Matrix2D, Rect, Result};
use ponte_doc::{Document, Dragged, Edit, FlowSiblings};

use crate::app::world_delta_to_parent_local;
use crate::draw::{is_frame, Frames};

/// How far out to look for the frame that a layer is in.
const MAX_ANCESTORS: usize = 256;

/// Layers that are being dragged, as they were before it started. All places are looked up in the
/// design as it was then, so that nothing flickers while frames shrink or make room.
pub struct Drag {
    /// Where the pointer was, on the page.
    from: (f32, f32),
    moved: Vec<Moved>,
    /// Layers that auto-layout places, by the parent that does. Dragging them changes their order.
    reordered: Vec<Reordered>,
    /// `None` if the layers have to stay in the frames that they are in.
    elsewhere: Option<Elsewhere>,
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

/// What it takes to drag the layers into another frame.
struct Elsewhere {
    frames: Frames,
    /// The rows and columns among them.
    rows: HashMap<Guid, FlowSiblings>,
    /// The frame of the layer under the pointer. As long as the pointer is in there, all stay in theirs.
    home: Guid,
    /// In the order in which they are drawn.
    layers: Vec<Leaving>,
}

struct Leaving {
    guid: Guid,
    corner: (f32, f32),
    /// The frame that it is in, by itself or in a group. It can be another one than `home`.
    frame: Guid,
    is_placed: bool,
}

impl Drag {
    /// `layers` are not inside each other. `None` if none of them can be dragged.
    pub fn new(doc: &Document, page: Guid, layers: &[Guid], pressed: Guid, from: (f32, f32)) -> Option<Self> {
        let elsewhere = Elsewhere::new(doc, page, layers, pressed);
        let mut drag = Self { from, moved: Vec::new(), reordered: Vec::new(), elsewhere };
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
        (!drag.moved.is_empty() || !drag.reordered.is_empty() || drag.elsewhere.is_some()).then_some(drag)
    }

    /// Bring the layers along to `(x, y)` on the page. Returns whether that changed anything, and what
    /// was done.
    pub fn to(&self, doc: &mut Document, x: f32, y: f32) -> (Result<bool>, String) {
        let (dx, dy) = (x - self.from.0, y - self.from.1);
        let is_click = self.is_click(x, y);
        let Some((parent, elsewhere)) = self.target_at(x, y).zip(self.elsewhere.as_ref()) else {
            let edits = if is_click { Vec::new() } else { self.edits_by(dx, dy) };
            if edits.is_empty() {
                doc.cancel_gesture();
            }
            let result = if edits.is_empty() { Ok(false) } else { doc.drag_live(&edits) };
            return (result, moved(edits.len()));
        };
        let row = elsewhere.rows.get(&parent);
        let before = row.map(|row| row.after(x, y)).unwrap_or_default();
        let layers: Vec<Dragged> = elsewhere
            .layers
            .iter()
            .map(|layer| Dragged {
                guid: layer.guid,
                corner: (layer.corner.0 + dx, layer.corner.1 + dy),
                stays: layer.frame == parent && !layer.is_placed,
            })
            .collect();
        let result = doc.drag_into_live(parent, &before, &layers);
        let into = match doc.get_node(&parent) {
            Some(node) if !node.is_page() => format!("into {}", crate::app::shown_name(node)),
            _ => "onto the page".into(),
        };
        (result, format!("{} {into}", moved(layers.len())))
    }

    /// The frame or page that the layers go into when the pointer is at `(x, y)` on the page. `None` if
    /// they stay where they are.
    pub fn target_at(&self, x: f32, y: f32) -> Option<Guid> {
        let elsewhere = self.elsewhere.as_ref().filter(|_| !self.is_click(x, y))?;
        Some(elsewhere.frames.at(x, y)).filter(|parent| *parent != elsewhere.home)
    }

    /// Where the layers went in the row or column `parent`: a line before the first of them.
    pub fn line_in(&self, doc: &Document, parent: Guid) -> Option<Rect> {
        let row = doc.get_node(&parent)?;
        let al = row.auto_layout.as_ref()?;
        let is_dragged = |guid: &&Guid| self.elsewhere.iter().flat_map(|e| &e.layers).any(|l| l.guid == **guid);
        let first = row.children.iter().filter(|c| doc.is_placed_by_layout(c)).find(is_dragged)?;
        let b = doc.get_node(first)?.abs_bounds;
        Some(match al.direction {
            AutoLayoutDirection::Vertical => Rect::new(b.x, b.y, b.width, 0.0),
            _ => Rect::new(b.x, b.y, 0.0, b.height),
        })
    }

    /// Whether the pointer has only moved as much as it does in a click.
    fn is_click(&self, x: f32, y: f32) -> bool {
        (x - self.from.0).abs() <= 0.25 && (y - self.from.1).abs() <= 0.25
    }

    /// The edits that bring the layers along without leaving their frames.
    fn edits_by(&self, dx: f32, dy: f32) -> Vec<Edit> {
        let moved = self.moved.iter().map(|layer| {
            let (dx, dy) = world_delta_to_parent_local(layer.parent_xf, dx, dy);
            Edit::Move { guid: layer.guid, x: layer.x + dx, y: layer.y + dy }
        });
        let reordered = self.reordered.iter().flat_map(|row| row.siblings.edits_at(row.center.0 + dx, row.center.1 + dy));
        moved.chain(reordered).collect()
    }
}

impl Elsewhere {
    fn new(doc: &Document, page: Guid, layers: &[Guid], pressed: Guid) -> Option<Self> {
        let parent = |guid: &Guid| doc.get_node(guid).and_then(|n| n.parent);
        let around = |guid: Guid| std::iter::successors(Some(guid), parent).take(MAX_ANCESTORS);
        let is_free = |guid: &Guid| {
            doc.get_node(guid).is_some_and(|n| why_not_movable(n, |g| doc.get_node(g)).is_none())
        };
        if !layers.iter().all(is_free) {
            return None;
        }
        let frame_of = |guid: Guid| {
            let is_one = |g: &Guid| doc.get_node(g).is_some_and(|n| n.is_page() || is_frame(n));
            around(guid).skip(1).find(is_one)
        };
        let leaving = |guid: Guid| {
            let node = doc.get_node(&guid)?;
            let corner = doc.parent_world_transform(&guid).transform_point(node.transform.m02, node.transform.m12);
            Some(Leaving { guid, corner, frame: frame_of(guid)?, is_placed: doc.is_placed_by_layout(&guid) })
        };
        // The pressed layer can be inside a selected one.
        let top = around(pressed).find(|g| layers.contains(g)).unwrap_or(pressed);
        let dragged: HashSet<Guid> = layers.iter().copied().collect();
        let home = frame_of(top)?;
        let frames = Frames::around(doc, page, &dragged, home);
        let open = frames.open();
        // A layer that is selected in the list can be in a hidden frame.
        if !open.contains(&home) {
            return None;
        }
        let rows = open.iter().filter_map(|frame| Some((*frame, doc.flow_in(*frame, &dragged)?))).collect();
        let layers = doc.as_drawn(layers).into_iter().map(leaving).collect::<Option<Vec<_>>>()?;
        Some(Self { frames, rows, home, layers })
    }
}

fn moved(layers: usize) -> String {
    match layers {
        0 | 1 => "Moved layer".into(),
        n => format!("Moved {n} layers"),
    }
}
