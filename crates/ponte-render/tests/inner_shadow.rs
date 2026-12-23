//! Inner shadows against a slow drawing of the same: what CSS calls an inset `box-shadow`.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;

use std::sync::atomic::{AtomicUsize, Ordering};

use fig::design::{write_fig, Node};
use ponte_core::{Color, CornerRadii, DesignNode, Effect, GeometryRef, Guid, Matrix2D, Paint};
use ponte_fig::FigDocument;
use ponte_render::{render_viewport_rgba, Camera2D, GlyphPathCache, ImageCache};

/// The view is this large in the design's pixels, and the layer is around its middle.
const VIEW: f32 = 110.0;
/// How dark the shadow is where there is nothing but shadow.
const ALPHA: f32 = 0.8;

#[derive(Debug, Clone, Copy)]
struct Shadow {
    x: f32,
    y: f32,
    radius: f32,
    spread: f32,
}

#[derive(Debug, Clone, Copy)]
enum Shape {
    /// Width, height and corner radius.
    Rect(f32, f32, f32),
    Circle(f32),
    Ellipse(f32, f32),
    /// A closed outline in the layer's space.
    Outline(&'static [(f32, f32)]),
}

const ARROW: Shape = Shape::Outline(&[
    (0.0, 15.0),
    (30.0, 15.0),
    (30.0, 0.0),
    (60.0, 25.0),
    (30.0, 50.0),
    (30.0, 35.0),
    (0.0, 35.0),
]);

impl Shape {
    fn size(self) -> (f32, f32) {
        match self {
            Self::Rect(w, h, _) | Self::Ellipse(w, h) => (w, h),
            Self::Circle(d) => (d, d),
            Self::Outline(points) => {
                points.iter().fold((0.0, 0.0), |(w, h): (f32, f32), p| (w.max(p.0), h.max(p.1)))
            }
        }
    }

    /// How far a point is outside the shape after it was made smaller by `spread`. Negative inside.
    fn outside(self, (x, y): (f32, f32), spread: f32) -> f32 {
        let (w, h) = self.size();
        let (from_x, from_y) = ((x - w / 2.0).abs(), (y - h / 2.0).abs());
        match self {
            Self::Rect(_, _, corner) => {
                // Round corners change with the spread, and sharp ones stay sharp.
                let corner = if corner > 0.0 { (corner - spread).max(0.0) } else { 0.0 };
                let (dx, dy) = (from_x - (w / 2.0 - spread - corner), from_y - (h / 2.0 - spread - corner));
                dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - corner
            }
            Self::Circle(d) => from_x.hypot(from_y) - (d / 2.0 - spread),
            Self::Ellipse(..) => (from_x / (w / 2.0 - spread)).hypot(from_y / (h / 2.0 - spread)) - 1.0,
            Self::Outline(points) => {
                let (mut near, mut is_inside) = (f32::MAX, false);
                for (i, &(ax, ay)) in points.iter().enumerate() {
                    let (bx, by) = points[(i + 1) % points.len()];
                    let (dx, dy) = (bx - ax, by - ay);
                    let along = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                    near = near.min((x - ax - along * dx).hypot(y - ay - along * dy));
                    is_inside ^= (ay > y) != (by > y) && x < ax + (y - ay) * dx / dy;
                }
                spread + if is_inside { -near } else { near }
            }
        }
    }

    fn layer(self) -> DesignNode {
        let kind = match self {
            Self::Rect(..) => "RECTANGLE",
            Self::Circle(_) | Self::Ellipse(..) => "ELLIPSE",
            Self::Outline(_) => "VECTOR",
        };
        let mut layer = DesignNode::empty(Guid::new(1, 2), kind);
        (layer.width, layer.height) = self.size();
        if let Self::Rect(_, _, corner) = self {
            layer.corner_radii = CornerRadii::uniform(corner);
        }
        layer
    }

    fn blob(self) -> Vec<u8> {
        let Self::Outline(points) = self else {
            return Vec::new();
        };
        let mut blob = Vec::new();
        for (i, (x, y)) in points.iter().enumerate() {
            blob.push(if i == 0 { 1 } else { 2 });
            blob.extend(x.to_le_bytes());
            blob.extend(y.to_le_bytes());
        }
        blob.push(0);
        blob
    }
}

/// Where the layer goes, turned around its middle.
fn placed(shape: Shape, angle: f32) -> Matrix2D {
    let ((w, h), (sin, cos)) = (shape.size(), angle.sin_cos());
    let middle = VIEW / 2.0;
    Matrix2D {
        m00: cos,
        m01: -sin,
        m02: middle - (cos * w - sin * h) / 2.0,
        m10: sin,
        m11: cos,
        m12: middle - (sin * w + cos * h) / 2.0,
    }
}

/// How dark Ponte draws each pixel of a white layer with black inner shadows, from 0 to 1.
fn drawn(shape: Shape, shadow: Shadow, angle: f32, zoom: f32, change: &dyn Fn(&mut DesignNode)) -> Vec<f32> {
    // The tests run at the same time.
    static FILES: AtomicUsize = AtomicUsize::new(0);
    let path = fig::temp_fig_path(&format!("render-inner-shadow-{}", FILES.fetch_add(1, Ordering::Relaxed)));
    write_fig(&path, vec![Node::new(1, None, "CANVAS"), Node::new(2, Some(1), "FRAME").pair("size", 9.0, 9.0)]);
    let doc = FigDocument::open(&path);
    let _ = std::fs::remove_file(&path);
    let mut doc = doc.unwrap();
    let mut layer = shape.layer();
    layer.transform = placed(shape, angle);
    layer.abs_bounds = ponte_core::Rect::new(0.0, 0.0, VIEW, VIEW);
    layer.fills = vec![Paint::Solid {
        color: Color::new(1.0, 1.0, 1.0, 1.0),
        opacity: 1.0,
        visible: true,
        blend_mode: None,
        variable_ref: None,
    }];
    let Shadow { x, y, radius, spread } = shadow;
    let color = Some(Color::new(0.0, 0.0, 0.0, ALPHA));
    layer.effects =
        vec![Effect::InnerShadow { color, offset_x: x, offset_y: y, radius, spread, visible: true }];
    if let Shape::Outline(_) = shape {
        doc.blobs = vec![shape.blob()];
        layer.fill_geometry = vec![GeometryRef { blob_index: 0, winding_nonzero: true }];
    }
    change(&mut layer);
    let at = doc.guid_to_idx[&layer.guid];
    layer.parent = doc.nodes[at].parent;
    doc.nodes[at] = layer;
    let side = (VIEW * zoom).round() as u32;
    let (pixels, stats) = render_viewport_rgba(
        &doc,
        None,
        &mut ImageCache::new(),
        &mut GlyphPathCache::default(),
        Guid::new(1, 1),
        Camera2D { zoom, ..Camera2D::default() },
        side,
        side,
        1.0,
        Color::new(1.0, 1.0, 1.0, 1.0),
    )
    .unwrap();
    assert_eq!((stats.nodes_drawn, stats.nodes_skipped_depth, stats.dropped_vectors), (1, 0, 0));
    pixels.chunks(4).map(|p| 1.0 - f32::from(p[0]) / 255.0).collect()
}

/// The same from the definition: the shape is moved, made smaller and blurred, and the shadow is
/// whatever it leaves free inside the layer. `None` for pixels on the outline.
fn expected(shape: Shape, shadow: Shadow, angle: f32, zoom: f32) -> Vec<Option<f32>> {
    let side = (VIEW * zoom).round() as i32;
    let sigma = shadow.radius / 2.0 * zoom;
    let reach = (sigma * 4.0).ceil() as i32;
    let wide = side + 2 * reach;
    let place = placed(shape, angle);
    let to_layer = |x: f32, y: f32| {
        let (x, y) = (x / zoom - place.m02, y / zoom - place.m12);
        (place.m00 * x + place.m10 * y, place.m01 * x + place.m11 * y)
    };
    // How much of each pixel the smaller shape covers, from 8 x 8 points.
    let mut left: Vec<f32> = Vec::new();
    for at in 0..wide * wide {
        let (px, py) = ((at % wide - reach) as f32, (at / wide - reach) as f32);
        let is_in = |(x, y): &(f32, f32)| {
            let (x, y) = to_layer(px + x, py + y);
            shape.outside((x - shadow.x, y - shadow.y), shadow.spread) < 0.0
        };
        let corners = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)].iter().filter(|c| is_in(c)).count();
        left.push(if corners % 4 == 0 {
            (corners / 4) as f32
        } else {
            let points = (0..64).map(|i| (((i % 8) as f32 + 0.5) / 8.0, ((i / 8) as f32 + 0.5) / 8.0));
            points.filter(is_in).count() as f32 / 64.0
        });
    }
    if sigma > 0.0 {
        let weight = |i: i32| (-((i * i) as f32) / (2.0 * sigma * sigma)).exp();
        let weights: Vec<f32> = (-reach..=reach).map(weight).collect();
        let sum: f32 = weights.iter().sum();
        for step in [1, wide] {
            left = (0..wide * wide)
                .map(|at| {
                    let (x, along) = (at / step % wide, |i: i32| (at + i * step) as usize);
                    let near = (-reach..=reach).filter(|i| (0..wide).contains(&(x + i)));
                    near.map(|i| weights[(i + reach) as usize] * left[along(i)]).sum::<f32>() / sum
                })
                .collect();
        }
    }
    (0..side * side)
        .map(|at| {
            let (x, y) = (at % side, at / side);
            // Up to half a pixel around it, and close enough to each other for pointed corners.
            let points = (0..25).map(|i| ((i % 5) as f32 / 2.0 - 0.5, (i / 5) as f32 / 2.0 - 0.5));
            let is_in = |p: &(f32, f32)| shape.outside(to_layer(x as f32 + p.0, y as f32 + p.1), 0.0) < 0.0;
            let through = left[((y + reach) * wide + x + reach) as usize];
            match points.filter(is_in).count() {
                0 => Some(0.0),
                25 => Some(ALPHA * (1.0 - through)),
                _ => None,
            }
        })
        .collect()
}

/// The largest difference to the slow drawing.
fn off_by(shape: Shape, shadow: Shadow, angle: f32, zoom: f32, change: &dyn Fn(&mut DesignNode)) -> f32 {
    let drawn = drawn(shape, shadow, angle, zoom, change);
    let expected = expected(shape, shadow, angle, zoom);
    let inside = drawn.iter().zip(&expected).filter_map(|(d, e)| e.map(|e| (d - e).abs()));
    assert!(expected.iter().flatten().count() > 100);
    inside.fold(0.0, f32::max)
}

/// Skia only comes close to a real blur, most of all to a small one.
const SAME: f32 = 0.04;
const SOFT: Shadow = Shadow { x: 3.0, y: 5.0, radius: 8.0, spread: 0.0 };

#[test]
fn inner_shadows_have_the_shape_of_their_layer() {
    let mut wrong = Vec::new();
    let rects = [0.0, 14.0].map(|corner| Shape::Rect(70.0, 50.0, corner));
    for shape in rects.into_iter().chain([Shape::Circle(60.0), Shape::Ellipse(80.0, 40.0), ARROW]) {
        for angle in [0.0, 0.5] {
            for zoom in [0.5, 1.0, 2.0] {
                let off = off_by(shape, SOFT, angle, zoom, &|_| ());
                if off > SAME {
                    wrong.push(format!("{shape:?} turned by {angle} at {zoom}: off by {off:.3}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn inner_shadows_spread_and_move() {
    let mut wrong = Vec::new();
    for shape in [Shape::Rect(70.0, 50.0, 0.0), Shape::Rect(70.0, 50.0, 14.0), Shape::Circle(60.0), ARROW] {
        for shadow in [
            Shadow { x: 0.0, y: 0.0, radius: 6.0, spread: 5.0 },
            Shadow { x: -4.0, y: 6.0, radius: 10.0, spread: 3.0 },
            Shadow { x: 6.0, y: 6.0, radius: 6.0, spread: -4.0 },
            Shadow { x: 20.0, y: 0.0, radius: 24.0, spread: 0.0 },
            Shadow { x: 0.0, y: 0.0, radius: 4.0, spread: 2.0 },
        ] {
            // How far pointed corners reach when they grow is not defined for outlines.
            if shadow.spread < 0.0 && matches!(shape, Shape::Outline(_)) {
                continue;
            }
            let off = off_by(shape, shadow, 0.0, 2.0, &|_| ());
            if off > SAME {
                wrong.push(format!("{shape:?} {shadow:?}: off by {off:.3}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn sharp_inner_shadows_have_sharp_edges() {
    let shadow = Shadow { x: 4.0, y: 0.0, radius: 0.0, spread: 3.0 };
    let rect = Shape::Rect(70.0, 50.0, 0.0);
    // On whole pixels, so that no edge has to be smoothed.
    let off = off_by(rect, shadow, 0.0, 2.0, &|_| ());
    assert!(off < 0.01, "{off}");
}

#[test]
fn inner_shadows_do_not_depend_on_other_effects() {
    let below = Effect::DropShadow {
        color: Some(Color::new(1.0, 0.0, 0.0, 1.0)),
        offset_x: 4.0,
        offset_y: 4.0,
        radius: 6.0,
        spread: 0.0,
        visible: true,
    };
    for shape in [Shape::Rect(70.0, 50.0, 0.0), Shape::Rect(70.0, 50.0, 14.0), ARROW] {
        for angle in [0.0, 0.5, 2.0] {
            let off = off_by(shape, SOFT, angle, 1.0, &|layer| layer.effects.push(below.clone()));
            // A turned layer with a drop shadow is drawn upright and then turned, which softens it.
            assert!(off < 0.05, "{shape:?} turned by {angle}: off by {off:.3}");
        }
    }
}
