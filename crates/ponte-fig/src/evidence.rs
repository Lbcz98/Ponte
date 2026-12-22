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

fn is_excluded_from_usage(doc: &FigDocument, node: &ponte_core::DesignNode) -> bool {
    if node.style_type.is_some() {
        return false;
    }
    if node.node_type == "SYMBOL" {
        return true;
    }
    let mut cur = node;
    for _ in 0..256 {
        if !cur.visible
            || cur.node_type == "SYMBOL"
            || cur.name.eq_ignore_ascii_case("Internal Only Canvas")
            || (doc.internal_canvas.is_some()
                && doc.guid_to_idx.get(&cur.guid) == doc.internal_canvas.as_ref())
        {
            return true;
        }
        let Some(pg) = cur.parent else {
            break;
        };
        if pg == cur.guid {
            break;
        }
        let Some(parent) = doc.get_node(&pg) else {
            break;
        };
        cur = parent;
    }
    false
}

fn find_style_ref_name(doc: &FigDocument, node: &ponte_core::DesignNode, needle: &str) -> Option<String> {
    node.style_refs.iter().find_map(|(k, g)| {
        if k.to_ascii_lowercase().contains(needle) {
            doc.get_node(g).map(|n| n.name.clone())
        } else {
            None
        }
    })
}

fn derive_default_mode_hint(doc: &FigDocument) -> Option<String> {
    let from_set = doc
        .variables
        .sets
        .iter()
        .find_map(|set| set.modes.iter().find(|m| !m.name.is_empty()));
    if let Some(mode) = from_set {
        return Some(mode.name.clone());
    }
    doc.variables
        .by_guid
        .values()
        .filter_map(|v| Some((v.guid, v.default_mode.as_deref().filter(|s| !s.is_empty())?)))
        .min_by_key(|(guid, _)| *guid)
        .map(|(_, mode)| mode.to_string())
}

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
    // In GUID order: which value and locations a shared observation keeps must not vary by run.
    let mut variables: Vec<_> = doc.variables.by_guid.values().collect();
    variables.sort_by_key(|v| v.guid);
    for var in variables {
        for mode_name in var.values_by_mode.keys() {
            // Resolving from the variable itself lets an alias cross into a collection that
            // names its modes differently: the target then answers in its default mode.
            let resolved = doc.variables.resolve(&var.guid, Some(mode_name));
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
                Some(VariableValue::Float { value }) if value.is_finite() && value >= 0.0 => {
                    let lower = var.name.to_ascii_lowercase();
                    let (cat, formatted) = if lower.contains("weight") {
                        ("fontWeight", format!("{}", value.round() as i64))
                    } else if lower.contains("line-height") || lower.contains("lineheight") {
                        ("lineHeight", format_px(value))
                    } else if lower.contains("opacity") {
                        ("opacity", format!("{value:.2}"))
                    } else if lower.contains("radius") {
                        ("radius", format_px(value))
                    } else if lower.contains("font") || lower.contains("text") {
                        ("fontSize", format_px(value))
                    } else {
                        ("spacing", format_px(value))
                    };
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
        if !node.visible || is_excluded_from_usage(doc, node) {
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
        let fill_style_name = style_name
            .clone()
            .or_else(|| find_style_ref_name(doc, node, "fill"));
        let stroke_style_name = style_name
            .clone()
            .or_else(|| find_style_ref_name(doc, node, "stroke"));
        let text_style_name = style_name
            .clone()
            .or_else(|| find_style_ref_name(doc, node, "text"));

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
                        .or_else(|| fill_style_name.clone());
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
                Paint::GradientLinear {
                    stops,
                    opacity,
                    visible: true,
                    ..
                }
                | Paint::GradientRadial {
                    stops,
                    opacity,
                    visible: true,
                    ..
                }
                | Paint::GradientAngular {
                    stops,
                    opacity,
                    visible: true,
                    ..
                } => {
                    for stop in stops {
                        let hex = stop.color.with_opacity(*opacity).to_hex_rgba();
                        push(
                            "color",
                            hex.clone(),
                            hex,
                            origin,
                            fill_style_name.clone(),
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
                variable_ref,
                ..
            } = paint
            {
                let hex = color.with_opacity(*opacity).to_hex_rgba();
                let vname = variable_ref
                    .and_then(|g| doc.variables.name_of(&g).map(str::to_string))
                    .or_else(|| stroke_style_name.clone());
                push(
                    "color",
                    hex.clone(),
                    hex,
                    origin,
                    vname,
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
                    text_style_name.clone(),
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
                            line_height: ts.resolved_line_height_px().map(|lh| format!("{lh:.2}")),
                            letter_spacing: ts.resolved_letter_spacing_px().map(format_px),
                        }
                    });
                    entry.count += 1;
                }
            }
            if let Some(fw) = ts.font_weight {
                let v = fw.to_string();
                push("fontWeight", v.clone(), v, origin, text_style_name.clone(), None, None, via, &loc);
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
            source_ref: {
                let fname = std::path::Path::new(&doc.path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&doc.path);
                format!("offline:{fname}")
            },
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
            default_mode_hint: derive_default_mode_hint(doc),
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
    if !v.is_finite() {
        return "0px".to_string();
    }
    if (v - v.round()).abs() < 0.01 && v.abs() <= 1e15 {
        format!("{}px", v.round() as i64)
    } else {
        format!("{v:.2}px")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FigMeta, LoadTimings, MediaStats, VariableDef, VariableMode, VariableSet, VariableTable};
    use ponte_core::{Color, DesignNode, Guid};
    use std::collections::HashMap;

    #[test]
    fn excludes_hidden_ancestors_attributes_strokes_and_categorizes_font_weight() {
        let mut vars = VariableTable::default();
        let mode_light = Guid::new(10, 1);
        vars.sets.push(VariableSet {
            guid: Guid::new(10, 0),
            name: "Theme".into(),
            modes: vec![VariableMode {
                id: mode_light,
                name: "Light".into(),
            }],
        });
        let stroke_var = Guid::new(10, 2);
        vars.by_guid.insert(
            stroke_var,
            VariableDef {
                guid: stroke_var,
                name: "border/primary".into(),
                collection: Some("Theme".into()),
                resolved_type: Some("COLOR".into()),
                default_mode: Some("Light".into()),
                values_by_mode: BTreeMap::new(),
            },
        );
        let weight_var = Guid::new(10, 3);
        vars.by_guid.insert(
            weight_var,
            VariableDef {
                guid: weight_var,
                name: "font-weight/bold".into(),
                collection: Some("Theme".into()),
                resolved_type: Some("FLOAT".into()),
                default_mode: Some("Light".into()),
                values_by_mode: BTreeMap::from([("Light".into(), VariableValue::Float { value: 700.0 })]),
            },
        );

        let mut hidden_parent = DesignNode::empty(Guid::new(1, 1), "FRAME");
        hidden_parent.visible = false;
        hidden_parent.children = vec![Guid::new(1, 2)];

        let mut hidden_child = DesignNode::empty(Guid::new(1, 2), "RECTANGLE");
        hidden_child.parent = Some(Guid::new(1, 1));
        hidden_child.visible = true;
        hidden_child.fills.push(Paint::Solid {
            color: Color::new(1.0, 0.0, 1.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });

        let mut vis = DesignNode::empty(Guid::new(2, 1), "RECTANGLE");
        vis.visible = true;
        vis.strokes.push(Paint::Solid {
            color: Color::new(0.0, 1.0, 0.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: Some(stroke_var),
        });

        let nodes = vec![hidden_parent, hidden_child, vis];
        let guid_to_idx: HashMap<Guid, usize> =
            nodes.iter().enumerate().map(|(i, n)| (n.guid, i)).collect();
        let doc = FigDocument {
            path: "/tmp/sample.fig".into(),
            meta: FigMeta {
                file_name: Some("Sample".into()),
                exported_at: None,
            },
            version: 110,
            origin_file_key: None,
            nodes,
            guid_to_idx,
            blobs: Vec::new(),
            pages: Vec::new(),
            internal_canvas: None,
            variables: vars,
            media_stats: MediaStats::default(),
            bytes_consumed: 0,
            total_msg_bytes: 0,
            load_timings: LoadTimings::default(),
            styles_count: 0,
            state_groups_count: 0,
            symbols_count: 0,
            instances_count: 0,
            instances_resolved_locally: 0,
            instances_via_internal_canvas: 0,
        };

        let ev = export_chroma_evidence(&doc, "test");
        assert_eq!(ev.platform.default_mode_hint.as_deref(), Some("Light"));
        assert!(!ev.observations.iter().any(|o| o.value == "#ff00ff"));
        assert!(ev
            .observations
            .iter()
            .any(|o| o.role.as_deref() == Some("border") && o.name.as_deref() == Some("border/primary")));
        assert!(ev
            .observations
            .iter()
            .any(|o| o.category == "fontWeight" && o.value == "700"));
    }

    #[test]
    fn aliases_cross_into_collections_with_other_modes() {
        let mut vars = VariableTable::default();
        for (id, mode, value) in [
            (1, "Light", VariableValue::Alias { target: Guid::new(9, 2) }),
            (2, "Value", VariableValue::Color { value: Color::new(1.0, 0.0, 0.0, 1.0) }),
        ] {
            let guid = Guid::new(9, id);
            vars.by_guid.insert(
                guid,
                VariableDef {
                    guid,
                    name: format!("v{id}"),
                    collection: None,
                    resolved_type: Some("COLOR".into()),
                    default_mode: Some(mode.into()),
                    values_by_mode: BTreeMap::from([(mode.into(), value)]),
                },
            );
        }
        let doc = FigDocument {
            path: "t.fig".into(),
            meta: FigMeta {
                file_name: None,
                exported_at: None,
            },
            version: 110,
            origin_file_key: None,
            nodes: Vec::new(),
            guid_to_idx: HashMap::new(),
            blobs: Vec::new(),
            pages: Vec::new(),
            internal_canvas: None,
            variables: vars,
            media_stats: MediaStats::default(),
            bytes_consumed: 0,
            total_msg_bytes: 0,
            load_timings: LoadTimings::default(),
            styles_count: 0,
            state_groups_count: 0,
            symbols_count: 0,
            instances_count: 0,
            instances_resolved_locally: 0,
            instances_via_internal_canvas: 0,
        };
        let evidence = export_chroma_evidence(&doc, "test");
        assert!(evidence
            .observations
            .iter()
            .any(|o| o.name.as_deref() == Some("v1") && o.mode.as_deref() == Some("Light")));
    }
}
