use ponte_core::{Color, ColorStop, Effect, Matrix2D, Paint as PontePaint};
use ponte_fig::FigArchive;
use skia_safe::gradient::{self, Colors, Gradient, Interpolation};
use skia_safe::{
    image_filters, BlendMode, Color as SkColor, Color4f, ImageFilter, Matrix, Paint,
    PaintStyle, Point, SamplingOptions, TileMode,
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

fn gradient_colors_and_pos(stops: &[ColorStop], opacity: f32) -> (Vec<Color4f>, Vec<f32>) {
    let mut colors = Vec::with_capacity(stops.len().max(2));
    let mut positions = Vec::with_capacity(stops.len().max(2));
    let mut prev = 0.0f32;
    for s in stops {
        let p = s.position.clamp(0.0, 1.0).max(prev);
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
pub fn build_sk_paint(
    p: &PontePaint,
    w: f32,
    h: f32,
    image_cache: &mut ImageCache,
    archive: Option<&mut FigArchive>,
    is_stroke: bool,
    stroke_weight: f32,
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
            ..
        } => {
            let img = image_cache.get_or_load(hash, archive)?;
            let iw = img.width() as f32;
            let ih = img.height() as f32;
            if iw <= 0.0 || ih <= 0.0 || w <= 0.0 || h <= 0.0 {
                return None;
            }
            let mode = scale_mode.as_deref().unwrap_or("FILL");
            let local = match mode {
                "FIT" => {
                    let s = (w / iw).min(h / ih);
                    let tx = (w - iw * s) * 0.5;
                    let ty = (h - ih * s) * 0.5;
                    Matrix::from_affine(&[s, 0.0, 0.0, s, tx, ty])
                }
                "STRETCH" => Matrix::from_affine(&[w / iw, 0.0, 0.0, h / ih, 0.0, 0.0]),
                _ => {
                    let s = (w / iw).max(h / ih);
                    let tx = (w - iw * s) * 0.5;
                    let ty = (h - ih * s) * 0.5;
                    Matrix::from_affine(&[s, 0.0, 0.0, s, tx, ty])
                }
            };
            let shader = img.to_shader(
                (TileMode::Clamp, TileMode::Clamp),
                SamplingOptions::default(),
                &local,
            )?;
            paint.set_shader(shader);
            paint.set_alpha_f(opacity.clamp(0.0, 1.0));
            Some(paint)
        }
        PontePaint::Video {
            opacity,
            visible: true,
            ..
        } => {
            // Broadcast video frame placeholder until AVFoundation frame-0 decode is added on macOS.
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
    effects.iter().find_map(|e| match e {
        Effect::DropShadow {
            color,
            offset_x,
            offset_y,
            radius,
            visible: true,
            ..
        } => {
            let col = color
                .map(|c| to_sk_color(c, 1.0))
                .unwrap_or_else(|| SkColor::from_argb(64, 0, 0, 0));
            let sigma = (radius * 0.5).max(0.0);
            image_filters::drop_shadow((*offset_x, *offset_y), (sigma, sigma), col, None, None, None)
        }
        _ => None,
    })
}
