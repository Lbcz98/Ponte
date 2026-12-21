use std::fmt::Write;

use ponte_core::{DesignNode, Guid, Paint, PonteError, Result};

use crate::scene::FigDocument;

/// Decode Figma binary `commandsBlob` path commands into an SVG `d` path string.
/// Opcodes: 0=Z, 1=M x y, 2=L x y, 3=Q cx cy x y, 4=C c1x c1y c2x c2y x y (LE f32 coords).
pub fn decode_commands_blob(blob: &[u8]) -> Result<String> {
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

fn render_node_svg(
    doc: &FigDocument,
    node: &DesignNode,
    origin_x: f32,
    origin_y: f32,
    out: &mut String,
    visiting: &mut Vec<Guid>,
    depth: usize,
) {
    if !node.visible || depth > 256 || visiting.contains(&node.guid) {
        return;
    }
    visiting.push(node.guid);
    let ox = node.abs_bounds.x - origin_x;
    let oy = node.abs_bounds.y - origin_y;
    let fill = first_visible_solid(&node.fills).unwrap_or_else(|| "none".to_string());
    let stroke = first_visible_solid(&node.strokes);

    if !node.fill_geometry.is_empty() || !node.stroke_geometry.is_empty() {
        let _ = writeln!(out, "  <g transform=\"translate({ox:.2} {oy:.2})\">");
        for g in &node.fill_geometry {
            if let Some(blob) = doc.blobs.get(g.blob_index as usize)
                && let Ok(d) = decode_commands_blob(blob)
                && !d.is_empty()
            {
                let rule = if g.winding_nonzero { "nonzero" } else { "evenodd" };
                let _ = writeln!(
                    out,
                    "    <path d=\"{d}\" fill=\"{fill}\" fill-rule=\"{rule}\" />"
                );
            }
        }
        if let Some(ref sc) = stroke {
            for g in &node.stroke_geometry {
                if let Some(blob) = doc.blobs.get(g.blob_index as usize)
                    && let Ok(d) = decode_commands_blob(blob)
                    && !d.is_empty()
                {
                    let _ = writeln!(out, "    <path d=\"{d}\" fill=\"{sc}\" />");
                }
            }
        }
        let _ = writeln!(out, "  </g>");
    } else if let Some(vn) = node.vector_network
        && let Some(blob) = doc.blobs.get(vn.blob_index as usize)
        && let Ok(net) = crate::vector_network::decode_vector_network_blob(blob)
    {
        let paths = crate::vector_network::vector_network_to_svg_paths(
            &net,
            vn.normalized_width,
            vn.normalized_height,
            node.width,
            node.height,
        );
        if !paths.is_empty() {
            let s_attr = stroke
                .as_deref()
                .map(|c| format!(" stroke=\"{c}\" stroke-width=\"{:.2}\"", node.stroke_weight))
                .unwrap_or_default();
            let _ = writeln!(out, "  <g transform=\"translate({ox:.2} {oy:.2})\">");
            for (d, even_odd) in paths {
                let rule = if even_odd { "evenodd" } else { "nonzero" };
                let _ = writeln!(
                    out,
                    "    <path d=\"{d}\" fill=\"{fill}\" fill-rule=\"{rule}\"{s_attr} />"
                );
            }
            let _ = writeln!(out, "  </g>");
        }
    } else if node.node_type == "ELLIPSE" && (fill != "none" || stroke.is_some()) {
        let cx = ox + node.width * 0.5;
        let cy = oy + node.height * 0.5;
        let rx = node.width * 0.5;
        let ry = node.height * 0.5;
        let s_attr = stroke
            .as_deref()
            .map(|c| format!(" stroke=\"{c}\" stroke-width=\"{:.2}\"", node.stroke_weight))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "  <ellipse cx=\"{cx:.2}\" cy=\"{cy:.2}\" rx=\"{rx:.2}\" ry=\"{ry:.2}\" fill=\"{fill}\"{s_attr} />"
        );
    } else if matches!(
        node.node_type.as_str(),
        "RECTANGLE" | "ROUNDED_RECTANGLE" | "FRAME"
    ) && (fill != "none" || stroke.is_some())
    {
        let r_attr = node
            .corner_radii
            .uniform_value()
            .filter(|&r| r > 0.0)
            .map(|r| format!(" rx=\"{r:.2}\""))
            .unwrap_or_default();
        let s_attr = stroke
            .as_deref()
            .map(|c| format!(" stroke=\"{c}\" stroke-width=\"{:.2}\"", node.stroke_weight))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "  <rect x=\"{ox:.2}\" y=\"{oy:.2}\" width=\"{:.2}\" height=\"{:.2}\"{r_attr} fill=\"{fill}\"{s_attr} />",
            node.width, node.height
        );
    }

    for cg in &node.children {
        if let Some(child) = doc.get_node(cg) {
            render_node_svg(doc, child, origin_x, origin_y, out, visiting, depth + 1);
        }
    }
    visiting.pop();
}

pub fn export_node_svg(doc: &FigDocument, guid: &Guid) -> Result<String> {
    let node = doc
        .get_node(guid)
        .ok_or_else(|| PonteError::NodeNotFound(guid.to_string()))?;
    let w = node.width.max(1.0);
    let h = node.height.max(1.0);
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w:.0}\" height=\"{h:.0}\" viewBox=\"0 0 {w:.2} {h:.2}\">\n"
    );
    let mut visiting = Vec::new();
    render_node_svg(
        doc,
        node,
        node.abs_bounds.x,
        node.abs_bounds.y,
        &mut svg,
        &mut visiting,
        0,
    );
    svg.push_str("</svg>\n");
    Ok(svg)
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
