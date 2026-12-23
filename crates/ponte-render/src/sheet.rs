//! A picture of all variants of a component: the design next to the real one.

use std::ops::Range;

use ponte_core::{PonteError, Result};
use skia_safe::{
    surfaces, AlphaType, Canvas, Color, ColorType, EncodedImageFormat, Font, FontMgr, FontStyle, Image,
    ImageInfo, Paint, Rect,
};

use crate::compare::{looks_different, BACKDROP};
use crate::live::LivePicture;

const BACKGROUND: Color = Color::from_rgb(28, 28, 32);
const CARD: Color = Color::from_rgb(BACKDROP[0], BACKDROP[1], BACKDROP[2]);
const TEXT: Color = Color::from_rgb(235, 235, 240);
const QUIET: Color = Color::from_rgb(150, 150, 160);
const AMBER: Color = Color::from_rgb(245, 158, 11);
const GAP: f32 = 12.0;
/// Between the edge of a card and what is in it.
const PAD: f32 = 12.0;
const LINE: f32 = 17.0;
/// Largest and smallest place for a picture.
const MAX_PLACE: [f32; 2] = [340.0, 260.0];
const MIN_PLACE: [f32; 2] = [110.0, 40.0];
/// Longest side of a picture in pixels, which graphics cards can still show.
const MAX_SIDE: f32 = 8192.0;

/// One variant.
pub struct SheetCell<'a> {
    pub title: String,
    /// What to know about it, such as what the code does not have. One line each.
    pub notes: Vec<String>,
    /// From [`LivePicture::difference`]. Noted if it is large.
    pub difference: Option<f32>,
    pub design: Option<&'a LivePicture>,
    pub live: Option<&'a LivePicture>,
    /// Stands in place of a missing live picture.
    pub missing: String,
}

impl SheetCell<'_> {
    fn lines(&self) -> impl Iterator<Item = String> {
        self.difference.and_then(looks_different).into_iter().chain(self.notes.iter().cloned())
    }
}

/// Cells beside each other, and what they have in common.
struct Row<'c, 'p> {
    cells: &'c [SheetCell<'p>],
    place_h: f32,
    notes: usize,
}

impl Row<'_, '_> {
    /// From the top of a card to its pictures.
    fn above(&self) -> f32 {
        2.0 * PAD + (2 + self.notes) as f32 * LINE
    }

    fn height(&self) -> f32 {
        self.above() + self.place_h + PAD
    }
}

/// Where the cells of a sheet go. One picture of many variants would be too small to read, so each
/// part of the sheet can have a picture of its own.
pub struct SheetPlan<'c, 'p> {
    rows: Vec<Row<'c, 'p>>,
    columns: usize,
    place_w: f32,
}

impl<'c, 'p> SheetPlan<'c, 'p> {
    /// Uses as many columns as fit into `width` points. Design and live component have the same
    /// scale in a cell, so that their sizes can be compared.
    pub fn new(cells: &'c [SheetCell<'p>], width: f32) -> Self {
        let sides = |pick: fn(&LivePicture) -> f32| {
            cells.iter().flat_map(|c| [c.design, c.live]).flatten().map(pick).fold(0.0, f32::max)
        };
        // Whole points, so that rows below each other stay sharp.
        let place_w = sides(|p| p.room().0).clamp(MIN_PLACE[0], MAX_PLACE[0]).ceil();
        let card_w = card_width(place_w);
        let columns = (((width - GAP) / (card_w + GAP)).floor() as usize).clamp(1, cells.len().max(1));
        let rows = cells
            .chunks(columns)
            .map(|cells| {
                let pictures = cells.iter().flat_map(|c| [c.design, c.live]).flatten();
                let height = pictures.map(|p| p.room().1 * fit(p, place_w)).fold(0.0, f32::max);
                let notes = cells.iter().map(|c| c.lines().count()).max().unwrap_or(0);
                Row { cells, place_h: height.clamp(MIN_PLACE[1], MAX_PLACE[1]).ceil(), notes: notes.max(1) }
            })
            .collect();
        Self { rows, columns, place_w }
    }

    /// The cells of each row, from the top.
    pub fn rows(&self) -> impl Iterator<Item = &'c [SheetCell<'p>]> + '_ {
        self.rows.iter().map(|row| row.cells)
    }

    /// The size of some of the rows in points, with a gap on every side.
    pub fn size(&self, rows: Range<usize>) -> [f32; 2] {
        [
            self.columns as f32 * (card_width(self.place_w) + GAP) + GAP,
            self.rows[rows].iter().map(|row| row.height() + GAP).sum::<f32>() + GAP,
        ]
    }

    /// Where the picture of a row alone goes on the whole sheet, from the top in points.
    pub fn top(&self, row: usize) -> f32 {
        self.size(0..row)[1] - GAP
    }

    /// The rows for each picture, so that all of them can be drawn at this scale. There is always
    /// at least one.
    pub fn pages(&self, scale: f32) -> Vec<Range<usize>> {
        let (mut pages, mut start) = (Vec::new(), 0);
        for row in 1..self.rows.len() {
            if self.size(start..row + 1)[1] * scale > MAX_SIDE {
                pages.push(start..row);
                start = row;
            }
        }
        pages.push(start..self.rows.len());
        pages
    }

    /// Draws some of the rows. The scale is smaller if they do not fit into one picture.
    pub fn draw(&self, rows: Range<usize>, scale: f32) -> Result<Sheet> {
        let (place_w, card_w) = (self.place_w, card_width(self.place_w));
        let size = self.size(rows.clone());
        let scale = scale.min(MAX_SIDE / size[0]).min(MAX_SIDE / size[1]);
        let pixels = size.map(|side| (side * scale).ceil() as i32);
        let mut surface = surfaces::raster_n32_premul((pixels[0], pixels[1]))
            .ok_or_else(|| PonteError::Render("no memory for the sheet of variants".into()))?;
        let canvas = surface.canvas();
        canvas.clear(BACKGROUND).scale((scale, scale));

        let write = Writer::new();
        let mut y = GAP;
        for row in &self.rows[rows] {
            for (i, cell) in row.cells.iter().enumerate() {
                let x = GAP + i as f32 * (card_w + GAP);
                let mut paint = Paint::default();
                paint.set_anti_alias(true).set_color(CARD);
                let card = Rect::from_xywh(x, y, card_w, row.height());
                canvas.draw_round_rect(card, 8.0, 8.0, &paint);
                let wide = card_w - 2.0 * PAD;
                write.line(canvas, &cell.title, (x + PAD, y + PAD + 12.0), wide, 13.0, TEXT);
                for (i, note) in cell.lines().enumerate() {
                    let below = y + PAD + (1 + i) as f32 * LINE + 11.0;
                    write.line(canvas, &note, (x + PAD, below), wide, 11.0, AMBER);
                }
                let scale = [cell.design, cell.live].into_iter().flatten().map(|p| fit(p, place_w));
                let scale = scale.fold(1.0, f32::min);
                let sides = [("Design", cell.design, "Not shown"), ("Live", cell.live, cell.missing.as_str())];
                for (side, (name, picture, missing)) in sides.into_iter().enumerate() {
                    let left = x + PAD + side as f32 * (place_w + PAD);
                    let top = y + row.above();
                    write.line(canvas, name, (left, top - LINE + 9.0), place_w, 11.0, QUIET);
                    let place = Rect::from_xywh(left, top, place_w, row.place_h);
                    match picture {
                        Some(picture) => {
                            canvas.save();
                            canvas.clip_rect(place, None, true);
                            let (w, h) = picture.size();
                            canvas.translate((place.center_x(), place.center_y())).scale((scale, scale));
                            canvas.translate((-w * 0.5, -h * 0.5));
                            picture.draw_image(canvas);
                            canvas.restore();
                        }
                        None => write.line(canvas, missing, (left, place.center_y() + 4.0), place_w, 11.0, QUIET),
                    }
                }
            }
            y += row.height() + GAP;
        }
        Ok(Sheet { image: surface.image_snapshot(), size })
    }
}

fn card_width(place_w: f32) -> f32 {
    2.0 * place_w + 3.0 * PAD
}

pub struct Sheet {
    image: Image,
    /// In points.
    pub size: [f32; 2],
}

impl Sheet {
    /// All cells in one picture, as [`SheetPlan`] places them.
    pub fn draw(cells: &[SheetCell], width: f32, scale: f32) -> Result<Self> {
        let plan = SheetPlan::new(cells, width);
        plan.draw(0..plan.rows.len(), scale)
    }

    pub fn png(&self) -> Result<Vec<u8>> {
        let data = self.image.encode(None, EncodedImageFormat::PNG, 100);
        let data = data.ok_or_else(|| PonteError::Render("PNG encode failed".into()))?;
        Ok(data.as_bytes().to_vec())
    }

    /// Width and height in pixels, and straight RGBA.
    pub fn rgba(&self) -> Result<([usize; 2], Vec<u8>)> {
        let (w, h) = (self.image.width(), self.image.height());
        let info = ImageInfo::new((w, h), ColorType::RGBA8888, AlphaType::Unpremul, None);
        let mut pixels = vec![0; w as usize * h as usize * 4];
        let hint = skia_safe::image::CachingHint::Disallow;
        if !self.image.read_pixels(&info, &mut pixels, w as usize * 4, (0, 0), hint) {
            return Err(PonteError::Render("the sheet of variants cannot be read".into()));
        }
        Ok(([w as usize, h as usize], pixels))
    }
}

/// The scale at which a picture fits into its place. Small ones keep their size.
fn fit(picture: &LivePicture, place_w: f32) -> f32 {
    let (w, h) = picture.room();
    (place_w / w.max(1.0)).min(MAX_PLACE[1] / h.max(1.0)).min(1.0)
}

struct Writer {
    font: Option<Font>,
}

thread_local! {
    /// Finding it takes longer than drawing a row.
    static FONT: Option<Font> = {
        let face = FontMgr::new().legacy_make_typeface(None, FontStyle::normal());
        face.map(|face| Font::from_typeface(face, 12.0))
    };
}

impl Writer {
    fn new() -> Self {
        Self { font: FONT.with(Clone::clone) }
    }

    /// One line, cut where it gets too long.
    fn line(&self, canvas: &Canvas, text: &str, at: (f32, f32), width: f32, size: f32, color: Color) {
        let Some(font) = self.font.as_ref().and_then(|f| f.with_size(size)) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_anti_alias(true).set_color(color);
        let mut shown = text.to_string();
        let mut letters: Vec<char> = text.chars().take(400).collect();
        while font.measure_str(&shown, None).0 > width && letters.pop().is_some() {
            shown = letters.iter().collect::<String>().trim_end().to_string() + "…";
        }
        canvas.draw_str(shown, at, &font, &paint);
    }
}
