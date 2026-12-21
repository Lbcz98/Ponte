use std::time::Instant;

use ponte_core::{Color, DesignNode, Effect, Guid, Matrix2D, PonteError, Rect, Result};
use ponte_fig::{
    apply_overrides_with_props, child_override_id, layer_component_props, ComponentPropMap,
    FigArchive, FigDocument, InstanceOverrideMap, MAX_INSTANCE_DEPTH,
};
use skia_safe::canvas::SaveLayerRec;
use skia_safe::{
    surfaces, Canvas, ClipOp, Color as SkColor, ColorType, EncodedImageFormat, ImageInfo, Paint,
    PaintStyle, Rect as SkRect,
};

use crate::image_cache::ImageCache;
use crate::paint::{
    backdrop_blur_filter, build_sk_paint, drop_shadow_filter, layer_blur_filter, to_sk_blend_mode,
    to_sk_color, to_sk_matrix,
};
use crate::path::{node_fill_paths, node_rrect};
use crate::text::{draw_text_node, GlyphPathCache};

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
}

struct DrawCtx<'a> {
    doc: &'a FigDocument,
    archive: Option<&'a mut FigArchive>,
    image_cache: &'a mut ImageCache,
    glyph_cache: &'a mut GlyphPathCache,
    nodes_drawn: usize,
}

fn draw_inner_shadows(
    canvas: &Canvas,
    paths: &[skia_safe::Path],
    effects: &[Effect],
) {
    for eff in effects {
        if let Effect::InnerShadow {
            color,
            offset_x,
            offset_y,
            radius,
            visible: true,
            ..
        } = eff
        {
            let col = color
                .map(|c| to_sk_color(c, 1.0))
                .unwrap_or_else(|| SkColor::from_argb(64, 0, 0, 0));
            for p in paths {
                canvas.save();
                canvas.clip_path(p, ClipOp::Intersect, true);
                let mut sp = Paint::default();
                sp.set_anti_alias(true);
                sp.set_style(PaintStyle::Stroke);
                sp.set_stroke_width((*radius).max(1.0));
                sp.set_color(col);
                if *radius > 0.5 {
                    let sigma = radius * 0.5;
                    if let Some(mf) = skia_safe::MaskFilter::blur(
                        skia_safe::BlurStyle::Normal,
                        sigma,
                        false,
                    ) {
                        sp.set_mask_filter(mf);
                    }
                }
                canvas.translate((*offset_x, *offset_y));
                canvas.draw_path(p, &sp);
                canvas.restore();
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_node_recursive(
    canvas: &Canvas,
    ctx: &mut DrawCtx<'_>,
    node: &DesignNode,
    ov_path: &[Guid],
    parent_ov_path: &[Guid],
    overrides: &InstanceOverrideMap,
    active_props: &ComponentPropMap,
    in_instance: bool,
    is_root: bool,
    depth: usize,
) {
    if depth > MAX_INSTANCE_DEPTH + 40 {
        return;
    }

    let eff = apply_overrides_with_props(node, ov_path, overrides, active_props);
    if !eff.visible || eff.opacity <= 0.001 {
        return;
    }

    let w = eff.width;
    let h = eff.height;

    canvas.save();
    if !is_root {
        canvas.concat(&to_sk_matrix(eff.transform));
    }

    // Node-level opacity, blend mode, or layer blur/drop shadow save layer.
    let mut layer_paint = Paint::default();
    let mut need_layer = false;
    if eff.opacity < 0.999 {
        layer_paint.set_alpha_f(eff.opacity.clamp(0.0, 1.0));
        need_layer = true;
    }
    if node.blend_mode.is_some() {
        layer_paint.set_blend_mode(to_sk_blend_mode(node.blend_mode.as_deref()));
        need_layer = true;
    }
    if let Some(filter) = layer_blur_filter(&node.effects).or_else(|| drop_shadow_filter(&node.effects)) {
        layer_paint.set_image_filter(filter);
        need_layer = true;
    }
    if need_layer {
        canvas.save_layer(&SaveLayerRec::default().paint(&layer_paint));
    }

    // Backdrop blur clipped to node shape.
    if let Some(bd_filter) = backdrop_blur_filter(&node.effects) {
        let rr = node_rrect(node, w, h);
        canvas.save();
        canvas.clip_rrect(rr, ClipOp::Intersect, true);
        let rec = SaveLayerRec::default().backdrop(&bd_filter);
        canvas.save_layer(&rec);
        canvas.restore();
        canvas.restore();
    }

    ctx.nodes_drawn += 1;

    let is_container = matches!(
        node.node_type.as_str(),
        "CANVAS" | "SECTION" | "FRAME" | "GROUP" | "SYMBOL" | "INSTANCE"
    );

    if node.node_type == "TEXT" {
        draw_text_node(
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
    } else if !node.is_mask {
        let paths = node_fill_paths(ctx.doc, node, w, h, eff.fill_geometry);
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
            ) {
                for p in &paths {
                    canvas.draw_path(p, &sk_paint);
                }
            }
        }
        draw_inner_shadows(canvas, &paths, &node.effects);

        // Draw strokes when not a container (containers draw strokes after children).
        if !is_container && node.stroke_weight > 0.0 {
            draw_strokes(canvas, ctx, node, w, h, &paths, eff.strokes, eff.stroke_geometry);
        }
    }

    // Clip children if frame clips content.
    let did_clip = is_container && node.clips_content && node.node_type != "CANVAS" && node.node_type != "GROUP" && node.node_type != "SECTION";
    if did_clip {
        canvas.save();
        let rr = node_rrect(node, w, h);
        canvas.clip_rrect(rr, ClipOp::Intersect, true);
    }

    // Recurse into children: for INSTANCE, expand its target symbol with nested overrides!
    // In Figma `.fig` archives, `guidPath` only records INSTANCE boundaries (never FRAME/GROUP).
    if node.node_type == "INSTANCE" {
        let target_sym_id = eff.overridden_symbol_id.or(node.symbol_id);
        if let Some(sid) = target_sym_id
            && let Some(sym) = ctx.doc.get_node(&sid)
            && depth < MAX_INSTANCE_DEPTH + 30
        {
            let (next_ov_path, next_overrides) = if !in_instance {
                (Vec::new(), InstanceOverrideMap::from_instance(node))
            } else {
                (
                    ov_path.to_vec(),
                    overrides.with_nested_instance(node, ov_path),
                )
            };
            let state_group = sym
                .parent
                .and_then(|pg| ctx.doc.get_node(&pg))
                .filter(|p| p.is_state_group);
            let next_props = layer_component_props(
                active_props,
                node,
                Some(sym),
                state_group,
                eff.component_prop_assignments,
            );
            draw_children_with_masks(
                canvas,
                ctx,
                &sym.children,
                &next_ov_path,
                &next_overrides,
                &next_props,
                true,
                depth + 1,
            );
        }
    } else if !node.children.is_empty() {
        draw_children_with_masks(
            canvas,
            ctx,
            &node.children,
            parent_ov_path,
            overrides,
            active_props,
            in_instance,
            depth + 1,
        );
    }

    if did_clip {
        canvas.restore();
    }

    // Container strokes sit above clipped children.
    if is_container && !node.is_mask && node.stroke_weight > 0.0 && !eff.strokes.is_empty() {
        let paths = node_fill_paths(ctx.doc, node, w, h, eff.fill_geometry);
        draw_strokes(canvas, ctx, node, w, h, &paths, eff.strokes, eff.stroke_geometry);
    }

    if need_layer {
        canvas.restore();
    }
    canvas.restore();
}

#[allow(clippy::too_many_arguments)]
fn draw_strokes(
    canvas: &Canvas,
    ctx: &mut DrawCtx<'_>,
    node: &DesignNode,
    w: f32,
    h: f32,
    fill_paths: &[skia_safe::Path],
    strokes: &[ponte_core::Paint],
    stroke_geo: &[ponte_core::GeometryRef],
) {
    if !stroke_geo.is_empty() {
        for stroke in strokes {
            if let Some(sp) = build_sk_paint(
                stroke,
                w,
                h,
                ctx.image_cache,
                ctx.archive.as_deref_mut(),
                false,
                0.0,
            ) {
                for g in stroke_geo {
                    if let Some(blob) = ctx.doc.blobs.get(g.blob_index as usize)
                        && let Some(p) = crate::path::commands_blob_to_path(blob)
                    {
                        canvas.draw_path(&p, &sp);
                    }
                }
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
            node.stroke_weight,
        ) {
            for p in fill_paths {
                canvas.draw_path(p, &sp);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_children_with_masks(
    canvas: &Canvas,
    ctx: &mut DrawCtx<'_>,
    children: &[Guid],
    parent_ov_path: &[Guid],
    overrides: &InstanceOverrideMap,
    active_props: &ComponentPropMap,
    in_instance: bool,
    depth: usize,
) {
    let mut active_mask_saves = 0usize;
    for cg in children {
        let Some(child) = ctx.doc.get_node(cg) else {
            continue;
        };
        let child_path: Vec<Guid> = if in_instance {
            let mut p = Vec::with_capacity(parent_ov_path.len() + 1);
            p.extend_from_slice(parent_ov_path);
            p.push(child_override_id(child));
            p
        } else {
            Vec::new()
        };

        if child.is_mask {
            let eff = apply_overrides_with_props(child, &child_path, overrides, active_props);
            if eff.visible {
                let paths = node_fill_paths(ctx.doc, child, eff.width, eff.height, eff.fill_geometry);
                if let Some(mp) = paths.into_iter().next() {
                    let skm = to_sk_matrix(eff.transform);
                    let transformed = mp.make_transform(&skm);
                    canvas.save();
                    canvas.clip_path(&transformed, ClipOp::Intersect, true);
                    active_mask_saves += 1;
                }
            }
            continue;
        }

        draw_node_recursive(
            canvas,
            ctx,
            child,
            &child_path,
            parent_ov_path,
            overrides,
            active_props,
            in_instance,
            false,
            depth,
        );
    }
    for _ in 0..active_mask_saves {
        canvas.restore();
    }
}

/// Render a single node (e.g. a 1280×720 screen frame) to PNG bytes.
pub fn render_node_to_png(
    doc: &FigDocument,
    mut archive: Option<&mut FigArchive>,
    image_cache: &mut ImageCache,
    guid: Guid,
    scale: f32,
    background: Color,
) -> Result<(Vec<u8>, RenderStats)> {
    let t0 = Instant::now();
    let node = doc
        .get_node(&guid)
        .ok_or_else(|| PonteError::NodeNotFound(guid.to_string()))?;
    let s = scale.clamp(0.1, 4.0);
    let w = (node.width.max(1.0) * s).round().clamp(1.0, 8192.0) as i32;
    let h = (node.height.max(1.0) * s).round().clamp(1.0, 8192.0) as i32;

    let mut surface = surfaces::raster_n32_premul((w, h))
        .ok_or_else(|| PonteError::Unsupported("Failed to allocate Skia raster surface".into()))?;
    let canvas = surface.canvas();
    canvas.clear(to_sk_color(background, 1.0));
    canvas.scale((s, s));

    let mut glyph_cache = GlyphPathCache::default();
    let before_imgs = image_cache.decoded_count;
    let mut ctx = DrawCtx {
        doc,
        archive: archive.take(),
        image_cache,
        glyph_cache: &mut glyph_cache,
        nodes_drawn: 0,
    };

    let empty_ov = InstanceOverrideMap::default();
    let empty_props = ComponentPropMap::new();
    draw_node_recursive(
        canvas,
        &mut ctx,
        node,
        &[],
        &[],
        &empty_ov,
        &empty_props,
        false,
        true,
        0,
    );

    let img = surface.image_snapshot();
    let data = img
        .encode(None, EncodedImageFormat::PNG, 100)
        .ok_or_else(|| PonteError::Unsupported("PNG encode failed".into()))?;
    let stats = RenderStats {
        width: w as u32,
        height: h as u32,
        draw_ms: t0.elapsed().as_millis() as u64,
        nodes_drawn: ctx.nodes_drawn,
        images_decoded: ctx.image_cache.decoded_count.saturating_sub(before_imgs),
    };
    Ok((data.as_bytes().to_vec(), stats))
}

/// Render a page viewport into straight RGBA8888 bytes suitable for `egui::ColorImage`.
#[allow(clippy::too_many_arguments)]
pub fn render_viewport_rgba(
    doc: &FigDocument,
    mut archive: Option<&mut FigArchive>,
    image_cache: &mut ImageCache,
    page_guid: Guid,
    camera: Camera2D,
    width: u32,
    height: u32,
    background: Color,
) -> Result<(Vec<u8>, RenderStats)> {
    let t0 = Instant::now();
    let w = width.clamp(1, 4096) as i32;
    let h = height.clamp(1, 4096) as i32;
    let page = doc
        .get_node(&page_guid)
        .ok_or_else(|| PonteError::NodeNotFound(page_guid.to_string()))?;

    let mut surface = surfaces::raster_n32_premul((w, h))
        .ok_or_else(|| PonteError::Unsupported("Failed to allocate viewport surface".into()))?;
    let canvas = surface.canvas();
    canvas.clear(to_sk_color(background, 1.0));
    canvas.translate((camera.pan_x, camera.pan_y));
    canvas.scale((camera.zoom, camera.zoom));

    let (vx0, vy0) = camera.screen_to_world(0.0, 0.0);
    let (vx1, vy1) = camera.screen_to_world(w as f32, h as f32);
    let view_rect = SkRect::from_ltrb(vx0, vy0, vx1, vy1);

    let mut glyph_cache = GlyphPathCache::default();
    let before_imgs = image_cache.decoded_count;
    let mut ctx = DrawCtx {
        doc,
        archive: archive.take(),
        image_cache,
        glyph_cache: &mut glyph_cache,
        nodes_drawn: 0,
    };
    let empty_ov = InstanceOverrideMap::default();
    let empty_props = ComponentPropMap::new();
    for cg in &page.children {
        if let Some(child) = doc.get_node(cg) {
            let b = child.abs_bounds;
            let nr = SkRect::from_xywh(b.x, b.y, b.width.max(1.0), b.height.max(1.0));
            if !SkRect::intersects(&nr, view_rect) {
                continue;
            }
            draw_node_recursive(
                canvas,
                &mut ctx,
                child,
                &[],
                &[],
                &empty_ov,
                &empty_props,
                false,
                false,
                0,
            );
        }
    }

    let info = ImageInfo::new(
        (w, h),
        ColorType::RGBA8888,
        skia_safe::AlphaType::Unpremul,
        None,
    );
    let row_bytes = (w as usize) * 4;
    let mut pixels = vec![0u8; row_bytes * (h as usize)];
    let _ = surface.read_pixels(&info, &mut pixels, row_bytes, (0, 0));

    Ok((
        pixels,
        RenderStats {
            width: w as u32,
            height: h as u32,
            draw_ms: t0.elapsed().as_millis() as u64,
            nodes_drawn: ctx.nodes_drawn,
            images_decoded: ctx.image_cache.decoded_count.saturating_sub(before_imgs),
        },
    ))
}

/// Top-most hit test in reverse paint order (`deep = false` selects top-level frame on the page).
pub fn hit_test(
    doc: &FigDocument,
    page_guid: Guid,
    world_x: f32,
    world_y: f32,
    deep: bool,
) -> Option<Guid> {
    let page = doc.get_node(&page_guid)?;
    if !deep {
        for cg in page.children.iter().rev() {
            if let Some(child) = doc.get_node(cg)
                && child.visible
                && point_in_rect(world_x, world_y, child.abs_bounds)
            {
                return Some(child.guid);
            }
        }
        return None;
    }
    hit_test_deep(doc, page, world_x, world_y, Matrix2D::identity())
}

fn hit_test_deep(
    doc: &FigDocument,
    node: &DesignNode,
    wx: f32,
    wy: f32,
    _parent_xf: Matrix2D,
) -> Option<Guid> {
    for cg in node.children.iter().rev() {
        let Some(child) = doc.get_node(cg) else {
            continue;
        };
        if !child.visible {
            continue;
        }
        if point_in_rect(wx, wy, child.abs_bounds) {
            if let Some(inner) = hit_test_deep(doc, child, wx, wy, child.transform) {
                return Some(inner);
            }
            return Some(child.guid);
        }
    }
    None
}

fn point_in_rect(x: f32, y: f32, r: Rect) -> bool {
    x >= r.x && x <= r.right() && y >= r.y && y <= r.bottom()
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
        let (png, stats) = render_node_to_png(
            &doc,
            None,
            &mut cache,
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
        let (rgba, _stats) = render_viewport_rgba(
            &doc,
            None,
            &mut cache,
            page_id,
            Camera2D::default(),
            100,
            100,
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
        let (rgba, _stats) = render_viewport_rgba(
            &doc,
            None,
            &mut cache,
            page_id,
            Camera2D::default(),
            80,
            80,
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
        let (rgba, _stats) = render_viewport_rgba(
            &doc,
            None,
            &mut cache,
            page_id,
            Camera2D::default(),
            80,
            80,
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
}
