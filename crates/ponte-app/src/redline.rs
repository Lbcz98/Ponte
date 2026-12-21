use ponte_core::Rect;

#[derive(Debug, Clone, PartialEq)]
pub struct RedlineSegment {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub distance_px: f32,
    pub label: String,
}

fn format_distance(px: f32, dimension_unit: &str, root_font_size: f32) -> String {
    let px_txt = if (px - px.round()).abs() < 0.05 {
        format!("{}px", px.round() as i32)
    } else {
        format!("{px:.1}px")
    };
    if dimension_unit == "rem" && root_font_size > 0.0 {
        let rem = px / root_font_size;
        let rem_s = format!("{rem:.3}");
        let trimmed = rem_s.trim_end_matches('0').trim_end_matches('.');
        format!("{px_txt} ({trimmed}rem)")
    } else {
        px_txt
    }
}

fn rect_is_valid(r: Rect) -> bool {
    r.x.is_finite()
        && r.y.is_finite()
        && r.width.is_finite()
        && r.height.is_finite()
        && r.width >= 0.0
        && r.height >= 0.0
}

fn safe_clamp(v: f32, lo: f32, hi: f32) -> f32 {
    let (a, b) = if lo <= hi { (lo, hi) } else { (hi, lo) };
    if !v.is_finite() {
        return a;
    }
    v.clamp(a, b)
}

fn rect_contains(outer: Rect, inner: Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.right() <= outer.right()
        && inner.bottom() <= outer.bottom()
}

/// Compute edge-to-edge redline distance segments between `a` (selected) and `b` (hovered/target).
/// When one rect contains the other, emits four inset lines; otherwise emits horizontal and/or
/// vertical gap segments connecting the nearest facing edges.
pub fn compute_redlines(
    a: Rect,
    b: Rect,
    dimension_unit: &str,
    root_font_size: f32,
) -> Vec<RedlineSegment> {
    if !rect_is_valid(a) || !rect_is_valid(b) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let (inner, outer) = if rect_contains(a, b) {
        (b, a)
    } else if rect_contains(b, a) {
        (a, b)
    } else {
        // Sibling / disjoint gap measurements.
        let h_gap = if a.right() < b.x {
            Some((a.right(), b.x, b.x - a.right()))
        } else if b.right() < a.x {
            Some((b.right(), a.x, a.x - b.right()))
        } else {
            None
        };
        if let Some((x0, x1, dist)) = h_gap
            && dist > 0.5
        {
            let y = safe_clamp(a.center_y(), b.y, b.bottom());
            out.push(RedlineSegment {
                x0,
                y0: y,
                x1,
                y1: y,
                distance_px: dist,
                label: format_distance(dist, dimension_unit, root_font_size),
            });
        }
        let v_gap = if a.bottom() < b.y {
            Some((a.bottom(), b.y, b.y - a.bottom()))
        } else if b.bottom() < a.y {
            Some((b.bottom(), a.y, a.y - b.bottom()))
        } else {
            None
        };
        if let Some((y0, y1, dist)) = v_gap
            && dist > 0.5
        {
            let x = safe_clamp(a.center_x(), b.x, b.right());
            out.push(RedlineSegment {
                x0: x,
                y0,
                x1: x,
                y1,
                distance_px: dist,
                label: format_distance(dist, dimension_unit, root_font_size),
            });
        }
        // Partial overlap: emit edge-to-edge alignment distances between corresponding edges.
        if out.is_empty() {
            let cy = (a.center_y() + b.center_y()) * 0.5;
            let cx = (a.center_x() + b.center_x()) * 0.5;
            for (x0, x1) in [(a.x, b.x), (a.right(), b.right())] {
                let dist = (x1 - x0).abs();
                if dist > 0.5 {
                    out.push(RedlineSegment {
                        x0: x0.min(x1),
                        y0: cy,
                        x1: x0.max(x1),
                        y1: cy,
                        distance_px: dist,
                        label: format_distance(dist, dimension_unit, root_font_size),
                    });
                }
            }
            for (y0, y1) in [(a.y, b.y), (a.bottom(), b.bottom())] {
                let dist = (y1 - y0).abs();
                if dist > 0.5 {
                    out.push(RedlineSegment {
                        x0: cx,
                        y0: y0.min(y1),
                        x1: cx,
                        y1: y0.max(y1),
                        distance_px: dist,
                        label: format_distance(dist, dimension_unit, root_font_size),
                    });
                }
            }
        }
        return out;
    };

    // Containment insets (top, right, bottom, left).
    let cx = inner.center_x();
    let cy = inner.center_y();
    let top = inner.y - outer.y;
    if top > 0.5 {
        out.push(RedlineSegment {
            x0: cx,
            y0: outer.y,
            x1: cx,
            y1: inner.y,
            distance_px: top,
            label: format_distance(top, dimension_unit, root_font_size),
        });
    }
    let right = outer.right() - inner.right();
    if right > 0.5 {
        out.push(RedlineSegment {
            x0: inner.right(),
            y0: cy,
            x1: outer.right(),
            y1: cy,
            distance_px: right,
            label: format_distance(right, dimension_unit, root_font_size),
        });
    }
    let bottom = outer.bottom() - inner.bottom();
    if bottom > 0.5 {
        out.push(RedlineSegment {
            x0: cx,
            y0: inner.bottom(),
            x1: cx,
            y1: outer.bottom(),
            distance_px: bottom,
            label: format_distance(bottom, dimension_unit, root_font_size),
        });
    }
    let left = inner.x - outer.x;
    if left > 0.5 {
        out.push(RedlineSegment {
            x0: outer.x,
            y0: cy,
            x1: inner.x,
            y1: cy,
            distance_px: left,
            label: format_distance(left, dimension_unit, root_font_size),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_sibling_horizontal_and_vertical_gaps_with_rem() {
        let a = Rect::new(0.0, 0.0, 100.0, 40.0);
        let b = Rect::new(132.0, 56.0, 80.0, 40.0);
        let segs = compute_redlines(a, b, "rem", 16.0);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].distance_px, 32.0);
        assert_eq!(segs[0].label, "32px (2rem)");
        assert_eq!(segs[1].distance_px, 16.0);
        assert_eq!(segs[1].label, "16px (1rem)");
    }

    #[test]
    fn computes_containment_insets_in_px() {
        let outer = Rect::new(0.0, 0.0, 200.0, 100.0);
        let inner = Rect::new(24.0, 16.0, 120.0, 60.0);
        let segs = compute_redlines(outer, inner, "px", 16.0);
        assert_eq!(segs.len(), 4);
        assert_eq!(segs[0].label, "16px");
        assert_eq!(segs[1].label, "56px");
        assert_eq!(segs[2].label, "24px");
        assert_eq!(segs[3].label, "24px");
    }

    #[test]
    fn rejects_nan_infinite_and_negative_size_rects_without_panicking() {
        let ok = Rect::new(0.0, 0.0, 50.0, 50.0);
        assert!(compute_redlines(Rect::new(f32::NAN, 0.0, 10.0, 10.0), ok, "px", 16.0).is_empty());
        assert!(compute_redlines(ok, Rect::new(0.0, f32::INFINITY, 10.0, 10.0), "px", 16.0).is_empty());
        assert!(compute_redlines(ok, Rect::new(100.0, 0.0, -20.0, 10.0), "px", 16.0).is_empty());
    }

    #[test]
    fn computes_edge_alignments_for_partial_overlap() {
        let a = Rect::new(0.0, 0.0, 100.0, 60.0);
        let b = Rect::new(40.0, 20.0, 100.0, 60.0);
        let segs = compute_redlines(a, b, "px", 16.0);
        assert_eq!(segs.len(), 4);
        assert_eq!(segs[0].label, "40px");
        assert_eq!(segs[1].label, "40px");
        assert_eq!(segs[2].label, "20px");
        assert_eq!(segs[3].label, "20px");
    }
}
