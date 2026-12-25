//! Where layers paint. A shadow, see-through layer or blend mode goes through a picture of its own,
//! which only needs to be as large as what is in it.

use std::collections::HashMap;

use ponte_core::{DesignNode, Guid, Matrix2D};
use ponte_fig::{apply_override_chain_with_props, EffectiveProps};
use skia_safe::{Canvas, ImageFilter, Rect as SkRect};

use crate::paint::{backdrop_blur_filter, to_sk_matrix};
use crate::path::node_fill_paths;
use crate::renderer::{
    clips_children, expand_instance, has_finite_box, is_shown, layer_paint, DrawCtx, Scope, Shown,
    MAX_TOTAL_NODES, MAX_TREE_DEPTH,
};
use crate::text::text_bounds;

/// Skia extends the corners of a stroke up to this many times half its width.
const MITER_LIMIT: f32 = 4.0;
/// Coordinates beyond this are too coarse to rely on.
const MAX_COORDINATE: f32 = 1e6;

/// How far a stroke of this width along an outline can get away from it.
pub(crate) fn stroke_reach(width: f32) -> f32 {
    width * 0.5 * MITER_LIMIT
}

/// An area that contains everything that something paints. Too large only costs time, but too small
/// cuts the picture, so whatever cannot be measured is `Anywhere`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Extent {
    /// Nothing is painted if the rectangle is empty.
    Within(SkRect),
    Anywhere,
}

impl Extent {
    fn nothing() -> Self {
        Self::Within(SkRect::new_empty())
    }

    pub fn of(rect: SkRect) -> Self {
        let sides = [rect.left, rect.top, rect.right, rect.bottom];
        let is_usable = sides.iter().all(|side| side.abs() <= MAX_COORDINATE);
        if is_usable { Self::Within(rect) } else { Self::Anywhere }
    }

    fn add(&mut self, other: Self) {
        *self = match (*self, other) {
            (Self::Within(a), Self::Within(b)) if a.is_empty() => Self::Within(b),
            (Self::Within(a), Self::Within(b)) if b.is_empty() => Self::Within(a),
            (Self::Within(a), Self::Within(b)) => Self::Within(SkRect::join2(a, b)),
            _ => Self::Anywhere,
        };
    }

    fn change(self, change: impl FnOnce(SkRect) -> SkRect) -> Self {
        match self {
            Self::Within(rect) if !rect.is_empty() => Self::of(change(rect)),
            _ => self,
        }
    }

    fn filtered(self, filter: Option<ImageFilter>) -> Self {
        match filter {
            Some(filter) if !filter.can_compute_fast_bounds() => Self::Anywhere,
            Some(filter) => self.change(|rect| filter.compute_fast_bounds(rect)),
            None => self,
        }
    }

    fn moved(self, transform: Matrix2D) -> Self {
        let matrix = to_sk_matrix(transform);
        // Skia still draws thin lines of what is squeezed to nothing.
        if matrix.invert().is_none() && self != Self::nothing() {
            return Self::Anywhere;
        }
        self.change(|rect| matrix.map_rect(rect).0)
    }

    /// The bounds of a picture of it, in the space of `canvas`. `None` for all of the canvas.
    pub fn layer_bounds(self, canvas: &Canvas) -> Option<SkRect> {
        let Self::Within(rect) = self else {
            return None;
        };
        // Smooth edges, thin lines and letters can touch the next pixels.
        let margin = 2.0 / canvas.local_to_device_as_3x3().min_scale();
        (margin > 0.0 && margin.is_finite()).then(|| rect.with_outset((margin, margin)))
    }
}

/// A layer: the outermost instance around it, its path in there, and its own id.
type Place = (Option<Guid>, Vec<Guid>, Guid);

/// What was measured for a layer is kept for the layers inside it, so that nested ones are not
/// measured again.
pub(crate) struct Extents {
    /// What layers with a picture of their own paint into it, in their own space.
    contents: HashMap<Place, Extent>,
    /// What the layers after a mask paint, in the space of the mask's parent.
    masked: HashMap<Place, Extent>,
    /// How many more layers may be measured in this render.
    pub budget: usize,
}

impl Default for Extents {
    fn default() -> Self {
        Self { contents: HashMap::new(), masked: HashMap::new(), budget: MAX_TOTAL_NODES }
    }
}

/// Where a layer with a [`layer_paint`] paints in its own space, without its own effects.
pub(crate) fn node_extent(
    ctx: &mut DrawCtx<'_>,
    node: &DesignNode,
    ov_path: &[Guid],
    scope: Scope<'_>,
) -> Extent {
    let place = (ctx.instance, ov_path.to_vec(), node.guid);
    if !ctx.extents.contents.contains_key(&place) {
        measure(ctx, node, ov_path, scope);
    }
    ctx.extents.contents.remove(&place).unwrap_or(Extent::Anywhere)
}

/// Where the layers `after` a mask paint, in the space of their parent.
pub(crate) fn masked_extent(
    ctx: &mut DrawCtx<'_>,
    mask: &DesignNode,
    mask_path: &[Guid],
    after: &[Guid],
    scope: Scope<'_>,
) -> Extent {
    let place = (ctx.instance, mask_path.to_vec(), mask.guid);
    match ctx.extents.masked.remove(&place) {
        Some(known) => known,
        None => measure_list(ctx, after, scope),
    }
}

/// Where a layer paints with all that is inside it, in the space of its parent.
pub(crate) fn painted_extent(
    ctx: &mut DrawCtx<'_>,
    node: &DesignNode,
    ov_path: &[Guid],
    scope: Scope<'_>,
) -> Extent {
    measure(ctx, node, ov_path, scope)
}

/// Everything a layer paints with all that is inside it, in the space of its parent. This follows
/// what `draw_node_recursive` does.
fn measure(ctx: &mut DrawCtx<'_>, node: &DesignNode, ov_path: &[Guid], scope: Scope<'_>) -> Extent {
    if scope.tree_depth > MAX_TREE_DEPTH {
        return Extent::nothing();
    }
    if ctx.extents.budget == 0 {
        return Extent::Anywhere;
    }
    ctx.extents.budget -= 1;
    let eff = apply_override_chain_with_props(node, ov_path, scope.overrides, scope.props);
    if !is_shown(&eff) || !has_finite_box(&eff) {
        return Extent::nothing();
    }
    let node_box = Extent::of(SkRect::from_wh(eff.width.max(0.0), eff.height.max(0.0)));

    let mut painted = Extent::nothing();
    if !scope.in_instance
        && let Some(live) = ctx.live
        && let Some(picture) = live.pictures.get(&node.guid)
    {
        painted.add(Extent::of(picture.place_for((eff.width, eff.height))));
    }
    if backdrop_blur_filter(&node.effects).is_some() {
        painted.add(node_box);
    }

    let mut content = own_extent(ctx, node, &eff);
    if clips_children(node) {
        content.add(node_box);
    } else if node.node_type == "INSTANCE" {
        if let Shown::Layers(shown) = expand_instance(ctx, node, &eff, ov_path, scope) {
            let outer = ctx.enter(node, &shown, scope);
            content.add(measure_list(ctx, &shown.symbol.children, shown.scope(scope)));
            ctx.leave(outer);
        }
    } else {
        content.add(measure_list(ctx, &node.children, scope.deeper()));
    }

    if let Some(paint) = layer_paint(node, &eff) {
        ctx.extents.contents.insert((ctx.instance, ov_path.to_vec(), node.guid), content);
        content = content.filtered(paint.image_filter());
    }
    painted.add(content);
    painted.moved(eff.transform)
}

/// Everything a list of layers paints. A mask only takes away from it.
fn measure_list(ctx: &mut DrawCtx<'_>, children: &[Guid], scope: Scope<'_>) -> Extent {
    let mut painted = Extent::nothing();
    // From the top, because a mask applies to the layers after it.
    for child in children.iter().rev().filter_map(|guid| ctx.doc.get_node(guid)) {
        let path = scope.path_of(child);
        if child.is_mask {
            ctx.extents.masked.insert((ctx.instance, path, child.guid), painted);
        } else {
            painted.add(measure(ctx, child, &path, scope));
        }
    }
    painted
}

/// What a layer paints itself: fills, strokes and letters. Inner shadows stay inside the fills.
fn own_extent(ctx: &mut DrawCtx<'_>, node: &DesignNode, eff: &EffectiveProps<'_>) -> Extent {
    let mut painted = Extent::nothing();
    let has_strokes = node.stroke_weight > 0.0 && !eff.strokes.is_empty();
    if eff.fills.is_empty() && node.effects.is_empty() && !has_strokes {
        return painted;
    }
    let (w, h) = (eff.width, eff.height);
    let weight = if has_strokes { node.stroke_weight.max(0.5) } else { 0.0 };
    // All of a stroke can be outside.
    let reach = stroke_reach(weight * 2.0);
    if node.node_type == "TEXT" {
        text_bounds(ctx.doc, node, (w, h), eff.text, eff.derived_glyphs, ctx.glyph_cache, |letter| {
            painted.add(Extent::of(letter.with_outset((reach, reach))));
        });
    } else {
        let reach = if eff.stroke_geometry.is_empty() { reach } else { 0.0 };
        for path in node_fill_paths(ctx.doc, node, w, h, eff.fill_geometry, &mut ctx.geometry) {
            painted.add(Extent::of(path.bounds().with_outset((reach, reach))));
        }
    }
    if has_strokes {
        for path in ctx.geometry.paths(ctx.doc, eff.stroke_geometry).0 {
            painted.add(Extent::of(*path.bounds()));
        }
    }
    painted
}
