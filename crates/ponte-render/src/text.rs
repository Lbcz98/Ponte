use std::collections::HashMap;

use ponte_core::{DesignNode, GlyphRun, Paint as PontePaint};
use ponte_fig::{FigArchive, FigDocument};
use skia_safe::{Canvas, Color, Font, FontMgr, FontStyle, Paint, PaintStyle, Path};

use crate::image_cache::ImageCache;
use crate::paint::{build_sk_paint, to_sk_color};
use crate::path::commands_blob_to_path;

/// Cache decoded glyph outline paths across draws to keep frames fast.
#[derive(Default)]
pub struct GlyphPathCache {
    map: HashMap<u32, Option<Path>>,
}

impl GlyphPathCache {
    pub fn get_or_decode(&mut self, doc: &FigDocument, blob_index: u32) -> Option<&Path> {
        let entry = self.map.entry(blob_index).or_insert_with(|| {
            doc.blobs
                .get(blob_index as usize)
                .and_then(|b| commands_blob_to_path(b))
        });
        entry.as_ref()
    }
}

/// Draw a TEXT node using pre-shaped Figma glyph outlines when available (0 px font drift!),
/// falling back to system font rendering if text was edited or glyphs are absent.
#[allow(clippy::too_many_arguments)]
pub fn draw_text_node(
    canvas: &Canvas,
    doc: &FigDocument,
    node: &DesignNode,
    w: f32,
    h: f32,
    fills: &[PontePaint],
    text: Option<&str>,
    glyphs: &[GlyphRun],
    glyph_cache: &mut GlyphPathCache,
    image_cache: &mut ImageCache,
    archive: &mut Option<&mut FigArchive>,
) {
    let mut paint = fills
        .iter()
        .find_map(|p| build_sk_paint(p, w, h, image_cache, archive.as_deref_mut(), false, 0.0))
        .unwrap_or_else(|| {
            let mut p = Paint::default();
            p.set_anti_alias(true);
            p.set_style(PaintStyle::Fill);
            p.set_color(to_sk_color(ponte_core::Color::new(1.0, 1.0, 1.0, 1.0), 1.0));
            p
        });
    paint.set_anti_alias(true);

    if !glyphs.is_empty() {
        for g in glyphs {
            if let Some(path) = glyph_cache.get_or_decode(doc, g.blob_index) {
                canvas.save();
                canvas.translate((g.x, g.y));
                if g.rotation.abs() > 1e-4 {
                    canvas.rotate(g.rotation.to_degrees(), None);
                }
                // Figma glyph blobs are Y-up in em space; flip Y for Skia canvas Y-down.
                let fs = g.font_size.max(0.5);
                canvas.scale((fs, -fs));
                canvas.draw_path(path, &paint);
                canvas.restore();
            }
        }
        return;
    }

    let Some(text_str) = text else {
        return;
    };
    if text_str.is_empty() {
        return;
    }
    let ts = node.text_style.as_ref();
    let font_size = ts.and_then(|t| t.font_size).unwrap_or(16.0).max(1.0);
    let family = ts.and_then(|t| t.font_family.as_deref()).unwrap_or("sans-serif");
    let mgr = FontMgr::new();
    let tf = mgr
        .match_family_style(family, FontStyle::normal())
        .or_else(|| mgr.match_family_style("", FontStyle::normal()))
        .or_else(|| mgr.legacy_make_typeface(None, FontStyle::normal()));
    let Some(typeface) = tf else {
        return;
    };
    let font = Font::from_typeface(typeface, font_size);
    let line_h = ts
        .and_then(|t| t.line_height_px)
        .filter(|&lh| lh > 0.0)
        .unwrap_or(font_size * 1.25);

    if paint.color() == Color::TRANSPARENT {
        paint.set_color(Color::WHITE);
    }

    let mut y = font_size;
    for line in text_str.lines() {
        canvas.draw_str(line, (0.0, y), &font, &paint);
        y += line_h;
        if h > 0.0 && y > h + line_h {
            break;
        }
    }
}
