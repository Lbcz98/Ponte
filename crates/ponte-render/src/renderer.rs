use std::collections::BTreeMap;
use std::time::Instant;

use ponte_core::{
    Color, DesignNode, Effect, Guid, MaskType, Matrix2D, Paint as PontePaint, PonteError, Rect,
    Result,
};
use ponte_fig::{
    apply_override_chain_with_props, child_override_id, layer_component_props, ComponentPropMap,
    EffectiveProps, FigArchive, FigDocument, InstanceOverrideMap, OverrideChain,
    MAX_INSTANCE_DEPTH,
};
use skia_safe::canvas::SaveLayerRec;
use skia_safe::{
    surfaces, BlendMode, Canvas, ClipOp, Color as SkColor, ColorType, EncodedImageFormat, Image, ImageInfo,
    Paint, PaintJoin, PaintStyle, PathBuilder, QuickReject, Rect as SkRect,
};

use crate::extent::{masked_extent, node_extent, painted_extent, stroke_reach, Extent, Extents};
use crate::image_cache::ImageCache;
use crate::live::{LivePicture, LivePictures};
use crate::paint::{
    backdrop_blur_filter, build_sk_paint, node_effects_filter, to_sk_blend_mode, to_sk_color,
    to_sk_matrix,
};
use crate::path::{node_fill_paths, node_rrect, GeometryCache};
use crate::text::{draw_text_node, text_outlines, GlyphPathCache};

pub(crate) const MAX_TREE_DEPTH: usize = 64;
pub(crate) const MAX_TOTAL_NODES: usize = 250_000;
/// Pixels that nested layers may hold at once: 1 GiB at 4 bytes each.
const MAX_LAYER_PIXELS: u64 = 256 * 1024 * 1024;
/// Path work in one render: the verbs of every path drawn, plus `PATH_DRAW_COST` each.
const MAX_PATH_WORK: u64 = 50_000_000;
const PATH_DRAW_COST: u64 = 16;

#[inline]
fn is_matrix_finite(m: Matrix2D) -> bool {
    m.m00.is_finite()
        && m.m01.is_finite()
        && m.m02.is_finite()
        && m.m10.is_finite()
        && m.m11.is_finite()
        && m.m12.is_finite()
}

/// What to call a visible paint that Ponte cannot draw. Names from the file are not passed on: they
/// can be anything.
fn unsupported_paint(paint: &PontePaint) -> Option<&'static str> {
    let PontePaint::Other { paint_type, visible: true } = paint else { return None };
    Some(match paint_type.as_str() {
        "CUSTOM" => "Figma shader fill",
        "NOISE" => "noise fill",
        "PATTERN" => "pattern fill",
        "GRADIENT_DIAMOND" => "diamond gradient",
        "MESH_GRADIENT" => "mesh gradient",
        "EMOJI" => "emoji fill",
        _ => "unknown fill",
    })
}

fn unsupported_effect(effect: &Effect) -> Option<&'static str> {
    let Effect::Other { effect_type, visible: true } = effect else { return None };
    Some(match effect_type.as_str() {
        "CUSTOM" => "Figma shader effect",
        "NOISE" => "noise effect",
        "GRAIN" => "grain effect",
        "GLASS" => "glass effect",
        "REPEAT" => "repeat effect",
        "SYMMETRY" => "symmetry effect",
        _ => "unknown effect",
    })
}

#[inline]
fn is_paint_visible(p: &PontePaint) -> bool {
    match p {
        PontePaint::Solid { visible, .. }
        | PontePaint::GradientLinear { visible, .. }
        | PontePaint::GradientRadial { visible, .. }
        | PontePaint::GradientAngular { visible, .. }
        | PontePaint::Image { visible, .. }
        | PontePaint::Video { visible, .. }
        | PontePaint::Shader { visible, .. } => *visible,
        PontePaint::Other { .. } => false,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Camera2D {
    pub pan_x: f32,
    pub pan_y: f32,
    pub zoom: f32,
}

impl Default for Camera2D {
    fn default() -> Self {
        Self {
            pan_x: 0.0,
            pan_y: 0.0,
            zoom: 1.0,
        }
    }
}

impl Camera2D {
    pub fn world_to_screen(self, wx: f32, wy: f32) -> (f32, f32) {
        (wx * self.zoom + self.pan_x, wy * self.zoom + self.pan_y)
    }

    pub fn screen_to_world(self, sx: f32, sy: f32) -> (f32, f32) {
        let z = self.zoom.max(0.01);
        ((sx - self.pan_x) / z, (sy - self.pan_y) / z)
    }

    pub fn fit_rect(target: Rect, view_w: f32, view_h: f32, padding: f32) -> Self {
        let tw = target.width.max(1.0);
        let th = target.height.max(1.0);
        let avail_w = (view_w - padding * 2.0).max(32.0);
        let avail_h = (view_h - padding * 2.0).max(32.0);
        let zoom = (avail_w / tw).min(avail_h / th).clamp(0.02, 8.0);
        let pan_x = (view_w - tw * zoom) * 0.5 - target.x * zoom;
        let pan_y = (view_h - th * zoom) * 0.5 - target.y * zoom;
        Self { pan_x, pan_y, zoom }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RenderStats {
    pub width: u32,
    pub height: u32,
    pub draw_ms: u64,
    pub nodes_drawn: usize,
    pub images_decoded: usize,
    pub nodes_skipped_depth: usize,
    pub missing_symbols: usize,
    pub paint_failures: usize,
    pub glyph_failures: usize,
    pub dropped_vectors: usize,
    /// Videos shown as a stand-in instead of their first frame.
    pub video_stand_ins: usize,
    /// Fills, strokes and effects of kinds that Ponte does not draw yet, by kind.
    pub not_drawn: BTreeMap<&'static str, usize>,
    /// Why a shader fill is missing, for the first one. It also counts as a paint failure.
    pub shader_problem: Option<String>,
}

impl RenderStats {
    /// [`Self::not_drawn`] as text, such as "2 x noise fill, 1 x glass effect".
    pub fn not_drawn_list(&self) -> String {
        let kinds: Vec<String> = self.not_drawn.iter().map(|(kind, n)| format!("{n} x {kind}")).collect();
        kinds.join(", ")
    }
}

pub(crate) struct DrawCtx<'a> {
    pub doc: &'a FigDocument,
    archive: Option<&'a mut FigArchive>,
    image_cache: &'a mut ImageCache,
    pub glyph_cache: &'a mut GlyphPathCache,
    pub live: Option<&'a LivePictures>,
    /// Device pixels per logical pixel.
    dpr: f32,
    pub geometry: GeometryCache,
    pub extents: Extents,
    layer_pixels: u64,
    path_work: u64,
    pub expanding_symbols: Vec<Guid>,
    /// The outermost instance around the current layer.
    pub instance: Option<Guid>,
    nodes_visited: usize,
    nodes_drawn: usize,
    nodes_skipped_depth: usize,
    missing_symbols: usize,
    paint_failures: usize,
    glyph_failures: usize,
    dropped_vectors: usize,
    not_drawn: BTreeMap<&'static str, usize>,
}

impl<'a> DrawCtx<'a> {
    fn new(
        doc: &'a FigDocument,
        archive: Option<&'a mut FigArchive>,
        image_cache: &'a mut ImageCache,
        glyph_cache: &'a mut GlyphPathCache,
    ) -> Self {
        Self {
            doc,
            archive,
            image_cache,
            glyph_cache,
            live: None,
            dpr: 1.0,
            geometry: GeometryCache::default(),
            extents: Extents::default(),
            layer_pixels: 0,
            path_work: 0,
            expanding_symbols: Vec::new(),
            instance: None,
            nodes_visited: 0,
            nodes_drawn: 0,
            nodes_skipped_depth: 0,
            missing_symbols: 0,
            paint_failures: 0,
            glyph_failures: 0,
            dropped_vectors: 0,
            not_drawn: BTreeMap::new(),
        }
    }

    /// Note what the picture of `node` lacks because Ponte cannot draw that kind yet.
    fn note_not_drawn(&mut self, node: &DesignNode, eff: &EffectiveProps<'_>) {
        let strokes = eff.strokes.iter().filter(|_| node.stroke_weight > 0.0);
        let paints = eff.fills.iter().chain(strokes).filter_map(unsupported_paint);
        for kind in paints.chain(node.effects.iter().filter_map(unsupported_effect)) {
            *self.not_drawn.entry(kind).or_default() += 1;
        }
    }

    /// Go into what an instance in `scope` shows. Returns what [`Self::leave`] needs.
    pub fn enter(&mut self, node: &DesignNode, shown: &Expansion<'_>, scope: Scope<'_>) -> Option<Guid> {
        self.expanding_symbols.push(shown.symbol.guid);
        let outer = self.instance;
        if !scope.in_instance {
            self.instance = Some(node.guid);
        }
        outer
    }

    pub fn leave(&mut self, outer: Option<Guid>) {
        self.expanding_symbols.pop();
        self.instance = outer;
    }
}

/// Where a list of layers is, and what the instances around it change in it.
#[derive(Clone, Copy)]
pub(crate) struct Scope<'a> {
    pub path: &'a [Guid],
    pub overrides: &'a OverrideChain<'a>,
    pub props: &'a ComponentPropMap,
    pub in_instance: bool,
    pub tree_depth: usize,
    pub instance_depth: usize,
}

impl<'a> Scope<'a> {
    fn page(overrides: &'a OverrideChain<'a>, props: &'a ComponentPropMap) -> Self {
        Self { path: &[], overrides, props, in_instance: false, tree_depth: 0, instance_depth: 0 }
    }

    pub fn deeper(self) -> Self {
        Self { tree_depth: self.tree_depth + 1, ..self }
    }

    /// The path of a layer in this list that overrides are stored under.
    pub fn path_of(&self, child: &DesignNode) -> Vec<Guid> {
        if !self.in_instance {
            return Vec::new();
        }
        let mut path = Vec::with_capacity(self.path.len() + 1);
        path.extend_from_slice(self.path);
        path.push(child_override_id(child));
        path
    }
}

/// What an instance shows.
pub(crate) enum Shown<'a> {
    Layers(Expansion<'a>),
    /// It names no component.
    Nothing,
    TooDeep,
    Missing,
}

pub(crate) struct Expansion<'a> {
    pub symbol: &'a DesignNode,
    path: Vec<Guid>,
    overrides: OverrideChain<'a>,
    props: ComponentPropMap,
}

impl Expansion<'_> {
    /// The scope of the component's layers, for an instance in `outer`.
    pub fn scope(&self, outer: Scope<'_>) -> Scope<'_> {
        Scope {
            path: &self.path,
            overrides: &self.overrides,
            props: &self.props,
            in_instance: true,
            tree_depth: outer.tree_depth + 1,
            instance_depth: outer.instance_depth + 1,
        }
    }
}

/// Find the layers of the main component of `node`, with its nested overrides.
/// In Figma `.fig` archives, `guidPath` only records INSTANCE boundaries (never FRAME/GROUP).
pub(crate) fn expand_instance<'a>(
    ctx: &DrawCtx<'a>,
    node: &DesignNode,
    eff: &EffectiveProps<'_>,
    ov_path: &[Guid],
    scope: Scope<'a>,
) -> Shown<'a> {
    let Some(sid) = eff.overridden_symbol_id.or(node.symbol_id) else {
        return Shown::Nothing;
    };
    if ctx.expanding_symbols.contains(&sid) || scope.instance_depth >= MAX_INSTANCE_DEPTH {
        return Shown::TooDeep;
    }
    let Some(symbol) = ctx.doc.get_node(&sid) else {
        return Shown::Missing;
    };
    let (path, overrides) = if scope.in_instance {
        (ov_path.to_vec(), scope.overrides.push_nested(node, ov_path.len()))
    } else {
        (Vec::new(), OverrideChain::root(InstanceOverrideMap::from_instance(node)))
    };
    let state_group =
        symbol.parent.and_then(|pg| ctx.doc.get_node(&pg)).filter(|p| p.is_state_group);
    let props = layer_component_props(
        scope.props,
        node,
        Some(symbol),
        state_group,
        eff.component_prop_assignments.as_ref(),
    );
    Shown::Layers(Expansion { symbol, path, overrides, props })
}

/// Whether anything of a layer can show.
pub(crate) fn is_shown(eff: &EffectiveProps<'_>) -> bool {
    eff.visible && eff.opacity > 0.001
}

pub(crate) fn has_finite_box(eff: &EffectiveProps<'_>) -> bool {
    eff.width.is_finite() && eff.height.is_finite() && is_matrix_finite(eff.transform)
}

/// Whether nothing inside a layer shows outside its box.
pub(crate) fn clips_children(node: &DesignNode) -> bool {
    node.clips_content && matches!(node.node_type.as_str(), "FRAME" | "SYMBOL" | "INSTANCE")
}

/// How the finished picture of a layer goes onto what is below it: node-level opacity, blend mode,
/// layer blur and drop shadows. `None` if the layer can be drawn right there.
pub(crate) fn layer_paint(node: &DesignNode, eff: &EffectiveProps<'_>) -> Option<Paint> {
    let filter = node_effects_filter(&node.effects);
    if eff.opacity >= 0.999 && node.blend_mode.is_none() && filter.is_none() {
        return None;
    }
    let mut paint = Paint::default();
    if eff.opacity < 0.999 {
        paint.set_alpha_f(eff.opacity.clamp(0.0, 1.0));
    }
    paint.set_blend_mode(to_sk_blend_mode(node.blend_mode.as_deref()));
    paint.set_image_filter(filter);
    Some(paint)
}

/// Start `pictures` pictures of `content` on top of each other, the first of which goes onto the
/// canvas with `paint`. Returns the pixels they take, or `None` if there is no room for them.
fn open_layer(
    canvas: &Canvas,
    ctx: &mut DrawCtx<'_>,
    content: Extent,
    paint: &Paint,
    pictures: u64,
) -> Option<u64> {
    let area = |r: SkRect| r.width().max(0.0) as u64 * r.height().max(0.0) as u64;
    let clip = canvas.device_clip_bounds().map_or(SkRect::new_empty(), SkRect::from);
    let bounds = content.layer_bounds(canvas);
    let pixels = bounds.map_or(area(clip), |bounds| {
        let (mut seen, _) = canvas.local_to_device_as_3x3().map_rect(bounds);
        // A shadow can reach into the view from outside.
        if paint.image_filter().is_none() && !seen.intersect(clip) {
            return 0;
        }
        area(seen).min(area(clip))
    }) * pictures;
    if ctx.layer_pixels + pixels > MAX_LAYER_PIXELS {
        ctx.nodes_skipped_depth += 1;
        return None;
    }
    ctx.layer_pixels += pixels;
    let rec = SaveLayerRec::default().paint(paint);
    match &bounds {
        Some(bounds) => canvas.save_layer(&rec.bounds(bounds)),
        None => canvas.save_layer(&rec),
    };
    Some(pixels)
}

/// Count one path draw against the render's limit.
fn charge(ctx: &mut DrawCtx<'_>, path: &skia_safe::Path) -> bool {
    let cost = path.count_verbs() as u64 + PATH_DRAW_COST;
    if ctx.path_work + cost > MAX_PATH_WORK {
        ctx.dropped_vectors += 1;
        return false;
    }
    ctx.path_work += cost;
    true
}

/// Draw a shadow over everything inside a path that the path itself leaves free once it is moved and
/// made smaller, like an inset `box-shadow` in CSS.
fn draw_inner_shadows(
    canvas: &Canvas,
    ctx: &mut DrawCtx<'_>,
    paths: &[skia_safe::Path],
    effects: &[Effect],
) {
    for eff in effects {
        let &Effect::InnerShadow { color, offset_x, offset_y, radius, spread, visible: true } = eff else {
            continue;
        };
        let color = color.map_or(SkColor::from_argb(64, 0, 0, 0), |c| to_sk_color(c, 1.0));
        // The light is taken out of a plain area. Blurring all that is outside the path instead does
        // not work: Skia forgets that a rectangle is inverted when it blurs it.
        let mut light = Paint::default();
        light.set_blend_mode(BlendMode::DstOut);
        if radius > 0.0 {
            let sigma = radius * 0.5;
            light.set_image_filter(skia_safe::image_filters::blur((sigma, sigma), None, None, None));
        }
        let mut fill = Paint::default();
        fill.set_anti_alias(true);
        let mut edge = fill.clone();
        edge.set_style(PaintStyle::Stroke);
        edge.set_stroke_width(spread.abs() * 2.0);
        if spread > 0.0 {
            // All that is this close to the outline. Outwards, pointed corners stay pointed.
            edge.set_blend_mode(BlendMode::DstOut);
            edge.set_stroke_join(PaintJoin::Round);
        }

        for p in paths {
            if !charge(ctx, p) {
                return;
            }
            canvas.save();
            canvas.clip_path(p, ClipOp::Intersect, true);
            // Room for both pictures at once: without the second, nothing would be taken out.
            if let Some(pixels) = open_layer(canvas, ctx, Extent::of(*p.bounds()), &Paint::default(), 2) {
                canvas.draw_color(color, BlendMode::Src);
                canvas.translate((offset_x, offset_y));
                let reach = stroke_reach((-spread).max(0.0) * 2.0);
                let lit = Extent::of(p.bounds().with_outset((reach, reach))).layer_bounds(canvas);
                let rec = SaveLayerRec::default().paint(&light);
                canvas.save_layer(&lit.iter().fold(rec, |rec, bounds| rec.bounds(bounds)));
                canvas.draw_path(p, &fill);
                if spread != 0.0 {
                    canvas.draw_path(p, &edge);
                }
                canvas.restore();
                canvas.restore();
                ctx.layer_pixels -= pixels;
            }
            canvas.restore();
        }
    }
}

/// Only draw between two distances from the left edge of the picture.
fn clip_device(canvas: &Canvas, left: f32, right: f32) {
    let matrix = canvas.local_to_device();
    canvas.reset_matrix();
    // Skia ignores rectangles with an infinite area.
    let [left, right] = [left, right].map(|x| x.clamp(-1e6, 1e6));
    canvas.clip_rect(SkRect::from_ltrb(left, -1e6, right, 1e6), None, false);
    canvas.set_matrix(&matrix);
}

fn draw_node_recursive(
    canvas: &Canvas,
    ctx: &mut DrawCtx<'_>,
    node: &DesignNode,
    ov_path: &[Guid],
    scope: Scope<'_>,
    is_root: bool,
) {
    ctx.nodes_visited += 1;
    if scope.tree_depth > MAX_TREE_DEPTH || ctx.nodes_visited > MAX_TOTAL_NODES {
        ctx.nodes_skipped_depth += 1;
        return;
    }

    let eff = apply_override_chain_with_props(node, ov_path, scope.overrides, scope.props);
    if !is_shown(&eff) {
        return;
    }
    if !has_finite_box(&eff) {
        ctx.dropped_vectors += 1;
        return;
    }

    let w = eff.width;
    let h = eff.height;

    canvas.save();
    if !is_root {
        canvas.concat(&to_sk_matrix(eff.transform));
    }

    // The ids inside an instance belong to its main component.
    if !scope.in_instance
        && let Some(live) = ctx.live
        && let Some(picture) = live.pictures.get(&node.guid)
    {
        let mut paint = Paint::default();
        paint.set_alpha_f(eff.opacity.clamp(0.0, 1.0));
        paint.set_blend_mode(to_sk_blend_mode(node.blend_mode.as_deref()));
        ctx.nodes_drawn += 1;
        let Some(edge) = live.right_of.map(|x| x * ctx.dpr) else {
            picture.draw(canvas, (w, h), &paint);
            canvas.restore();
            return;
        };
        canvas.save();
        clip_device(canvas, edge, f32::MAX);
        picture.draw(canvas, (w, h), &paint);
        canvas.restore();
        // The rest of this function draws the design.
        clip_device(canvas, f32::MIN, edge);
    }

    // Backdrop blur must execute BEFORE opening the node's own save_layer,
    // otherwise Skia blurs an empty transparent layer instead of the canvas behind it.
    if let Some(bd_filter) = backdrop_blur_filter(&node.effects) {
        let rr = node_rrect(node, w, h);
        canvas.save();
        canvas.clip_rrect(rr, ClipOp::Intersect, true);
        let mut bd_paint = Paint::default();
        if eff.opacity < 0.999 {
            bd_paint.set_alpha_f(eff.opacity.clamp(0.0, 1.0));
        }
        let rec = if eff.opacity < 0.999 {
            SaveLayerRec::default().paint(&bd_paint).backdrop(&bd_filter)
        } else {
            SaveLayerRec::default().backdrop(&bd_filter)
        };
        canvas.save_layer(&rec);
        canvas.restore();
        canvas.restore();
    }

    let mut layer_pixels = None;
    if let Some(paint) = layer_paint(node, &eff) {
        let content = node_extent(ctx, node, ov_path, scope);
        layer_pixels = open_layer(canvas, ctx, content, &paint, 1);
        if layer_pixels.is_none() {
            canvas.restore();
            return;
        }
    }

    ctx.nodes_drawn += 1;
    ctx.note_not_drawn(node, &eff);

    let is_container = matches!(
        node.node_type.as_str(),
        "CANVAS" | "SECTION" | "FRAME" | "GROUP" | "SYMBOL" | "INSTANCE"
    );

    let cached_fill_paths: Vec<skia_safe::Path>;
    let mut is_combined = false;
    if node.node_type == "TEXT" {
        let (pf, gf) = draw_text_node(
            canvas,
            ctx.doc,
            node,
            w,
            h,
            eff.fills,
            eff.text,
            eff.derived_glyphs,
            ctx.glyph_cache,
            ctx.image_cache,
            &mut ctx.archive,
        );
        ctx.paint_failures += pf;
        ctx.glyph_failures += gf;
        if node.stroke_weight > 0.0 && !eff.strokes.is_empty() {
            let missing = draw_text_strokes(canvas, ctx, node, &eff);
            // Those that the fills already missed are the same letters.
            ctx.glyph_failures += missing.saturating_sub(gf);
        }
        cached_fill_paths = Vec::new();
    } else {
        cached_fill_paths =
            node_fill_paths(ctx.doc, node, w, h, eff.fill_geometry, &mut ctx.geometry);
        if cached_fill_paths.is_empty()
            && !is_container
            && (!eff.fill_geometry.is_empty() || node.vector_network.is_some() || node.is_boolean())
        {
            ctx.dropped_vectors += 1;
        }
        // The operands of a boolean shape are not layers to see: their outlines are in its own.
        is_combined = node.is_boolean() && !cached_fill_paths.is_empty();
        // Draw fills.
        for fill in eff.fills {
            if let Some(sk_paint) = build_sk_paint(
                fill,
                w,
                h,
                ctx.image_cache,
                ctx.archive.as_deref_mut(),
                false,
                0.0,
                canvas,
            ) {
                for p in &cached_fill_paths {
                    if charge(ctx, p) {
                        canvas.draw_path(p, &sk_paint);
                    }
                }
            } else if is_paint_visible(fill) {
                ctx.paint_failures += 1;
            }
        }
        draw_inner_shadows(canvas, ctx, &cached_fill_paths, &node.effects);

        // Draw strokes when not a container (containers draw strokes after children).
        if !is_container && node.stroke_weight > 0.0 {
            draw_strokes(
                canvas,
                ctx,
                (node.stroke_weight, stroke_side(node).filter(|_| cached_fill_paths.iter().all(is_closed))),
                w,
                h,
                &cached_fill_paths,
                eff.strokes,
                eff.stroke_geometry,
            );
        }
    }

    // Clip children if frame clips content.
    let did_clip = clips_children(node);
    let mut culled_children = false;
    if did_clip {
        canvas.save();
        let rr = node_rrect(node, w, h);
        canvas.clip_rrect(rr, ClipOp::Intersect, true);
        if w > 0.0 && h > 0.0 {
            culled_children = canvas.quick_reject(&SkRect::from_xywh(0.0, 0.0, w, h));
        }
    }

    // Recurse into children, which for an INSTANCE are those of its main component.
    if !culled_children && node.node_type == "INSTANCE" {
        match expand_instance(ctx, node, &eff, ov_path, scope) {
            Shown::Layers(shown) => {
                let outer = ctx.enter(node, &shown, scope);
                draw_children_with_masks(canvas, ctx, &shown.symbol.children, shown.scope(scope), None);
                ctx.leave(outer);
            }
            Shown::Nothing => {}
            Shown::TooDeep => ctx.nodes_skipped_depth += 1,
            Shown::Missing => ctx.missing_symbols += 1,
        }
    } else if !culled_children && !node.children.is_empty() && !is_combined {
        draw_children_with_masks(canvas, ctx, &node.children, scope.deeper(), None);
    }

    if did_clip {
        canvas.restore();
    }

    // Container strokes sit above clipped children, reusing the already-decoded fill paths.
    if is_container && node.stroke_weight > 0.0 && !eff.strokes.is_empty() {
        draw_strokes(
            canvas,
            ctx,
            (node.stroke_weight, stroke_side(node).filter(|_| cached_fill_paths.iter().all(is_closed))),
            w,
            h,
            &cached_fill_paths,
            eff.strokes,
            eff.stroke_geometry,
        );
    }

    if let Some(pixels) = layer_pixels {
        canvas.restore();
        ctx.layer_pixels -= pixels;
    }
    canvas.restore();
}

/// Draw the strokes of a TEXT layer around all letters at once, so that they do not add up where
/// letters touch. A stored outline is not used: it can be of other words, because an edit or an
/// override replaces the letters only. Returns the number of letters that cannot be stroked.
fn draw_text_strokes(
    canvas: &Canvas,
    ctx: &mut DrawCtx<'_>,
    node: &DesignNode,
    eff: &EffectiveProps<'_>,
) -> usize {
    let (w, h) = (eff.width, eff.height);
    let (letters, missing) =
        text_outlines(ctx.doc, node, (w, h), eff.text, eff.derived_glyphs, ctx.glyph_cache);
    let mut outline = PathBuilder::new();
    for letter in &letters {
        outline.add_path(letter, None);
    }
    let side = stroke_side(node);
    draw_strokes(canvas, ctx, (node.stroke_weight, side), w, h, &[outline.detach()], eff.strokes, &[]);
    missing
}

/// What of a stroke is left when it is not along the middle: only what is in the shape, or what is not.
fn stroke_side(node: &DesignNode) -> Option<ClipOp> {
    match node.stroke_align.as_deref() {
        Some("INSIDE") => Some(ClipOp::Intersect),
        Some("OUTSIDE") => Some(ClipOp::Difference),
        _ => None,
    }
}

/// A line has no inside, so its stroke is always along the middle.
fn is_closed(path: &skia_safe::Path) -> bool {
    skia_safe::ContourMeasureIter::from_path(path, false, None).all(|contour| contour.is_closed())
}

#[allow(clippy::too_many_arguments)]
fn draw_strokes(
    canvas: &Canvas,
    ctx: &mut DrawCtx<'_>,
    (weight, side): (f32, Option<ClipOp>),
    w: f32,
    h: f32,
    fill_paths: &[skia_safe::Path],
    strokes: &[PontePaint],
    stroke_geo: &[ponte_core::GeometryRef],
) {
    if !stroke_geo.is_empty() {
        let (decoded_paths, unreadable) = ctx.geometry.paths(ctx.doc, stroke_geo);
        ctx.dropped_vectors += unreadable;
        for stroke in strokes {
            if let Some(sp) = build_sk_paint(
                stroke,
                w,
                h,
                ctx.image_cache,
                ctx.archive.as_deref_mut(),
                false,
                0.0,
                canvas,
            ) {
                for p in &decoded_paths {
                    if charge(ctx, p) {
                        canvas.draw_path(p, &sp);
                    }
                }
            } else if is_paint_visible(stroke) {
                ctx.paint_failures += 1;
            }
        }
        return;
    }

    for stroke in strokes {
        if let Some(sp) = build_sk_paint(
            stroke,
            w,
            h,
            ctx.image_cache,
            ctx.archive.as_deref_mut(),
            true,
            // Skia only draws strokes along the middle, so half of a wider one is cut away.
            if side.is_some() { weight * 2.0 } else { weight },
            canvas,
        ) {
            for p in fill_paths {
                if charge(ctx, p) {
                    canvas.save();
                    if let Some(op) = side {
                        canvas.clip_path(p, op, true);
                    }
                    canvas.draw_path(p, &sp);
                    canvas.restore();
                }
            }
        } else if is_paint_visible(stroke) {
            ctx.paint_failures += 1;
        }
    }
}

fn draw_children_with_masks(
    canvas: &Canvas,
    ctx: &mut DrawCtx<'_>,
    children: &[Guid],
    scope: Scope<'_>,
    // Set for a page's own layers, to skip those entirely outside the view.
    cull: Option<SkRect>,
) {
    let mut masks: Vec<ActiveMask<'_>> = Vec::new();
    for (i, cg) in children.iter().enumerate() {
        let Some(child) = ctx.doc.get_node(cg) else {
            continue;
        };
        let child_path = scope.path_of(child);

        if child.is_mask {
            let eff = apply_override_chain_with_props(child, &child_path, scope.overrides, scope.props);
            if eff.visible && has_finite_box(&eff) {
                if !is_clip(child, &eff) {
                    let masked = masked_extent(ctx, child, &child_path, &children[i + 1..], scope);
                    if let Some(layer_pixels) = open_mask_layers(canvas, ctx, child, &child_path, scope, masked) {
                        masks.push(ActiveMask::Layer { child, path: child_path, layer_pixels });
                        continue;
                    }
                }
                // An outline has no fills to lack.
                if child.mask_type != MaskType::Outline {
                    ctx.note_not_drawn(child, &eff);
                }
                let paths = if child.node_type == "TEXT" {
                    text_outlines(
                        ctx.doc,
                        child,
                        (eff.width, eff.height),
                        eff.text,
                        eff.derived_glyphs,
                        ctx.glyph_cache,
                    )
                    .0
                } else {
                    node_fill_paths(
                        ctx.doc,
                        child,
                        eff.width,
                        eff.height,
                        eff.fill_geometry,
                        &mut ctx.geometry,
                    )
                };
                if !paths.is_empty() {
                    let mut pb = PathBuilder::new();
                    for mp in &paths {
                        pb.add_path(mp, None);
                    }
                    let combined = pb.detach();
                    let skm = to_sk_matrix(eff.transform);
                    let transformed = combined.make_transform(&skm);
                    canvas.save();
                    canvas.clip_path(&transformed, ClipOp::Intersect, true);
                    masks.push(ActiveMask::Clip);
                }
            }
            continue;
        }

        if cull.is_some_and(|view| !reaches_view(ctx.doc, child, view)) {
            continue;
        }
        draw_node_recursive(canvas, ctx, child, &child_path, scope, false);
    }
    for mask in masks.into_iter().rev() {
        if let ActiveMask::Layer { child, path, layer_pixels } = mask {
            let mut paint = Paint::default();
            paint.set_blend_mode(BlendMode::DstIn);
            if child.mask_type == MaskType::Luminance {
                paint.set_color_filter(skia_safe::luma_color_filter::new());
            }
            canvas.save_layer(&SaveLayerRec::default().paint(&paint));
            draw_node_recursive(canvas, ctx, child, &path, scope, false);
            canvas.restore();
            canvas.restore();
            ctx.layer_pixels -= layer_pixels;
        }
        canvas.restore();
    }
}

/// A mask that applies to the layers after it.
enum ActiveMask<'a> {
    /// The canvas is clipped to the mask's outline.
    Clip,
    /// The masked layers are in a picture of their own, and the mask is drawn into it last.
    Layer { child: &'a DesignNode, path: Vec<Guid>, layer_pixels: u64 },
}

/// Whether the mask's outline says all there is to know: it is solid inside and empty outside.
fn is_clip(mask: &DesignNode, eff: &EffectiveProps<'_>) -> bool {
    let is_solid = |paint: &PontePaint| {
        matches!(paint, PontePaint::Solid { color, opacity, .. } if color.a * opacity >= 0.999)
    };
    let mut fills = eff.fills.iter().filter(|f| is_paint_visible(f)).peekable();
    let has_strokes = mask.stroke_weight > 0.0 && eff.strokes.iter().any(is_paint_visible);
    match mask.mask_type {
        MaskType::Outline => true,
        MaskType::Luminance => false,
        MaskType::Alpha => {
            !matches!(mask.node_type.as_str(), "FRAME" | "GROUP" | "SYMBOL" | "INSTANCE")
                && eff.opacity >= 0.999
                && mask.effects.is_empty()
                && !has_strokes
                && (fills.peek().is_none() || fills.any(is_solid))
        }
    }
}

/// Start the picture that holds the layers under a mask, which paint in `masked`. `None` when there
/// is no room for it.
fn open_mask_layers(
    canvas: &Canvas,
    ctx: &mut DrawCtx<'_>,
    mask: &DesignNode,
    mask_path: &[Guid],
    scope: Scope<'_>,
    masked: Extent,
) -> Option<u64> {
    canvas.save();
    // Nothing outside of what the mask paints can show, which keeps the pictures small.
    if let Some(bounds) = painted_extent(ctx, mask, mask_path, scope).layer_bounds(canvas) {
        canvas.clip_rect(bounds, None, false);
    }
    // One picture for the masked layers and one for the mask.
    let pixels = open_layer(canvas, ctx, masked, &Paint::default(), 2);
    if pixels.is_none() {
        canvas.restore();
    }
    pixels
}

/// A transparent, bounded preview. Use the same drawing path as the finished copy.
pub fn render_thumbnail(
    doc: &FigDocument,
    archive: &mut FigArchive,
    images: &mut ImageCache,
    guid: Guid,
) -> Result<(Vec<u8>, RenderStats)> {
    let node = doc.get_node(&guid).ok_or_else(|| PonteError::NodeNotFound(guid.to_string()))?;
    let side = node.width.max(node.height).max(1.0);
    if side > 3200.0 {
        return Err(PonteError::Render("Component too large for a preview".into()));
    }
    let (image, stats) = draw_node(doc, Some(archive), images, &mut GlyphPathCache::default(), guid,
        320.0 / side, 0.0, Color::new(0.0, 0.0, 0.0, 0.0))?;
    let info = ImageInfo::new(image.dimensions(), ColorType::RGBA8888, skia_safe::AlphaType::Unpremul, None);
    let row = stats.width as usize * 4;
    let mut pixels = vec![0; row * stats.height as usize];
    if !image.read_pixels(&info, &mut pixels, row, (0, 0), skia_safe::image::CachingHint::Disallow) {
        return Err(PonteError::Render("Cannot read component preview".into()));
    }
    Ok((pixels, stats))
}

/// Render a single node (e.g. a 1280×720 screen frame) to PNG bytes.
/// Large frames are uniformly scaled down to fit within 8192×8192 instead of cropping.
#[allow(clippy::too_many_arguments)]
pub fn render_node_to_png(
    doc: &FigDocument,
    archive: Option<&mut FigArchive>,
    image_cache: &mut ImageCache,
    glyph_cache: &mut GlyphPathCache,
    guid: Guid,
    scale: f32,
    background: Color,
) -> Result<(Vec<u8>, RenderStats)> {
    render_node_with_margin(doc, archive, image_cache, glyph_cache, guid, scale, 0.0, background)
}

/// Like [`render_node_to_png`], with `margin` pixels of the design on every side for what the layer
/// paints outside its box, such as focus rings and shadows.
#[allow(clippy::too_many_arguments)]
pub fn render_node_with_margin(
    doc: &FigDocument,
    archive: Option<&mut FigArchive>,
    image_cache: &mut ImageCache,
    glyph_cache: &mut GlyphPathCache,
    guid: Guid,
    scale: f32,
    margin: f32,
    background: Color,
) -> Result<(Vec<u8>, RenderStats)> {
    let t0 = Instant::now();
    let (image, mut stats) =
        draw_node(doc, archive, image_cache, glyph_cache, guid, scale, margin, background)?;
    let data = image
        .encode(None, EncodedImageFormat::PNG, 100)
        .ok_or_else(|| PonteError::Render("PNG encode failed".into()))?;
    stats.draw_ms = t0.elapsed().as_millis() as u64;
    Ok((data.as_bytes().to_vec(), stats))
}

/// A layer as [`LivePicture::of_layer`] has it, without the way through a PNG, which takes most of
/// the time. It is shown `scale` times as large as in the design, on a screen with `dpr` pixels per
/// point, with `margin` points on every side.
#[allow(clippy::too_many_arguments)]
pub fn render_node_picture(
    doc: &FigDocument,
    archive: Option<&mut FigArchive>,
    image_cache: &mut ImageCache,
    glyph_cache: &mut GlyphPathCache,
    guid: Guid,
    scale: f32,
    dpr: f32,
    margin: f32,
) -> Result<LivePicture> {
    let node = doc.get_node(&guid).ok_or_else(|| PonteError::NodeNotFound(guid.to_string()))?;
    let size = (node.width * scale, node.height * scale);
    let clear = Color::new(0.0, 0.0, 0.0, 0.0);
    let (image, _) =
        draw_node(doc, archive, image_cache, glyph_cache, guid, scale * dpr, margin / scale, clear)?;
    Ok(LivePicture::of_image(image, size, margin))
}

#[allow(clippy::too_many_arguments)]
fn draw_node(
    doc: &FigDocument,
    mut archive: Option<&mut FigArchive>,
    image_cache: &mut ImageCache,
    glyph_cache: &mut GlyphPathCache,
    guid: Guid,
    scale: f32,
    margin: f32,
    background: Color,
) -> Result<(Image, RenderStats)> {
    let t0 = Instant::now();
    let node = doc
        .get_node(&guid)
        .ok_or_else(|| PonteError::NodeNotFound(guid.to_string()))?;
    if !node.width.is_finite() || !node.height.is_finite() {
        return Err(PonteError::Render(format!(
            "Node {guid} has non-finite dimensions ({}, {})",
            node.width, node.height
        )));
    }
    let nw = node.width.max(1.0) + 2.0 * margin;
    let nh = node.height.max(1.0) + 2.0 * margin;
    let req_s = if scale.is_finite() {
        scale.clamp(0.1, 4.0)
    } else {
        1.0
    };
    let s = req_s.min(8192.0 / nw).min(8192.0 / nh);
    let w = (nw * s).round().clamp(1.0, 8192.0) as i32;
    let h = (nh * s).round().clamp(1.0, 8192.0) as i32;

    let mut surface = surfaces::raster_n32_premul((w, h))
        .ok_or_else(|| PonteError::Render("Failed to allocate Skia raster surface".into()))?;
    let canvas = surface.canvas();
    canvas.clear(to_sk_color(background, 1.0));
    canvas.scale((w as f32 / nw, h as f32 / nh)).translate((margin, margin));

    let before_imgs = image_cache.decoded_count;
    image_cache.begin_pass();
    let mut ctx = DrawCtx::new(doc, archive.take(), image_cache, glyph_cache);
    let (overrides, props) = (OverrideChain::default(), ComponentPropMap::new());
    draw_node_recursive(canvas, &mut ctx, node, &[], Scope::page(&overrides, &props), true);
    ctx.image_cache.end_pass();

    let stats = RenderStats {
        width: w as u32,
        height: h as u32,
        draw_ms: t0.elapsed().as_millis() as u64,
        nodes_drawn: ctx.nodes_drawn,
        images_decoded: ctx.image_cache.decoded_count.saturating_sub(before_imgs),
        nodes_skipped_depth: ctx.nodes_skipped_depth,
        missing_symbols: ctx.missing_symbols,
        paint_failures: ctx.paint_failures,
        glyph_failures: ctx.glyph_failures,
        dropped_vectors: ctx.dropped_vectors,
        video_stand_ins: ctx.image_cache.stand_ins(),
        not_drawn: std::mem::take(&mut ctx.not_drawn),
        shader_problem: ctx.image_cache.shader_problem().map(Into::into),
    };
    Ok((surface.image_snapshot(), stats))
}

/// Render a page viewport into straight RGBA8888 bytes suitable for `egui::ColorImage`.
/// `width`/`height` are logical points; `dpr` scales uniformly up to 4096×4096 physical pixels.
#[allow(clippy::too_many_arguments)]
pub fn render_viewport_rgba(
    doc: &FigDocument,
    archive: Option<&mut FigArchive>,
    image_cache: &mut ImageCache,
    glyph_cache: &mut GlyphPathCache,
    page_guid: Guid,
    camera: Camera2D,
    width: u32,
    height: u32,
    dpr: f32,
    background: Color,
) -> Result<(Vec<u8>, RenderStats)> {
    render_live_viewport_rgba(
        doc, archive, image_cache, glyph_cache, page_guid, camera, width, height, dpr, background, None,
    )
}

/// Like [`render_viewport_rgba`], with pictures of real components in place of their copies.
#[allow(clippy::too_many_arguments)]
pub fn render_live_viewport_rgba(
    doc: &FigDocument,
    mut archive: Option<&mut FigArchive>,
    image_cache: &mut ImageCache,
    glyph_cache: &mut GlyphPathCache,
    page_guid: Guid,
    camera: Camera2D,
    width: u32,
    height: u32,
    dpr: f32,
    background: Color,
    live: Option<&LivePictures>,
) -> Result<(Vec<u8>, RenderStats)> {
    let t0 = Instant::now();
    let logical_w = width.max(1) as f32;
    let logical_h = height.max(1) as f32;
    let dpr = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    let eff_dpr = dpr
        .min(4096.0 / logical_w)
        .min(4096.0 / logical_h)
        .max(1.0 / 4096.0);
    let w = (logical_w * eff_dpr).round().clamp(1.0, 4096.0) as i32;
    let h = (logical_h * eff_dpr).round().clamp(1.0, 4096.0) as i32;
    let page = doc
        .get_node(&page_guid)
        .ok_or_else(|| PonteError::NodeNotFound(page_guid.to_string()))?;

    let mut surface = surfaces::raster_n32_premul((w, h))
        .ok_or_else(|| PonteError::Render("Failed to allocate viewport surface".into()))?;
    let canvas = surface.canvas();
    canvas.clear(to_sk_color(background, 1.0));
    canvas.scale((w as f32 / logical_w, h as f32 / logical_h));
    canvas.translate((camera.pan_x, camera.pan_y));
    canvas.scale((camera.zoom, camera.zoom));

    let (vx0, vy0) = camera.screen_to_world(0.0, 0.0);
    let (vx1, vy1) = camera.screen_to_world(logical_w, logical_h);
    let view_rect = SkRect::from_ltrb(vx0, vy0, vx1, vy1);

    let before_imgs = image_cache.decoded_count;
    image_cache.begin_pass();
    let mut ctx = DrawCtx::new(doc, archive.take(), image_cache, glyph_cache);
    (ctx.live, ctx.dpr) = (live, w as f32 / logical_w);
    let (overrides, props) = (OverrideChain::default(), ComponentPropMap::new());
    let page_scope = Scope::page(&overrides, &props);
    draw_children_with_masks(canvas, &mut ctx, &page.children, page_scope, Some(view_rect));
    ctx.image_cache.end_pass();

    let info = ImageInfo::new(
        (w, h),
        ColorType::RGBA8888,
        skia_safe::AlphaType::Unpremul,
        None,
    );
    let row_bytes = (w as usize) * 4;
    let mut pixels = vec![0u8; row_bytes * (h as usize)];
    if !surface.read_pixels(&info, &mut pixels, row_bytes, (0, 0)) {
        return Err(PonteError::Render("Failed to read pixels from viewport surface".into()));
    }

    Ok((
        pixels,
        RenderStats {
            width: w as u32,
            height: h as u32,
            draw_ms: t0.elapsed().as_millis() as u64,
            nodes_drawn: ctx.nodes_drawn,
            images_decoded: ctx.image_cache.decoded_count.saturating_sub(before_imgs),
            nodes_skipped_depth: ctx.nodes_skipped_depth,
            missing_symbols: ctx.missing_symbols,
            paint_failures: ctx.paint_failures,
            glyph_failures: ctx.glyph_failures,
            dropped_vectors: ctx.dropped_vectors,
            video_stand_ins: ctx.image_cache.stand_ins(),
            not_drawn: std::mem::take(&mut ctx.not_drawn),
            shader_problem: ctx.image_cache.shader_problem().map(Into::into),
        },
    ))
}

fn intersects_view(b: Rect, view: SkRect) -> bool {
    let rect = SkRect::from_xywh(b.x, b.y, b.width.max(1.0), b.height.max(1.0));
    SkRect::intersects(&rect, view)
}

/// Whether a top-level layer may paint inside `view`: itself, or, unless it
/// clips, anything inside it.
fn reaches_view(doc: &FigDocument, node: &DesignNode, view: SkRect) -> bool {
    if intersects_view(node.abs_bounds, view) {
        return true;
    }
    let mut budget = MAX_TOTAL_NODES;
    let mut stack = vec![(node, node.transform, 0usize)];
    while let Some((node, world, depth)) = stack.pop() {
        let clips =
            node.clips_content && !matches!(node.node_type.as_str(), "GROUP" | "SECTION");
        if clips || depth >= MAX_TREE_DEPTH {
            continue;
        }
        // An instance shows its main component's layers, in its own space.
        let source = match node.node_type.as_str() {
            "INSTANCE" => node
                .overridden_symbol_id
                .or(node.symbol_id)
                .and_then(|id| doc.get_node(&id))
                .unwrap_or(node),
            _ => node,
        };
        for child in source.children.iter().filter_map(|c| doc.get_node(c)) {
            if budget == 0 {
                // Too much to search: draw it and let the render limits apply.
                return true;
            }
            budget -= 1;
            if !child.visible {
                continue;
            }
            let child_world = world.multiply(child.transform);
            if intersects_view(child_world.transform_rect(child.width, child.height), view) {
                return true;
            }
            stack.push((child, child_world, depth + 1));
        }
    }
    false
}

/// Top-most hit test in reverse paint order (`deep = false` selects top-level frame on the page).
pub fn hit_test(
    doc: &FigDocument,
    page_guid: Guid,
    world_x: f32,
    world_y: f32,
    deep: bool,
) -> Option<Guid> {
    hit_test_with_slop(doc, page_guid, world_x, world_y, deep, 0.0)
}

/// Hit test with world-space padding (`slop_world`) for thin/zero-height divider lines.
pub fn hit_test_with_slop(
    doc: &FigDocument,
    page_guid: Guid,
    world_x: f32,
    world_y: f32,
    deep: bool,
    slop_world: f32,
) -> Option<Guid> {
    let slop = if slop_world.is_finite() && slop_world > 0.0 {
        slop_world
    } else {
        0.0
    };
    let page = doc.get_node(&page_guid)?;
    if !deep {
        for cg in page.children.iter().rev() {
            if let Some(child) = doc.get_node(cg)
                && child.visible
                && point_in_rect_slop(world_x, world_y, child.abs_bounds, slop)
            {
                return Some(child.guid);
            }
        }
        return None;
    }
    let mut ancestors = Vec::with_capacity(16);
    ancestors.push(page.guid);
    let mut budget = MAX_TOTAL_NODES;
    hit_test_deep(
        doc,
        page,
        world_x,
        world_y,
        slop,
        Matrix2D::identity(),
        &mut ancestors,
        &mut budget,
    )
}

#[allow(clippy::too_many_arguments)]
fn hit_test_deep(
    doc: &FigDocument,
    node: &DesignNode,
    wx: f32,
    wy: f32,
    slop: f32,
    _parent_xf: Matrix2D,
    ancestors: &mut Vec<Guid>,
    budget: &mut usize,
) -> Option<Guid> {
    if ancestors.len() > MAX_TREE_DEPTH || *budget == 0 {
        return None;
    }
    for cg in node.children.iter().rev() {
        if *budget == 0 {
            return None;
        }
        *budget -= 1;
        if ancestors.contains(cg) {
            continue;
        }
        let Some(child) = doc.get_node(cg) else {
            continue;
        };
        if !child.visible {
            continue;
        }
        if point_in_rect_slop(wx, wy, child.abs_bounds, slop) {
            ancestors.push(child.guid);
            let inner = hit_test_deep(doc, child, wx, wy, slop, child.transform, ancestors, budget);
            ancestors.pop();
            if inner.is_some() {
                return inner;
            }
            return Some(child.guid);
        }
    }
    None
}

fn point_in_rect_slop(x: f32, y: f32, r: Rect, slop: f32) -> bool {
    let pad_x = if r.width < slop * 2.0 { slop } else { 0.0 };
    let pad_y = if r.height < slop * 2.0 { slop } else { 0.0 };
    x >= r.x - pad_x
        && x <= r.right() + pad_x
        && y >= r.y - pad_y
        && y <= r.bottom() + pad_y
}

#[cfg(test)]
mod tests {
    use super::*;
    use ponte_core::{ColorStop, CornerRadii, Paint as PontePaint};
    use ponte_fig::{FigMeta, LibraryIndex, LoadTimings, MediaStats, VariableTable};
    use std::collections::HashMap;

    #[test]
    fn renders_synthetic_card_with_gradients_to_valid_png_and_hit_tests() {
        let mut page = DesignNode::empty(Guid::new(0, 1), "CANVAS");
        page.name = "TestPage".into();
        page.children = vec![Guid::new(1, 2)];

        let mut card = DesignNode::empty(Guid::new(1, 2), "FRAME");
        card.parent = Some(Guid::new(0, 1));
        card.name = "Card".into();
        card.width = 320.0;
        card.height = 180.0;
        card.abs_bounds = Rect::new(0.0, 0.0, 320.0, 180.0);
        card.corner_radii = CornerRadii::uniform(24.0);
        card.fills.push(PontePaint::GradientLinear {
            stops: vec![
                ColorStop {
                    color: Color::new(0.1, 0.5, 0.9, 1.0),
                    position: 0.0,
                },
                ColorStop {
                    color: Color::new(0.3, 0.2, 0.9, 1.0),
                    position: 1.0,
                },
            ],
            opacity: 1.0,
            visible: true,
            transform: None,
        });
        card.children = vec![Guid::new(1, 3)];

        let mut ring = DesignNode::empty(Guid::new(1, 3), "ELLIPSE");
        ring.parent = Some(Guid::new(1, 2));
        ring.name = "Ring".into();
        ring.width = 64.0;
        ring.height = 64.0;
        ring.transform = Matrix2D {
            m00: 1.0,
            m01: 0.0,
            m02: 20.0,
            m10: 0.0,
            m11: 1.0,
            m12: 20.0,
        };
        ring.abs_bounds = Rect::new(20.0, 20.0, 64.0, 64.0);
        ring.fills.push(PontePaint::GradientAngular {
            stops: vec![
                ColorStop {
                    color: Color::new(0.2, 0.9, 1.0, 1.0),
                    position: 0.0,
                },
                ColorStop {
                    color: Color::new(0.2, 0.3, 1.0, 1.0),
                    position: 1.0,
                },
            ],
            opacity: 1.0,
            visible: true,
            transform: None,
        });

        let nodes = vec![page, card, ring];
        let guid_to_idx = HashMap::from([
            (Guid::new(0, 1), 0),
            (Guid::new(1, 2), 1),
            (Guid::new(1, 3), 2),
        ]);
        let doc = FigDocument {
            path: "synthetic.fig".into(),
            meta: FigMeta {
                file_name: Some("Synthetic".into()),
                exported_at: None,
            },
            version: 110,
            origin_file_key: None,
            nodes,
            guid_to_idx,
            blobs: Vec::new(),
            pages: vec![0],
            internal_canvas: None,
            variables: VariableTable::default(),
            media_stats: MediaStats::default(),
            bytes_consumed: 0,
            total_msg_bytes: 0,
            load_timings: LoadTimings::default(),
            styles_count: 0,
            state_groups_count: 0,
            symbols_count: 0,
            instances_count: 0,
            instances_resolved_locally: 0,
            instances_via_internal_canvas: 0,
        };
        let _ = LibraryIndex::new();

        let mut cache = ImageCache::new();
        let mut glyphs = GlyphPathCache::default();
        let (png, stats) = render_node_to_png(
            &doc,
            None,
            &mut cache,
            &mut glyphs,
            Guid::new(1, 2),
            1.0,
            Color::new(0.08, 0.08, 0.08, 1.0),
        )
        .unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(stats.width, 320);
        assert_eq!(stats.height, 180);
        assert_eq!(hit_test(&doc, Guid::new(0, 1), 30.0, 30.0, false), Some(Guid::new(1, 2)));
        assert_eq!(hit_test(&doc, Guid::new(0, 1), 30.0, 30.0, true), Some(Guid::new(1, 3)));
    }

    #[test]
    fn nested_instance_inside_frame_applies_symbol_overrides() {
        let sym_id = Guid::new(2, 1);
        let sym_child_id = Guid::new(2, 2);
        let override_key = Guid::new(99, 42);
        let inst_id = Guid::new(1, 10);
        let frame_id = Guid::new(1, 5);
        let page_id = Guid::new(0, 1);

        let mut page = DesignNode::empty(page_id, "CANVAS");
        page.children = vec![frame_id];

        let mut frame = DesignNode::empty(frame_id, "FRAME");
        frame.parent = Some(page_id);
        frame.width = 100.0;
        frame.height = 100.0;
        frame.abs_bounds = Rect::new(0.0, 0.0, 100.0, 100.0);
        frame.children = vec![inst_id];

        let mut inst = DesignNode::empty(inst_id, "INSTANCE");
        inst.parent = Some(frame_id);
        inst.width = 80.0;
        inst.height = 80.0;
        inst.abs_bounds = Rect::new(0.0, 0.0, 80.0, 80.0);
        inst.symbol_id = Some(sym_id);
        inst.symbol_overrides.push(ponte_core::SymbolOverride {
            guid_path: vec![override_key],
            fills: Some(vec![PontePaint::Solid {
                color: Color::new(1.0, 0.0, 0.0, 1.0),
                opacity: 1.0,
                visible: true,
                blend_mode: None,
                variable_ref: None,
            }]),
            ..Default::default()
        });

        let mut sym = DesignNode::empty(sym_id, "SYMBOL");
        sym.width = 80.0;
        sym.height = 80.0;
        sym.children = vec![sym_child_id];

        let mut sym_child = DesignNode::empty(sym_child_id, "RECTANGLE");
        sym_child.parent = Some(sym_id);
        sym_child.override_key = Some(override_key);
        sym_child.width = 80.0;
        sym_child.height = 80.0;
        sym_child.fills.push(PontePaint::Solid {
            color: Color::new(0.0, 0.0, 1.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });

        let nodes = vec![page, frame, inst, sym, sym_child];
        let guid_to_idx = HashMap::from([
            (page_id, 0),
            (frame_id, 1),
            (inst_id, 2),
            (sym_id, 3),
            (sym_child_id, 4),
        ]);
        let doc = FigDocument {
            path: "synthetic.fig".into(),
            meta: FigMeta {
                file_name: Some("OverrideTest".into()),
                exported_at: None,
            },
            version: 110,
            origin_file_key: None,
            nodes,
            guid_to_idx,
            blobs: Vec::new(),
            pages: vec![0],
            internal_canvas: None,
            variables: VariableTable::default(),
            media_stats: MediaStats::default(),
            bytes_consumed: 0,
            total_msg_bytes: 0,
            load_timings: LoadTimings::default(),
            styles_count: 0,
            state_groups_count: 0,
            symbols_count: 1,
            instances_count: 1,
            instances_resolved_locally: 1,
            instances_via_internal_canvas: 0,
        };

        let mut cache = ImageCache::new();
        let mut glyphs = GlyphPathCache::default();
        let (rgba, _stats) = render_viewport_rgba(
            &doc,
            None,
            &mut cache,
            &mut glyphs,
            page_id,
            Camera2D::default(),
            100,
            100,
            1.0,
            Color::new(0.0, 0.0, 0.0, 1.0),
        )
        .unwrap();
        let idx = (40 * 100 + 40) * 4;
        assert!(rgba[idx] > 220, "expected overridden red channel > 220, got {}", rgba[idx]);
        assert!(rgba[idx + 2] < 30, "expected original blue channel < 30, got {}", rgba[idx + 2]);
    }

    #[test]
    fn instance_override_skips_intermediate_frame_in_guid_path() {
        let sym_id = Guid::new(2, 1);
        let inner_frame_id = Guid::new(2, 2);
        let inner_frame_ok = Guid::new(50, 1);
        let leaf_id = Guid::new(2, 3);
        let leaf_ok = Guid::new(50, 2);
        let inst_id = Guid::new(1, 10);
        let page_id = Guid::new(0, 1);

        let mut page = DesignNode::empty(page_id, "CANVAS");
        page.children = vec![inst_id];

        let mut inst = DesignNode::empty(inst_id, "INSTANCE");
        inst.parent = Some(page_id);
        inst.width = 80.0;
        inst.height = 80.0;
        inst.abs_bounds = Rect::new(0.0, 0.0, 80.0, 80.0);
        inst.symbol_id = Some(sym_id);
        // Keyed ONLY by leaf_ok (skipping intermediate FRAME's inner_frame_ok), matching Figma `.fig`.
        inst.symbol_overrides.push(ponte_core::SymbolOverride {
            guid_path: vec![leaf_ok],
            fills: Some(vec![PontePaint::Solid {
                color: Color::new(0.0, 1.0, 0.0, 1.0),
                opacity: 1.0,
                visible: true,
                blend_mode: None,
                variable_ref: None,
            }]),
            ..Default::default()
        });

        let mut sym = DesignNode::empty(sym_id, "SYMBOL");
        sym.width = 80.0;
        sym.height = 80.0;
        sym.children = vec![inner_frame_id];

        let mut inner_frame = DesignNode::empty(inner_frame_id, "FRAME");
        inner_frame.parent = Some(sym_id);
        inner_frame.override_key = Some(inner_frame_ok);
        inner_frame.width = 80.0;
        inner_frame.height = 80.0;
        inner_frame.children = vec![leaf_id];

        let mut leaf = DesignNode::empty(leaf_id, "RECTANGLE");
        leaf.parent = Some(inner_frame_id);
        leaf.override_key = Some(leaf_ok);
        leaf.width = 80.0;
        leaf.height = 80.0;
        leaf.fills.push(PontePaint::Solid {
            color: Color::new(0.0, 0.0, 1.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });

        let nodes = vec![page, inst, sym, inner_frame, leaf];
        let guid_to_idx = HashMap::from([
            (page_id, 0),
            (inst_id, 1),
            (sym_id, 2),
            (inner_frame_id, 3),
            (leaf_id, 4),
        ]);
        let doc = FigDocument {
            path: "synthetic.fig".into(),
            meta: FigMeta {
                file_name: Some("FrameSkipTest".into()),
                exported_at: None,
            },
            version: 110,
            origin_file_key: None,
            nodes,
            guid_to_idx,
            blobs: Vec::new(),
            pages: vec![0],
            internal_canvas: None,
            variables: VariableTable::default(),
            media_stats: MediaStats::default(),
            bytes_consumed: 0,
            total_msg_bytes: 0,
            load_timings: LoadTimings::default(),
            styles_count: 0,
            state_groups_count: 0,
            symbols_count: 1,
            instances_count: 1,
            instances_resolved_locally: 1,
            instances_via_internal_canvas: 0,
        };

        let mut cache = ImageCache::new();
        let mut glyphs = GlyphPathCache::default();
        let (rgba, _stats) = render_viewport_rgba(
            &doc,
            None,
            &mut cache,
            &mut glyphs,
            page_id,
            Camera2D::default(),
            80,
            80,
            1.0,
            Color::new(0.0, 0.0, 0.0, 1.0),
        )
        .unwrap();
        let idx = (40 * 80 + 40) * 4;
        assert!(rgba[idx + 1] > 220, "expected overridden green channel > 220, got {}", rgba[idx + 1]);
        assert!(rgba[idx + 2] < 30, "expected original blue channel < 30, got {}", rgba[idx + 2]);
    }

    #[test]
    fn component_prop_boolean_false_hides_bound_child() {
        let def_show_badge = Guid::new(40, 1);
        let badge_id = Guid::new(2, 20);
        let sym_id = Guid::new(2, 10);
        let inst_id = Guid::new(1, 10);
        let page_id = Guid::new(0, 1);

        let mut page = DesignNode::empty(page_id, "CANVAS");
        page.children = vec![inst_id];

        let mut inst = DesignNode::empty(inst_id, "INSTANCE");
        inst.parent = Some(page_id);
        inst.width = 80.0;
        inst.height = 80.0;
        inst.abs_bounds = Rect::new(0.0, 0.0, 80.0, 80.0);
        inst.symbol_id = Some(sym_id);
        inst.component_prop_assignments
            .push(ponte_core::ComponentPropAssignment {
                def_id: def_show_badge,
                value: ponte_core::ComponentPropVal::Bool(false),
            });

        let mut sym = DesignNode::empty(sym_id, "SYMBOL");
        sym.width = 80.0;
        sym.height = 80.0;
        sym.children = vec![badge_id];

        let mut badge = DesignNode::empty(badge_id, "RECTANGLE");
        badge.parent = Some(sym_id);
        badge.width = 80.0;
        badge.height = 80.0;
        badge.visible = true;
        badge
            .component_prop_refs
            .push(ponte_core::ComponentPropRef {
                def_id: def_show_badge,
                field: ponte_core::ComponentPropField::Visible,
            });
        badge.fills.push(PontePaint::Solid {
            color: Color::new(1.0, 0.0, 0.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });

        let doc = FigDocument {
            path: "synthetic.fig".into(),
            meta: FigMeta {
                file_name: Some("ComponentPropTest".into()),
                exported_at: None,
            },
            version: 110,
            origin_file_key: None,
            nodes: vec![page, inst, sym, badge],
            guid_to_idx: HashMap::from([
                (page_id, 0),
                (inst_id, 1),
                (sym_id, 2),
                (badge_id, 3),
            ]),
            blobs: Vec::new(),
            pages: vec![0],
            internal_canvas: None,
            variables: VariableTable::default(),
            media_stats: MediaStats::default(),
            bytes_consumed: 0,
            total_msg_bytes: 0,
            load_timings: LoadTimings::default(),
            styles_count: 0,
            state_groups_count: 0,
            symbols_count: 1,
            instances_count: 1,
            instances_resolved_locally: 1,
            instances_via_internal_canvas: 0,
        };

        let mut cache = ImageCache::new();
        let mut glyphs = GlyphPathCache::default();
        let (rgba, _stats) = render_viewport_rgba(
            &doc,
            None,
            &mut cache,
            &mut glyphs,
            page_id,
            Camera2D::default(),
            80,
            80,
            1.0,
            Color::new(0.0, 0.0, 0.0, 1.0),
        )
        .unwrap();
        let idx = (40 * 80 + 40) * 4;
        assert!(
            rgba[idx] < 10,
            "expected hidden red badge to not draw, got R={}",
            rgba[idx]
        );
    }

    fn make_doc(nodes: Vec<DesignNode>, page_idx: usize) -> FigDocument {
        let guid_to_idx: HashMap<Guid, usize> =
            nodes.iter().enumerate().map(|(i, n)| (n.guid, i)).collect();
        FigDocument {
            path: "synthetic.fig".into(),
            meta: FigMeta {
                file_name: Some("Wave2Test".into()),
                exported_at: None,
            },
            version: 110,
            origin_file_key: None,
            nodes,
            guid_to_idx,
            blobs: Vec::new(),
            pages: vec![page_idx],
            internal_canvas: None,
            variables: VariableTable::default(),
            media_stats: MediaStats::default(),
            bytes_consumed: 0,
            total_msg_bytes: 0,
            load_timings: LoadTimings::default(),
            styles_count: 0,
            state_groups_count: 0,
            symbols_count: 0,
            instances_count: 0,
            instances_resolved_locally: 0,
            instances_via_internal_canvas: 0,
        }
    }

    #[test]
    fn self_referential_symbol_terminates_and_counts_skip() {
        let page_id = Guid::new(0, 1);
        let sym_id = Guid::new(2, 1);
        let inst_a = Guid::new(1, 1);
        let inst_b = Guid::new(1, 2);
        let inst_root = Guid::new(1, 3);

        let mut page = DesignNode::empty(page_id, "CANVAS");
        page.children = vec![inst_root];

        let mut root = DesignNode::empty(inst_root, "INSTANCE");
        root.parent = Some(page_id);
        root.width = 40.0;
        root.height = 40.0;
        root.abs_bounds = Rect::new(0.0, 0.0, 40.0, 40.0);
        root.symbol_id = Some(sym_id);

        let mut sym = DesignNode::empty(sym_id, "SYMBOL");
        sym.width = 40.0;
        sym.height = 40.0;
        sym.children = vec![inst_a, inst_b];

        let mut a = DesignNode::empty(inst_a, "INSTANCE");
        a.parent = Some(sym_id);
        a.width = 20.0;
        a.height = 20.0;
        a.symbol_id = Some(sym_id);

        let mut b = DesignNode::empty(inst_b, "INSTANCE");
        b.parent = Some(sym_id);
        b.width = 20.0;
        b.height = 20.0;
        b.symbol_id = Some(sym_id);

        let doc = make_doc(vec![page, root, sym, a, b], 0);
        let mut cache = ImageCache::new();
        let mut glyphs = GlyphPathCache::default();
        let (_rgba, stats) = render_viewport_rgba(
            &doc,
            None,
            &mut cache,
            &mut glyphs,
            page_id,
            Camera2D::default(),
            40,
            40,
            1.0,
            Color::new(0.0, 0.0, 0.0, 1.0),
        )
        .unwrap();
        assert_eq!(stats.nodes_skipped_depth, 2);
    }

    #[test]
    fn png_export_scales_down_large_frame_instead_of_cropping() {
        let page_id = Guid::new(0, 1);
        let frame_id = Guid::new(1, 1);
        let child_id = Guid::new(1, 2);

        let mut page = DesignNode::empty(page_id, "CANVAS");
        page.children = vec![frame_id];

        let mut frame = DesignNode::empty(frame_id, "FRAME");
        frame.parent = Some(page_id);
        frame.width = 5000.0;
        frame.height = 3000.0;
        frame.abs_bounds = Rect::new(0.0, 0.0, 5000.0, 3000.0);
        frame.children = vec![child_id];

        // Green marker near the far right edge (x = 4900..5000) that cropping at 8192@2x would lose.
        let mut marker = DesignNode::empty(child_id, "RECTANGLE");
        marker.parent = Some(frame_id);
        marker.width = 100.0;
        marker.height = 3000.0;
        marker.transform.m02 = 4900.0;
        marker.fills.push(PontePaint::Solid {
            color: Color::new(0.0, 1.0, 0.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });

        let doc = make_doc(vec![page, frame, marker], 0);
        let mut cache = ImageCache::new();
        let mut glyphs = GlyphPathCache::default();
        let (png, stats) = render_node_to_png(
            &doc,
            None,
            &mut cache,
            &mut glyphs,
            frame_id,
            2.0,
            Color::new(0.0, 0.0, 0.0, 1.0),
        )
        .unwrap();
        assert_eq!(stats.width, 8192);
        assert_eq!(stats.height, 4915);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    #[test]
    fn backdrop_blur_with_opacity_blurs_underlying_content() {
        let page_id = Guid::new(0, 1);
        let left_id = Guid::new(1, 1);
        let right_id = Guid::new(1, 2);
        let glass_id = Guid::new(1, 3);

        let mut page = DesignNode::empty(page_id, "CANVAS");
        page.children = vec![left_id, right_id, glass_id];

        let mut left = DesignNode::empty(left_id, "RECTANGLE");
        left.parent = Some(page_id);
        left.width = 50.0;
        left.height = 100.0;
        left.abs_bounds = Rect::new(0.0, 0.0, 50.0, 100.0);
        left.fills.push(PontePaint::Solid {
            color: Color::new(1.0, 0.0, 0.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });

        let mut right = DesignNode::empty(right_id, "RECTANGLE");
        right.parent = Some(page_id);
        right.width = 50.0;
        right.height = 100.0;
        right.transform.m02 = 50.0;
        right.abs_bounds = Rect::new(50.0, 0.0, 50.0, 100.0);
        right.fills.push(PontePaint::Solid {
            color: Color::new(0.0, 0.0, 1.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });

        let mut glass = DesignNode::empty(glass_id, "RECTANGLE");
        glass.parent = Some(page_id);
        glass.width = 100.0;
        glass.height = 100.0;
        glass.abs_bounds = Rect::new(0.0, 0.0, 100.0, 100.0);
        glass.opacity = 0.8;
        glass.effects.push(Effect::BackgroundBlur {
            radius: 16.0,
            visible: true,
        });

        let doc = make_doc(vec![page, left, right, glass], 0);
        let mut cache = ImageCache::new();
        let mut glyphs = GlyphPathCache::default();
        let (rgba, _stats) = render_viewport_rgba(
            &doc,
            None,
            &mut cache,
            &mut glyphs,
            page_id,
            Camera2D::default(),
            100,
            100,
            1.0,
            Color::new(0.0, 0.0, 0.0, 1.0),
        )
        .unwrap();
        // Right across the red/blue seam at x=50, blur must blend both red and blue channels.
        let seam = (50 * 100 + 50) * 4;
        assert!(rgba[seam] > 40, "expected blurred red > 40, got {}", rgba[seam]);
        assert!(rgba[seam + 2] > 40, "expected blurred blue > 40, got {}", rgba[seam + 2]);
    }

    #[test]
    fn corrupt_vector_hidden_text_multiple_shadows_and_dpr() {
        let page_id = Guid::new(0, 1);
        let vec_id = Guid::new(1, 1);
        let txt_id = Guid::new(1, 2);
        let card_id = Guid::new(1, 3);

        let mut page = DesignNode::empty(page_id, "CANVAS");
        page.children = vec![vec_id, txt_id, card_id];

        let mut broken_vec = DesignNode::empty(vec_id, "VECTOR");
        broken_vec.parent = Some(page_id);
        broken_vec.width = 40.0;
        broken_vec.height = 40.0;
        broken_vec.abs_bounds = Rect::new(0.0, 0.0, 40.0, 40.0);
        broken_vec.fill_geometry.push(ponte_core::GeometryRef {
            blob_index: 0,
            winding_nonzero: true,
        });
        broken_vec.fills.push(PontePaint::Solid {
            color: Color::new(1.0, 0.0, 0.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });

        let mut hidden_fill_text = DesignNode::empty(txt_id, "TEXT");
        hidden_fill_text.parent = Some(page_id);
        hidden_fill_text.width = 40.0;
        hidden_fill_text.height = 20.0;
        hidden_fill_text.transform.m02 = 40.0;
        hidden_fill_text.abs_bounds = Rect::new(40.0, 0.0, 40.0, 20.0);
        hidden_fill_text.text = Some("Ghost".into());
        // No visible fills: must NOT fall back to opaque white.

        let mut shadow_card = DesignNode::empty(card_id, "RECTANGLE");
        shadow_card.parent = Some(page_id);
        shadow_card.width = 20.0;
        shadow_card.height = 20.0;
        shadow_card.transform.m02 = 10.0;
        shadow_card.transform.m12 = 50.0;
        shadow_card.abs_bounds = Rect::new(10.0, 50.0, 20.0, 20.0);
        shadow_card.fills.push(PontePaint::Solid {
            color: Color::new(1.0, 1.0, 1.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });
        shadow_card.effects.push(Effect::DropShadow {
            color: Some(Color::new(0.0, 1.0, 0.0, 1.0)),
            offset_x: 10.0,
            offset_y: 0.0,
            radius: 2.0,
            spread: 0.0,
            visible: true,
        });
        shadow_card.effects.push(Effect::DropShadow {
            color: Some(Color::new(0.0, 0.0, 1.0, 1.0)),
            offset_x: 0.0,
            offset_y: 10.0,
            radius: 2.0,
            spread: 0.0,
            visible: true,
        });
        shadow_card.effects.push(Effect::LayerBlur {
            radius: 1.0,
            visible: true,
        });

        let mut doc = make_doc(vec![page, broken_vec, hidden_fill_text, shadow_card], 0);
        doc.blobs.push(vec![0xff]); // invalid opcode
        let mut cache = ImageCache::new();
        let mut glyphs = GlyphPathCache::default();
        let (rgba, stats) = render_viewport_rgba(
            &doc,
            None,
            &mut cache,
            &mut glyphs,
            page_id,
            Camera2D::default(),
            80,
            80,
            2.0,
            Color::new(0.0, 0.0, 0.0, 1.0),
        )
        .unwrap();

        assert_eq!(stats.width, 160);
        assert_eq!(stats.height, 160);
        assert_eq!(stats.dropped_vectors, 1);

        // Broken vector must NOT draw a solid red rectangle at (20, 20) logical -> (40, 40) physical.
        let v_idx = (40 * 160 + 40) * 4;
        assert!(rgba[v_idx] < 10, "expected no red block for corrupt vector, got R={}", rgba[v_idx]);

        // Text with no visible fill must NOT draw white around (50, 10) logical -> (100, 20) physical.
        let t_idx = (20 * 160 + 100) * 4;
        assert_eq!(rgba[t_idx], 0);
        assert_eq!(rgba[t_idx + 1], 0);
        assert_eq!(rgba[t_idx + 2], 0);

        // Second (blue) drop shadow below card at logical (20, 75) -> physical (40, 150) must be visible.
        let s_idx = (150 * 160 + 40) * 4;
        assert!(rgba[s_idx + 2] > 20, "expected second drop shadow blue > 20, got {}", rgba[s_idx + 2]);
    }

    #[test]
    fn inner_shadow_fills_top_band_and_multipath_mask_keeps_all_paths() {
        let page_id = Guid::new(0, 1);
        let box_id = Guid::new(1, 1);
        let mask_id = Guid::new(1, 2);
        let masked_fill_id = Guid::new(1, 3);

        let mut page = DesignNode::empty(page_id, "CANVAS");
        page.children = vec![box_id, mask_id, masked_fill_id];

        let mut shadowed = DesignNode::empty(box_id, "RECTANGLE");
        shadowed.parent = Some(page_id);
        shadowed.width = 40.0;
        shadowed.height = 40.0;
        shadowed.abs_bounds = Rect::new(0.0, 0.0, 40.0, 40.0);
        shadowed.fills.push(PontePaint::Solid {
            color: Color::new(1.0, 1.0, 1.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });
        shadowed.effects.push(Effect::InnerShadow {
            color: Some(Color::new(1.0, 0.0, 0.0, 1.0)),
            offset_x: 0.0,
            offset_y: 10.0,
            radius: 0.0,
            spread: 0.0,
            visible: true,
        });

        // Multi-path mask with two rects: (50..60, 0..20) and (70..80, 0..20).
        let rect_blob = |x0: f32, y0: f32, x1: f32, y1: f32| -> Vec<u8> {
            let mut b = Vec::new();
            let push_pt = |out: &mut Vec<u8>, op: u8, x: f32, y: f32| {
                out.push(op);
                out.extend_from_slice(&x.to_le_bytes());
                out.extend_from_slice(&y.to_le_bytes());
            };
            push_pt(&mut b, 1, x0, y0);
            push_pt(&mut b, 2, x1, y0);
            push_pt(&mut b, 2, x1, y1);
            push_pt(&mut b, 2, x0, y1);
            b.push(0);
            b
        };

        let mut mask = DesignNode::empty(mask_id, "VECTOR");
        mask.parent = Some(page_id);
        mask.is_mask = true;
        mask.width = 40.0;
        mask.height = 40.0;
        mask.transform.m02 = 50.0;
        mask.abs_bounds = Rect::new(50.0, 0.0, 40.0, 40.0);
        mask.fill_geometry = vec![
            ponte_core::GeometryRef {
                blob_index: 0,
                winding_nonzero: true,
            },
            ponte_core::GeometryRef {
                blob_index: 1,
                winding_nonzero: true,
            },
        ];

        let mut masked_fill = DesignNode::empty(masked_fill_id, "RECTANGLE");
        masked_fill.parent = Some(page_id);
        masked_fill.width = 40.0;
        masked_fill.height = 40.0;
        masked_fill.transform.m02 = 50.0;
        masked_fill.abs_bounds = Rect::new(50.0, 0.0, 40.0, 40.0);
        masked_fill.fills.push(PontePaint::Solid {
            color: Color::new(0.0, 1.0, 0.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });

        let mut doc = make_doc(vec![page, shadowed, mask, masked_fill], 0);
        doc.blobs.push(rect_blob(0.0, 0.0, 10.0, 20.0));
        doc.blobs.push(rect_blob(20.0, 0.0, 30.0, 20.0));

        let mut cache = ImageCache::new();
        let mut glyphs = GlyphPathCache::default();
        let (rgba, _stats) = render_viewport_rgba(
            &doc,
            None,
            &mut cache,
            &mut glyphs,
            page_id,
            Camera2D::default(),
            100,
            50,
            1.0,
            Color::new(0.0, 0.0, 0.0, 1.0),
        )
        .unwrap();

        // Inner shadow top band: y=3 must be solid red, y=15 must remain white.
        let top_idx = (3 * 100 + 20) * 4;
        assert!(rgba[top_idx] > 240 && rgba[top_idx + 1] < 10 && rgba[top_idx + 2] < 10);
        let mid_idx = (15 * 100 + 20) * 4;
        assert!(rgba[mid_idx] > 240 && rgba[mid_idx + 1] > 240 && rgba[mid_idx + 2] > 240);

        // Second mask path at x=75, y=10 must let green through.
        let m2_idx = (10 * 100 + 75) * 4;
        assert!(rgba[m2_idx + 1] > 240, "expected second mask path green > 240, got {}", rgba[m2_idx + 1]);
    }

    #[test]
    fn hit_test_with_slop_hits_zero_height_divider() {
        let page_id = Guid::new(0, 1);
        let line_id = Guid::new(1, 1);

        let mut page = DesignNode::empty(page_id, "CANVAS");
        page.children = vec![line_id];

        let mut divider = DesignNode::empty(line_id, "LINE");
        divider.parent = Some(page_id);
        divider.width = 100.0;
        divider.height = 0.0;
        divider.abs_bounds = Rect::new(0.0, 50.0, 100.0, 0.0);

        let doc = make_doc(vec![page, divider], 0);
        assert_eq!(hit_test(&doc, page_id, 50.0, 52.0, true), None);
        assert_eq!(
            hit_test_with_slop(&doc, page_id, 50.0, 52.0, true, 3.0),
            Some(line_id)
        );
    }

    #[test]
    fn hostile_cyclic_and_branching_trees_terminate_in_hit_test_and_render() {
        let page_id = Guid::new(0, 1);
        let f_id = Guid::new(1, 1);
        let c1_id = Guid::new(1, 2);
        let c2_id = Guid::new(1, 3);

        let mut page = DesignNode::empty(page_id, "CANVAS");
        page.width = 100.0;
        page.height = 100.0;
        page.abs_bounds = Rect::new(0.0, 0.0, 100.0, 100.0);
        page.children = vec![f_id];

        let mut f = DesignNode::empty(f_id, "FRAME");
        f.parent = Some(page_id);
        f.width = 100.0;
        f.height = 100.0;
        f.abs_bounds = Rect::new(0.0, 0.0, 100.0, 100.0);
        f.children = vec![c1_id, c2_id];

        let mut c1 = DesignNode::empty(c1_id, "FRAME");
        c1.parent = Some(f_id);
        c1.width = 100.0;
        c1.height = 100.0;
        c1.abs_bounds = Rect::new(0.0, 0.0, 100.0, 100.0);
        c1.children = vec![f_id]; // branching back-edge

        let mut c2 = c1.clone();
        c2.guid = c2_id;
        c2.children = vec![f_id]; // second branching back-edge

        let doc = make_doc(vec![page, f, c1, c2], 0);
        // Must terminate without stack overflow or hang.
        let _ = hit_test(&doc, page_id, 50.0, 50.0, true);

        let mut img_cache = ImageCache::new();
        let mut glyph_cache = GlyphPathCache::default();
        let (png, stats) = render_node_to_png(
            &doc,
            None,
            &mut img_cache,
            &mut glyph_cache,
            f_id,
            1.0,
            Color::new(0.0, 0.0, 0.0, 1.0),
        )
        .expect("branching cyclic render must terminate cleanly");
        assert!(png.starts_with(b"\x89PNG"));
        assert!(stats.nodes_skipped_depth > 0);
    }

    const WHITE: PontePaint = PontePaint::Solid {
        color: Color::new(1.0, 1.0, 1.0, 1.0),
        opacity: 1.0,
        visible: true,
        blend_mode: None,
        variable_ref: None,
    };

    fn shape(id: u32, parent: u32, kind: &str, x: f32, size: f32) -> DesignNode {
        let mut n = DesignNode::empty(Guid::new(1, id), kind);
        n.parent = Some(Guid::new(1, parent));
        n.width = size;
        n.height = size;
        n.transform.m02 = x;
        n.abs_bounds = Rect::new(x, 0.0, size, size);
        n
    }

    /// A page whose layers are `nodes`. Each one names its parent.
    fn page_of(mut nodes: Vec<DesignNode>, blobs: Vec<Vec<u8>>) -> FigDocument {
        let page_id = Guid::new(1, 0);
        let mut page = DesignNode::empty(page_id, "CANVAS");
        let links: Vec<(Guid, Option<Guid>)> = nodes.iter().map(|n| (n.guid, n.parent)).collect();
        page.children = links.iter().filter(|l| l.1 == Some(page_id)).map(|l| l.0).collect();
        for n in &mut nodes {
            n.children = links.iter().filter(|l| l.1 == Some(n.guid)).map(|l| l.0).collect();
        }
        nodes.insert(0, page);
        let mut doc = make_doc(nodes, 0);
        doc.blobs = blobs;
        doc
    }

    /// Renders a 40 x 40 view of a page whose layers are `nodes`, on black.
    fn view(nodes: Vec<DesignNode>, blobs: Vec<Vec<u8>>) -> (Vec<u8>, RenderStats) {
        render_viewport_rgba(
            &page_of(nodes, blobs),
            None,
            &mut ImageCache::new(),
            &mut GlyphPathCache::default(),
            Guid::new(1, 0),
            Camera2D::default(),
            40,
            40,
            1.0,
            Color::new(0.0, 0.0, 0.0, 1.0),
        )
        .unwrap()
    }

    fn square_blob(size: f32) -> Vec<u8> {
        let mut blob = Vec::new();
        for (op, x, y) in [(1, 0.0, 0.0), (2, size, 0.0), (2, size, size), (2, 0.0, size)] {
            blob.push(op);
            blob.extend_from_slice(&f32::to_le_bytes(x));
            blob.extend_from_slice(&f32::to_le_bytes(y));
        }
        blob.push(0);
        blob
    }

    fn red(pixels: &[u8], x: usize, y: usize) -> u8 {
        pixels[(y * 40 + x) * 4]
    }

    #[test]
    fn nested_layers_stop_at_the_pixel_limit() {
        let mut doc_nodes = Vec::new();
        for i in 1..=20 {
            let parent = if i == 1 { 0 } else { i - 1 };
            let mut frame = shape(i, parent, "FRAME", 0.0, 8192.0);
            frame.transform.m02 = 0.0;
            frame.opacity = 0.5;
            frame.fills.push(WHITE);
            doc_nodes.push(frame);
        }
        let page_id = Guid::new(1, 0);
        let mut page = DesignNode::empty(page_id, "CANVAS");
        page.children = vec![Guid::new(1, 1)];
        for (i, node) in doc_nodes.iter_mut().enumerate().take(19) {
            node.children = vec![Guid::new(1, i as u32 + 2)];
        }
        doc_nodes.push(page);
        let doc = make_doc(doc_nodes, 20);
        let (_, stats) = render_node_to_png(
            &doc,
            None,
            &mut ImageCache::new(),
            &mut GlyphPathCache::default(),
            Guid::new(1, 1),
            1.0,
            Color::new(0.0, 0.0, 0.0, 1.0),
        )
        .unwrap();
        assert_eq!(stats.nodes_drawn as u64, MAX_LAYER_PIXELS / (8192 * 8192));
        assert_eq!(stats.nodes_skipped_depth, 1);
    }

    #[test]
    fn inner_shadows_need_room_for_all_of_their_pictures() {
        let doc = make_doc(Vec::new(), 0);
        let square = skia_safe::Path::rect(SkRect::from_wh(20.0, 20.0), None);
        let draw = |room: u64| {
            let (mut images, mut glyphs) = (ImageCache::new(), GlyphPathCache::default());
            let mut ctx = DrawCtx::new(&doc, None, &mut images, &mut glyphs);
            let used = MAX_LAYER_PIXELS - room;
            ctx.layer_pixels = used;
            let mut surface = surfaces::raster_n32_premul((40, 40)).unwrap();
            surface.canvas().clear(SkColor::WHITE);
            let effects = vec![
                Effect::InnerShadow {
                    color: Some(Color::new(0.0, 0.0, 0.0, 1.0)),
                    offset_x: 0.0,
                    offset_y: 5.0,
                    radius: 0.0,
                    spread: 0.0,
                    visible: true,
                };
                3
            ];
            draw_inner_shadows(surface.canvas(), &mut ctx, std::slice::from_ref(&square), &effects);
            assert_eq!(ctx.layer_pixels, used);
            let pixels = surface.peek_pixels().unwrap();
            let is_dark = |y| pixels.get_color((10, y)) == SkColor::BLACK;
            ([is_dark(2), is_dark(12)], ctx.nodes_skipped_depth)
        };
        // Each shadow gives its room back to the next one.
        assert_eq!(draw(2 * 24 * 24), ([true, false], 0));
        // Rather no shadow than one that nothing was taken out of.
        assert_eq!(draw(24 * 24), ([false, false], 3));
    }

    #[test]
    fn repeated_geometry_references_are_drawn_once() {
        let mut node = shape(1, 0, "VECTOR", 0.0, 40.0);
        node.fills = vec![WHITE; 1];
        node.fill_geometry = vec![
            ponte_core::GeometryRef {
                blob_index: 0,
                winding_nonzero: true,
            };
            16_000
        ];
        let mut cache = GeometryCache::default();
        let mut doc = make_doc(vec![node.clone()], 0);
        doc.blobs = vec![square_blob(40.0)];
        assert_eq!(cache.paths(&doc, &node.fill_geometry).0.len(), 1);
        let (pixels, stats) = view(vec![node], vec![square_blob(40.0)]);
        assert_eq!(red(&pixels, 20, 20), 255);
        assert_eq!(stats.dropped_vectors, 0);
    }

    #[test]
    fn text_layers_work_as_masks() {
        let mut mask = shape(1, 0, "TEXT", 0.0, 40.0);
        mask.is_mask = true;
        // One stored glyph: a unit square, so a 10 px block with its baseline at y = 10.
        mask.derived_glyphs = vec![ponte_core::GlyphRun {
            blob_index: 0,
            x: 0.0,
            y: 10.0,
            font_size: 10.0,
            rotation: 0.0,
        }];
        let mut fill = shape(2, 0, "RECTANGLE", 0.0, 40.0);
        fill.fills.push(WHITE);
        let (pixels, _) = view(vec![mask, fill], vec![square_blob(1.0)]);
        assert_eq!(red(&pixels, 5, 5), 255, "inside the letter");
        assert_eq!(red(&pixels, 30, 30), 0, "outside the letter");
    }

    #[test]
    fn spaces_are_not_letters_that_failed() {
        let glyph = |blob_index| ponte_core::GlyphRun {
            blob_index,
            x: 0.0,
            y: 10.0,
            font_size: 10.0,
            rotation: 0.0,
        };
        let mut text = shape(1, 0, "TEXT", 0.0, 40.0);
        text.fills.push(WHITE);
        // A letter, a space, a broken shape and one that is not in the file.
        text.derived_glyphs = [0, 1, 2, 9].map(glyph).to_vec();
        let (_, stats) = view(vec![text], vec![square_blob(1.0), Vec::new(), vec![1, 0]]);
        assert_eq!(stats.glyph_failures, 2);
    }

    fn solid(r: f32, g: f32, b: f32, a: f32) -> PontePaint {
        let color = Color::new(r, g, b, a);
        PontePaint::Solid { color, opacity: 1.0, visible: true, blend_mode: None, variable_ref: None }
    }

    #[test]
    fn a_stroke_is_on_its_side_of_the_edge() {
        // 4 pixels of blue around a red box from 10 to 30.
        let drawn = |kind: &str, align: Option<&str>| {
            let mut node = shape(1, 0, kind, 10.0, 20.0);
            node.fills = vec![solid(1.0, 0.0, 0.0, 1.0)];
            node.strokes = vec![solid(0.0, 0.0, 1.0, 1.0)];
            (node.stroke_weight, node.stroke_align) = (4.0, align.map(String::from));
            let (pixels, _) = view(vec![node], Vec::new());
            [5, 7, 9, 10, 11, 13, 15].map(|x| match rgb(&pixels, x, 8) {
                [255, 0, 0] => 'r',
                [0, 0, 255] => 'b',
                _ => '-',
            })
        };
        for kind in ["RECTANGLE", "FRAME"] {
            assert_eq!(drawn(kind, Some("INSIDE")), ['-', '-', '-', 'b', 'b', 'b', 'r']);
            assert_eq!(drawn(kind, Some("OUTSIDE")), ['-', 'b', 'b', 'r', 'r', 'r', 'r']);
            assert_eq!(drawn(kind, None), ['-', '-', 'b', 'b', 'b', 'r', 'r']);
        }

        // A line has no inside.
        let mut line = shape(1, 0, "LINE", 10.0, 20.0);
        line.strokes = vec![solid(0.0, 0.0, 1.0, 1.0)];
        (line.stroke_weight, line.stroke_align) = (4.0, Some("INSIDE".into()));
        let (pixels, _) = view(vec![line], Vec::new());
        assert_eq!([1, 3].map(|y| rgb(&pixels, 20, y)), [[0, 0, 255], [0, 0, 0]]);
    }

    /// Text whose only letter is a block from 10, 10 to 30, 30.
    fn block_letter() -> DesignNode {
        let mut text = shape(1, 0, "TEXT", 0.0, 40.0);
        text.derived_glyphs = vec![ponte_core::GlyphRun {
            blob_index: 0,
            x: 10.0,
            y: 30.0,
            font_size: 20.0,
            rotation: 0.0,
        }];
        text
    }

    fn rgb(pixels: &[u8], x: usize, y: usize) -> [u8; 3] {
        let at = (y * 40 + x) * 4;
        [pixels[at], pixels[at + 1], pixels[at + 2]]
    }

    #[test]
    fn what_cannot_be_drawn_yet_is_reported() {
        let paint = |kind: &str, visible| PontePaint::Other { paint_type: kind.into(), visible };
        let effect = |kind: &str, visible| Effect::Other { effect_type: kind.into(), visible };
        let mut one = shape(1, 0, "RECTANGLE", 0.0, 40.0);
        one.fills = vec![solid(1.0, 0.0, 0.0, 1.0), paint("CUSTOM", true), paint("NOISE", false)];
        // A border without a width is not to be seen anyway.
        (one.strokes, one.stroke_weight) = (vec![paint("PATTERN", true)], 0.0);
        one.effects = vec![effect("GLASS", true), effect("CUSTOM", false)];
        let mut two = shape(2, 0, "TEXT", 0.0, 40.0);
        two.fills = vec![paint("CUSTOM", true)];
        two.effects = vec![effect("\u{1b}[31m", true)];
        let mut hidden = shape(3, 0, "RECTANGLE", 0.0, 40.0);
        (hidden.visible, hidden.fills) = (false, vec![paint("CUSTOM", true)]);

        let mask = |id: u32, mask_type| {
            let mut mask = shape(id, 0, "RECTANGLE", 0.0, 40.0);
            (mask.is_mask, mask.mask_type, mask.fills) = (true, mask_type, vec![paint("NOISE", true)]);
            mask
        };
        let (_, stats) = view(vec![mask(1, MaskType::Alpha), mask(2, MaskType::Outline)], Vec::new());
        assert_eq!(stats.not_drawn_list(), "1 x noise fill");

        let (pixels, stats) = view(vec![one, two, hidden], Vec::new());
        assert_eq!(rgb(&pixels, 20, 20), [255, 0, 0]);
        assert_eq!(stats.not_drawn_list(), "2 x Figma shader fill, 1 x glass effect, 1 x unknown effect");
        assert_eq!(stats.paint_failures, 0);
    }

    #[test]
    fn text_shows_all_its_fills_like_a_shape() {
        let stop = |position, a| ponte_core::ColorStop { position, color: Color::new(0.0, 0.0, 1.0, a) };
        let fade = PontePaint::GradientLinear {
            stops: vec![stop(0.0, 0.0), stop(1.0, 1.0)],
            opacity: 1.0,
            visible: true,
            transform: None,
        };
        let mut hidden = WHITE;
        if let PontePaint::Solid { visible, .. } = &mut hidden {
            *visible = false;
        }
        let (red, green) = (solid(1.0, 0.0, 0.0, 1.0), solid(0.0, 1.0, 0.0, 1.0));
        for fills in [
            vec![red.clone(), green.clone()],
            vec![red.clone(), solid(0.0, 1.0, 0.0, 0.5)],
            vec![red.clone(), fade, hidden],
        ] {
            let mut text = block_letter();
            text.fills = fills.clone();
            let mut same = shape(1, 0, "RECTANGLE", 0.0, 40.0);
            same.fills = fills.clone();
            let (text, stats) = view(vec![text], vec![square_blob(1.0)]);
            let (same, _) = view(vec![same], Vec::new());
            assert_eq!(stats.paint_failures, 0);
            assert_eq!(rgb(&text, 20, 20), rgb(&same, 20, 20), "{fills:?}");
            assert_eq!(rgb(&text, 5, 5), [0; 3]);
        }

        // Letters from a font of this machine.
        let mut edited = shape(1, 0, "TEXT", 0.0, 40.0);
        edited.text = Some("HHH".into());
        edited.fills = vec![red, green];
        let (pixels, _) = view(vec![edited], Vec::new());
        assert!(pixels.chunks(4).any(|p| p[..3] == [0, 255, 0]), "nothing is painted");
        assert!(pixels.chunks(4).all(|p| p[0] < 100), "the lower fill shows");
    }

    #[test]
    fn fills_of_text_that_cannot_be_drawn_are_counted_one_by_one() {
        let missing = PontePaint::Image {
            hash: None,
            opacity: 1.0,
            visible: true,
            scale_mode: None,
            transform: None,
        };
        let mut text = block_letter();
        text.fills = vec![missing.clone(), WHITE, missing];
        let (pixels, stats) = view(vec![text], vec![square_blob(1.0)]);
        assert_eq!((red(&pixels, 20, 20), stats.paint_failures), (255, 2));
    }

    #[test]
    fn text_strokes_are_drawn_on_the_side_they_belong() {
        // The letter's edge is at 10. Two pixels on each side of it, from the outside in.
        let across = |align: Option<&str>, fills: Vec<PontePaint>| {
            let mut text = block_letter();
            text.fills = fills;
            text.strokes = vec![WHITE];
            text.stroke_weight = 4.0;
            text.stroke_align = align.map(Into::into);
            let (pixels, stats) = view(vec![text], vec![square_blob(1.0)]);
            assert_eq!((stats.paint_failures, stats.glyph_failures, stats.dropped_vectors), (0, 0, 0));
            [5, 7, 9, 10, 12, 14].map(|x| red(&pixels, x, 20))
        };
        assert_eq!(across(Some("OUTSIDE"), Vec::new()), [0, 255, 255, 0, 0, 0]);
        assert_eq!(across(Some("INSIDE"), Vec::new()), [0, 0, 0, 255, 255, 0]);
        assert_eq!(across(Some("CENTER"), Vec::new()), [0, 0, 255, 255, 0, 0]);
        assert_eq!(across(None, Vec::new()), [0, 0, 255, 255, 0, 0]);
        // Strokes go on top of the fill.
        let grey = solid(0.5, 0.5, 0.5, 1.0);
        assert_eq!(across(Some("CENTER"), vec![grey]), [0, 0, 255, 255, 127, 127]);
    }

    #[test]
    fn strokes_of_letters_that_touch_are_one_stroke() {
        // Two letters that overlap from 20 to 30, with a see-through stroke around both.
        let mut text = block_letter();
        let mut second = text.derived_glyphs[0];
        second.x = 20.0;
        text.derived_glyphs.push(second);
        text.strokes = vec![solid(1.0, 1.0, 1.0, 0.5)];
        text.stroke_weight = 4.0;
        text.stroke_align = Some("OUTSIDE".into());
        let (pixels, _) = view(vec![text], vec![square_blob(1.0)]);
        let row = [8, 15, 22, 28, 35].map(|x| red(&pixels, x, 8));
        assert!(row.iter().all(|c| (127..=128).contains(c)), "{row:?}");
        assert_eq!([18, 22, 28, 32].map(|x| red(&pixels, x, 20)), [0; 4], "inside the letters");
    }

    #[test]
    fn letters_that_cannot_be_stroked_are_counted_once() {
        for fills in [Vec::new(), vec![WHITE]] {
            let mut text = block_letter();
            text.derived_glyphs.push(ponte_core::GlyphRun { blob_index: 9, ..text.derived_glyphs[0] });
            (text.fills, text.strokes, text.stroke_weight) = (fills, vec![WHITE], 2.0);
            let (_, stats) = view(vec![text], vec![square_blob(1.0)]);
            assert_eq!(stats.glyph_failures, 1);
        }
    }

    #[test]
    fn text_strokes_follow_the_letters_and_not_a_stored_outline() {
        // Edited text still has the outline of the words before.
        let mut text = block_letter();
        text.strokes = vec![WHITE];
        text.stroke_weight = 2.0;
        text.stroke_align = Some("OUTSIDE".into());
        text.stroke_geometry =
            vec![ponte_core::GeometryRef { blob_index: 1, winding_nonzero: true }];
        let (pixels, _) = view(vec![text], vec![square_blob(1.0), square_blob(6.0)]);
        assert_eq!([(3, 3), (9, 20), (20, 20)].map(|(x, y)| red(&pixels, x, y)), [0, 255, 0]);
    }

    #[test]
    fn strokes_of_see_through_text_are_not_cut() {
        let mut text = block_letter();
        text.transform.m02 = 5.0;
        text.strokes = vec![WHITE];
        text.stroke_weight = 8.0;
        text.stroke_align = Some("OUTSIDE".into());
        text.opacity = 0.5;
        let (pixels, _) = view(vec![text], vec![square_blob(1.0)]);
        let row = [6, 8, 14, 20, 36, 38].map(|x| red(&pixels, x, 20));
        assert!(matches!(row, [0, 127..=128, 127..=128, 0, 127..=128, 127..=128]), "{row:?}");
    }

    #[test]
    fn edited_text_is_stroked_too() {
        let painted = |align: Option<&str>, top: f32| {
            let mut text = shape(1, 0, "TEXT", 0.0, 40.0);
            text.text = Some("HH".into());
            text.transform.m12 = top;
            if let Some(align) = align {
                text.strokes = vec![WHITE];
                text.stroke_weight = 1.0;
                text.stroke_align = Some(align.into());
            } else {
                text.fills = vec![WHITE];
            }
            let (pixels, _) = view(vec![text], Vec::new());
            pixels.chunks(4).map(|p| p[0] > 200).collect::<Vec<_>>()
        };
        let count = |found: &[bool]| found.iter().filter(|p| **p).count();
        // Letters are not moved to whole pixels, because their strokes are not either.
        for top in [5.0, 5.25, 5.5, 5.75] {
            let [fill, outside, inside] = [None, Some("OUTSIDE"), Some("INSIDE")].map(|align| painted(align, top));
            assert!(count(&outside) > 10 && count(&inside) > 5, "{top}");
            assert!(!fill.iter().zip(&outside).any(|(f, o)| *f && *o), "an outside stroke covers letters at {top}");
            let is_within = |i: usize| [i, i + 1, i - 1, i + 40, i - 40].iter().any(|i| fill[*i]);
            assert!((0..1600).filter(|i| inside[*i]).all(is_within), "an inside stroke leaves the letters at {top}");
        }
    }

    #[test]
    fn masks_let_through_as_much_as_they_are_opaque_or_bright() {
        let stop = |position, color| ponte_core::ColorStop { position, color };
        // Hard edge in the middle: the left half is one colour, the right half the other.
        let halves = |left, right| PontePaint::GradientLinear {
            stops: vec![stop(0.0, left), stop(0.5, left), stop(0.5, right), stop(1.0, right)],
            opacity: 1.0,
            visible: true,
            transform: None,
        };
        let (black, white) = (Color::new(0.0, 0.0, 0.0, 1.0), Color::new(1.0, 1.0, 1.0, 1.0));
        let clear = Color::new(1.0, 1.0, 1.0, 0.0);
        let masked = |change: &dyn Fn(&mut DesignNode)| {
            let mut mask = shape(1, 0, "RECTANGLE", 0.0, 30.0);
            mask.is_mask = true;
            change(&mut mask);
            let mut fill = shape(2, 0, "RECTANGLE", 0.0, 40.0);
            fill.fills.push(WHITE);
            let (pixels, stats) = view(vec![mask, fill], Vec::new());
            assert_eq!(stats.paint_failures, 0);
            [5, 25, 35].map(|x| red(&pixels, x, 15))
        };
        assert_eq!(masked(&|m| m.fills = vec![halves(clear, white)]), [0, 255, 0]);
        assert_eq!(masked(&|m| m.fills = vec![halves(black, white)]), [255, 255, 0]);
        let by_brightness = masked(&|m| {
            m.fills = vec![halves(black, white)];
            m.mask_type = MaskType::Luminance;
        });
        assert_eq!(by_brightness, [0, 255, 0]);
        let by_outline = masked(&|m| {
            m.fills = vec![halves(clear, white)];
            m.mask_type = MaskType::Outline;
        });
        assert_eq!(by_outline, [255, 255, 0]);
        let half = masked(&|m| {
            m.fills = vec![WHITE];
            m.opacity = 0.5;
        });
        assert!((120..=135).contains(&half[0]) && half[2] == 0, "{half:?}");
    }

    #[test]
    fn a_group_masks_with_its_layers() {
        let mut group = shape(1, 0, "GROUP", 0.0, 40.0);
        group.is_mask = true;
        let mut dot = shape(2, 1, "RECTANGLE", 10.0, 10.0);
        dot.fills.push(WHITE);
        let mut fill = shape(3, 0, "RECTANGLE", 0.0, 40.0);
        fill.fills.push(WHITE);
        let (pixels, _) = view(vec![group, dot, fill], Vec::new());
        assert_eq!([5, 15, 25].map(|x| red(&pixels, x, 5)), [0, 255, 0]);
    }

    #[test]
    fn visible_children_of_an_off_screen_group_are_drawn() {
        let group = shape(1, 0, "GROUP", 100.0, 10.0);
        let mut child = shape(2, 1, "RECTANGLE", -100.0, 20.0);
        child.abs_bounds = Rect::new(0.0, 0.0, 20.0, 20.0);
        child.fills.push(WHITE);
        let (pixels, _) = view(vec![group, child], Vec::new());
        assert_eq!(red(&pixels, 10, 10), 255);
    }

    #[test]
    fn one_glyph_cache_serves_two_documents() {
        let mut cache = GlyphPathCache::default();
        for size in [1.0, 7.0] {
            let mut doc = make_doc(Vec::new(), 0);
            doc.blobs = vec![square_blob(size)];
            let path = cache.get_or_decode(&doc, 0).unwrap();
            assert_eq!(path.bounds().width(), size);
        }
    }

    /// Draws a page of `size` by `size` pixels on grey, and says how many layers it measured of the
    /// `budget`.
    fn paint_page(
        doc: &FigDocument,
        zoom: f32,
        size: i32,
        live: Option<&LivePictures>,
        budget: usize,
    ) -> (Vec<u8>, usize) {
        let (mut images, mut glyphs) = (ImageCache::new(), GlyphPathCache::default());
        let mut ctx = DrawCtx::new(doc, None, &mut images, &mut glyphs);
        (ctx.live, ctx.extents.budget) = (live, budget);
        let mut surface = surfaces::raster_n32_premul((size, size)).unwrap();
        surface.canvas().clear(SkColor::GRAY).scale((zoom, zoom));
        let (overrides, props) = (OverrideChain::default(), ComponentPropMap::new());
        let page = Scope::page(&overrides, &props);
        draw_children_with_masks(surface.canvas(), &mut ctx, &doc.nodes[0].children, page, None);
        assert_eq!((ctx.nodes_skipped_depth, ctx.missing_symbols, ctx.paint_failures), (0, 0, 0));
        let measured = budget - ctx.extents.budget;
        (surface.peek_pixels().unwrap().bytes().unwrap().to_vec(), measured)
    }

    /// Checks at several zoom levels that the pictures of single layers are large enough: the page
    /// looks the same as with pictures as large as the view.
    fn assert_nothing_is_cut(name: &str, nodes: Vec<DesignNode>, live: Option<&LivePictures>) {
        let glyph = [(1, 0.0, 0.0), (2, 0.8, 0.1), (2, 0.5, 0.9)];
        let blobs = [&glyph[..]].map(|points| {
            let bytes = |&(op, x, y): &(u8, f32, f32)| {
                let (x, y) = (f32::to_le_bytes(x), f32::to_le_bytes(y));
                [vec![op], x.to_vec(), y.to_vec()].concat()
            };
            points.iter().flat_map(bytes).chain([0]).collect::<Vec<u8>>()
        });
        let shown = nodes.iter().filter(|n| n.visible).count();
        let doc = page_of(nodes, blobs.to_vec());
        for zoom in [0.5, 1.0, 2.3] {
            let size = (200.0 * zoom) as i32;
            let (whole, _) = paint_page(&doc, zoom, size, live, 0);
            let (fitted, measured) = paint_page(&doc, zoom, size, live, 1000);
            assert!(measured > 0 && measured <= 2 * shown, "{name}: measured {measured} of {shown}");
            // Skia smooths edges a little differently in a picture that starts elsewhere, so a
            // colour may also be anything between those around it.
            let differs = |i: &usize| whole[*i].abs_diff(fitted[*i]) > 3;
            for i in (0..whole.len()).filter(differs) {
                let found = &fitted[i];
                let (x, y, channel) = (i as i32 / 4 % size, i as i32 / 4 / size, i % 4);
                let near = (y - 1..=y + 1).flat_map(|y| (x - 1..=x + 1).map(move |x| (x, y)));
                let near = near.filter(|(x, y)| (0..size).contains(x) && (0..size).contains(y));
                let colors = near.map(|(x, y)| whole[(y * size + x) as usize * 4 + channel]);
                let (low, high) = colors.fold((255, 0), |(l, h), c| (c.min(l), c.max(h)));
                let is_same = (low.saturating_sub(3)..=high.saturating_add(3)).contains(found);
                assert!(is_same, "{name} at {zoom}: {found} at {x}, {y}, not {low} to {high}");
            }
            assert!(whole.chunks(4).any(|p| p != &whole[..4]), "{name}: nothing is painted");
        }
    }

    fn turned(mut node: DesignNode, angle: f32, x: f32, y: f32) -> DesignNode {
        let (sin, cos) = angle.sin_cos();
        node.transform = Matrix2D { m00: cos, m01: -sin, m02: x, m10: sin, m11: cos, m12: y };
        node
    }

    fn shadow(offset: f32, radius: f32, spread: f32) -> Effect {
        let color = Some(Color::new(0.8, 0.0, 0.0, 0.9));
        Effect::DropShadow { color, offset_x: offset, offset_y: -offset, radius, spread, visible: true }
    }

    /// A see-through group without a size at 80, 80. The other layers go into it as its children.
    fn see_through_group() -> DesignNode {
        let mut group = turned(shape(1, 0, "GROUP", 0.0, 0.0), 0.0, 80.0, 80.0);
        group.opacity = 0.6;
        group
    }

    fn white(id: u32, parent: u32, kind: &str, size: f32) -> DesignNode {
        let mut node = shape(id, parent, kind, 0.0, size);
        node.fills.push(WHITE);
        node
    }

    #[test]
    fn pictures_of_layers_have_room_for_effects() {
        for (name, effects) in [
            ("shadow", vec![shadow(25.0, 12.0, 0.0)]),
            ("spread", vec![shadow(0.0, 0.0, 14.0)]),
            ("two shadows", vec![shadow(-30.0, 4.0, 3.0), shadow(20.0, 20.0, -2.0)]),
            ("layer blur", vec![Effect::LayerBlur { radius: 20.0, visible: true }]),
            ("blurred shadow", vec![shadow(25.0, 4.0, 5.0), Effect::LayerBlur { radius: 9.0, visible: true }]),
        ] {
            let mut alone = turned(white(1, 0, "ELLIPSE", 40.0), 0.0, 80.0, 80.0);
            alone.effects = effects;
            assert_nothing_is_cut(name, vec![alone.clone()], None);

            // The group's own picture has to hold what the layer paints outside its box.
            alone.parent = Some(Guid::new(1, 1));
            alone.guid = Guid::new(1, 2);
            alone.transform = Matrix2D::identity();
            assert_nothing_is_cut(name, vec![see_through_group(), alone], None);
        }
    }

    #[test]
    fn pictures_of_layers_have_room_for_strokes_and_turned_children() {
        let mut thick = white(2, 1, "RECTANGLE", 40.0);
        (thick.strokes, thick.stroke_weight) = (vec![WHITE], 24.0);
        assert_nothing_is_cut("centred stroke", vec![see_through_group(), thick.clone()], None);
        let child = turned(thick, 0.7, 30.0, -50.0);
        let mut pointed = white(3, 2, "RECTANGLE", 30.0);
        pointed.blend_mode = Some("DIFFERENCE".into());
        let pointed = turned(pointed, -1.2, 45.0, 60.0);
        assert_nothing_is_cut("turned", vec![see_through_group(), child, pointed], None);

        // The stroke's own outline, all outside the fill.
        let mut outlined = shape(2, 1, "VECTOR", 0.0, 10.0);
        (outlined.strokes, outlined.stroke_weight) = (vec![WHITE], 1.0);
        outlined.transform.m00 = 60.0;
        outlined.transform.m11 = 60.0;
        outlined.stroke_geometry =
            vec![ponte_core::GeometryRef { blob_index: 0, winding_nonzero: true }];
        assert_nothing_is_cut("stroke outline", vec![see_through_group(), outlined], None);
    }

    #[test]
    fn pictures_of_layers_have_room_for_letters() {
        let mut stored = white(2, 1, "TEXT", 5.0);
        let glyph = |i: f32| ponte_core::GlyphRun {
            blob_index: 0,
            x: i * 30.0 - 60.0,
            y: i * 10.0,
            font_size: 40.0,
            rotation: i * 0.5,
        };
        stored.derived_glyphs = [0.0, 1.0, 2.0, 3.0].map(glyph).to_vec();
        assert_nothing_is_cut("stored glyphs", vec![see_through_group(), stored], None);

        // Much wider and higher than its box, and it starts outside.
        let mut edited = white(2, 1, "TEXT", 5.0);
        edited.text = Some("fjord\nWAVES".into());
        edited.text_style = Some(ponte_core::TextStyle {
            font_size: Some(36.0),
            align_horizontal: Some("CENTER".into()),
            ..Default::default()
        });
        assert_nothing_is_cut("edited text", vec![see_through_group(), edited], None);
    }

    #[test]
    fn pictures_of_layers_have_room_for_masked_layers_and_background_blur() {
        // The mask is a group, and only part of the wide layer shows through it.
        let mut mask = turned(shape(2, 1, "GROUP", 0.0, 1.0), 0.0, -40.0, 20.0);
        mask.is_mask = true;
        let mut hole = turned(white(3, 2, "ELLIPSE", 90.0), 0.0, 10.0, -30.0);
        hole.opacity = 0.7;
        let mut wide = turned(white(4, 1, "RECTANGLE", 100.0), 0.3, -20.0, -30.0);
        wide.effects = vec![shadow(10.0, 5.0, 0.0)];
        assert_nothing_is_cut("mask", vec![see_through_group(), mask, hole, wide], None);

        // The blur of the square spreads into the part of the glass beside it, which fills all of
        // its box, unlike its shape.
        let mut glass = turned(shape(3, 1, "VECTOR", 0.0, 60.0), 0.0, 20.0, 5.0);
        glass.fill_geometry =
            vec![ponte_core::GeometryRef { blob_index: 0, winding_nonzero: true }];
        glass.effects = vec![Effect::BackgroundBlur { radius: 24.0, visible: true }];
        let square = white(2, 1, "RECTANGLE", 40.0);
        assert_nothing_is_cut("background blur", vec![see_through_group(), square, glass], None);
    }

    #[test]
    fn pictures_of_layers_have_room_for_instances_and_live_pictures() {
        // The component's layer is far outside its box, and an override makes it larger.
        let mut symbol = shape(5, 0, "SYMBOL", 0.0, 10.0);
        symbol.visible = false;
        let mut inside = turned(white(6, 5, "RECTANGLE", 30.0), 0.0, 45.0, 0.0);
        inside.effects = vec![shadow(8.0, 3.0, 0.0)];
        let mut instance = shape(2, 1, "INSTANCE", 0.0, 10.0);
        instance.symbol_id = Some(symbol.guid);
        instance.symbol_overrides = vec![ponte_core::SymbolOverride {
            guid_path: vec![inside.guid],
            width: Some(60.0),
            height: Some(60.0),
            ..Default::default()
        }];
        let nodes = vec![see_through_group(), instance, symbol, inside];
        assert_nothing_is_cut("instance", nodes, None);

        let mut surface = surfaces::raster_n32_premul((60, 60)).unwrap();
        surface.canvas().clear(SkColor::GREEN);
        let png = surface.image_snapshot().encode(None, EncodedImageFormat::PNG, None).unwrap();
        let picture = crate::LivePicture::of_layer(png.as_bytes(), (20.0, 20.0), 20.0).unwrap();
        let pictures = HashMap::from([(Guid::new(1, 2), std::rc::Rc::new(picture))]);
        for right_of in [None, Some(85.0)] {
            let live = LivePictures { pictures: pictures.clone(), right_of };
            let nodes = vec![see_through_group(), white(2, 1, "FRAME", 20.0)];
            assert_nothing_is_cut("live picture", nodes, Some(&live));
        }
    }

    #[test]
    fn a_mask_gets_pictures_of_the_area_it_paints_only() {
        // Figma stores a stroke weight of 1 also for shapes that have no strokes.
        let mut outlined = white(1, 0, "RECTANGLE", 24.0);
        outlined.stroke_weight = 1.0;
        let frame = white(1, 0, "FRAME", 24.0);
        for mut mask in [outlined, frame] {
            mask.is_mask = true;
            let doc = page_of(vec![mask.clone()], Vec::new());
            let (mut images, mut glyphs) = (ImageCache::new(), GlyphPathCache::default());
            let mut ctx = DrawCtx::new(&doc, None, &mut images, &mut glyphs);
            let mut surface = surfaces::raster_n32_premul((1000, 1000)).unwrap();
            let canvas = surface.canvas();
            let (overrides, props) = Default::default();
            let eff = apply_override_chain_with_props(&mask, &[mask.guid], &overrides, &props);
            assert!(!is_clip(&mask, &eff) || mask.node_type == "RECTANGLE");
            let everywhere = Extent::Within(SkRect::from_wh(1000.0, 1000.0));
            let scope = Scope::page(&overrides, &props);
            let pixels = open_mask_layers(canvas, &mut ctx, &mask, &[mask.guid], scope, everywhere);
            let pixels = pixels.unwrap();
            assert!(pixels < 2 * 40 * 40, "{}: {pixels} pixels", mask.node_type);
        }
    }

    #[test]
    fn small_nested_layers_on_a_large_canvas_are_all_drawn() {
        let mut nodes = vec![see_through_group()];
        for id in 2..=40 {
            let mut inner = white(id, id - 1, "FRAME", 30.0);
            (inner.opacity, inner.effects) = (0.95, vec![shadow(2.0, 4.0, 0.0)]);
            nodes.push(inner);
        }
        // Nothing is skipped, and each layer is measured once however deep it is.
        let doc = page_of(nodes, Vec::new());
        let (_, measured) = paint_page(&doc, 1.0, 4096, None, 1000);
        assert_eq!(measured, 40);
        let mut symbol = shape(4, 0, "SYMBOL", 0.0, 10.0);
        symbol.visible = false;
        let mut inside = white(5, 4, "FRAME", 10.0);
        inside.opacity = 0.5;
        let copies = [2, 3].map(|id| {
            let mut copy = shape(id, 1, "INSTANCE", 0.0, 10.0);
            copy.symbol_id = Some(symbol.guid);
            copy
        });
        let nodes = [vec![see_through_group()], copies.to_vec(), vec![symbol, inside]].concat();
        let (_, measured) = paint_page(&page_of(nodes, Vec::new()), 1.0, 40, None, 1000);
        assert_eq!(measured, 5, "the group, and both copies with their layer");
        let doc = page_of(vec![white(1, 0, "FRAME", 30.0)], Vec::new());
        let (_, measured) = paint_page(&doc, 1.0, 40, None, 1000);
        assert_eq!(measured, 0, "only layers with a picture of their own are measured");
    }

    #[test]
    fn a_layer_gets_a_picture_of_its_content_only() {
        let doc = page_of(Vec::new(), Vec::new());
        let (mut images, mut glyphs) = (ImageCache::new(), GlyphPathCache::default());
        let mut ctx = DrawCtx::new(&doc, None, &mut images, &mut glyphs);
        let mut surface = surfaces::raster_n32_premul((1000, 1000)).unwrap();
        let canvas = surface.canvas();
        canvas.scale((2.0, 2.0));
        let content = Extent::Within(SkRect::from_xywh(100.0, 100.0, 10.0, 20.0));
        let mut open = |content, pictures| {
            canvas.save();
            let pixels = open_layer(canvas, &mut ctx, content, &Paint::default(), pictures).unwrap();
            let size = canvas.device_clip_bounds().unwrap().size();
            canvas.restore();
            canvas.restore();
            (pixels, size.width, size.height)
        };
        // Twice as large on the canvas, with two pixels to spare on each side.
        assert_eq!(open(content, 1), (24 * 44, 24, 44));
        assert_eq!(open(content, 2), (2 * 24 * 44, 24, 44));
        assert_eq!(open(Extent::Anywhere, 1), (1_000_000, 1000, 1000));
    }
}
