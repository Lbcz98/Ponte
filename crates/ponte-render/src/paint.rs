use ponte_core::{Color, ColorStop, Effect, Matrix2D, Paint as PontePaint};
use ponte_fig::FigArchive;
use skia_safe::gradient::{self, Colors, Gradient, Interpolation};
use skia_safe::{
    image_filters, BlendMode, Canvas, Color as SkColor, Color4f, FilterMode, Image, ImageFilter, Matrix,
    MipmapMode, Paint, PaintStyle, Point, Rect, SamplingOptions, TileMode,
};

use crate::image_cache::ImageCache;

pub fn to_sk_color4f(c: Color, opacity: f32) -> Color4f {
    let a = (c.a * opacity).clamp(0.0, 1.0);
    Color4f::new(
        c.r.clamp(0.0, 1.0),
        c.g.clamp(0.0, 1.0),
        c.b.clamp(0.0, 1.0),
        a,
    )
}

pub fn to_sk_color(c: Color, opacity: f32) -> SkColor {
    to_sk_color4f(c, opacity).to_color()
}

pub fn to_sk_blend_mode(mode: Option<&str>) -> BlendMode {
    match mode.unwrap_or("NORMAL") {
        "MULTIPLY" => BlendMode::Multiply,
        "SCREEN" => BlendMode::Screen,
        "OVERLAY" => BlendMode::Overlay,
        "DARKEN" => BlendMode::Darken,
        "LIGHTEN" => BlendMode::Lighten,
        "COLOR_DODGE" => BlendMode::ColorDodge,
        "COLOR_BURN" => BlendMode::ColorBurn,
        "HARD_LIGHT" => BlendMode::HardLight,
        "SOFT_LIGHT" => BlendMode::SoftLight,
        "DIFFERENCE" => BlendMode::Difference,
        "EXCLUSION" => BlendMode::Exclusion,
        "HUE" => BlendMode::Hue,
        "SATURATION" => BlendMode::Saturation,
        "COLOR" => BlendMode::Color,
        "LUMINOSITY" => BlendMode::Luminosity,
        "LINEAR_DODGE" => BlendMode::Plus,
        _ => BlendMode::SrcOver,
    }
}

pub fn to_sk_matrix(m: Matrix2D) -> Matrix {
    Matrix::from_affine(&[m.m00, m.m10, m.m01, m.m11, m.m02, m.m12])
}

/// Invert a Figma `Paint.transform` (object `[0,1]x[0,1]` -> gradient space) and scale to `(w, h)`.
fn gradient_local_matrix(xf: Option<Matrix2D>, w: f32, h: f32) -> Matrix {
    let m = xf.unwrap_or_else(Matrix2D::identity);
    let det = m.m00 * m.m11 - m.m01 * m.m10;
    let inv = if det.abs() > 1e-8 {
        let id = 1.0 / det;
        Matrix2D {
            m00: m.m11 * id,
            m01: -m.m01 * id,
            m02: (m.m01 * m.m12 - m.m11 * m.m02) * id,
            m10: -m.m10 * id,
            m11: m.m00 * id,
            m12: (m.m10 * m.m02 - m.m00 * m.m12) * id,
        }
    } else {
        Matrix2D::identity()
    };
    let scale = Matrix2D {
        m00: w.max(1.0),
        m01: 0.0,
        m02: 0.0,
        m10: 0.0,
        m11: h.max(1.0),
        m12: 0.0,
    };
    to_sk_matrix(scale.multiply(inv))
}

fn image_transform_matrix(xf: Matrix2D, iw: f32, ih: f32, w: f32, h: f32) -> Matrix {
    let det = xf.m00 * xf.m11 - xf.m01 * xf.m10;
    let inv = if det.abs() > 1e-8 && det.is_finite() {
        let id = 1.0 / det;
        Matrix2D {
            m00: xf.m11 * id,
            m01: -xf.m01 * id,
            m02: (xf.m01 * xf.m12 - xf.m11 * xf.m02) * id,
            m10: -xf.m10 * id,
            m11: xf.m00 * id,
            m12: (xf.m10 * xf.m02 - xf.m00 * xf.m12) * id,
        }
    } else {
        Matrix2D::identity()
    };
    let to_node = Matrix2D {
        m00: w.max(1.0),
        m01: 0.0,
        m02: 0.0,
        m10: 0.0,
        m11: h.max(1.0),
        m12: 0.0,
    };
    let from_img = Matrix2D {
        m00: 1.0 / iw.max(1.0),
        m01: 0.0,
        m02: 0.0,
        m10: 0.0,
        m11: 1.0 / ih.max(1.0),
        m12: 0.0,
    };
    to_sk_matrix(to_node.multiply(inv).multiply(from_img))
}

fn gradient_colors_and_pos(stops: &[ColorStop], opacity: f32) -> (Vec<Color4f>, Vec<f32>) {
    let mut sorted: Vec<(f32, &ColorStop)> = stops
        .iter()
        .map(|s| {
            let p = if s.position.is_finite() {
                s.position.clamp(0.0, 1.0)
            } else {
                0.0
            };
            (p, s)
        })
        .collect();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut colors = Vec::with_capacity(sorted.len().max(2));
    let mut positions = Vec::with_capacity(sorted.len().max(2));
    let mut prev = 0.0f32;
    for (raw_p, s) in sorted {
        let p = raw_p.max(prev);
        prev = p;
        colors.push(to_sk_color4f(s.color, opacity));
        positions.push(p);
    }
    if colors.is_empty() {
        let t = Color4f::new(0.0, 0.0, 0.0, 0.0);
        colors.push(t);
        colors.push(t);
        positions.push(0.0);
        positions.push(1.0);
    } else if colors.len() == 1 {
        colors.push(colors[0]);
        positions.push(1.0);
    }
    (colors, positions)
}

/// Construct a Skia `Paint` for a single visible Ponte `Paint` fill/stroke.
/// How much larger the canvas shows what is drawn on it now.
fn pixels_per_point(canvas: &Canvas) -> f32 {
    let m = canvas.local_to_device_as_3x3();
    let across = m.scale_x().hypot(m.skew_y());
    across.max(m.skew_x().hypot(m.scale_y()))
}

#[allow(clippy::too_many_arguments)]
pub fn build_sk_paint(
    p: &PontePaint,
    w: f32,
    h: f32,
    image_cache: &mut ImageCache,
    archive: Option<&mut FigArchive>,
    is_stroke: bool,
    stroke_weight: f32,
    canvas: &Canvas,
) -> Option<Paint> {
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    if is_stroke {
        paint.set_style(PaintStyle::Stroke);
        paint.set_stroke_width(stroke_weight.max(0.5));
    } else {
        paint.set_style(PaintStyle::Fill);
    }

    match p {
        PontePaint::Solid {
            color,
            opacity,
            visible: true,
            blend_mode,
            ..
        } => {
            paint.set_color(to_sk_color(*color, *opacity));
            paint.set_blend_mode(to_sk_blend_mode(blend_mode.as_deref()));
            Some(paint)
        }
        PontePaint::GradientLinear {
            stops,
            opacity,
            visible: true,
            transform,
        } => {
            let (colors, pos) = gradient_colors_and_pos(stops, *opacity);
            let local = gradient_local_matrix(*transform, w, h);
            let grad = Gradient::new(
                Colors::new(&colors, Some(pos.as_slice()), TileMode::Clamp, None),
                Interpolation::default(),
            );
            let shader = gradient::shaders::linear_gradient(
                (Point::new(0.0, 0.5), Point::new(1.0, 0.5)),
                &grad,
                Some(&local),
            )?;
            paint.set_shader(shader);
            Some(paint)
        }
        PontePaint::GradientRadial {
            stops,
            opacity,
            visible: true,
            transform,
        } => {
            let (colors, pos) = gradient_colors_and_pos(stops, *opacity);
            let local = gradient_local_matrix(*transform, w, h);
            let grad = Gradient::new(
                Colors::new(&colors, Some(pos.as_slice()), TileMode::Clamp, None),
                Interpolation::default(),
            );
            let shader = gradient::shaders::radial_gradient(
                (Point::new(0.5, 0.5), 0.5),
                &grad,
                Some(&local),
            )?;
            paint.set_shader(shader);
            Some(paint)
        }
        PontePaint::GradientAngular {
            stops,
            opacity,
            visible: true,
            transform,
        } => {
            let (colors, pos) = gradient_colors_and_pos(stops, *opacity);
            let local = gradient_local_matrix(*transform, w, h);
            let grad = Gradient::new(
                Colors::new(&colors, Some(pos.as_slice()), TileMode::Clamp, None),
                Interpolation::default(),
            );
            let shader = gradient::shaders::sweep_gradient(
                Point::new(0.5, 0.5),
                (0.0, 360.0),
                &grad,
                Some(&local),
            )?;
            paint.set_shader(shader);
            Some(paint)
        }
        PontePaint::Image {
            hash: Some(hash),
            opacity,
            visible: true,
            scale_mode,
            transform,
        } => {
            let img = image_cache.get_or_load(hash, archive)?;
            image_paint(paint, &img, scale_mode.as_deref(), *transform, *opacity, w, h)
        }
        PontePaint::Shader { source, opacity, visible: true } => {
            let picture = image_cache.shader(source, (w, h), pixels_per_point(canvas))?;
            image_paint(paint, &picture, Some("STRETCH"), None, *opacity, w, h)
        }
        PontePaint::Video {
            hash,
            opacity,
            visible: true,
            scale_mode,
            transform,
        } => {
            let frame = hash.as_ref().and_then(|h| image_cache.video_frame(h, archive));
            if let Some(img) = frame {
                return image_paint(paint, &img, scale_mode.as_deref(), *transform, *opacity, w, h);
            }
            // A stand-in until the first frame is there, or when it cannot be read.
            let c1 = to_sk_color4f(Color::new(0.06, 0.08, 0.11, 1.0), *opacity);
            let c2 = to_sk_color4f(Color::new(0.11, 0.14, 0.20, 1.0), *opacity);
            let colors = [c1, c2];
            let grad = Gradient::new(
                Colors::new(&colors, None, TileMode::Clamp, None),
                Interpolation::default(),
            );
            let shader = gradient::shaders::linear_gradient(
                (Point::new(0.0, 0.0), Point::new(w.max(1.0), h.max(1.0))),
                &grad,
                None,
            )?;
            paint.set_shader(shader);
            Some(paint)
        }
        _ => None,
    }
}

/// How a picture placed by `m` goes on beyond its edges, across and down: not at all where it
/// leaves part of the box empty.
fn edges(m: &Matrix, (iw, ih): (f32, f32), (w, h): (f32, f32)) -> (TileMode, TileMode) {
    let (at, is_upright) = m.map_rect(Rect::from_wh(iw, ih));
    let mode = |start: f32, end: f32, size: f32| {
        let covers = is_upright && start <= 0.01 && end >= size - 0.01;
        if covers { TileMode::Clamp } else { TileMode::Decal }
    };
    let (across, down) = (mode(at.left, at.right, w), mode(at.top, at.bottom, h));
    // A quarter turn swaps the picture's own sides.
    if m.scale_x() == 0.0 { (down, across) } else { (across, down) }
}

fn image_paint(
    mut paint: Paint,
    img: &Image,
    scale_mode: Option<&str>,
    transform: Option<Matrix2D>,
    opacity: f32,
    w: f32,
    h: f32,
) -> Option<Paint> {
    let iw = img.width() as f32;
    let ih = img.height() as f32;
    if iw <= 0.0 || ih <= 0.0 || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let mode = scale_mode.unwrap_or("FILL");
    let (tile_mode, local) = match mode {
        "FIT" => {
            let s = (w / iw).min(h / ih);
            let tx = (w - iw * s) * 0.5;
            let ty = (h - ih * s) * 0.5;
            let m = Matrix::from_affine(&[s, 0.0, 0.0, s, tx, ty]);
            (edges(&m, (iw, ih), (w, h)), m)
        }
        "CROP" | "STRETCH" => {
            let m = if let Some(xf) = transform {
                image_transform_matrix(xf, iw, ih, w, h)
            } else {
                Matrix::from_affine(&[w / iw, 0.0, 0.0, h / ih, 0.0, 0.0])
            };
            (edges(&m, (iw, ih), (w, h)), m)
        }
        "TILE" => {
            let m = transform
                .map(|xf| image_transform_matrix(xf, iw, ih, w, h))
                .unwrap_or_else(Matrix::new_identity);
            ((TileMode::Repeat, TileMode::Repeat), m)
        }
        _ => {
            let s = (w / iw).max(h / ih);
            let tx = (w - iw * s) * 0.5;
            let ty = (h - ih * s) * 0.5;
            (
                (TileMode::Clamp, TileMode::Clamp),
                Matrix::from_affine(&[s, 0.0, 0.0, s, tx, ty]),
            )
        }
    };
    let shader = img.to_shader(
        tile_mode,
        SamplingOptions::new(FilterMode::Linear, MipmapMode::Linear),
        &local,
    )?;
    paint.set_shader(shader);
    paint.set_alpha_f(opacity.clamp(0.0, 1.0));
    Some(paint)
}

pub fn layer_blur_filter(effects: &[Effect]) -> Option<ImageFilter> {
    effects.iter().find_map(|e| match e {
        Effect::LayerBlur {
            radius,
            visible: true,
        } if *radius > 0.1 => {
            let sigma = radius * 0.5;
            image_filters::blur((sigma, sigma), None, None, None)
        }
        _ => None,
    })
}

pub fn backdrop_blur_filter(effects: &[Effect]) -> Option<ImageFilter> {
    effects.iter().find_map(|e| match e {
        Effect::BackgroundBlur {
            radius,
            visible: true,
        } if *radius > 0.1 => {
            let sigma = radius * 0.5;
            image_filters::blur((sigma, sigma), None, None, None)
        }
        _ => None,
    })
}

pub fn drop_shadow_filter(effects: &[Effect]) -> Option<ImageFilter> {
    let mut filters: Vec<Option<ImageFilter>> = Vec::new();
    for e in effects {
        if let Effect::DropShadow {
            color,
            offset_x,
            offset_y,
            radius,
            spread,
            visible: true,
        } = e
        {
            let col = color
                .map(|c| to_sk_color4f(c, 1.0))
                .unwrap_or_else(|| Color4f::new(0.0, 0.0, 0.0, 0.25));
            let sigma = (radius * 0.5).max(0.0);
            let spread_in = if *spread > 0.1 {
                image_filters::dilate((*spread, *spread), None, None)
            } else if *spread < -0.1 {
                image_filters::erode((-*spread, -*spread), None, None)
            } else {
                None
            };
            if let Some(f) = image_filters::drop_shadow_only(
                (*offset_x, *offset_y),
                (sigma, sigma),
                col,
                None,
                spread_in,
                None,
            ) {
                filters.push(Some(f));
            }
        }
    }
    if filters.is_empty() {
        return None;
    }
    // Draw original source alpha once on top of all merged shadows.
    filters.push(None);
    image_filters::merge(filters, None)
}

/// Combine all visible drop shadows with an optional layer blur.
pub fn node_effects_filter(effects: &[Effect]) -> Option<ImageFilter> {
    let shadows = drop_shadow_filter(effects);
    let blur = layer_blur_filter(effects);
    match (blur, shadows) {
        (Some(b), Some(s)) => image_filters::compose(b, s),
        (Some(b), None) => Some(b),
        (None, Some(s)) => Some(s),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradient_stops_are_sorted_before_clamping() {
        let stops = vec![
            ColorStop {
                color: Color::new(1.0, 0.0, 0.0, 1.0),
                position: 0.8,
            },
            ColorStop {
                color: Color::new(0.0, 0.0, 1.0, 1.0),
                position: 0.2,
            },
        ];
        let (colors, positions) = gradient_colors_and_pos(&stops, 1.0);
        assert_eq!(positions, vec![0.2, 0.8]);
        assert!((colors[0].b - 1.0).abs() < 1e-4);
        assert!((colors[1].r - 1.0).abs() < 1e-4);
    }

    #[test]
    fn a_picture_that_leaves_room_is_not_smeared_over_it() {
        let info = skia_safe::ImageInfo::new_n32_premul((10, 20), None);
        let img = skia_safe::images::raster_from_data(
            &info,
            skia_safe::Data::new_copy(&[255; 10 * 20 * 4]),
            10 * 4,
        )
        .unwrap();
        // The alpha at some places in a 40 x 40 box that holds the picture.
        let alpha = |mode: &str, transform: Option<Matrix2D>, places: [(i32, i32); 3]| {
            let paint =
                image_paint(Paint::default(), &img, Some(mode), transform, 1.0, 40.0, 40.0).unwrap();
            let mut surface = skia_safe::surfaces::raster_n32_premul((40, 40)).unwrap();
            surface.canvas().draw_rect(Rect::from_wh(40.0, 40.0), &paint);
            let pixels = surface.peek_pixels().unwrap();
            places.map(|at| pixels.get_color(at).a())
        };
        assert_eq!(alpha("FIT", None, [(2, 20), (20, 0), (37, 20)]), [0, 255, 0]);
        assert_eq!(alpha("FILL", None, [(0, 0), (20, 20), (39, 39)]), [255; 3]);
        assert_eq!(alpha("STRETCH", None, [(0, 0), (20, 20), (39, 39)]), [255; 3]);
        // Shows twice the picture's height, so half of the box stays empty.
        let zoomed_out = Matrix2D { m11: 2.0, m12: -0.5, ..Matrix2D::identity() };
        assert_eq!(alpha("CROP", Some(zoomed_out), [(20, 3), (0, 20), (20, 36)]), [0, 255, 0]);
    }
}
