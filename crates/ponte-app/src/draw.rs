//! Tools that draw new layers on the canvas.

use std::collections::HashSet;

use egui::Key;
use ponte_core::{why_not_a_parent, Color, DesignNode, Guid, LayerKind, Matrix2D, NewLayer, Paint, Rect};
use ponte_fig::FigDocument;

pub const TOOLS: [(LayerKind, &str, Key); 4] = [
    (LayerKind::Frame, "Frame", Key::F),
    (LayerKind::Rectangle, "Rectangle", Key::R),
    (LayerKind::Ellipse, "Ellipse", Key::O),
    (LayerKind::Text, "Text", Key::T),
];

const MAX_DEPTH: usize = 60;

/// The same targets serve drawing, dragging and pasting. Sets only expose the variants inside.
pub fn is_frame(node: &DesignNode) -> bool {
    node.node_type == "SYMBOL" || (matches!(node.node_type.as_str(), "FRAME" | "SECTION") && !node.resize_to_fit)
}

/// The frames of a page as they are now, to look up which one is under the pointer.
pub struct Frames {
    page: Guid,
    /// The topmost one first.
    inner: Vec<Area>,
}

struct Area {
    guid: Guid,
    bounds: Rect,
    /// Whether a layer can be put into it. Grids are not supported, but the frames in them are.
    is_open: bool,
    inner: Vec<Area>,
}

impl Frames {
    pub fn of(doc: &ponte_doc::Document, page: Guid) -> Self {
        Self::around(doc, page, &HashSet::new(), page)
    }

    /// Those that `dragged` layers can go into, which are not in themselves. `home` is the frame that
    /// they are in, and counts even if nothing else can be put into it.
    pub fn around(doc: &ponte_doc::Document, page: Guid, dragged: &HashSet<Guid>, home: Guid) -> Self {
        Self { page, inner: areas(doc, page, dragged, home, MAX_DEPTH, &doc.allowed_mains(dragged)) }
    }

    /// The innermost frame at a point of the page that a layer can be put into, or the page.
    pub fn at(&self, x: f32, y: f32) -> Guid {
        let (mut found, mut areas) = (self.page, &self.inner);
        let is_at = |b: Rect| (b.x..=b.right()).contains(&x) && (b.y..=b.bottom()).contains(&y);
        while let Some(area) = areas.iter().find(|area| is_at(area.bounds)) {
            if area.is_open {
                found = area.guid;
            }
            areas = &area.inner;
        }
        found
    }

    /// The page and all frames that layers can be put into.
    pub fn open(&self) -> Vec<Guid> {
        let mut open = vec![self.page];
        let mut areas: Vec<&Area> = self.inner.iter().collect();
        while let Some(area) = areas.pop() {
            open.extend(area.is_open.then_some(area.guid));
            areas.extend(&area.inner);
        }
        open
    }
}

fn areas(doc: &FigDocument, parent: Guid, dragged: &HashSet<Guid>, home: Guid, depth: usize, allowed: &impl Fn(Guid) -> bool) -> Vec<Area> {
    let children = doc.get_node(&parent).map(|n| n.children.as_slice()).unwrap_or_default();
    let mut found = Vec::new();
    for node in children.iter().rev().filter_map(|c| doc.get_node(c)) {
        if depth == 0 || !node.visible || dragged.contains(&node.guid) {
            continue;
        }
        if is_frame(node) {
            // A closed main also rules out its descendants. Keep its bounds in the hit
            // test so that a frame behind it does not take the drop.
            let blocked = node.node_type == "SYMBOL" && !allowed(node.guid);
            let is_open = node.guid == home || (!blocked && why_not_a_parent(node, |g| doc.get_node(g)).is_none());
            let inner = if blocked { Vec::new() } else { areas(doc, node.guid, dragged, home, depth - 1, allowed) };
            found.push(Area { guid: node.guid, bounds: node.abs_bounds, is_open, inner });
        } else if node.is_group() {
            // What is next to its frames belongs to what is below the group.
            found.extend(areas(doc, node.guid, dragged, home, depth - 1, allowed));
        }
    }
    found
}

/// The layer between two points of the page. If they are the same, it was only a click.
pub fn layer(doc: &FigDocument, parent: Guid, kind: LayerKind, from: (f32, f32), to: (f32, f32)) -> NewLayer {
    let is_page = doc.get_node(&parent).is_none_or(|n| n.is_page());
    let (a, b) = (local(doc, parent, from), local(doc, parent, to));
    let is_text = kind == LayerKind::Text;
    let is_drawn = from != to;
    let size = |a: f32, b: f32| is_drawn.then(|| (a - b).abs().round().max(1.0));
    // The page is dark, where a black text would not be seen.
    let white = Paint::Solid {
        color: Color::new(1.0, 1.0, 1.0, 1.0),
        opacity: 1.0,
        visible: true,
        blend_mode: None,
        variable_ref: None,
    };
    NewLayer {
        x: a.0.min(b.0).round(),
        y: a.1.min(b.1).round(),
        width: size(a.0, b.0),
        // A text grows with its lines.
        height: size(a.1, b.1).filter(|_| !is_text),
        text: is_text.then(|| "Text".into()),
        fills: (is_text && is_page).then(|| vec![white]),
        ..NewLayer::new(kind)
    }
}

pub fn local(doc: &FigDocument, parent: Guid, point: (f32, f32)) -> (f32, f32) {
    let is_page = doc.get_node(&parent).is_none_or(|n| n.is_page());
    let space = match doc.get_node(&parent) {
        Some(node) if !is_page => doc.parent_world_transform(&parent).multiply(node.transform),
        _ => Matrix2D::identity(),
    };
    inside(space, point)
}

/// A point of the page in the space that `space` leads out of.
fn inside(space: Matrix2D, (x, y): (f32, f32)) -> (f32, f32) {
    crate::app::world_delta_to_parent_local(space, x - space.m02, y - space.m12)
}

#[cfg(test)]
mod tests {
    use ponte_doc::{Document, Edit};
    use ponte_core::{LayoutDirection, LayoutSettings};

    use super::*;

    #[test]
    fn the_innermost_open_frame_is_found() {
        let mut doc = Document::blank(None, Box::new(ponte_render::SkiaTextMeasurer));
        let page = doc.visible_pages()[0].guid;
        let mut frame = |parent, [x, y, w, h]: [f32; 4]| {
            let guid = doc.new_guid();
            let layer = NewLayer { x, y, width: Some(w), height: Some(h), ..NewLayer::new(LayerKind::Frame) };
            doc.edit(&Edit::Create { guid, parent, index: None, layer }).unwrap();
            guid
        };
        let outer = frame(page, [0.0, 0.0, 400.0, 400.0]);
        let inner = frame(outer, [100.0, 100.0, 200.0, 200.0]);
        let innermost = frame(inner, [50.0, 50.0, 50.0, 50.0]);
        let above = frame(outer, [250.0, 250.0, 100.0, 100.0]);
        let at = |dragged: &[Guid], x, y| Frames::around(&doc, page, &dragged.iter().copied().collect(), page).at(x, y);
        assert_eq!([500.0, 20.0, 120.0, 160.0, 270.0].map(|v| at(&[], v, v)), [page, outer, inner, innermost, above]);
        // A dragged frame is no target, and neither is what is in it.
        assert_eq!([160.0, 270.0].map(|v| at(&[inner, above], v, v)), [outer, outer]);
        assert_eq!(Frames::around(&doc, page, &[inner].into(), page).open().len(), 3);
        doc.edit(&Edit::Visible { guid: above, visible: false }).unwrap();
        assert_eq!(Frames::of(&doc, page).at(270.0, 270.0), inner);
        let layout = LayoutSettings { direction: Some(LayoutDirection::Horizontal), ..Default::default() };
        doc.edit(&Edit::AutoLayout { guid: inner, layout }).unwrap();
        assert!(Frames::of(&doc, page).open().contains(&inner));
    }
}
