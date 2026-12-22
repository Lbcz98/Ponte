//! A picture of all variants of a component: the design next to the real one.

use ponte_core::{PonteError, Result};
use skia_safe::{
    surfaces, AlphaType, Canvas, Color, ColorType, EncodedImageFormat, Font, FontMgr, FontStyle, Image,
    ImageInfo, Paint, Rect,
};

use crate::live::LivePicture;

const BACKGROUND: Color = Color::from_rgb(28, 28, 32);
const CARD: Color = Color::from_rgb(38, 38, 44);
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
/// Longest side of the sheet in pixels, which graphics cards can still show.
const MAX_SIDE: f32 = 8192.0;

/// One variant.
pub struct SheetCell<'a> {
    pub title: String,
    /// What to know about it, such as what the code does not have.
    pub note: Option<String>,
    pub design: Option<&'a LivePicture>,
    pub live: Option<&'a LivePicture>,
    /// Stands in place of a missing live picture.
    pub missing: String,
}

pub struct Sheet {
    image: Image,
    /// In points.
    pub size: [f32; 2],
}

impl Sheet {
    /// Draws the cells in as many columns as fit into `width` points. Design and live component
    /// have the same scale in a cell, so that their sizes can be compared.
    pub fn draw(cells: &[SheetCell], width: f32, scale: f32) -> Result<Self> {
        let sides = |pick: fn(&LivePicture) -> f32| {
            cells.iter().flat_map(|c| [c.design, c.live]).flatten().map(pick).fold(0.0, f32::max)
        };
        let place_w = sides(|p| p.size().0).clamp(MIN_PLACE[0], MAX_PLACE[0]);
        let card_w = 2.0 * place_w + 3.0 * PAD;
        let columns = (((width - GAP) / (card_w + GAP)).floor() as usize).clamp(1, cells.len().max(1));
        let rows: Vec<(&[SheetCell], f32)> = cells
            .chunks(columns)
            .map(|row| {
                let pictures = row.iter().flat_map(|c| [c.design, c.live]).flatten();
                let height = pictures.map(|p| p.size().1 * fit(p, place_w)).fold(0.0, f32::max);
                (row, height.clamp(MIN_PLACE[1], MAX_PLACE[1]))
            })
            .collect();
        let card_h = |place_h: f32| place_h + 3.0 * LINE + 3.0 * PAD;
        let size = [
            columns as f32 * (card_w + GAP) + GAP,
            rows.iter().map(|(_, h)| card_h(*h) + GAP).sum::<f32>() + GAP,
        ];
        let scale = scale.min(MAX_SIDE / size[0]).min(MAX_SIDE / size[1]);
        let pixels = size.map(|side| (side * scale).ceil() as i32);
        let mut surface = surfaces::raster_n32_premul((pixels[0], pixels[1]))
            .ok_or_else(|| PonteError::Render("no memory for the sheet of variants".into()))?;
        let canvas = surface.canvas();
        canvas.clear(BACKGROUND).scale((scale, scale));

        let write = Writer::new();
        let mut y = GAP;
        for (row, place_h) in rows {
            for (i, cell) in row.iter().enumerate() {
                let x = GAP + i as f32 * (card_w + GAP);
                let mut paint = Paint::default();
                paint.set_anti_alias(true).set_color(CARD);
                let card = Rect::from_xywh(x, y, card_w, card_h(place_h));
                canvas.draw_round_rect(card, 8.0, 8.0, &paint);
                let wide = card_w - 2.0 * PAD;
                write.line(canvas, &cell.title, (x + PAD, y + PAD + 12.0), wide, 13.0, TEXT);
                if let Some(note) = &cell.note {
                    write.line(canvas, note, (x + PAD, y + PAD + LINE + 11.0), wide, 11.0, AMBER);
                }
                let scale = [cell.design, cell.live].into_iter().flatten().map(|p| fit(p, place_w));
                let scale = scale.fold(1.0, f32::min);
                let sides = [("Design", cell.design, "Not shown"), ("Live", cell.live, cell.missing.as_str())];
                for (side, (name, picture, missing)) in sides.into_iter().enumerate() {
                    let left = x + PAD + side as f32 * (place_w + PAD);
                    let top = y + 2.0 * PAD + 2.0 * LINE;
                    write.line(canvas, name, (left, top + 9.0), place_w, 11.0, QUIET);
                    let place = Rect::from_xywh(left, top + LINE, place_w, place_h);
                    match picture {
                        Some(picture) => {
                            // Shadows and focus rings may leave the place, but not the card.
                            canvas.save();
                            canvas.clip_rect(card, None, true);
                            let (w, h) = picture.size();
                            canvas.translate((place.center_x(), place.center_y())).scale((scale, scale));
                            canvas.translate((-w * 0.5, -h * 0.5));
                            picture.draw(canvas, (w, h), &Paint::default());
                            canvas.restore();
                        }
                        None => write.line(canvas, missing, (left, place.center_y() + 4.0), place_w, 11.0, QUIET),
                    }
                }
            }
            y += card_h(place_h) + GAP;
        }
        Ok(Self { image: surface.image_snapshot(), size })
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
    let (w, h) = picture.size();
    (place_w / w.max(1.0)).min(MAX_PLACE[1] / h.max(1.0)).min(1.0)
}

struct Writer {
    font: Option<Font>,
}

impl Writer {
    fn new() -> Self {
        let face = FontMgr::new().legacy_make_typeface(None, FontStyle::normal());
        Self { font: face.map(|face| Font::from_typeface(face, 12.0)) }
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
