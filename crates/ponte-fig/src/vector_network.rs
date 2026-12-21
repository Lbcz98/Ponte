use std::fmt::Write;

use ponte_core::{PonteError, Result};

/// A single vertex inside a Figma binary `vectorNetworkBlob`.
#[derive(Debug, Clone, Copy)]
pub struct VnVertex {
    pub x: f32,
    pub y: f32,
}

/// A cubic Bezier segment inside a Figma binary `vectorNetworkBlob`.
#[derive(Debug, Clone, Copy)]
pub struct VnSegment {
    pub start: usize,
    pub start_tx: f32,
    pub start_ty: f32,
    pub end: usize,
    pub end_tx: f32,
    pub end_ty: f32,
}

/// A filled region composed of one or more closed loops of segment indices.
#[derive(Debug, Clone)]
pub struct VnRegion {
    pub even_odd: bool,
    pub loops: Vec<Vec<usize>>,
}

/// Decoded Figma `vectorNetworkBlob`.
#[derive(Debug, Clone)]
pub struct VectorNetwork {
    pub vertices: Vec<VnVertex>,
    pub segments: Vec<VnSegment>,
    pub regions: Vec<VnRegion>,
}

/// Parse a Figma binary `vectorNetworkBlob`.
///
/// Layout (little-endian):
/// - Header: `num_vertices: u32, num_segments: u32, num_regions: u32`
/// - Vertices (12 bytes): `style_id: u32, x: f32, y: f32`
/// - Segments (28 bytes): `style_id: u32, start_v: u32, start_tx: f32, start_ty: f32, end_v: u32, end_tx: f32, end_ty: f32`
/// - Regions: `winding_and_style: u32, num_loops: u32`, per loop: `num_segs: u32, seg_ids: [u32; num_segs]`
pub fn decode_vector_network_blob(blob: &[u8]) -> Result<VectorNetwork> {
    let mut pos = 0usize;
    let read_u32 = |data: &[u8], p: &mut usize| -> Result<u32> {
        let end = *p + 4;
        let s = data
            .get(*p..end)
            .ok_or_else(|| PonteError::KiwiDecode("Truncated vectorNetworkBlob u32".into()))?;
        *p = end;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    };
    let read_f32 = |data: &[u8], p: &mut usize| -> Result<f32> {
        let end = *p + 4;
        let s = data
            .get(*p..end)
            .ok_or_else(|| PonteError::KiwiDecode("Truncated vectorNetworkBlob f32".into()))?;
        *p = end;
        let v = f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
        if !v.is_finite() {
            return Err(PonteError::KiwiDecode(
                "Non-finite vectorNetworkBlob float".into(),
            ));
        }
        Ok(v)
    };

    let ensure_bytes = |data: &[u8], p: usize, count: usize, stride: usize, what: &str| -> Result<()> {
        let needed = count.checked_mul(stride).ok_or_else(|| {
            PonteError::KiwiDecode(format!("vectorNetworkBlob {what} count overflow"))
        })?;
        if needed > data.len().saturating_sub(p) {
            return Err(PonteError::KiwiDecode(format!(
                "vectorNetworkBlob {what} count {count} exceeds remaining bytes"
            )));
        }
        Ok(())
    };

    let num_vertices = read_u32(blob, &mut pos)? as usize;
    let num_segments = read_u32(blob, &mut pos)? as usize;
    let num_regions = read_u32(blob, &mut pos)? as usize;

    ensure_bytes(blob, pos, num_vertices, 12, "vertices")?;
    let mut vertices = Vec::with_capacity(num_vertices);
    for _ in 0..num_vertices {
        let _style_id = read_u32(blob, &mut pos)?;
        let x = read_f32(blob, &mut pos)?;
        let y = read_f32(blob, &mut pos)?;
        vertices.push(VnVertex { x, y });
    }

    ensure_bytes(blob, pos, num_segments, 28, "segments")?;
    let mut segments = Vec::with_capacity(num_segments);
    for _ in 0..num_segments {
        let _style_id = read_u32(blob, &mut pos)?;
        let start = read_u32(blob, &mut pos)? as usize;
        let start_tx = read_f32(blob, &mut pos)?;
        let start_ty = read_f32(blob, &mut pos)?;
        let end = read_u32(blob, &mut pos)? as usize;
        let end_tx = read_f32(blob, &mut pos)?;
        let end_ty = read_f32(blob, &mut pos)?;
        segments.push(VnSegment {
            start,
            start_tx,
            start_ty,
            end,
            end_tx,
            end_ty,
        });
    }

    ensure_bytes(blob, pos, num_regions, 8, "regions")?;
    let mut regions = Vec::with_capacity(num_regions);
    for _ in 0..num_regions {
        let winding_and_style = read_u32(blob, &mut pos)?;
        let even_odd = (winding_and_style & 1) == 1;
        let num_loops = read_u32(blob, &mut pos)? as usize;
        ensure_bytes(blob, pos, num_loops, 4, "loops")?;
        let mut loops = Vec::with_capacity(num_loops);
        for _ in 0..num_loops {
            let num_segs = read_u32(blob, &mut pos)? as usize;
            ensure_bytes(blob, pos, num_segs, 4, "loop segments")?;
            let mut seg_ids = Vec::with_capacity(num_segs);
            for _ in 0..num_segs {
                seg_ids.push(read_u32(blob, &mut pos)? as usize);
            }
            loops.push(seg_ids);
        }
        regions.push(VnRegion { even_odd, loops });
    }

    Ok(VectorNetwork {
        vertices,
        segments,
        regions,
    })
}

/// Convert a `VectorNetwork` into SVG `(d, even_odd)` sub-paths scaled to `target_w x target_h`.
pub fn vector_network_to_svg_paths(
    net: &VectorNetwork,
    norm_w: f32,
    norm_h: f32,
    target_w: f32,
    target_h: f32,
) -> Vec<(String, bool)> {
    let sx = if norm_w > 1e-4 && target_w > 0.0 {
        target_w / norm_w
    } else {
        1.0
    };
    let sy = if norm_h > 1e-4 && target_h > 0.0 {
        target_h / norm_h
    } else {
        1.0
    };

    let emit_seg = |d: &mut String, seg: &VnSegment, reverse: bool| {
        let (Some(a), Some(b)) = (net.vertices.get(seg.start), net.vertices.get(seg.end)) else {
            return;
        };
        if !reverse {
            let (c1x, c1y) = ((a.x + seg.start_tx) * sx, (a.y + seg.start_ty) * sy);
            let (c2x, c2y) = ((b.x + seg.end_tx) * sx, (b.y + seg.end_ty) * sy);
            let (ex, ey) = (b.x * sx, b.y * sy);
            if seg.start_tx.abs() < 1e-4
                && seg.start_ty.abs() < 1e-4
                && seg.end_tx.abs() < 1e-4
                && seg.end_ty.abs() < 1e-4
            {
                let _ = write!(d, " L {ex:.3} {ey:.3}");
            } else {
                let _ = write!(d, " C {c1x:.3} {c1y:.3} {c2x:.3} {c2y:.3} {ex:.3} {ey:.3}");
            }
        } else {
            let (c1x, c1y) = ((b.x + seg.end_tx) * sx, (b.y + seg.end_ty) * sy);
            let (c2x, c2y) = ((a.x + seg.start_tx) * sx, (a.y + seg.start_ty) * sy);
            let (ex, ey) = (a.x * sx, a.y * sy);
            if seg.start_tx.abs() < 1e-4
                && seg.start_ty.abs() < 1e-4
                && seg.end_tx.abs() < 1e-4
                && seg.end_ty.abs() < 1e-4
            {
                let _ = write!(d, " L {ex:.3} {ey:.3}");
            } else {
                let _ = write!(d, " C {c1x:.3} {c1y:.3} {c2x:.3} {c2y:.3} {ex:.3} {ey:.3}");
            }
        }
    };

    if net.regions.is_empty() {
        let mut d = String::new();
        for seg in &net.segments {
            if let Some(a) = net.vertices.get(seg.start) {
                if !d.is_empty() {
                    d.push(' ');
                }
                let _ = write!(&mut d, "M {:.3} {:.3}", a.x * sx, a.y * sy);
                emit_seg(&mut d, seg, false);
            }
        }
        return if d.is_empty() {
            Vec::new()
        } else {
            vec![(d, false)]
        };
    }

    let mut out = Vec::new();
    for region in &net.regions {
        let mut d = String::new();
        for lp in &region.loops {
            if lp.is_empty() {
                continue;
            }
            let Some(first_seg) = net.segments.get(lp[0]) else {
                continue;
            };
            let start_v = if lp.len() >= 2 {
                if let Some(next_seg) = net.segments.get(lp[1]) {
                    if first_seg.end == next_seg.start || first_seg.end == next_seg.end {
                        first_seg.start
                    } else {
                        first_seg.end
                    }
                } else {
                    first_seg.start
                }
            } else {
                first_seg.start
            };
            let Some(sv) = net.vertices.get(start_v) else {
                continue;
            };
            if !d.is_empty() {
                d.push(' ');
            }
            let _ = write!(&mut d, "M {:.3} {:.3}", sv.x * sx, sv.y * sy);
            let mut cur_v = start_v;
            for &seg_idx in lp {
                let Some(seg) = net.segments.get(seg_idx) else {
                    continue;
                };
                if seg.start == cur_v {
                    emit_seg(&mut d, seg, false);
                    cur_v = seg.end;
                } else {
                    emit_seg(&mut d, seg, true);
                    cur_v = seg.start;
                }
            }
            d.push_str(" Z");
        }
        if !d.is_empty() {
            out.push((d, region.even_odd));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_synthetic_vector_network_rectangle() {
        let mut b = Vec::new();
        b.extend_from_slice(&4u32.to_le_bytes()); // nv
        b.extend_from_slice(&4u32.to_le_bytes()); // ns
        b.extend_from_slice(&1u32.to_le_bytes()); // nr

        for (x, y) in [(0.0f32, 0.0f32), (10.0, 0.0), (10.0, 5.0), (0.0, 5.0)] {
            b.extend_from_slice(&0u32.to_le_bytes());
            b.extend_from_slice(&x.to_le_bytes());
            b.extend_from_slice(&y.to_le_bytes());
        }
        // Segments: 0->1, 1->2, 3->2 (reversed on walk!), 3->0
        for (s, e) in [(0u32, 1u32), (1, 2), (3, 2), (3, 0)] {
            b.extend_from_slice(&0u32.to_le_bytes());
            b.extend_from_slice(&s.to_le_bytes());
            b.extend_from_slice(&0.0f32.to_le_bytes());
            b.extend_from_slice(&0.0f32.to_le_bytes());
            b.extend_from_slice(&e.to_le_bytes());
            b.extend_from_slice(&0.0f32.to_le_bytes());
            b.extend_from_slice(&0.0f32.to_le_bytes());
        }
        b.extend_from_slice(&1u32.to_le_bytes()); // even-odd
        b.extend_from_slice(&1u32.to_le_bytes()); // 1 loop
        b.extend_from_slice(&4u32.to_le_bytes()); // 4 segs
        for idx in 0u32..4 {
            b.extend_from_slice(&idx.to_le_bytes());
        }

        let net = decode_vector_network_blob(&b).unwrap();
        assert_eq!(net.vertices.len(), 4);
        assert_eq!(net.segments.len(), 4);
        assert_eq!(net.regions.len(), 1);
        assert!(net.regions[0].even_odd);

        let svg_paths = vector_network_to_svg_paths(&net, 10.0, 5.0, 20.0, 10.0);
        assert_eq!(svg_paths.len(), 1);
        assert!(svg_paths[0].0.contains("M 0.000 0.000"));
        assert!(svg_paths[0].0.contains("L 20.000 10.000"));
        assert!(svg_paths[0].0.ends_with(" Z"));
    }

    #[test]
    fn rejects_oom_vector_network_header_and_nan_coords() {
        let mut oom = Vec::new();
        oom.extend_from_slice(&u32::MAX.to_le_bytes());
        oom.extend_from_slice(&0u32.to_le_bytes());
        oom.extend_from_slice(&0u32.to_le_bytes());
        assert!(decode_vector_network_blob(&oom).is_err());

        let mut nan = Vec::new();
        nan.extend_from_slice(&1u32.to_le_bytes());
        nan.extend_from_slice(&0u32.to_le_bytes());
        nan.extend_from_slice(&0u32.to_le_bytes());
        nan.extend_from_slice(&0u32.to_le_bytes());
        nan.extend_from_slice(&f32::NAN.to_le_bytes());
        nan.extend_from_slice(&0.0f32.to_le_bytes());
        assert!(decode_vector_network_blob(&nan).is_err());
    }
}
