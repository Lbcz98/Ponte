use std::cell::RefCell;
use std::collections::HashMap;

use ponte_core::{DesignNode, GlyphRun, Paint as PontePaint, TextStyle};
use ponte_fig::{FigArchive, FigDocument};
use ponte_layout::{TextMeasurer, TextMetrics};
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

fn font_size(style: &TextStyle) -> f32 {
    style
        .font_size
        .filter(|fs| fs.is_finite())
        .unwrap_or(16.0)
        .max(1.0)
}

fn line_height(style: &TextStyle) -> f32 {
    style
        .resolved_line_height_px()
        .filter(|lh| lh.is_finite() && *lh > 0.0)
        .unwrap_or(font_size(style) * 1.25)
}

fn resolve_font(style: &TextStyle) -> Option<Font> {
    let family = style.font_family.as_deref().unwrap_or("sans-serif");
    let weight = style
        .font_weight
        .map(|w| i32::from(w).clamp(100, 900))
        .unwrap_or(400);
    let italic = style.font_style.as_deref().is_some_and(|s| {
        let lower = s.to_ascii_lowercase();
        lower.contains("italic") || lower.contains("oblique")
    });
    let typeface = FONT_CACHE.with(|cache| cache.borrow_mut().get(family, weight, italic))?;
    let mut font = Font::from_typeface(typeface, font_size(style));
    font.set_subpixel(true);
    Some(font)
}

struct TextLine<'t> {
    text: &'t str,
    width: f32,
}

/// Split text into lines, wrapping at spaces when `max_width` is given. Words wider than the limit
/// are kept whole, and spaces at a wrap point do not count towards the width.
fn break_lines<'t>(
    text: &'t str,
    font: &Font,
    style: &TextStyle,
    max_width: Option<f32>,
) -> Vec<TextLine<'t>> {
    let spacing = style.resolved_letter_spacing_px().unwrap_or(0.0);
    let measure = |s: &str| font.measure_str(s, None).0 + spacing * s.chars().count() as f32;
    let mut lines = Vec::new();
    for paragraph in text.split(['\n', '\u{2028}']) {
        let Some(limit) = max_width else {
            lines.push(TextLine {
                text: paragraph,
                width: measure(paragraph),
            });
            continue;
        };
        // Byte offsets of the current line and the running width up to the last word.
        let (mut start, mut end, mut width, mut offset) = (0, 0, 0.0f32, 0);
        for chunk in paragraph.split_inclusive(' ') {
            let word = chunk.trim_end_matches(' ');
            let word_width = measure(word);
            let gap = measure(&paragraph[end..offset]);
            if end > start && !word.is_empty() && width + gap + word_width > limit + 0.01 {
                lines.push(TextLine {
                    text: &paragraph[start..end],
                    width,
                });
                (start, width) = (offset, word_width);
                end = offset + word.len();
            } else if !word.is_empty() {
                width += gap + word_width;
                end = offset + word.len();
            }
            offset += chunk.len();
        }
        lines.push(TextLine {
            text: &paragraph[start..end],
            width,
        });
    }
    lines
}

/// Measures text exactly the way [`draw_text_node`] lays out text without stored glyphs.
#[derive(Debug, Default, Clone, Copy)]
pub struct SkiaTextMeasurer;

impl TextMeasurer for SkiaTextMeasurer {
    fn measure(&mut self, text: &str, style: &TextStyle, max_width: Option<f32>) -> TextMetrics {
        let Some(font) = resolve_font(style) else {
            // No fonts at all: the renderer draws nothing, so an empty box is consistent.
            return TextMetrics {
                width: 0.0,
                height: line_height(style),
                baseline: font_size(style),
            };
        };
        let lines = break_lines(text, &font, style, max_width);
        TextMetrics {
            width: lines.iter().map(|l| l.width).fold(0.0, f32::max),
            height: line_height(style) * lines.len() as f32,
            baseline: font_size(style),
        }
    }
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
    let default_style = TextStyle::default();
    let style = node.text_style.as_ref().unwrap_or(&default_style);
    let Some(font) = resolve_font(style) else {
        return (paint_failures, glyph_failures);
    };
    // Only text known to have a fixed width wraps; auto-width text never does.
    let wrap_at = matches!(style.auto_resize.as_deref(), Some("HEIGHT" | "NONE")).then_some(w);
    let line_h = line_height(style);
    let mut y = font_size(style);
    for line in break_lines(text_str, &font, style, wrap_at) {
        canvas.draw_str(line.text, (0.0, y), &font, &paint);
        y += line_h;
        if h > 0.0 && y > h + line_h {
            break;
        }
    }
    (paint_failures, glyph_failures)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style() -> TextStyle {
        TextStyle {
            font_size: Some(20.0),
            line_height_px: Some(30.0),
            ..TextStyle::default()
        }
    }

    #[test]
    fn measuring_wraps_at_spaces_and_counts_lines() {
        let mut m = SkiaTextMeasurer;
        let natural = m.measure("wide words wrap", &style(), None);
        assert!(natural.width > 0.0, "the test host needs at least one font");
        assert_eq!(natural.height, 30.0);
        assert_eq!(natural.baseline, 20.0);

        let exact = m.measure("wide words wrap", &style(), Some(natural.width + 0.5));
        assert_eq!(exact.height, 30.0);
        let two = m.measure("wide words wrap", &style(), Some(natural.width * 0.8));
        assert_eq!(two.height, 60.0);
        assert!(two.width <= natural.width * 0.8);

        let words = m.measure("wide words wrap", &style(), Some(0.0));
        assert_eq!(words.height, 90.0);
        let longest = ["wide", "words", "wrap"]
            .map(|w| m.measure(w, &style(), None).width)
            .into_iter()
            .fold(0.0, f32::max);
        assert!((words.width - longest).abs() < 0.01);
        assert_eq!(m.measure("a\n\nb", &style(), None).height, 90.0);
        assert_eq!(m.measure("", &style(), None).height, 30.0);
    }

    #[test]
    fn letter_spacing_widens_text() {
        let mut m = SkiaTextMeasurer;
        let mut spaced = style();
        spaced.letter_spacing = Some(2.0);
        let delta = m.measure("abcd", &spaced, None).width - m.measure("abcd", &style(), None).width;
        assert!((delta - 8.0).abs() < 0.01);
    }
}
