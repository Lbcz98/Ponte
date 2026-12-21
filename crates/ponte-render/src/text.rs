use std::cell::RefCell;
use std::collections::HashMap;

use ponte_core::{DesignNode, GlyphRun, Paint as PontePaint};
use ponte_fig::{FigArchive, FigDocument};
use skia_safe::font_style::{Slant, Weight, Width};
use skia_safe::{Canvas, Font, FontMgr, FontStyle, Path, Typeface};

use crate::image_cache::ImageCache;
use crate::paint::build_sk_paint;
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

struct FontCache {
    mgr: FontMgr,
    typefaces: HashMap<(String, i32, bool), Option<Typeface>>,
}

impl FontCache {
    fn new() -> Self {
        Self {
            mgr: FontMgr::new(),
            typefaces: HashMap::new(),
        }
    }

    fn get(&mut self, family: &str, weight: i32, italic: bool) -> Option<Typeface> {
        let key = (family.to_string(), weight, italic);
        if let Some(cached) = self.typefaces.get(&key) {
            return cached.clone();
        }
        let slant = if italic { Slant::Italic } else { Slant::Upright };
        let style = FontStyle::new(Weight::from(weight), Width::NORMAL, slant);
        let tf = self
            .mgr
            .match_family_style(family, style)
            .or_else(|| self.mgr.match_family_style("", style))
            .or_else(|| self.mgr.legacy_make_typeface(None, style));
        self.typefaces.insert(key, tf.clone());
        tf
    }
}

thread_local! {
    static FONT_CACHE: RefCell<FontCache> = RefCell::new(FontCache::new());
}

fn is_paint_visible(p: &PontePaint) -> bool {
    match p {
        PontePaint::Solid { visible, .. }
        | PontePaint::GradientLinear { visible, .. }
        | PontePaint::GradientRadial { visible, .. }
        | PontePaint::GradientAngular { visible, .. }
        | PontePaint::Image { visible, .. }
        | PontePaint::Video { visible, .. } => *visible,
        PontePaint::Other { .. } => false,
    }
}

/// Draw a TEXT node using pre-shaped Figma glyph outlines when available (0 px font drift!),
/// falling back to system font rendering if text was edited or glyphs are absent.
/// Returns `(paint_failures, glyph_failures)`.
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
) -> (usize, usize) {
    let mut paint_failures = 0usize;
    let mut glyph_failures = 0usize;
    let Some(mut paint) = fills
        .iter()
        .find_map(|p| build_sk_paint(p, w, h, image_cache, archive.as_deref_mut(), false, 0.0))
    else {
        if fills.iter().any(is_paint_visible) {
            paint_failures += 1;
        }
        return (paint_failures, glyph_failures);
    };
    paint.set_anti_alias(true);

    if !glyphs.is_empty() {
        for g in glyphs {
            if let Some(path) = glyph_cache.get_or_decode(doc, g.blob_index) {
                let fs = g.font_size.max(0.5);
                let mut m = skia_safe::Matrix::translate((g.x, g.y));
                if g.rotation.abs() > 1e-4 {
                    m.pre_rotate(g.rotation.to_degrees(), None);
                }
                // Figma glyph blobs are Y-up in em space; transform path so node-space shaders stay intact.
                m.pre_scale((fs, -fs), None);
                let transformed = path.make_transform(&m);
                canvas.draw_path(&transformed, &paint);
            } else {
                glyph_failures += 1;
            }
        }
        return (paint_failures, glyph_failures);
    }

    let Some(text_str) = text else {
        return (paint_failures, glyph_failures);
    };
    if text_str.is_empty() {
        return (paint_failures, glyph_failures);
    }
    let ts = node.text_style.as_ref();
    let font_size = ts
        .and_then(|t| t.font_size)
        .filter(|fs| fs.is_finite())
        .unwrap_or(16.0)
        .max(1.0);
    let family = ts.and_then(|t| t.font_family.as_deref()).unwrap_or("sans-serif");
    let weight = ts
        .and_then(|t| t.font_weight)
        .map(|w| i32::from(w).clamp(100, 900))
        .unwrap_or(400);
    let italic = ts
        .and_then(|t| t.font_style.as_deref())
        .map(|s| {
            let lower = s.to_ascii_lowercase();
            lower.contains("italic") || lower.contains("oblique")
        })
        .unwrap_or(false);
    let typeface = FONT_CACHE.with(|cache| cache.borrow_mut().get(family, weight, italic));
    let Some(typeface) = typeface else {
        return (paint_failures, glyph_failures);
    };
    let font = Font::from_typeface(typeface, font_size);
    let line_h = ts
        .and_then(|t| t.resolved_line_height_px())
        .filter(|lh| lh.is_finite() && *lh > 0.0)
        .unwrap_or(font_size * 1.25);

    let mut y = font_size;
    for line in text_str.lines() {
        canvas.draw_str(line, (0.0, y), &font, &paint);
        y += line_h;
        if h > 0.0 && y > h + line_h {
            break;
        }
    }
    (paint_failures, glyph_failures)
}
