use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::boolean::{boolean_path, fitted, Combined};
use ponte_core::{DesignNode, GeometryRef};
use ponte_fig::{decode_vector_network_blob, FigDocument, VectorNetwork, VnSegment};
use skia_safe::{Path, PathBuilder, PathFillType, RRect, Rect, Vector};

/// Decode a Figma binary `commandsBlob` into a `skia_safe::Path`.
/// Opcodes: 0=Z, 1=M x y, 2=L x y, 3=Q cx cy x y, 4=C c1x c1y c2x c2y x y (LE f32).
pub fn commands_blob_to_path(blob: &[u8]) -> Option<Path> {
    let mut pb = PathBuilder::new();
    let mut i = 0usize;
    let mut has_contour = false;
    let mut has_cmd = false;

    let read_f32 = |data: &[u8], pos: &mut usize| -> Option<f32> {
        let end = *pos + 4;
        let s = data.get(*pos..end)?;
        *pos = end;
        let v = f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
        if !v.is_finite() {
            return None;
        }
        Some(v)
    };

    while i < blob.len() {
        let op = blob[i];
        i += 1;
        match op {
            0 => {
                if has_contour {
                    pb.close();
                    has_contour = false;
                }
            }
            1 => {
                let x = read_f32(blob, &mut i)?;
                let y = read_f32(blob, &mut i)?;
                pb.move_to((x, y));
                has_contour = true;
                has_cmd = true;
            }
            2 => {
                let x = read_f32(blob, &mut i)?;
                let y = read_f32(blob, &mut i)?;
                pb.line_to((x, y));
                has_contour = true;
                has_cmd = true;
            }
            3 => {
                let cx = read_f32(blob, &mut i)?;
                let cy = read_f32(blob, &mut i)?;
                let x = read_f32(blob, &mut i)?;
                let y = read_f32(blob, &mut i)?;
                pb.quad_to((cx, cy), (x, y));
                has_contour = true;
                has_cmd = true;
            }
            4 => {
                let c1x = read_f32(blob, &mut i)?;
                let c1y = read_f32(blob, &mut i)?;
                let c2x = read_f32(blob, &mut i)?;
                let c2y = read_f32(blob, &mut i)?;
                let x = read_f32(blob, &mut i)?;
                let y = read_f32(blob, &mut i)?;
                pb.cubic_to((c1x, c1y), (c2x, c2y), (x, y));
                has_contour = true;
                has_cmd = true;
            }
            _ => return None,
        }
    }

    if !has_cmd {
        return None;
    }
    Some(pb.detach())
}

/// Blobs decoded during one render. Many layers, and many references in one
/// layer, can point at the same blob.
#[derive(Default)]
pub struct GeometryCache {
    paths: HashMap<u32, Option<Path>>,
    networks: HashMap<u32, Option<Rc<VectorNetwork>>>,
    pub(crate) combined: Combined,
}

impl GeometryCache {
    fn path(&mut self, doc: &FigDocument, blob_index: u32) -> Option<Path> {
        self.paths
            .entry(blob_index)
            .or_insert_with(|| {
                doc.blobs
                    .get(blob_index as usize)
                    .and_then(|blob| commands_blob_to_path(blob))
            })
            .clone()
    }

    fn network(&mut self, doc: &FigDocument, blob_index: u32) -> Option<Rc<VectorNetwork>> {
        self.networks
            .entry(blob_index)
            .or_insert_with(|| {
                doc.blobs
                    .get(blob_index as usize)
                    .and_then(|blob| decode_vector_network_blob(blob).ok())
                    .map(Rc::new)
            })
            .clone()
    }

    /// The paths behind `refs`, each listed once, and the number that cannot be read.
    pub fn paths(&mut self, doc: &FigDocument, refs: &[GeometryRef]) -> (Vec<Path>, usize) {
        let mut seen = HashSet::new();
        let (mut paths, mut unreadable) = (Vec::new(), 0);
        for g in refs {
            if !seen.insert((g.blob_index, g.winding_nonzero)) {
                continue;
            }
            match self.path(doc, g.blob_index) {
                Some(mut p) => {
                    p.set_fill_type(if g.winding_nonzero {
                        PathFillType::Winding
                    } else {
                        PathFillType::EvenOdd
                    });
                    paths.push(p);
                }
                None => unreadable += 1,
            }
        }
        (paths, unreadable)
    }
}

fn emit_vn_segment(
    pb: &mut PathBuilder,
    net: &VectorNetwork,
    seg: &VnSegment,
    reverse: bool,
    sx: f32,
    sy: f32,
) {
    let (Some(a), Some(b)) = (net.vertices.get(seg.start), net.vertices.get(seg.end)) else {
        return;
    };
    let straight = seg.start_tx.abs() < 1e-4
        && seg.start_ty.abs() < 1e-4
        && seg.end_tx.abs() < 1e-4
        && seg.end_ty.abs() < 1e-4;
    if !reverse {
        if straight {
            pb.line_to((b.x * sx, b.y * sy));
        } else {
            pb.cubic_to(
                ((a.x + seg.start_tx) * sx, (a.y + seg.start_ty) * sy),
                ((b.x + seg.end_tx) * sx, (b.y + seg.end_ty) * sy),
                (b.x * sx, b.y * sy),
            );
        }
    } else if straight {
        pb.line_to((a.x * sx, a.y * sy));
    } else {
        pb.cubic_to(
            ((b.x + seg.end_tx) * sx, (b.y + seg.end_ty) * sy),
            ((a.x + seg.start_tx) * sx, (a.y + seg.start_ty) * sy),
            (a.x * sx, a.y * sy),
        );
    }
}

/// Convert a Figma binary `vectorNetworkBlob` into Skia paths scaled to `target_w x target_h`.
pub fn vector_network_to_paths(
    blob: &[u8],
    norm_w: f32,
    norm_h: f32,
    target_w: f32,
    target_h: f32,
) -> Vec<(Path, bool)> {
    match decode_vector_network_blob(blob) {
        Ok(net) => network_to_paths(&net, norm_w, norm_h, target_w, target_h),
        Err(_) => Vec::new(),
    }
}

fn network_to_paths(
    net: &VectorNetwork,
    norm_w: f32,
    norm_h: f32,
    target_w: f32,
    target_h: f32,
) -> Vec<(Path, bool)> {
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

    if net.regions.is_empty() {
        let mut pb = PathBuilder::new();
        let mut any = false;
        for seg in &net.segments {
            if let Some(a) = net.vertices.get(seg.start) {
                pb.move_to((a.x * sx, a.y * sy));
                emit_vn_segment(&mut pb, net, seg, false, sx, sy);
                any = true;
            }
        }
        return if any {
            vec![(pb.detach(), false)]
        } else {
            Vec::new()
        };
    }

    let mut out = Vec::new();
    for region in &net.regions {
        let mut pb = PathBuilder::new();
        let mut any = false;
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
            pb.move_to((sv.x * sx, sv.y * sy));
            let mut cur_v = start_v;
            for &seg_idx in lp {
                let Some(seg) = net.segments.get(seg_idx) else {
                    continue;
                };
                if seg.start == cur_v {
                    emit_vn_segment(&mut pb, net, seg, false, sx, sy);
                    cur_v = seg.end;
                } else {
                    emit_vn_segment(&mut pb, net, seg, true, sx, sy);
                    cur_v = seg.start;
                }
            }
            pb.close();
            any = true;
        }
        if any {
            let fill_type = if region.even_odd {
                PathFillType::EvenOdd
            } else {
                PathFillType::Winding
            };
            pb.set_fill_type(fill_type);
            out.push((pb.detach(), region.even_odd));
        }
    }
    out
}

/// Build the primary shape fill paths for a node (supporting geometry blobs, vector networks, RRect, Ellipse, Line).
pub fn node_fill_paths(
    doc: &FigDocument,
    node: &DesignNode,
    w: f32,
    h: f32,
    fill_geo: &[GeometryRef],
    cache: &mut GeometryCache,
) -> Vec<Path> {
    if !fill_geo.is_empty() {
        let (paths, _) = cache.paths(doc, fill_geo);
        if !paths.is_empty() {
            return paths;
        }
    }

    if node.is_boolean()
        && let Some(path) = boolean_path(doc, node, cache)
    {
        return vec![fitted(path, (node.width, node.height), (w, h))];
    }

    if let Some(vn) = node.vector_network
        && let Some(net) = cache.network(doc, vn.blob_index)
    {
        let paths: Vec<Path> =
            network_to_paths(&net, vn.normalized_width, vn.normalized_height, w, h)
                .into_iter()
                .map(|(p, _)| p)
                .collect();
        if !paths.is_empty() {
            return paths;
        }
    }

    let rect = Rect::from_xywh(0.0, 0.0, w.max(0.0), h.max(0.0));
    match node.node_type.as_str() {
        "ELLIPSE" => {
            let mut pb = PathBuilder::new();
            pb.add_oval(rect, None, 0);
            vec![pb.detach()]
        }
        "LINE" => {
            let mut pb = PathBuilder::new();
            pb.move_to((0.0, 0.0));
            pb.line_to((w, 0.0));
            vec![pb.detach()]
        }
        "RECTANGLE" | "ROUNDED_RECTANGLE" | "FRAME" | "SYMBOL" | "COMPONENT" | "COMPONENT_SET"
        | "INSTANCE" | "SECTION" | "SLICE" | "GROUP" | "CANVAS" | "TABLE" | "STICKY"
        | "SHAPE_WITH_TEXT" => {
            let mut pb = PathBuilder::new();
            if node.corner_radii.is_zero() {
                pb.add_rect(rect, None, None);
            } else {
                let r = node.corner_radii;
                let max_r = (w.min(h) * 0.5).max(0.0);
                let radii = [
                    Vector::new(r.top_left.min(max_r), r.top_left.min(max_r)),
                    Vector::new(r.top_right.min(max_r), r.top_right.min(max_r)),
                    Vector::new(r.bottom_right.min(max_r), r.bottom_right.min(max_r)),
                    Vector::new(r.bottom_left.min(max_r), r.bottom_left.min(max_r)),
                ];
                let rrect = RRect::new_rect_radii(rect, &radii);
                pb.add_rrect(rrect, None, None);
            }
            vec![pb.detach()]
        }
        _ => Vec::new(),
    }
}

pub fn node_rrect(node: &DesignNode, w: f32, h: f32) -> RRect {
    let rect = Rect::from_xywh(0.0, 0.0, w.max(0.0), h.max(0.0));
    if node.corner_radii.is_zero() {
        RRect::new_rect(rect)
    } else {
        let r = node.corner_radii;
        let max_r = (w.min(h) * 0.5).max(0.0);
        let radii = [
            Vector::new(r.top_left.min(max_r), r.top_left.min(max_r)),
            Vector::new(r.top_right.min(max_r), r.top_right.min(max_r)),
            Vector::new(r.bottom_right.min(max_r), r.bottom_right.min(max_r)),
            Vector::new(r.bottom_left.min(max_r), r.bottom_left.min(max_r)),
        ];
        RRect::new_rect_radii(rect, &radii)
    }
}
