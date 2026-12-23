//! Whether two pictures of a component look the same.

use skia_safe::{image::CachingHint, surfaces, AlphaType, ColorType, IPoint, ImageInfo};

use crate::live::LivePicture;

/// Longest side at which pictures are compared. Small enough to blur how two programs draw the same
/// letters and edges.
const SIDE: f32 = 160.0;
/// Room for shadows, which do not count as part of the size.
const EDGE: f32 = 24.0;
/// How far apart the same detail may be, for edges and small differences in size.
const SHIFT: i32 = 2;
/// Largest difference of a colour channel that counts as the same colour.
const SAME: i32 = 32;
/// The background that the sheet has.
pub(crate) const BACKDROP: [u8; 3] = [38, 38, 44];
/// Share of differing pixels from which two pictures look different.
const DIFFERENT: f32 = 0.10;

/// A note for a share from [`LivePicture::difference`], if it is large enough to matter.
pub fn looks_different(share: f32) -> Option<String> {
    (share >= DIFFERENT).then(|| format!("Looks different ({:.0}%)", share * 100.0))
}

struct Small {
    colors: Vec<[i32; 3]>,
    painted: Vec<bool>,
    /// The alpha of its strongest pixel.
    strongest: u8,
}

const WIDTH: i32 = (SIDE + 2.0 * EDGE) as i32;

impl LivePicture {
    /// The share of the painted area that looks different, from 0 to 1. Both are compared in the
    /// middle of each other and at the same size.
    pub fn difference(&self, other: &Self) -> f32 {
        let (Some(a), Some(b)) = (self.small(), other.small()) else {
            // Nothing can be seen of one of them.
            return if self.painted_from(64).is_some() == other.painted_from(64).is_some() { 0.0 } else { 1.0 };
        };
        // Lines thinner than a pixel get so faint that their colours are all the same.
        let is_faint = |small: &Small, from: &Self| {
            let stronger = u8::try_from(u16::from(small.strongest) * 4 / 3);
            stronger.is_ok_and(|alpha| from.painted_from(alpha).is_some())
        };
        let is_lines = is_faint(&a, self) || is_faint(&b, other);
        let lines = is_lines.then(|| self.lines().zip(other.lines())).flatten();
        let (a, b) = lines.unwrap_or((a, b));
        let has_close = |color: [i32; 3], other: &Small, x: i32, y: i32| {
            let near = |at: i32| (at - SHIFT).max(0)..=(at + SHIFT).min(WIDTH - 1);
            near(y).any(|y| {
                near(x).any(|x| {
                    let there = other.colors[(y * WIDTH + x) as usize];
                    (0..3).all(|c| (color[c] - there[c]).abs() <= SAME)
                })
            })
        };
        let (mut painted, mut different) = (0, 0);
        for y in 0..WIDTH {
            for x in 0..WIDTH {
                let at = (y * WIDTH + x) as usize;
                if a.painted[at] || b.painted[at] {
                    painted += 1;
                    let is_same = has_close(a.colors[at], &b, x, y) && has_close(b.colors[at], &a, x, y);
                    different += u32::from(!is_same);
                }
            }
        }
        different as f32 / painted.max(1) as f32
    }

    /// Whether both pictures are the same, apart from the last digit of a colour. For two pictures of
    /// the same program.
    pub fn is_same(&self, other: &Self) -> bool {
        if self.size != other.size || self.image.dimensions() != other.image.dimensions() {
            return false;
        }
        // Mostly nothing changed at all, which is quick to see.
        if let (Some(a), Some(b)) = (self.image.peek_pixels(), other.image.peek_pixels())
            && a.color_type() == b.color_type()
            && a.row_bytes() == b.row_bytes()
            && a.bytes().is_some_and(|a| Some(a) == b.bytes())
        {
            return true;
        }
        let pixels = |picture: &Self| {
            let (width, height) = (picture.image.width(), picture.image.height());
            let info = ImageInfo::new((width, height), ColorType::RGBA8888, AlphaType::Premul, None);
            let mut pixels = vec![0u8; width as usize * height as usize * 4];
            let row = width as usize * 4;
            picture.image.read_pixels(&info, &mut pixels, row, IPoint::default(), CachingHint::Disallow).then_some(pixels)
        };
        let (Some(a), Some(b)) = (pixels(self), pixels(other)) else {
            return false;
        };
        a.iter().zip(&b).all(|(a, b)| a.abs_diff(*b) <= 2)
    }

    /// `None` if it shows nothing.
    fn small(&self) -> Option<Small> {
        // The component's box may have empty space around what it shows.
        let shown = self.painted_from(64)?;
        let mut surface = surfaces::raster_n32_premul((WIDTH, WIDTH))?;
        let scale = SIDE / shown.width().max(shown.height());
        let canvas = surface.canvas();
        let middle = WIDTH as f32 / 2.0;
        canvas.translate((middle, middle)).scale((scale, scale));
        canvas.translate((-shown.center_x(), -shown.center_y()));
        self.draw_image(canvas);
        let info = ImageInfo::new((WIDTH, WIDTH), ColorType::RGBA8888, AlphaType::Premul, None);
        let mut pixels = vec![0; (WIDTH * WIDTH * 4) as usize];
        let hint = CachingHint::Disallow;
        let image = surface.image_snapshot();
        if !image.read_pixels(&info, &mut pixels, WIDTH as usize * 4, IPoint::default(), hint) {
            return None;
        }
        let (pixels, _) = pixels.as_chunks::<4>();
        let on_backdrop = |p: &[u8; 4]| {
            let through = 255 - i32::from(p[3]);
            [0, 1, 2].map(|c| i32::from(p[c]) + i32::from(BACKDROP[c]) * through / 255)
        };
        Some(Small {
            colors: pixels.iter().map(on_backdrop).collect(),
            painted: pixels.iter().map(|p| p[3] >= 32).collect(),
            strongest: pixels.iter().map(|p| p[3]).max().unwrap_or(0),
        })
    }

    /// The same for what is thinner than a pixel at that size. How faint that gets depends on where
    /// it is between the pixels, so only its own colours count.
    fn lines(&self) -> Option<Small> {
        let shown = self.painted_from(64)?;
        let scale = SIDE / shown.width().max(shown.height());
        let pixels = self.image.peek_pixels()?;
        let channels = match pixels.color_type() {
            ColorType::RGBA8888 => [0, 1, 2],
            ColorType::BGRA8888 => [2, 1, 0],
            _ => return None,
        };
        let (width, height) = (pixels.width() as usize, pixels.height() as usize);
        let cell = |at: usize, count: usize, from: f32, side: f32, middle: f32| {
            let at = from + (at as f32 + 0.5) * side / count as f32;
            let cell = ((at - middle) * scale + WIDTH as f32 / 2.0).floor();
            (0.0..WIDTH as f32).contains(&cell).then_some(cell as usize)
        };
        let place = self.place;
        let columns: Vec<_> =
            (0..width).map(|x| cell(x, width, place.left, place.width(), shown.center_x())).collect();
        let mut sums = vec![[0u64; 4]; (WIDTH * WIDTH) as usize];
        for (y, line) in pixels.bytes()?.chunks(pixels.row_bytes()).enumerate() {
            let Some(row) = cell(y, height, place.top, place.height(), shown.center_y()) else {
                continue;
            };
            for (p, column) in line.as_chunks::<4>().0.iter().zip(&columns) {
                if let (Some(column), 1..) = (column, p[3]) {
                    let sum = &mut sums[row * WIDTH as usize + column];
                    (0..4).for_each(|c| sum[c] += u64::from(p[c]));
                }
            }
        }
        let strongest = sums.iter().map(|s| s[3]).max()?;
        let own_color = |s: &[u64; 4]| {
            // Weak ones do not count, but may match what is just strong enough in the other picture.
            if s[3] * 32 <= strongest {
                return BACKDROP.map(i32::from);
            }
            channels.map(|c| (s[c] * 255 / s[3]) as i32)
        };
        Some(Small {
            colors: sums.iter().map(own_color).collect(),
            painted: sums.iter().map(|s| s[3] * 8 > strongest).collect(),
            strongest: 255,
        })
    }
}

#[cfg(test)]
mod tests {
    use skia_safe::{images, Color, Data, EncodedImageFormat, Paint, PaintStyle, Rect};

    use super::*;

    #[test]
    fn lines_have_the_same_colour_however_a_picture_stores_it() {
        let outline = |color: Color, stored: ColorType| {
            let mut surface = surfaces::raster_n32_premul((1200, 700)).unwrap();
            let mut paint = Paint::default();
            paint.set_color(color).set_style(PaintStyle::Stroke).set_stroke_width(1.0);
            surface.canvas().draw_rect(Rect::new(8.5, 8.5, 1191.5, 691.5), &paint);
            let png = surface.image_snapshot().encode(None, EncodedImageFormat::PNG, None).unwrap();
            let mut picture = LivePicture::of_layer(&png, (1200.0, 700.0), 0.0).unwrap();
            let info = ImageInfo::new((1200, 700), stored, AlphaType::Premul, None);
            let mut pixels = vec![0; 1200 * 700 * 4];
            assert!(picture.image.read_pixels(&info, &mut pixels, 4800, (0, 0), CachingHint::Disallow));
            picture.image = images::raster_from_data(&info, Data::new_copy(&pixels), 4800).unwrap();
            picture
        };
        let [rgba, bgra] = [ColorType::RGBA8888, ColorType::BGRA8888];
        for (a, b) in [(rgba, rgba), (rgba, bgra), (bgra, rgba), (bgra, bgra)] {
            let red = outline(Color::RED, a);
            assert_eq!(red.difference(&outline(Color::RED, b)), 0.0, "{a:?} {b:?}");
            assert!(red.difference(&outline(Color::BLUE, b)) > 0.9, "{a:?} {b:?}");
        }
    }
}
