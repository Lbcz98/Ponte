use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::fmt::Write;

use ponte_core::{CornerRadii, DesignNode, GeometryRef, Guid, Matrix2D, Paint, PonteError, Result};

use crate::scene::FigDocument;
use crate::vector_network::{
    decode_vector_network_blob, vector_network_to_svg_paths, VectorNetwork,
};

/// Largest SVG that an export writes. Layers can share path blobs, so output
/// size is not bounded by input size.
const MAX_SVG_BYTES: usize = 32 * 1024 * 1024;

/// Decode Figma binary `commandsBlob` path commands into an SVG `d` path string.
/// Opcodes: 0=Z, 1=M x y, 2=L x y, 3=Q cx cy x y, 4=C c1x c1y c2x c2y x y (LE f32 coords).
pub fn decode_commands_blob(blob: &[u8]) -> Result<String> {
    decode_commands_limited(blob, MAX_SVG_BYTES)
}

fn too_large() -> PonteError {
    PonteError::LimitExceeded(format!("SVG export exceeds {MAX_SVG_BYTES} bytes"))
}

fn decode_commands_limited(blob: &[u8], limit: usize) -> Result<String> {
    let mut d = String::new();
    let mut i = 0usize;
    let read_f32 = |data: &[u8], pos: &mut usize| -> Result<f32> {
        let end = *pos + 4;
        let bytes = data
            .get(*pos..end)
            .ok_or_else(|| PonteError::KiwiDecode("Truncated commandsBlob coordinate".into()))?;
        *pos = end;
        let v = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if !v.is_finite() {
            return Err(PonteError::KiwiDecode(
                "Non-finite commandsBlob coordinate".into(),
            ));
        }
        Ok(v)
    };

    while i < blob.len() {
        if d.len() > limit {
            return Err(too_large());
        }
        let op = blob[i];
        i += 1;
        if !d.is_empty() {
            d.push(' ');
        }
        match op {
            0 => d.push('Z'),
            1 => {
                let x = read_f32(blob, &mut i)?;
                let y = read_f32(blob, &mut i)?;
                let _ = write!(&mut d, "M {x:.3} {y:.3}");
            }
            2 => {
                let x = read_f32(blob, &mut i)?;
                let y = read_f32(blob, &mut i)?;
                let _ = write!(&mut d, "L {x:.3} {y:.3}");
            }
            3 => {
                let cx = read_f32(blob, &mut i)?;
                let cy = read_f32(blob, &mut i)?;
                let x = read_f32(blob, &mut i)?;
                let y = read_f32(blob, &mut i)?;
                let _ = write!(&mut d, "Q {cx:.3} {cy:.3} {x:.3} {y:.3}");
            }
            4 => {
                let c1x = read_f32(blob, &mut i)?;
                let c1y = read_f32(blob, &mut i)?;
                let c2x = read_f32(blob, &mut i)?;
                let c2y = read_f32(blob, &mut i)?;
                let x = read_f32(blob, &mut i)?;
                let y = read_f32(blob, &mut i)?;
                let _ = write!(
                    &mut d,
                    "C {c1x:.3} {c1y:.3} {c2x:.3} {c2y:.3} {x:.3} {y:.3}"
                );
            }
            other => {
                return Err(PonteError::KiwiDecode(format!(
                    "Unknown commandsBlob opcode {other} at offset {}",
                    i - 1
                )));
            }
        }
    }
    Ok(d)
}

fn first_visible_solid(paints: &[Paint]) -> Option<String> {
    paints.iter().find_map(|p| match p {
        Paint::Solid {
            color,
            opacity,
            visible: true,
            ..
        } => Some(color.with_opacity(*opacity).to_hex_rgba()),
        _ => None,
    })
}

/// An outline as the `d` of an SVG path.
pub struct SvgShape {
    pub d: String,
    pub even_odd: bool,
}

struct SvgWriter<'a> {
    /// Works out boolean shapes that the file has no outline for.
    combine: &'a dyn Fn(&DesignNode) -> Option<SvgShape>,
    doc: &'a FigDocument,
    out: String,
    /// Decoded blobs, `None` for unreadable ones, so shared blobs are read once.
    paths: HashMap<u32, Option<String>>,
    networks: HashMap<u32, Option<VectorNetwork>>,
}

impl SvgWriter<'_> {
    fn push(&mut self, parts: std::fmt::Arguments<'_>) -> Result<()> {
        let _ = self.out.write_fmt(parts);
        if self.out.len() > MAX_SVG_BYTES {
            return Err(too_large());
        }
        Ok(())
    }

    /// Write the outlines behind `refs`. Returns whether there was one that can be read.
    fn geometry(&mut self, refs: &[GeometryRef], fill: &str, rule: bool) -> Result<bool> {
        let doc = self.doc;
        let mut is_read = false;
        for g in refs {
            if let Entry::Vacant(slot) = self.paths.entry(g.blob_index) {
                let d = match doc.blobs.get(g.blob_index as usize) {
                    // The renderer reads no outline from an empty blob either.
                    Some(blob) if !blob.is_empty() => match decode_commands_limited(blob, MAX_SVG_BYTES) {
                        Ok(d) => Some(d),
                        Err(e @ PonteError::LimitExceeded(_)) => return Err(e),
                        Err(_) => None,
                    },
                    _ => None,
                };
                slot.insert(d);
            }
            let Some(d) = self.paths[&g.blob_index].as_deref() else { continue };
            // An empty outline is one too: that of shapes that do not meet, for example.
            is_read = true;
            if d.is_empty() {
                continue;
            }
            if self.out.len().saturating_add(d.len()) > MAX_SVG_BYTES {
                return Err(too_large());
            }
            let rule = match (rule, g.winding_nonzero) {
                (false, _) => "",
                (true, true) => " fill-rule=\"nonzero\"",
                (true, false) => " fill-rule=\"evenodd\"",
            };
            let _ = writeln!(self.out, "    <path d=\"{d}\" fill=\"{fill}\"{rule} />");
        }
        Ok(is_read)
    }

    /// Draw a boolean shape without an outline in the file, if it can be worked out.
    fn combined(&mut self, node: &DesignNode, group: &str, fill: &str, stroke: &str) -> Result<bool> {
        let Some(SvgShape { d, even_odd }) = (self.combine)(node) else {
            return Ok(false);
        };
        let rule = if even_odd { "evenodd" } else { "nonzero" };
        self.push(format_args!(
            "  <path transform=\"{group}\" d=\"{d}\" fill=\"{fill}\" fill-rule=\"{rule}\"{stroke} />\n"
        ))?;
        Ok(true)
    }

    /// Draw one layer, without its children. `m` maps the layer into the SVG. Returns whether the
    /// layer already shows what its children are for, like a boolean shape.
    fn node(&mut self, node: &DesignNode, m: Matrix2D) -> Result<bool> {
        let fill = first_visible_solid(&node.fills).unwrap_or_else(|| "none".to_string());
        let stroke = first_visible_solid(&node.strokes);
        let s_attr = stroke
            .as_deref()
            .map(|c| format!(" stroke=\"{c}\" stroke-width=\"{:.2}\"", node.stroke_weight))
            .unwrap_or_default();

        // A layer that is only moved keeps plain coordinates.
        let moved_only = m.m00 == 1.0 && m.m01 == 0.0 && m.m10 == 0.0 && m.m11 == 1.0;
        let group = if moved_only {
            format!("translate({:.2} {:.2})", m.m02, m.m12)
        } else {
            format!(
                "matrix({:.6} {:.6} {:.6} {:.6} {:.2} {:.2})",
                m.m00, m.m10, m.m01, m.m11, m.m02, m.m12
            )
        };
        let (x, y, t_attr) = if moved_only {
            (m.m02, m.m12, String::new())
        } else {
            (0.0, 0.0, format!(" transform=\"{group}\""))
        };

        if !node.fill_geometry.is_empty() || !node.stroke_geometry.is_empty() {
            let start = self.out.len();
            self.push(format_args!("  <g transform=\"{group}\">\n"))?;
            let is_read = self.geometry(&node.fill_geometry, &fill, true)?;
            if node.is_boolean() && !is_read {
                self.out.truncate(start);
                return self.combined(node, &group, &fill, &s_attr);
            }
            if let Some(ref sc) = stroke {
                self.geometry(&node.stroke_geometry, sc, false)?;
            }
            self.push(format_args!("  </g>\n"))?;
            return Ok(node.is_boolean());
        }

        if node.is_boolean() && self.combined(node, &group, &fill, &s_attr)? {
            return Ok(true);
        }

        if let Some(vn) = node.vector_network {
            let doc = self.doc;
            let net = self.networks.entry(vn.blob_index).or_insert_with(|| {
                doc.blobs
                    .get(vn.blob_index as usize)
                    .and_then(|blob| decode_vector_network_blob(blob).ok())
            });
            if let Some(net) = net {
                let paths = vector_network_to_svg_paths(
                    net,
                    vn.normalized_width,
                    vn.normalized_height,
                    node.width,
                    node.height,
                );
                if !paths.is_empty() {
                    self.push(format_args!("  <g transform=\"{group}\">\n"))?;
                    for (d, even_odd) in paths {
                        let rule = if even_odd { "evenodd" } else { "nonzero" };
                        self.push(format_args!(
                            "    <path d=\"{d}\" fill=\"{fill}\" fill-rule=\"{rule}\"{s_attr} />\n"
                        ))?;
                    }
                    self.push(format_args!("  </g>\n"))?;
                }
                return Ok(false);
            }
        }

        if fill == "none" && stroke.is_none() {
            return Ok(false);
        }
        let (w, h) = (node.width, node.height);
        match node.node_type.as_str() {
            "ELLIPSE" => self.push(format_args!(
                "  <ellipse cx=\"{:.2}\" cy=\"{:.2}\" rx=\"{:.2}\" ry=\"{:.2}\" fill=\"{fill}\"{s_attr}{t_attr} />\n",
                x + w * 0.5,
                y + h * 0.5,
                w * 0.5,
                h * 0.5
            )),
            "RECTANGLE" | "ROUNDED_RECTANGLE" | "FRAME" => match node.corner_radii.uniform_value() {
                Some(r) => {
                    let r_attr = if r > 0.0 {
                        format!(" rx=\"{r:.2}\"")
                    } else {
                        String::new()
                    };
                    self.push(format_args!(
                        "  <rect x=\"{x:.2}\" y=\"{y:.2}\" width=\"{w:.2}\" height=\"{h:.2}\"{r_attr} fill=\"{fill}\"{s_attr}{t_attr} />\n"
                    ))
                }
                None => {
                    let d = rounded_path(x, y, w, h, node.corner_radii);
                    self.push(format_args!(
                        "  <path d=\"{d}\" fill=\"{fill}\"{s_attr}{t_attr} />\n"
                    ))
                }
            },
            _ => Ok(()),
        }?;
        Ok(false)
    }
}

/// A rectangle with its own radius at each corner, scaled down like CSS when
/// two radii do not fit on a side.
fn rounded_path(x: f32, y: f32, w: f32, h: f32, radii: CornerRadii) -> String {
    let CornerRadii {
        top_left: tl,
        top_right: tr,
        bottom_right: br,
        bottom_left: bl,
    } = radii;
    let fit = |side: f32, sum: f32| if sum > side { side / sum } else { 1.0 };
    let k = fit(w, tl + tr)
        .min(fit(w, bl + br))
        .min(fit(h, tl + bl))
        .min(fit(h, tr + br));
    let (tl, tr, br, bl) = (tl * k, tr * k, br * k, bl * k);
    let (right, bottom) = (x + w, y + h);
    format!(
        "M {:.2} {y:.2} H {:.2} A {tr:.2} {tr:.2} 0 0 1 {right:.2} {:.2} \
         V {:.2} A {br:.2} {br:.2} 0 0 1 {:.2} {bottom:.2} \
         H {:.2} A {bl:.2} {bl:.2} 0 0 1 {x:.2} {:.2} \
         V {:.2} A {tl:.2} {tl:.2} 0 0 1 {:.2} {y:.2} Z",
        x + tl,
        right - tr,
        y + tr,
        bottom - br,
        right - br,
        x + bl,
        bottom - bl,
        y + tl,
        x + tl,
    )
}

enum Step {
    Draw(Guid, Matrix2D),
    Close,
}

/// Export a layer as SVG. A boolean shape without an outline in the file shows its operands: this
/// crate cannot combine them.
pub fn export_node_svg(doc: &FigDocument, guid: &Guid) -> Result<String> {
    export_node_svg_with(doc, guid, &|_| None)
}

/// [`export_node_svg`], with `combine` for boolean shapes without an outline in the file.
pub fn export_node_svg_with(
    doc: &FigDocument,
    guid: &Guid,
    combine: &dyn Fn(&DesignNode) -> Option<SvgShape>,
) -> Result<String> {
    let node = doc
        .get_node(guid)
        .ok_or_else(|| PonteError::NodeNotFound(guid.to_string()))?;
    let world_of = |node: &DesignNode, parent: Matrix2D| match node.node_type.as_str() {
        "CANVAS" | "DOCUMENT" => Matrix2D::identity(),
        _ => parent.multiply(node.transform),
    };
    let parent = doc.parent_world_transform(guid);
    let bounds = world_of(node, parent).transform_rect(node.width, node.height);
    let w = bounds.width.max(1.0);
    let h = bounds.height.max(1.0);
    let mut writer = SvgWriter {
        doc,
        combine,
        out: format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.0}\" height=\"{h:.0}\" viewBox=\"0 0 {w:.2} {h:.2}\">\n"
        ),
        paths: HashMap::new(),
        networks: HashMap::new(),
    };
    let to_svg = Matrix2D {
        m02: -bounds.x,
        m12: -bounds.y,
        ..Matrix2D::identity()
    };

    // An explicit stack: layers may be nested deeper than the call stack allows.
    let mut visited = HashSet::new();
    let mut stack = vec![Step::Draw(*guid, parent)];
    while let Some(step) = stack.pop() {
        let Step::Draw(guid, parent) = step else {
            writer.push(format_args!("  </g>\n"))?;
            continue;
        };
        let Some(node) = doc.get_node(&guid) else {
            continue;
        };
        if !node.visible || !visited.insert(guid) {
            continue;
        }
        let world = world_of(node, parent);
        if node.opacity < 1.0 {
            writer.push(format_args!("  <g opacity=\"{:.3}\">\n", node.opacity))?;
            stack.push(Step::Close);
        }
        if !writer.node(node, to_svg.multiply(world))? {
            stack.extend(node.children.iter().rev().map(|c| Step::Draw(*c, world)));
        }
    }
    writer.push(format_args!("</svg>\n"))?;
    Ok(writer.out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_commands_blob_paths() {
        let mut blob = Vec::new();
        blob.push(1); // M
        blob.extend_from_slice(&0.0f32.to_le_bytes());
        blob.extend_from_slice(&0.0f32.to_le_bytes());
        blob.push(2); // L
        blob.extend_from_slice(&10.0f32.to_le_bytes());
        blob.extend_from_slice(&5.0f32.to_le_bytes());
        blob.push(0); // Z

        let d = decode_commands_blob(&blob).unwrap();
        assert_eq!(d, "M 0.000 0.000 L 10.000 5.000 Z");
    }

    #[test]
    fn rejects_nan_commands_blob_and_handles_cyclic_svg_export() {
        let mut blob = Vec::new();
        blob.push(1);
        blob.extend_from_slice(&f32::NAN.to_le_bytes());
        blob.extend_from_slice(&0.0f32.to_le_bytes());
        assert!(decode_commands_blob(&blob).is_err());

        let g = Guid::new(1, 1);
        let mut node = DesignNode::empty(g, "FRAME");
        node.parent = Some(g);
        node.children = vec![g];
        node.width = 40.0;
        node.height = 40.0;
        let doc = FigDocument {
            path: "cycle.fig".into(),
            meta: crate::FigMeta {
                file_name: None,
                exported_at: None,
            },
            version: 110,
            origin_file_key: None,
            nodes: vec![node],
            guid_to_idx: std::collections::HashMap::from([(g, 0)]),
            blobs: Vec::new(),
            pages: Vec::new(),
            internal_canvas: None,
            variables: crate::VariableTable::default(),
            media_stats: crate::MediaStats::default(),
            bytes_consumed: 0,
            total_msg_bytes: 0,
            load_timings: crate::LoadTimings::default(),
            styles_count: 0,
            state_groups_count: 0,
            symbols_count: 0,
            instances_count: 0,
            instances_resolved_locally: 0,
            instances_via_internal_canvas: 0,
        };
        let svg = export_node_svg(&doc, &g).unwrap();
        assert!(svg.starts_with("<svg"));
    }
}
