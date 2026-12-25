use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

use ponte_core::{DesignNode, GlyphRun, Paint as PontePaint, TextStyle};
use ponte_fig::{FigArchive, FigDocument};
use ponte_layout::{TextMeasurer, TextMetrics};
use skia_safe::font_style::{Slant, Weight, Width};
use skia_safe::{Canvas, Font, FontHinting, FontMgr, FontStyle, Path, Rect, Shaper, Typeface};

use crate::image_cache::ImageCache;
use crate::paint::build_sk_paint;
use crate::path::commands_blob_to_path;
use crate::shape::Shaped;

/// Cache decoded glyph outline paths across draws to keep frames fast.
#[derive(Default)]
pub struct GlyphPathCache {
    /// The blob each path was decoded from: one cache serves every open document,
    /// and blob indices repeat between them.
    map: HashMap<u32, (Vec<u8>, Option<Path>)>,
}

impl GlyphPathCache {
    pub fn get_or_decode(&mut self, doc: &FigDocument, blob_index: u32) -> Option<&Path> {
        let blob = doc.blobs.get(blob_index as usize)?;
        let entry = self
            .map
            .entry(blob_index)
            .or_insert_with(|| (blob.clone(), commands_blob_to_path(blob)));
        if entry.0 != *blob {
            *entry = (blob.clone(), commands_blob_to_path(blob));
        }
        entry.1.as_ref()
    }
}

struct FontCache {
    mgr: FontMgr,
    shaper: Shaper,
    typefaces: HashMap<(String, i32, bool), Option<Typeface>>,
    installed: HashMap<String, bool>,
}

impl FontCache {
    fn new() -> Self {
        let mgr = FontMgr::new();
        // Lines are broken here, the way Figma does it, not by the shaper.
        let shaper = skia_safe::shapers::hb::shape_dont_wrap_or_reorder(mgr.clone())
            .unwrap_or_else(|| Shaper::new(mgr.clone()));
        Self {
            mgr,
            shaper,
            typefaces: HashMap::new(),
            installed: HashMap::new(),
        }
    }

    fn is_installed(&mut self, family: &str) -> bool {
        if let Some(&known) = self.installed.get(family) {
            return known;
        }
        let found = self.mgr.match_family(family).count() > 0;
        self.installed.insert(family.to_string(), found);
        found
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

/// The size `node`'s text needs at `width`, for layout checks. `None` without its font: another
/// one would report text that fits in the real one.
pub fn text_fit(node: &DesignNode, width: f32) -> Option<TextMetrics> {
    let (text, style) = (node.text.as_deref()?, node.text_style.as_ref()?);
    if !font_installed(style) {
        return None;
    }
    // Figma and Skia round glyph widths differently.
    let mut needed = SkiaTextMeasurer.measure(text, style, Some(width + 1.0));
    if needed.width <= width + 1.0 {
        needed.width = needed.width.min(width);
    }
    Some(needed)
}

/// Whether this machine has the font family of `style`, rather than a stand-in for it.
pub fn font_installed(style: &TextStyle) -> bool {
    style.font_family.as_deref().is_some_and(|family| {
        FONT_CACHE.with(|cache| cache.borrow_mut().is_installed(family))
    })
}

fn font_size(style: &TextStyle) -> f32 {
    style
        .font_size
        .filter(|fs| fs.is_finite())
        .unwrap_or(16.0)
        .max(1.0)
}

/// The distance between baselines. Automatic line heights come from the font, in whole pixels as
/// in Figma and browsers.
fn line_height(style: &TextStyle, font: &Font) -> f32 {
    style
        .resolved_line_height_px()
        .filter(|lh| lh.is_finite() && *lh > 0.0)
        .unwrap_or_else(|| {
            let (_, m) = font.metrics();
            (m.descent - m.ascent + m.leading).round().max(1.0)
        })
}

/// Distance from the top of a line to its baseline. What the line height leaves over is above and
/// below the letters in equal parts, as in Figma and browsers.
fn baseline(style: &TextStyle, font: &Font) -> f32 {
    let (_, m) = font.metrics();
    (line_height(style, font) - (m.descent - m.ascent)) * 0.5 - m.ascent
}

fn resolve_font(style: &TextStyle) -> Option<Font> {
    let family = style.font_family.as_deref().unwrap_or("sans-serif");
    let weight = style
        .font_weight
        .map(|w| i32::from(w).clamp(100, 900))
        .unwrap_or(400);
    let typeface = FONT_CACHE.with(|cache| cache.borrow_mut().get(family, weight, style.is_italic()))?;
    let mut font = Font::from_typeface(typeface, font_size(style));
    font.set_subpixel(true);
    // Strokes and stored outlines are drawn exactly where they are, and letters have to fit them.
    font.set_baseline_snap(false);
    // Figma does not snap letters to the pixel grid, so their widths grow evenly with the size.
    font.set_hinting(FontHinting::None);
    font.set_linear_metrics(true);
    Some(font)
}

/// Text split into lines. Every line is a byte range of a paragraph.
struct TextLines {
    paragraphs: Vec<Shaped>,
    lines: Vec<TextLine>,
}

struct TextLine {
    paragraph: usize,
    range: Range<usize>,
    width: f32,
}

/// Split text into lines, wrapping at spaces when `max_width` is given. Words wider than the limit
/// are kept whole, and spaces at a wrap point do not count towards the width. Text that needs more
/// than `max_lines` ends in an ellipsis.
fn break_lines(
    text: &str,
    font: &Font,
    style: &TextStyle,
    max_width: Option<f32>,
    max_lines: Option<usize>,
) -> TextLines {
    let spacing = style.resolved_letter_spacing_px().unwrap_or(0.0);
    let mut out = TextLines {
        paragraphs: Vec::new(),
        lines: Vec::new(),
    };
    for text in text.split(['\n', '\u{2028}']) {
        let shaped = FONT_CACHE.with(|c| Shaped::new(text, font, spacing, &c.borrow().shaper));
        let paragraph = out.paragraphs.len();
        let mut push = |range: Range<usize>| {
            out.lines.push(TextLine {
                paragraph,
                width: shaped.width(range.clone()),
                range,
            });
        };
        if let Some(limit) = max_width {
            // Byte offsets of the current line, up to the end of its last word.
            let (mut start, mut end, mut offset) = (0, 0, 0);
            for chunk in text.split_inclusive(' ') {
                let word = chunk.trim_end_matches(' ');
                let word_end = offset + word.len();
                if !word.is_empty() {
                    if end > start && shaped.width(start..word_end) > limit + 0.01 {
                        push(start..end);
                        start = offset;
                    }
                    end = word_end;
                }
                offset += chunk.len();
            }
            push(start..end);
        } else {
            push(0..text.len());
        }
        out.paragraphs.push(shaped);
    }
    if let Some(n) = max_lines.filter(|n| *n > 0) {
        out.truncate(n, text, max_width.unwrap_or(f32::INFINITY), &|t| {
            FONT_CACHE.with(|c| Shaped::new(t, font, spacing, &c.borrow().shaper))
        });
    }
    out
}

impl TextLines {
    /// Keep `n` lines, and end the last one in an ellipsis if anything was cut off.
    fn truncate(&mut self, n: usize, text: &str, limit: f32, shape: &dyn Fn(&str) -> Shaped) {
        let cut = self.lines.len() > n;
        let Some(last) = self.lines.get_mut(n - 1) else {
            return;
        };
        if !cut && last.width <= limit + 0.01 {
            return;
        }
        let Some(source) = text.split(['\n', '\u{2028}']).nth(last.paragraph) else {
            return;
        };
        let ellipsis = shape("\u{2026}");
        let room = limit - ellipsis.width(0..'\u{2026}'.len_utf8());
        let shaped = &self.paragraphs[last.paragraph];
        let end = shaped.fitting(last.range.start..source.len(), room);
        let shown = format!("{}\u{2026}", source[last.range.start..end].trim_end());
        let shaped = shape(&shown);
        *last = TextLine {
            paragraph: self.paragraphs.len(),
            range: 0..shown.len(),
            width: shaped.width(0..shown.len()),
        };
        self.paragraphs.push(shaped);
        self.lines.truncate(n);
    }
}

/// Text without stored glyphs, laid out in a layer's box.
struct TextBox<'a> {
    text: &'a str,
    font: &'a Font,
    style: &'a TextStyle,
    size: (f32, f32),
}

impl TextBox<'_> {
    fn draw(&self, canvas: &Canvas, paint: &skia_safe::Paint) {
        self.each_line(|shaped, range, origin| shaped.draw(canvas, range, origin, paint));
    }

    /// Calls `line` with each line's text and the point where its baseline starts.
    fn each_line(&self, mut line_at: impl FnMut(&Shaped, Range<usize>, (f32, f32))) {
        let Self {
            text,
            font,
            style,
            size: (w, h),
        } = *self;
        // Only text known to have a fixed width wraps; auto-width text never does.
        let wrap_at = matches!(style.auto_resize.as_deref(), Some("HEIGHT" | "NONE")).then_some(w);
        let line_h = line_height(style, font);
        let TextLines { paragraphs, lines } = break_lines(text, font, style, wrap_at, style.line_limit(h, line_h));
        let free_height = (h - line_h * lines.len() as f32).max(0.0);
        let mut y = baseline(style, font)
            + match style.align_vertical.as_deref() {
                Some("CENTER") => free_height * 0.5,
                Some("BOTTOM") => free_height,
                _ => 0.0,
            };
        for line in lines {
            let x = match style.align_horizontal.as_deref() {
                Some("CENTER") => (w - line.width) * 0.5,
                Some("RIGHT") => w - line.width,
                _ => 0.0,
            };
            line_at(&paragraphs[line.paragraph], line.range, (x, y));
            y += line_h;
            if h > 0.0 && y > h + line_h {
                break;
            }
        }
    }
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
                height: style.resolved_line_height_px().unwrap_or(font_size(style) * 1.2),
                baseline: font_size(style),
            };
        };
        // How high a fixed box is does not change how much room its text needs.
        let line_h = line_height(style, &font);
        let max_lines = style.line_limit(f32::INFINITY, line_h);
        let lines = break_lines(text, &font, style, max_width, max_lines).lines;
        TextMetrics {
            width: lines.iter().map(|l| l.width).fold(0.0, f32::max),
            height: line_h * lines.len() as f32,
            baseline: baseline(style, &font),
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
        | PontePaint::Video { visible, .. }
        | PontePaint::Shader { visible, .. } => *visible,
        PontePaint::Other { .. } => false,
    }
}

/// Where a stored glyph goes in node space.
fn glyph_matrix(g: &GlyphRun) -> skia_safe::Matrix {
    let fs = g.font_size.max(0.5);
    let mut m = skia_safe::Matrix::translate((g.x, g.y));
    if g.rotation.abs() > 1e-4 {
        m.pre_rotate(g.rotation.to_degrees(), None);
    }
    // Figma glyph blobs are Y-up in em space; transform path so node-space shaders stay intact.
    m.pre_scale((fs, -fs), None);
    m
}

/// A stored glyph's outline in node space.
fn glyph_path(doc: &FigDocument, g: &GlyphRun, cache: &mut GlyphPathCache) -> Option<Path> {
    let path = cache.get_or_decode(doc, g.blob_index)?;
    Some(path.make_transform(&glyph_matrix(g)))
}

/// Whether the file has a glyph without a shape, such as a space.
fn is_blank(doc: &FigDocument, g: &GlyphRun) -> bool {
    doc.blobs.get(g.blob_index as usize).is_some_and(|blob| blob.iter().all(|op| *op == 0))
}

/// The letter shapes of a TEXT layer, for use as a mask or to stroke them, and the number of letters
/// without a shape.
pub(crate) fn text_outlines(
    doc: &FigDocument,
    node: &DesignNode,
    size: (f32, f32),
    text: Option<&str>,
    glyphs: &[GlyphRun],
    cache: &mut GlyphPathCache,
) -> (Vec<Path>, usize) {
    if !glyphs.is_empty() {
        let mut missing = 0;
        let mut shape = |g| {
            let path = glyph_path(doc, g, cache);
            missing += usize::from(path.is_none() && !is_blank(doc, g));
            path
        };
        return (glyphs.iter().filter_map(&mut shape).collect(), missing);
    }
    let default_style = TextStyle::default();
    let style = node.text_style.as_ref().unwrap_or(&default_style);
    let (Some(text), Some(font)) = (text, resolve_font(style)) else {
        return (Vec::new(), 0);
    };
    let (mut paths, mut missing) = (Vec::new(), 0);
    let text_box = TextBox {
        text,
        font: &font,
        style,
        size,
    };
    text_box.each_line(|shaped, range, origin| missing += shaped.outlines(range, origin, &mut paths));
    (paths, missing)
}

/// Draw the fills of a TEXT node, the last one on top, using pre-shaped Figma glyph outlines when
/// available (0 px font drift!), falling back to system font rendering if text was edited or glyphs
/// are absent.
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
    let mut paints = Vec::with_capacity(fills.len());
    for fill in fills {
        if let Some(paint) = build_sk_paint(fill, w, h, image_cache, archive.as_deref_mut(), false, 0.0, canvas) {
            paints.push(paint);
        } else if is_paint_visible(fill) {
            paint_failures += 1;
        }
    }
    if paints.is_empty() {
        return (paint_failures, glyph_failures);
    }

    if !glyphs.is_empty() {
        let (letters, missing) = text_outlines(doc, node, (w, h), text, glyphs, glyph_cache);
        glyph_failures += missing;
        for paint in &paints {
            for letter in &letters {
                canvas.draw_path(letter, paint);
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
    let text_box = TextBox {
        text: text_str,
        font: &font,
        style,
        size: (w, h),
    };
    for paint in &paints {
        text_box.draw(canvas, paint);
    }
    (paint_failures, glyph_failures)
}

/// Calls `found` with the area of every letter that [`draw_text_node`] draws.
pub(crate) fn text_bounds(
    doc: &FigDocument,
    node: &DesignNode,
    size: (f32, f32),
    text: Option<&str>,
    glyphs: &[GlyphRun],
    cache: &mut GlyphPathCache,
    mut found: impl FnMut(Rect),
) {
    for g in glyphs {
        if let Some(path) = cache.get_or_decode(doc, g.blob_index) {
            found(glyph_matrix(g).map_rect(path.bounds()).0);
        }
    }
    let default_style = TextStyle::default();
    let style = node.text_style.as_ref().unwrap_or(&default_style);
    if let Some(text) = text.filter(|text| glyphs.is_empty() && !text.is_empty())
        && let Some(font) = resolve_font(style)
    {
        let text_box = TextBox { text, font: &font, style, size };
        text_box.each_line(|shaped, range, origin| shaped.glyph_bounds(range, origin, &mut found));
    }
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
    fn letters_are_in_the_middle_of_their_line() {
        let baseline = |line_height: f32| {
            let style = TextStyle { line_height_px: Some(line_height), ..style() };
            SkiaTextMeasurer.measure("a\nb", &style, None).baseline
        };
        let (_, metrics) = resolve_font(&style()).unwrap().metrics();
        let above = |line_height: f32| baseline(line_height) + metrics.ascent;
        let below = |line_height: f32| line_height - baseline(line_height) - metrics.descent;
        for line_height in [12.0, 30.0, 50.0] {
            assert!((above(line_height) - below(line_height)).abs() < 0.01, "{line_height}");
        }
        assert!((baseline(50.0) - baseline(30.0) - 10.0).abs() < 0.01);
    }

    #[test]
    fn automatic_line_heights_come_from_the_font() {
        let mut auto = style();
        auto.line_height_px = Some(100.0);
        auto.line_height_unit = Some("PERCENT".into());
        let (_, metrics) = resolve_font(&auto).unwrap().metrics();
        let natural = metrics.descent - metrics.ascent + metrics.leading;
        let height = SkiaTextMeasurer.measure("a\nb", &auto, None).height;
        assert!((height - 2.0 * natural).abs() <= 1.0, "{height} {natural}");
        assert_eq!(height.fract(), 0.0);
    }

    #[test]
    fn only_real_families_count_as_installed() {
        let mut named = style();
        assert!(!font_installed(&named), "no family is named");
        named.font_family = Some("Ponte Test Family That Does Not Exist".into());
        assert!(!font_installed(&named));
        let real = FontMgr::new().family_names().next();
        named.font_family = Some(real.expect("the test host needs at least one font"));
        // The second answer comes from the cache.
        assert!(font_installed(&named) && font_installed(&named));
    }

    #[test]
    fn letter_spacing_widens_text() {
        let mut m = SkiaTextMeasurer;
        let mut spaced = style();
        spaced.letter_spacing = Some(2.0);
        let delta = m.measure("abcd", &spaced, None).width - m.measure("abcd", &style(), None).width;
        // Between the four letters, not after the last one.
        assert!((delta - 6.0).abs() < 0.01, "{delta}");
    }

    #[test]
    fn long_text_ends_in_an_ellipsis() {
        let mut m = SkiaTextMeasurer;
        let text = "wide words wrap again and again";
        let mut one = style();
        one.truncate = true;
        one.max_lines = Some(1);
        let natural = m.measure(text, &style(), None).width;
        let cut = m.measure(text, &one, Some(100.0));
        assert_eq!(cut.height, 30.0);
        assert!(cut.width > 60.0 && cut.width <= 100.0, "{cut:?}");
        assert_eq!(m.measure(text, &one, Some(natural + 1.0)).width, natural);
        one.max_lines = Some(2);
        assert_eq!(m.measure(text, &one, Some(100.0)).height, 60.0);

        // One long word, and a second paragraph that is not shown.
        one.max_lines = Some(1);
        assert!(m.measure("unbreakableword", &one, Some(60.0)).width <= 60.0);
        let ellipsis = m.measure("a\u{2026}", &style(), None).width;
        assert_eq!(m.measure("a\nb", &one, None).width, ellipsis);
        // Not even the ellipsis fits.
        assert_eq!(m.measure("\u{e9}t\u{e9}", &one, Some(0.0)).height, 30.0);

        // A fixed box decides by its height.
        one.max_lines = None;
        assert_eq!((one.line_limit(65.0, 30.0), one.line_limit(10.0, 30.0)), (Some(2), Some(1)));
        one.auto_resize = Some("HEIGHT".into());
        assert_eq!(one.line_limit(65.0, 30.0), None);
        one.truncate = false;
        one.max_lines = Some(1);
        assert_eq!(m.measure(text, &one, Some(100.0)).height, m.measure(text, &style(), Some(100.0)).height);
    }

    #[test]
    fn letter_pairs_are_kerned() {
        let mut m = SkiaTextMeasurer;
        let kerned = FontMgr::new().family_names().any(|family| {
            let mut named = style();
            named.font_family = Some(family);
            let mut width = |t: &str| m.measure(t, &named, None).width;
            width("AVAVAV") < 3.0 * width("A") + 3.0 * width("V") - 1.0
        });
        assert!(kerned, "the test host needs a font with kerning");
    }

    #[test]
    fn characters_outside_ascii_keep_their_place() {
        let mut m = SkiaTextMeasurer;
        // Accents take part in one letter, whether written as one character or two.
        let mut spaced = style();
        spaced.letter_spacing = Some(10.0);
        let one = m.measure("\u{e9}a", &spaced, None).width;
        let two = m.measure("e\u{301}a", &spaced, None).width;
        assert!((one - two).abs() < 5.0, "{one} {two}");
        // Wrapping never splits a character, and empty text is fine.
        let wrapped = m.measure("\u{e9}t\u{e9} \u{4f60}\u{597d} \u{1f600}", &style(), Some(0.0));
        assert_eq!(wrapped.height, 90.0);
        assert_eq!(m.measure("  ", &style(), Some(0.0)).height, 30.0);
    }

    #[test]
    fn long_runs_of_spaces_wrap_quickly() {
        let text = format!("a{}b", " ".repeat(200_000));
        let start = std::time::Instant::now();
        let size = SkiaTextMeasurer.measure(&text, &style(), Some(100.0));
        assert_eq!(size.height, 60.0);
        assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    }

    /// The colours of a 60 x 40 picture that `draw` paints on black.
    fn picture(draw: impl FnOnce(&Canvas)) -> Vec<[u8; 4]> {
        let info = skia_safe::ImageInfo::new_n32_premul((60, 40), None);
        let mut surface = skia_safe::surfaces::raster(&info, None, None).unwrap();
        draw(surface.canvas().clear(skia_safe::Color::BLACK));
        let mut bytes = vec![0; 60 * 40 * 4];
        assert!(surface.read_pixels(&info, &mut bytes, 60 * 4, (0, 0)));
        bytes.as_chunks().0.to_vec()
    }

    /// Systems draw letters heavier than their shape, and only at some heights.
    #[test]
    fn edited_letters_have_the_shape_that_is_stroked() {
        let paint = skia_safe::Paint::new(skia_safe::Color4f::new(1.0, 1.0, 1.0, 1.0), None);
        for (size, tenth) in [10.0, 13.0, 16.0].into_iter().flat_map(|size| (0..10).map(move |tenth| (size, tenth))) {
            let style = TextStyle { font_size: Some(size), ..Default::default() };
            let font = resolve_font(&style).expect("the test host needs at least one font");
            let text_box = TextBox { text: "Hgo", font: &font, style: &style, size: (60.0, 40.0) };
            let at = |canvas: &Canvas| {
                canvas.translate((2.0, tenth as f32 / 10.0));
            };
            let letters = picture(|canvas| {
                at(canvas);
                text_box.draw(canvas, &paint);
            });
            let shapes = picture(|canvas| {
                at(canvas);
                text_box.each_line(|shaped, range, origin| {
                    let mut paths = Vec::new();
                    assert_eq!(shaped.outlines(range, origin, &mut paths), 0);
                    paths.iter().for_each(|path| {
                        canvas.draw_path(path, &paint);
                    });
                });
            });
            assert!(letters.iter().any(|p| p[0] > 200), "nothing was painted");
            assert!(letters == shapes, "{size} px at 0.{tenth}");
        }
    }

    /// They have no shape, so the system draws them. Every Mac has the first of these fonts.
    #[test]
    fn emoji_keep_their_colours() {
        let in_font = |family: &str| TextStyle {
            font_family: Some(family.into()),
            font_size: Some(20.0),
            ..Default::default()
        };
        let Some(style) = ["Apple Color Emoji", "Noto Color Emoji"].map(in_font).into_iter().find(font_installed) else {
            return;
        };
        let font = resolve_font(&style).unwrap();
        let text_box = TextBox { text: "\u{1f600}", font: &font, style: &style, size: (60.0, 40.0) };
        let drawn = picture(|canvas| text_box.draw(canvas, &skia_safe::Paint::default()));
        assert!(drawn.iter().any(|p| p[0].abs_diff(p[2]) > 60), "a face without its yellow");
    }

    /// Columns and rows `[left, right, top, bottom]` that text without glyphs paints in a
    /// 200 x 100 box.
    fn painted(style: &TextStyle) -> [i32; 4] {
        let info = skia_safe::ImageInfo::new_n32_premul((200, 100), None);
        let mut surface = skia_safe::surfaces::raster(&info, None, None).unwrap();
        let font = resolve_font(style).expect("the test host needs at least one font");
        let lines = TextBox {
            text: "HH",
            font: &font,
            style,
            size: (200.0, 100.0),
        };
        lines.draw(surface.canvas(), &skia_safe::Paint::default());
        let image = surface.image_snapshot();
        let pixmap = image.peek_pixels().unwrap();
        let mut found = [200, -1, 100, -1];
        for y in 0..100 {
            for x in 0..200 {
                if pixmap.get_color((x, y)).a() > 127 {
                    found = [found[0].min(x), found[1].max(x), found[2].min(y), found[3].max(y)];
                }
            }
        }
        assert!(found[1] >= 0, "nothing was painted");
        found
    }

    #[test]
    fn edited_text_keeps_alignment_and_letter_spacing() {
        let start = painted(&style());
        let mut centered = style();
        centered.align_horizontal = Some("CENTER".into());
        centered.align_vertical = Some("CENTER".into());
        let middle = painted(&centered);
        assert!((middle[0] + middle[1] - 199).abs() <= 3, "{middle:?}");
        assert_eq!(middle[2] - start[2], 35);

        let mut end = style();
        end.align_horizontal = Some("RIGHT".into());
        end.align_vertical = Some("BOTTOM".into());
        let end = painted(&end);
        assert!((199 - end[1] - start[0]).abs() <= 3, "{start:?} {end:?}");
        assert_eq!(end[2] - start[2], 70);

        let mut spaced = style();
        spaced.letter_spacing = Some(10.0);
        assert!((painted(&spaced)[1] - start[1] - 10).abs() <= 1);
    }
}
