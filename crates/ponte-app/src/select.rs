//! Which layers a click, a key or a rectangle on the canvas selects.

use std::collections::HashSet;

use ponte_core::{Guid, Rect};
use ponte_fig::FigDocument;

/// How far out to look for a layer around another one.
const MAX_ANCESTORS: usize = 256;

/// A rectangle that is being drawn to select what it touches.
pub struct Marquee {
    /// Where it started, on the page.
    pub from: (f32, f32),
    /// The page, or the frame whose layers it selects.
    pub container: Guid,
    /// What was selected before and stays so.
    pub kept: Vec<Guid>,
}

/// Those of `selected` that are in the design and not inside another one of them. An edit of the
/// outer layer already reaches the inner ones.
pub fn outermost(doc: &FigDocument, selected: &[Guid]) -> Vec<Guid> {
    let all: HashSet<Guid> = selected.iter().copied().collect();
    let parent = |g: &Guid| doc.get_node(g).and_then(|n| n.parent);
    let is_inside = |g: &Guid| std::iter::successors(parent(g), parent).take(MAX_ANCESTORS).any(|p| all.contains(&p));
    selected.iter().copied().filter(|g| doc.get_node(g).is_some() && !is_inside(g)).collect()
}

/// The visible layers next to the selected ones, with them, or those right on the page.
pub fn siblings(doc: &FigDocument, page: Guid, selected: &[Guid]) -> Vec<Guid> {
    let mut parents: Vec<Guid> = Vec::new();
    for parent in selected.iter().filter_map(|g| doc.get_node(g)?.parent) {
        if !parents.contains(&parent) {
            parents.push(parent);
        }
    }
    if parents.is_empty() {
        parents.push(page);
    }
    parents.iter().flat_map(|parent| visible_children(doc, *parent)).collect()
}

/// The visible layers right inside `container` that a rectangle on the page touches.
pub fn touched(doc: &FigDocument, container: Guid, a: (f32, f32), b: (f32, f32)) -> Vec<Guid> {
    let (left, right) = (a.0.min(b.0), a.0.max(b.0));
    let (top, bottom) = (a.1.min(b.1), a.1.max(b.1));
    let is_touched = |guid: &Guid| {
        doc.get_node(guid).is_some_and(|n| {
            let r = n.abs_bounds;
            r.x <= right && r.right() >= left && r.y <= bottom && r.bottom() >= top
        })
    };
    visible_children(doc, container).filter(is_touched).collect()
}

/// The smallest box around layers.
pub fn bounds(doc: &FigDocument, layers: &[Guid]) -> Option<Rect> {
    let boxes = layers.iter().filter_map(|g| doc.get_node(g)).map(|n| n.abs_bounds);
    boxes.reduce(|a, b| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        Rect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
    })
}

fn visible_children(doc: &FigDocument, parent: Guid) -> impl Iterator<Item = Guid> {
    let children = doc.get_node(&parent).map(|n| n.children.as_slice()).unwrap_or_default();
    children.iter().copied().filter(|c| doc.get_node(c).is_some_and(|n| n.visible))
}
