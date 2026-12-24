//! Tools that draw new layers on the canvas.

use egui::Key;
use ponte_core::{why_not_a_parent, Color, Guid, LayerKind, Matrix2D, NewLayer, Paint};
use ponte_fig::FigDocument;

pub const TOOLS: [(LayerKind, &str, Key); 4] = [
    (LayerKind::Frame, "Frame", Key::F),
    (LayerKind::Rectangle, "Rectangle", Key::R),
    (LayerKind::Ellipse, "Ellipse", Key::O),
    (LayerKind::Text, "Text", Key::T),
];

const MAX_DEPTH: usize = 60;

/// The innermost frame at a point of the page that a layer can be put into, or the page.
pub fn parent_at(doc: &FigDocument, page: Guid, x: f32, y: f32) -> Guid {
    let mut parent = page;
    for _ in 0..MAX_DEPTH {
        let children = doc.get_node(&parent).map(|n| n.children.as_slice()).unwrap_or_default();
        let inner = children.iter().rev().filter_map(|c| doc.get_node(c)).find(|n| {
            let b = n.abs_bounds;
            n.visible
                && matches!(n.node_type.as_str(), "FRAME" | "SECTION")
                && !n.resize_to_fit
                && (b.x..=b.right()).contains(&x)
                && (b.y..=b.bottom()).contains(&y)
                && why_not_a_parent(n, |g| doc.get_node(g)).is_none()
        });
        match inner {
            Some(inner) => parent = inner.guid,
            None => break,
        }
    }
    parent
}

/// The layer between two points of the page. If they are the same, it was only a click.
pub fn layer(doc: &FigDocument, parent: Guid, kind: LayerKind, from: (f32, f32), to: (f32, f32)) -> NewLayer {
    let is_page = doc.get_node(&parent).is_none_or(|n| n.is_page());
    let space = match doc.get_node(&parent) {
        Some(node) if !is_page => doc.parent_world_transform(&parent).multiply(node.transform),
        _ => Matrix2D::identity(),
    };
    let (a, b) = (inside(space, from), inside(space, to));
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

/// A point of the page in the space that `space` leads out of.
fn inside(space: Matrix2D, (x, y): (f32, f32)) -> (f32, f32) {
    crate::app::world_delta_to_parent_local(space, x - space.m02, y - space.m12)
}
