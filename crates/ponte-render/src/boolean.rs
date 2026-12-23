//! The outline of a boolean shape, worked out from its operands when the file has none that fits.

use std::cell::RefCell;

use ponte_core::{BooleanOperation, DesignNode, Guid, Result, MAX_NESTING, MAX_OPERANDS};
use ponte_fig::{export_node_svg_with, FigDocument, SvgShape};
use skia_safe::{op, Matrix, Path, PathBuilder, PathFillType, PathOp, Rect};

use crate::paint::to_sk_matrix;
use crate::path::{node_fill_paths, GeometryCache};

/// How often segments may cross in the operations of one render, judged by their bounds. Skia needs
/// a few microseconds for each, and a small file can have millions of them.
const MAX_CROSSINGS: usize = 100_000;
/// Pairs per segment that do not count, because every segment touches the ones next to it.
const NEIGHBOURS: usize = 4;
/// The most other work of one render: pairs of segments compared, and a share of the square of the
/// number of segments, which is how Skia's time grows without crossings.
const MAX_COMPARED: usize = 2_000_000;

/// What the boolean shapes of one render have used up and found.
#[derive(Default)]
pub(crate) struct Combined {
    shapes: std::collections::HashMap<Guid, Option<Path>>,
    crossings: usize,
    compared: usize,
}

/// The outline of the boolean shape `node` at its own size, or `None` if it cannot be worked out.
pub(crate) fn boolean_path(
    doc: &FigDocument,
    node: &DesignNode,
    cache: &mut GeometryCache,
) -> Option<Path> {
    if let Some(known) = cache.combined.shapes.get(&node.guid) {
        return known.clone();
    }
    let mut operands = MAX_OPERANDS;
    let path = combine(doc, node, cache, &mut operands, 0);
    cache.combined.shapes.insert(node.guid, path.clone());
    path
}

fn combine(
    doc: &FigDocument,
    node: &DesignNode,
    cache: &mut GeometryCache,
    operands: &mut usize,
    depth: usize,
) -> Option<Path> {
    if node.children.is_empty() {
        return None;
    }
    let with = match node.boolean_operation? {
        BooleanOperation::Union => PathOp::Union,
        BooleanOperation::Subtract => PathOp::Difference,
        BooleanOperation::Intersect => PathOp::Intersect,
        BooleanOperation::Exclude => PathOp::XOR,
    };
    fold(doc, node, with, cache, operands, depth)
}

fn fold(
    doc: &FigDocument,
    node: &DesignNode,
    with: PathOp,
    cache: &mut GeometryCache,
    operands: &mut usize,
    depth: usize,
) -> Option<Path> {
    if depth >= MAX_NESTING || cache.combined.is_spent() {
        return None;
    }
    let mut paths = Vec::new();
    for child in node.children.iter().filter_map(|c| doc.get_node(c)).filter(|c| c.visible) {
        *operands = operands.checked_sub(1)?;
        let own = operand(doc, child, cache, operands, depth + 1)?;
        cache.combined.compared += own.count_verbs();
        if cache.combined.is_spent() {
            return None;
        }
        let own = own.make_transform(&to_sk_matrix(child.transform));
        if !own.is_finite() {
            return None;
        }
        paths.push(own);
    }
    // Without a visible operand there is nothing to see, which is an outline too.
    if paths.is_empty() {
        return Some(PathBuilder::new().detach());
    }
    if with == PathOp::Difference && paths.len() > 1 {
        let above = in_pairs(paths.split_off(1), PathOp::Union, cache)?;
        return apply(&paths[0], &above, with, cache);
    }
    in_pairs(paths, with, cache)
}

fn operand(
    doc: &FigDocument,
    node: &DesignNode,
    cache: &mut GeometryCache,
    operands: &mut usize,
    depth: usize,
) -> Option<Path> {
    if node.is_boolean() {
        // Not through `node_fill_paths`, which would start again without the depth and the count.
        let stored = cache.paths(doc, &node.fill_geometry).0;
        if stored.is_empty() {
            return combine(doc, node, cache, operands, depth);
        }
        return united(stored, cache);
    }
    if node.is_group() {
        return fold(doc, node, PathOp::Union, cache, operands, depth);
    }
    // An open line has no inside. What counts is the area that its stroke covers.
    let paths = if node.fill_geometry.is_empty() && !node.stroke_geometry.is_empty() {
        cache.paths(doc, &node.stroke_geometry).0
    } else if node.node_type == "TEXT" || node.node_type == "INSTANCE" {
        return None;
    } else {
        node_fill_paths(doc, node, node.width, node.height, &node.fill_geometry, cache)
    };
    united(paths, cache)
}

fn united(paths: Vec<Path>, cache: &mut GeometryCache) -> Option<Path> {
    // They may have been made for this alone, which took time even if they are not combined.
    cache.combined.compared += paths.iter().map(Path::count_verbs).sum::<usize>();
    in_pairs(paths, PathOp::Union, cache)
}

/// Combine neighbours, then the results, and so on. One after the other, the first ones would be
/// gone through again for each that follows. `with` must not depend on how operands are grouped.
fn in_pairs(mut paths: Vec<Path>, with: PathOp, cache: &mut GeometryCache) -> Option<Path> {
    while paths.len() > 1 {
        let mut combined = Vec::with_capacity(paths.len().div_ceil(2));
        for pair in paths.chunks(2) {
            combined.push(match pair {
                [a, b] => apply(a, b, with, cache)?,
                _ => pair[0].clone(),
            });
        }
        paths = combined;
    }
    paths.pop()
}

fn apply(a: &Path, b: &Path, with: PathOp, cache: &mut GeometryCache) -> Option<Path> {
    cache.combined.charge(a, b)?;
    op(a, b, with)
}

impl Combined {
    fn is_spent(&self) -> bool {
        self.compared > MAX_COMPARED
    }

    /// Count what combining `a` and `b` costs. `None` if it is too much, which must not take long
    /// to find out: a file can ask for it many times.
    fn charge(&mut self, a: &Path, b: &Path) -> Option<()> {
        let segments = a.count_verbs() + b.count_verbs();
        let size = segments.saturating_add(segments.saturating_mul(segments) / 200);
        // Smaller shapes can still have what is left.
        if self.compared.saturating_add(size) > MAX_COMPARED {
            return None;
        }
        self.compared += size;
        let mut bounds: Vec<Rect> = Vec::new();
        for path in [a, b] {
            for segment in path.iter() {
                let mut points = segment.points().iter();
                let Some(first) = points.next() else { continue };
                let mut around = Rect::new(first.x, first.y, first.x, first.y);
                for p in points {
                    around.left = around.left.min(p.x);
                    around.top = around.top.min(p.y);
                    around.right = around.right.max(p.x);
                    around.bottom = around.bottom.max(p.y);
                }
                bounds.push(around);
            }
        }
        let crossings_before = self.crossings;
        let mut neighbours = bounds.len() * NEIGHBOURS;
        bounds.sort_by(|a, b| a.left.total_cmp(&b.left));
        for (i, one) in bounds.iter().enumerate() {
            for other in bounds[i + 1..].iter().take_while(|o| o.left <= one.right) {
                self.compared += 1;
                if one.top <= other.bottom && other.top <= one.bottom {
                    match neighbours.checked_sub(1) {
                        Some(left) => neighbours = left,
                        None => self.crossings += 1,
                    }
                }
                if self.crossings > MAX_CROSSINGS || self.is_spent() {
                    // They are not combined, so only looking at them took time.
                    self.crossings = crossings_before;
                    return None;
                }
            }
        }
        Some(())
    }
}

/// `path`, made for a shape of the size `from`, for the size `to`.
pub(crate) fn fitted(path: Path, from: (f32, f32), to: (f32, f32)) -> Path {
    let ratio = |new: f32, old: f32| if old > 1e-3 { new / old } else { 1.0 };
    let (x, y) = (ratio(to.0, from.0), ratio(to.1, from.1));
    if (x - 1.0).abs() < 1e-4 && (y - 1.0).abs() < 1e-4 {
        return path;
    }
    path.make_transform(&Matrix::scale((x, y)))
}

/// Export a layer as SVG, with the boolean shapes that the file has no outline for.
pub fn export_svg(doc: &FigDocument, guid: &Guid) -> Result<String> {
    let cache = RefCell::new(GeometryCache::default());
    export_node_svg_with(doc, guid, &|node| {
        let path = boolean_path(doc, node, &mut cache.borrow_mut())?;
        Some(SvgShape { d: path.to_svg(), even_odd: path.fill_type() == PathFillType::EvenOdd })
    })
}
