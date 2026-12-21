use std::collections::{BTreeMap, BTreeSet};

use ponte_core::{
    ChromaEvidence, EvidenceLocation, EvidenceObservation, EvidencePlatform, EvidenceSource,
    EvidenceStats, ObservedFont, ObservedTextStyle, Paint,
};

use crate::scene::FigDocument;
use crate::variables::VariableValue;

#[derive(Default)]
struct ObsAgg {
    raw: String,
    count: usize,
    locations: Vec<String>,
}

type ObsKey = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
);

/// Export a full offline `.fig` file directly into Chroma's `schemaVersion: 1` Evidence format.
pub fn export_chroma_evidence(doc: &FigDocument, source_id: &str) -> ChromaEvidence {
    let mut agg: BTreeMap<ObsKey, ObsAgg> = BTreeMap::new();
    let mut font_map: BTreeMap<String, (BTreeSet<String>, usize, Vec<String>)> = BTreeMap::new();
    let mut style_map: BTreeMap<String, ObservedTextStyle> = BTreeMap::new();

    let mut push = |category: &str,
                    value: String,
                    raw: String,
                    origin: &str,
                    name: Option<String>,
                    role: Option<&str>,
                    mode: Option<String>,
                    via: &str,
                    loc: &str| {
        let key = (
            category.to_string(),
            value,
            origin.to_string(),
            name,
            role.map(str::to_string),
            mode,
            via.to_string(),
        );
        let entry = agg.entry(key).or_insert_with(|| ObsAgg {
            raw,
            count: 0,
            locations: Vec::new(),
        });
        entry.count += 1;
        if entry.locations.len() < 5 && !entry.locations.iter().any(|l| l == loc) {
            entry.locations.push(loc.to_string());
        }
    };

    // 1. Declared Figma variables across all modes.
    for var in doc.variables.by_guid.values() {
        for (mode_name, raw_val) in &var.values_by_mode {
            let resolved = match raw_val {
                VariableValue::Alias { target } => doc.variables.resolve(target, Some(mode_name)),
                other => Some(other.clone()),
            };
            let loc = format!("var:{}", var.guid);
            match resolved {
                Some(VariableValue::Color { value }) => {
                    let hex = value.to_hex_rgba();
                    push(
                        "color",
                        hex.clone(),
                        hex,
                        "declared-token",
                        Some(var.name.clone()),
                        Some("unknown"),
                        Some(mode_name.clone()),
                        "figma-variable",
                        &loc,
                    );
                }
                Some(VariableValue::Float { value }) if value >= 0.0 => {
                    let cat = if var.name.to_ascii_lowercase().contains("radius") {
                        "radius"
                    } else if var.name.to_ascii_lowercase().contains("font")
                        || var.name.to_ascii_lowercase().contains("size")
                    {
                        "fontSize"
                    } else {
                        "spacing"
                    };
                    let formatted = format_px(value);
                    push(
                        cat,
                        formatted.clone(),
                        formatted,
                        "declared-token",
                        Some(var.name.clone()),
                        None,
                        Some(mode_name.clone()),
                        "figma-variable",
                        &loc,
                    );
                }
                _ => {}
            }
        }
    }

    // 2. Visible nodes & styles across the scene graph.
    for node in &doc.nodes {
        if !node.visible {
            continue;
        }
        let loc = format!("node:{}", node.guid);
        let is_style = node.style_type.is_some();
        let via = if is_style { "figma-style" } else { "figma-node" };
        let origin = if is_style { "declared-token" } else { "usage" };
        let style_name = if is_style {
            Some(node.name.clone())
        } else {
            None
        };

        for paint in &node.fills {
            match paint {
                Paint::Solid {
                    color,
                    opacity,
                    visible: true,
                    variable_ref,
                    ..
                } => {
                    let hex = color.with_opacity(*opacity).to_hex_rgba();
                    let role = if node.node_type == "TEXT" {
                        "text"
                    } else {
                        "background"
                    };
                    let vname = variable_ref
                        .and_then(|g| doc.variables.name_of(&g).map(str::to_string))
                        .or_else(|| style_name.clone());
                    push(
                        "color",
                        hex.clone(),
                        hex,
                        origin,
                        vname,
                        Some(role),
                        None,
                        via,
                        &loc,
                    );
                }
                Paint::GradientLinear { stops, visible: true, .. }
                | Paint::GradientRadial { stops, visible: true, .. }
                | Paint::GradientAngular { stops, visible: true, .. } => {
                    for stop in stops {
                        let hex = stop.color.to_hex_rgba();
                        push(
                            "color",
                            hex.clone(),
                            hex,
                            origin,
                            style_name.clone(),
                            Some("gradient-stop"),
                            None,
                            via,
                            &loc,
                        );
                    }
                }
                _ => {}
            }
        }

        for paint in &node.strokes {
            if let Paint::Solid {
                color,
                opacity,
                visible: true,
                ..
            } = paint
            {
                let hex = color.with_opacity(*opacity).to_hex_rgba();
                push(
                    "color",
                    hex.clone(),
                    hex,
                    origin,
                    style_name.clone(),
                    Some("border"),
                    None,
                    via,
                    &loc,
                );
            }
        }

        if node.stroke_weight > 0.0 && !node.strokes.is_empty() {
            let v = format_px(node.stroke_weight);
            push("borderWidth", v.clone(), v, origin, None, None, None, via, &loc);
        }

        if let Some(r) = node.corner_radii.uniform_value()
            && r > 0.0
        {
            let v = format_px(r);
            push("radius", v.clone(), v, origin, None, None, None, via, &loc);
        }

        if let Some(ref al) = node.auto_layout {
            if al.spacing > 0.0 {
                let v = format_px(al.spacing);
                push("spacing", v.clone(), v, "usage", None, None, None, "figma-node", &loc);
            }
            for p in al.padding {
                if p > 0.0 {
                    let v = format_px(p);
                    push("spacing", v.clone(), v, "usage", None, None, None, "figma-node", &loc);
                }
            }
        }

        if let Some(ref ts) = node.text_style {
            if let Some(fs) = ts.font_size
                && fs > 0.0
            {
                let v = format_px(fs);
                push(
                    "fontSize",
                    v.clone(),
                    v.clone(),
                    origin,
                    style_name.clone(),
                    None,
                    None,
                    via,
                    &loc,
                );
                if is_style {
                    let entry = style_map.entry(node.name.clone()).or_insert_with(|| {
                        ObservedTextStyle {
                            font_size: v.clone(),
                            count: 0,
                            files: 1,
                            locations: vec![EvidenceLocation {
                                file: loc.clone(),
                                line: None,
                            }],
                            name: Some(node.name.clone()),
                            font_family: ts.font_family.clone(),
                            font_weight: ts.font_weight.map(|w| w.to_string()),
                            line_height: ts.line_height_px.map(|lh| format!("{lh:.2}")),
                            letter_spacing: ts.letter_spacing.map(format_px),
                        }
                    });
                    entry.count += 1;
                }
            }
            if let Some(fw) = ts.font_weight {
                let v = fw.to_string();
                push("fontWeight", v.clone(), v, origin, style_name.clone(), None, None, via, &loc);
            }
            if let Some(ref fam) = ts.font_family {
                let entry = font_map
                    .entry(fam.clone())
                    .or_insert_with(|| (BTreeSet::new(), 0, Vec::new()));
                if let Some(fw) = ts.font_weight {
                    entry.0.insert(fw.to_string());
                }
                entry.1 += 1;
                if entry.2.len() < 5 {
                    entry.2.push(loc.clone());
                }
            }
        }

        if node.opacity > 0.0 && node.opacity < 0.999 {
            let v = format!("{:.2}", node.opacity);
            push("opacity", v.clone(), v, "usage", None, None, None, "figma-node", &loc);
        }
    }

    let mut observations: Vec<EvidenceObservation> = agg
        .into_iter()
        .map(
            |((category, value, origin, name, role, mode, via), a)| EvidenceObservation {
                category,
                value,
                raw: a.raw,
                origin,
                name,
                role,
                mode,
                via,
                count: a.count,
                files: 1,
                locations: a
                    .locations
                    .into_iter()
                    .map(|file| EvidenceLocation { file, line: None })
                    .collect(),
            },
        )
        .collect();
    observations.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.category.cmp(&b.category)));

    let fonts = font_map
        .into_iter()
        .map(|(family, (weights, count, locs))| ObservedFont {
            family,
            source: "figma-offline".to_string(),
            weights: weights.into_iter().collect(),
            count,
            files: 1,
            locations: locs
                .into_iter()
                .map(|file| EvidenceLocation { file, line: None })
                .collect(),
        })
        .collect();

    let text_styles = style_map.into_values().collect();
    let count = observations.len();

    ChromaEvidence {
        schema_version: 1,
        source: EvidenceSource {
            id: source_id.to_string(),
            kind: "figma".to_string(),
            source_ref: format!("offline:{}", doc.path),
            fed_at: doc
                .meta
                .exported_at
                .clone()
                .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string()),
        },
        stats: EvidenceStats {
            files_scanned: 1,
            files_skipped: 0,
            observations: count,
        },
        platform: EvidencePlatform {
            root_font_size: None,
            frameworks: vec!["figma:offline-kiwi".to_string()],
            default_mode_hint: Some("dark".to_string()),
        },
        observations,
        text_styles,
        fonts,
        warnings: vec![format!(
            "Extracted offline by ponte-fig from {} nodes, {} variables, {} styles.",
            doc.nodes.len(),
            doc.variables.by_guid.len(),
            doc.styles_count
        )],
    }
}

fn format_px(v: f32) -> String {
    if (v - v.round()).abs() < 0.01 {
        format!("{}px", v.round() as i32)
    } else {
        format!("{v:.2}px")
    }
}
