//! Coloured boxes over a picture of a design.

use ponte_core::{Color, PonteError, Rect, Result};
use skia_safe::{images, surfaces, Data, EncodedImageFormat, Paint, PaintStyle, Rect as SkRect};

/// Draws boxes over a PNG, each with a border and a very light fill. The boxes are in pixels.
pub fn mark_boxes(png: &[u8], boxes: &[(Rect, Color)]) -> Result<Vec<u8>> {
    let failed = |what: &str| PonteError::Render(what.into());
    let image = images::deferred_from_encoded_data(Data::new_copy(png), None);
    let image = image.ok_or_else(|| failed("the picture cannot be read"))?;
    let mut surface = surfaces::raster_n32_premul(image.dimensions()).ok_or_else(|| failed("no memory for the picture"))?;
    let canvas = surface.canvas();
    canvas.draw_image(&image, (0, 0), None);
    for (place, color) in boxes {
        let place = SkRect::from_xywh(place.x, place.y, place.width, place.height);
        let mut paint = Paint::default();
        paint.set_anti_alias(true).set_color4f(skia_safe::Color4f::new(color.r, color.g, color.b, 0.06), None);
        canvas.draw_rect(place, &paint);
        paint.set_alpha_f(0.95).set_style(PaintStyle::Stroke).set_stroke_width(1.5);
        canvas.draw_rect(place, &paint);
    }
    let data = surface.image_snapshot().encode(None, EncodedImageFormat::PNG, 100);
    data.map(|data| data.as_bytes().to_vec()).ok_or_else(|| failed("PNG encode failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_are_drawn_where_they_belong() {
        let mut surface = surfaces::raster_n32_premul((40, 30)).unwrap();
        surface.canvas().clear(skia_safe::Color::BLACK);
        let png = surface.image_snapshot().encode(None, EncodedImageFormat::PNG, 100).unwrap();
        let red = Color::new(1.0, 0.0, 0.0, 1.0);
        let marked = mark_boxes(png.as_bytes(), &[(Rect::new(10.0, 10.0, 20.0, 10.0), red)]).unwrap();
        let image = images::deferred_from_encoded_data(Data::new_copy(&marked), None).unwrap();
        let mut surface = surfaces::raster_n32_premul(image.dimensions()).unwrap();
        surface.canvas().draw_image(&image, (0, 0), None);
        let pixels = surface.peek_pixels().unwrap();
        let red_at = |x, y| pixels.get_color((x, y)).r();
        assert_eq!((image.width(), image.height()), (40, 30));
        assert_eq!(red_at(2, 2), 0);
        assert!(red_at(20, 10) > 120 && (5..60).contains(&red_at(20, 15)));
        assert!(mark_boxes(b"no picture", &[]).is_err());
    }
}
