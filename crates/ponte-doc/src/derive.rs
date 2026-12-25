//! Data the renderer uses that Figma precomputed for the original geometry: glyph outlines and
//! shape outlines. It is always derived from the original layer, never from an earlier edit, so
//! editing a value back restores exactly what Figma drew.

use ponte_core::{DesignNode, GeometryRef, GlyphRun, TextStyle};
use ponte_layout::{TextMeasurer, EPSILON};

pub(crate) fn same_size(a: &DesignNode, b: &DesignNode) -> bool {
    (a.width - b.width).abs() <= EPSILON && (a.height - b.height).abs() <= EPSILON
}

/// Whether two texts look the same, wherever their lines break.
pub(crate) fn same_style(a: &DesignNode, b: &DesignNode) -> bool {
    let style = |n: &DesignNode| TextStyle { auto_resize: None, ..n.text_style.clone().unwrap_or_default() };
    a.text_style == b.text_style || style(a) == style(b)
}

pub(crate) fn same_letters(a: &DesignNode, b: &DesignNode) -> bool {
    a.text == b.text && same_style(a, b)
}

/// Whether two texts take the same room at the same width.
pub(crate) fn same_room(a: &DesignNode, b: &DesignNode) -> bool {
    a.text == b.text && same_lines(a, b)
}

/// Whether the lines of two texts are as high and have their baseline in the same place. How the
/// texts are aligned does not matter.
pub(crate) fn same_lines(a: &DesignNode, b: &DesignNode) -> bool {
    let style = |n: &DesignNode| TextStyle {
        auto_resize: None,
        align_horizontal: None,
        align_vertical: None,
        ..n.text_style.clone().unwrap_or_default()
    };
    a.text_style == b.text_style || style(a) == style(b)
}

/// The baseline of the first line of a text at the top of its box. None if the first glyph is of a
/// later line, because nothing in the first one has an outline. A space has none, for example.
pub(crate) fn first_baseline(glyphs: &[GlyphRun], style: &TextStyle) -> Option<f32> {
    let first = glyphs.first()?;
    let line = glyphs.iter().take_while(|g| (g.y - first.y).abs() <= EPSILON);
    let largest = line.map(|g| g.font_size).fold(0.0, f32::max);
    let size = style.font_size.filter(|s| *s > 0.0).unwrap_or(16.0);
    let line_height = style.resolved_line_height_px().unwrap_or(size * 1.2);
    // A baseline is about a third of the font size below the middle of its line. This is halfway
    // between the first two of them, and further down for letters that are larger than the style.
    let limit = (line_height + size * 0.36) * (largest / size).max(1.0);
    (first.y < limit).then_some(first.y)
}

/// Whether the outline that Figma made of a stroke no longer fits it.
pub(crate) fn is_stroke_new(base: &DesignNode, node: &DesignNode) -> bool {
    (base.stroke_weight, &base.stroke_align) != (node.stroke_weight, &node.stroke_align)
}

/// Figma's glyphs for `node`, or none when the text has to be laid out again.
pub(crate) fn glyphs(
    base: &DesignNode,
    node: &DesignNode,
    measurer: &mut dyn TextMeasurer,
) -> Vec<GlyphRun> {
    if !same_letters(base, node) {
        return Vec::new();
    }
    if same_size(base, node) {
        return base.derived_glyphs.clone();
    }
    let Some(first) = base.derived_glyphs.first() else {
        return Vec::new();
    };
    let one_line = base.derived_glyphs.iter().all(|g| (g.y - first.y).abs() < 0.5);
    let default_style = TextStyle::default();
    let style = node.text_style.as_ref().unwrap_or(&default_style);
    let top = !matches!(style.align_vertical.as_deref(), Some("CENTER" | "BOTTOM"));
    let same_height = (base.height - node.height).abs() <= EPSILON;
    if !one_line || !(top || same_height) {
        return Vec::new();
    }
    if style.truncate {
        // Where the ellipsis goes depends on the width.
        let text = node.text.as_deref().unwrap_or("");
        let whole = TextStyle { truncate: false, ..style.clone() };
        if measurer.measure(text, &whole, None).width > base.width.min(node.width) + EPSILON {
            return Vec::new();
        }
    }
    if node.width < base.width {
        let text = node.text.as_deref().unwrap_or("");
        let natural = measurer.measure(text, style, None).height;
        if measurer.measure(text, style, Some(node.width)).height > natural + EPSILON {
            return Vec::new();
        }
    }
    let grown = node.width - base.width;
    let shift = match style.align_horizontal.as_deref() {
        Some("CENTER") => grown * 0.5,
        Some("RIGHT") => grown,
        Some("JUSTIFIED") | Some("LEFT") | None => 0.0,
        Some(_) => return Vec::new(),
    };
    let mut glyphs = base.derived_glyphs.clone();
    for g in &mut glyphs {
        g.x += shift;
    }
    glyphs
}

/// What to do with a shape's stored outline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Outline {
    Keep,
    /// The renderer can draw the shape from its size and corner radii.
    Redraw,
    Scale(f32, f32),
}

pub(crate) fn outline(base: &DesignNode, node: &DesignNode) -> Outline {
    let boxed = matches!(
        node.node_type.as_str(),
        "RECTANGLE" | "ROUNDED_RECTANGLE" | "FRAME" | "SYMBOL" | "INSTANCE" | "SECTION" | "GROUP"
    );
    if same_size(base, node) && (!boxed || base.corner_radii == node.corner_radii) {
        return Outline::Keep;
    }
    if boxed {
        return Outline::Redraw;
    }
    let ratio = |new: f32, old: f32| if old > 1e-3 { new / old } else { 1.0 };
    Outline::Scale(ratio(node.width, base.width), ratio(node.height, base.height))
}

/// Scale a `commandsBlob`. `None` if it is malformed.
pub(crate) fn scale_blob(blob: &[u8], sx: f32, sy: f32) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(blob.len());
    let mut rest = blob;
    while let Some((&op, tail)) = rest.split_first() {
        out.push(op);
        let points = match op {
            0 => 0,
            1 | 2 => 1,
            3 => 2,
            4 => 3,
            _ => return None,
        };
        let (coords, tail) = tail.split_at_checked(points * 8)?;
        for (i, c) in coords.as_chunks::<4>().0.iter().enumerate() {
            let v = f32::from_le_bytes(*c);
            let scaled = v * if i % 2 == 0 { sx } else { sy };
            out.extend_from_slice(&scaled.to_le_bytes());
        }
        rest = tail;
    }
    Some(out)
}

/// Where scaled copies of outlines live in the document's blob list, so that repeated resizes
/// reuse them.
#[derive(Debug, Default)]
pub(crate) struct ScaledBlobs {
    slots: std::collections::HashMap<(String, u32), u32>,
}

impl ScaledBlobs {
    /// Scaled copies of `refs`. `owner` tells apart the layers that share an outline.
    pub fn scale(
        &mut self,
        blobs: &mut Vec<Vec<u8>>,
        owner: &str,
        refs: &[GeometryRef],
        (sx, sy): (f32, f32),
    ) -> Vec<GeometryRef> {
        refs.iter()
            .map(|r| {
                let Some(scaled) = blobs
                    .get(r.blob_index as usize)
                    .and_then(|b| scale_blob(b, sx, sy))
                else {
                    return *r;
                };
                let slot = *self
                    .slots
                    .entry((owner.to_string(), r.blob_index))
                    .or_insert_with(|| {
                        blobs.push(Vec::new());
                        (blobs.len() - 1) as u32
                    });
                blobs[slot as usize] = scaled;
                GeometryRef {
                    blob_index: slot,
                    ..*r
                }
            })
            .collect()
    }
}
