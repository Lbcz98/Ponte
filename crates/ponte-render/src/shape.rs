//! One paragraph turned into positioned glyphs, with kerning and fallback fonts.

use std::ops::Range;

use skia_safe::shaper::run_handler::{Buffer, RunHandler, RunInfo};
use skia_safe::{Canvas, Font, GlyphId, Matrix, Paint, Path, Point, Rect, Shaper};

#[derive(Debug, Clone, Copy)]
struct Glyph {
    id: GlyphId,
    /// Byte offset in the paragraph of the characters this glyph stands for.
    cluster: usize,
    advance: f32,
    offset: Point,
    font: usize,
}

/// A shaped paragraph. Lines are byte ranges of it, so breaking it does not shape anything again.
pub(crate) struct Shaped {
    glyphs: Vec<Glyph>,
    fonts: Vec<Font>,
    /// Width and number of clusters before each byte offset.
    before: Vec<(f32, usize)>,
    letter_spacing: f32,
}

impl Shaped {
    pub fn new(text: &str, font: &Font, letter_spacing: f32, shaper: &Shaper) -> Self {
        let mut run = Collector::default();
        if !text.is_empty() {
            shaper.shape(text, font, true, f32::MAX, &mut run);
        }
        let mut before = vec![(0.0, 0); text.len() + 1];
        for g in &run.glyphs {
            if let Some(at) = before.get_mut(g.cluster + 1) {
                at.0 += g.advance;
                at.1 = 1;
            }
        }
        for i in 1..before.len() {
            before[i].0 += before[i - 1].0;
            before[i].1 += before[i - 1].1;
        }
        Self {
            glyphs: run.glyphs,
            fonts: run.fonts,
            before,
            letter_spacing,
        }
    }

    /// Width of part of the paragraph. Letter spacing goes between letters, not after the last.
    pub fn width(&self, range: Range<usize>) -> f32 {
        let (from, to) = (self.before[range.start], self.before[range.end]);
        to.0 - from.0 + self.letter_spacing * (to.1 - from.1).saturating_sub(1) as f32
    }

    /// End of the longest run of whole letters in `range` that is at most `limit` wide.
    pub fn fitting(&self, range: Range<usize>, limit: f32) -> usize {
        let starts_letter = |i: &usize| self.before[i + 1].1 > self.before[*i].1;
        std::iter::once(range.end)
            .chain((range.start + 1..range.end).rev().filter(starts_letter))
            .find(|end| self.width(range.start..*end) <= limit)
            .unwrap_or(range.start)
    }

    /// Positioned glyphs of part of the paragraph, grouped by font.
    fn placed(&self, range: Range<usize>, mut run_at: impl FnMut(&Font, &[GlyphId], &[Point])) {
        let glyphs: Vec<&Glyph> = self
            .glyphs
            .iter()
            .filter(|g| range.contains(&g.cluster))
            .collect();
        let mut x = 0.0;
        for run in glyphs.chunk_by(|a, b| a.font == b.font) {
            let mut points = Vec::with_capacity(run.len());
            for (i, g) in run.iter().enumerate() {
                points.push(Point::new(x + g.offset.x, g.offset.y));
                x += g.advance;
                if run.get(i + 1).is_none_or(|next| next.cluster != g.cluster) {
                    x += self.letter_spacing;
                }
            }
            let ids: Vec<GlyphId> = run.iter().map(|g| g.id).collect();
            run_at(&self.fonts[run[0].font], &ids, &points);
        }
    }

    /// The area that each glyph of part of the paragraph paints in.
    pub fn glyph_bounds(&self, range: Range<usize>, origin: (f32, f32), mut found: impl FnMut(Rect)) {
        self.placed(range, |font, ids, points| {
            let mut bounds = vec![Rect::default(); ids.len()];
            font.get_bounds(ids, &mut bounds, None);
            for (glyph, point) in bounds.iter().zip(points) {
                found(glyph.with_offset((origin.0 + point.x, origin.1 + point.y)));
            }
        });
    }

    /// Draws part of the paragraph with its first baseline point at `origin`. The letters are drawn
    /// from the shapes that [`Shaped::outlines`] gives, like those that Figma stored. Systems draw
    /// them heavier than that and only at some heights, which does not fit their stroke.
    pub fn draw(&self, canvas: &Canvas, range: Range<usize>, origin: (f32, f32), paint: &Paint) {
        self.placed(range, |font, ids, points| {
            for (id, point) in ids.iter().zip(points) {
                if let Some(path) = outline(font, *id, *point, origin) {
                    canvas.draw_path(&path, paint);
                } else {
                    canvas.draw_glyphs_at(&[*id], &[*point][..], origin, font, paint);
                }
            }
        });
    }

    /// Adds the glyph shapes of part of the paragraph to `out`. Returns the number of glyphs without
    /// one, such as colour emoji.
    pub fn outlines(&self, range: Range<usize>, origin: (f32, f32), out: &mut Vec<Path>) -> usize {
        let mut missing = 0;
        self.placed(range, |font, ids, points| {
            for (id, point) in ids.iter().zip(points) {
                match outline(font, *id, *point, origin) {
                    Some(path) => out.push(path),
                    None => missing += 1,
                }
            }
        });
        missing
    }
}

/// The shape of a glyph at `point` of a line that starts at `origin`, if it has one.
fn outline(font: &Font, glyph: GlyphId, point: Point, origin: (f32, f32)) -> Option<Path> {
    let path = font.get_path(glyph)?;
    Some(path.make_transform(&Matrix::translate((origin.0 + point.x, origin.1 + point.y))))
}

/// Copies what the shaper produces.
#[derive(Default)]
struct Collector {
    glyphs: Vec<Glyph>,
    fonts: Vec<Font>,
    ids: Vec<GlyphId>,
    positions: Vec<Point>,
    offsets: Vec<Point>,
    clusters: Vec<u32>,
}

impl RunHandler for Collector {
    fn begin_line(&mut self) {}
    fn run_info(&mut self, _: &RunInfo) {}
    fn commit_run_info(&mut self) {}

    fn run_buffer(&mut self, info: &RunInfo) -> Buffer<'_> {
        let n = info.glyph_count;
        self.ids = vec![0; n];
        self.positions = vec![Point::default(); n];
        self.offsets = vec![Point::default(); n];
        self.clusters = vec![0; n];
        Buffer {
            glyphs: &mut self.ids,
            positions: &mut self.positions,
            offsets: Some(&mut self.offsets),
            clusters: Some(&mut self.clusters),
            point: Point::default(),
        }
    }

    fn commit_run_buffer(&mut self, info: &RunInfo) {
        let font = self.fonts.len();
        self.fonts.push(info.font.clone());
        for i in 0..self.ids.len() {
            let end = self.positions.get(i + 1).map_or(info.advance.x, |p| p.x);
            self.glyphs.push(Glyph {
                id: self.ids[i],
                cluster: self.clusters[i] as usize,
                advance: end - self.positions[i].x,
                offset: self.offsets[i],
                font,
            });
        }
    }

    fn commit_line(&mut self) {}
}
