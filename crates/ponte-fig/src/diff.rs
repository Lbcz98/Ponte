use std::collections::BTreeSet;

use ponte_core::{Color, DesignNode, Guid, Paint, PonteError, Result};
use serde::{Deserialize, Serialize};

use crate::scene::FigDocument;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeFieldDiff {
    pub guid: Guid,
    pub name: String,
    pub field: String,
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesignDiff {
    pub added_count: usize,
    pub removed_count: usize,
    pub changed_count: usize,
    #[serde(default)]
    pub truncated: bool,
    pub added_sample: Vec<String>,
    pub removed_sample: Vec<String>,
    pub changes: Vec<NodeFieldDiff>,
}

fn primary_fill_color(node: &DesignNode) -> Option<Color> {
    node.fills.iter().rev().find_map(|p| match p {
        Paint::Solid {
            color,
            opacity,
            visible: true,
            ..
        } => Some(color.with_opacity(*opacity)),
        _ => None,
    })
}

fn primary_stroke_color(node: &DesignNode) -> Option<Color> {
    node.strokes.iter().rev().find_map(|p| match p {
        Paint::Solid {
            color,
            opacity,
            visible: true,
            ..
        } => Some(color.with_opacity(*opacity)),
        _ => None,
    })
}

#[inline]
fn f32_differs(a: f32, b: f32, eps: f32) -> bool {
    match (a.is_finite(), b.is_finite()) {
        (true, true) => (a - b).abs() > eps,
        (false, false) => {
            (a.is_nan() != b.is_nan()) || (a.is_infinite() && a.signum() != b.signum())
        }
        _ => true,
    }
}

fn color_differs(a: Option<Color>, b: Option<Color>) -> bool {
    match (a, b) {
        (None, None) => false,
        (Some(_), None) | (None, Some(_)) => true,
        (Some(ca), Some(cb)) => {
            f32_differs(ca.r, cb.r, 0.004)
                || f32_differs(ca.g, cb.g, 0.004)
                || f32_differs(ca.b, cb.b, 0.004)
                || f32_differs(ca.a, cb.a, 0.004)
        }
    }
}

fn diff_pair(old: &DesignNode, new: &DesignNode, out: &mut Vec<NodeFieldDiff>) {
    if old.name != new.name {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "name".into(),
            before: old.name.clone(),
            after: new.name.clone(),
        });
    }
    if old.visible != new.visible {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "visible".into(),
            before: old.visible.to_string(),
            after: new.visible.to_string(),
        });
    }
    if f32_differs(old.transform.m02, new.transform.m02, 0.1)
        || f32_differs(old.transform.m12, new.transform.m12, 0.1)
    {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "position".into(),
            before: format!("{:.1},{:.1}", old.transform.m02, old.transform.m12),
            after: format!("{:.1},{:.1}", new.transform.m02, new.transform.m12),
        });
    }
    if f32_differs(old.width, new.width, 0.1) || f32_differs(old.height, new.height, 0.1) {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "size".into(),
            before: format!("{:.1}x{:.1}", old.width, old.height),
            after: format!("{:.1}x{:.1}", new.width, new.height),
        });
    }
    if old.text != new.text {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "text".into(),
            before: old.text.clone().unwrap_or_default(),
            after: new.text.clone().unwrap_or_default(),
        });
    }
    let oc = primary_fill_color(old);
    let nc = primary_fill_color(new);
    if color_differs(oc, nc) {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "fill".into(),
            before: oc.map(Color::to_hex_rgba).unwrap_or_default(),
            after: nc.map(Color::to_hex_rgba).unwrap_or_default(),
        });
    }
    let os = primary_stroke_color(old);
    let ns = primary_stroke_color(new);
    if color_differs(os, ns) {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "stroke".into(),
            before: os.map(Color::to_hex_rgba).unwrap_or_default(),
            after: ns.map(Color::to_hex_rgba).unwrap_or_default(),
        });
    }
    if f32_differs(old.stroke_weight, new.stroke_weight, 0.1) {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "stroke_weight".into(),
            before: format!("{:.1}", old.stroke_weight),
            after: format!("{:.1}", new.stroke_weight),
        });
    }
    let r_old = old.corner_radii;
    let r_new = new.corner_radii;
    if f32_differs(r_old.top_left, r_new.top_left, 0.1)
        || f32_differs(r_old.top_right, r_new.top_right, 0.1)
        || f32_differs(r_old.bottom_right, r_new.bottom_right, 0.1)
        || f32_differs(r_old.bottom_left, r_new.bottom_left, 0.1)
    {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "corner_radii".into(),
            before: format!(
                "{:.1},{:.1},{:.1},{:.1}",
                r_old.top_left, r_old.top_right, r_old.bottom_right, r_old.bottom_left
            ),
            after: format!(
                "{:.1},{:.1},{:.1},{:.1}",
                r_new.top_left, r_new.top_right, r_new.bottom_right, r_new.bottom_left
            ),
        });
    }
    if f32_differs(old.opacity, new.opacity, 0.01) {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "opacity".into(),
            before: format!("{:.2}", old.opacity),
            after: format!("{:.2}", new.opacity),
        });
    }
    if old.symbol_id != new.symbol_id {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "symbol_id".into(),
            before: old.symbol_id.map(|g| g.to_string()).unwrap_or_default(),
            after: new.symbol_id.map(|g| g.to_string()).unwrap_or_default(),
        });
    }
    let e_old = serde_json::to_string(&old.effects).unwrap_or_default();
    let e_new = serde_json::to_string(&new.effects).unwrap_or_default();
    if e_old != e_new {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "effects".into(),
            before: format!("{} effects", old.effects.len()),
            after: format!("{} effects", new.effects.len()),
        });
    }
    let al_old = serde_json::to_string(&old.auto_layout).unwrap_or_default();
    let al_new = serde_json::to_string(&new.auto_layout).unwrap_or_default();
    if al_old != al_new {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "auto_layout".into(),
            before: al_old,
            after: al_new,
        });
    }
    if old.layout_child != new.layout_child {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "layout_child".into(),
            before: serde_json::to_string(&old.layout_child).unwrap_or_default(),
            after: serde_json::to_string(&new.layout_child).unwrap_or_default(),
        });
    }
    let ov_old = serde_json::to_string(&old.symbol_overrides).unwrap_or_default();
    let ov_new = serde_json::to_string(&new.symbol_overrides).unwrap_or_default();
    if ov_old != ov_new {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "symbol_overrides".into(),
            before: format!("{} overrides", old.symbol_overrides.len()),
            after: format!("{} overrides", new.symbol_overrides.len()),
        });
    }
    let cp_old = serde_json::to_string(&old.component_prop_assignments).unwrap_or_default();
    let cp_new = serde_json::to_string(&new.component_prop_assignments).unwrap_or_default();
    if cp_old != cp_new {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "component_prop_assignments".into(),
            before: format!("{} props", old.component_prop_assignments.len()),
            after: format!("{} props", new.component_prop_assignments.len()),
        });
    }
    if old.parent != new.parent {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "parent".into(),
            before: old.parent.map(|g| g.to_string()).unwrap_or_default(),
            after: new.parent.map(|g| g.to_string()).unwrap_or_default(),
        });
    }
    if old.children.len() == new.children.len() && old.children != new.children {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "children_order".into(),
            before: format!("{} children", old.children.len()),
            after: "reordered".into(),
        });
    }
    if old.text_style != new.text_style {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "text_style".into(),
            before: format_text_style_summary(old.text_style.as_ref()),
            after: format_text_style_summary(new.text_style.as_ref()),
        });
    }
    if old.blend_mode != new.blend_mode {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "blend_mode".into(),
            before: old.blend_mode.clone().unwrap_or_default(),
            after: new.blend_mode.clone().unwrap_or_default(),
        });
    }
    if f32_differs(old.transform.m00, new.transform.m00, 0.001)
        || f32_differs(old.transform.m01, new.transform.m01, 0.001)
        || f32_differs(old.transform.m10, new.transform.m10, 0.001)
        || f32_differs(old.transform.m11, new.transform.m11, 0.001)
    {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "transform_basis".into(),
            before: format!(
                "{:.3},{:.3},{:.3},{:.3}",
                old.transform.m00, old.transform.m01, old.transform.m10, old.transform.m11
            ),
            after: format!(
                "{:.3},{:.3},{:.3},{:.3}",
                new.transform.m00, new.transform.m01, new.transform.m10, new.transform.m11
            ),
        });
    }
    if old.bound_variables != new.bound_variables {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "bound_variables".into(),
            before: format!("{} bindings", old.bound_variables.len()),
            after: format!("{} bindings", new.bound_variables.len()),
        });
    }
    // Catch non-solid paint changes (gradients, image/video hashes, blend modes, multi-layer fills/strokes).
    if !color_differs(oc, nc) && paints_structurally_differ(&old.fills, &new.fills) {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "fills".into(),
            before: format!("{} fills", old.fills.len()),
            after: format!("{} fills", new.fills.len()),
        });
    }
    if !color_differs(os, ns) && paints_structurally_differ(&old.strokes, &new.strokes) {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "strokes".into(),
            before: format!("{} strokes", old.strokes.len()),
            after: format!("{} strokes", new.strokes.len()),
        });
    }
}

fn format_text_style_summary(ts: Option<&ponte_core::TextStyle>) -> String {
    let Some(t) = ts else {
        return String::new();
    };
    let weight = t
        .font_weight
        .map(|w| w.to_string())
        .unwrap_or_default();
    let size = t
        .font_size
        .map(|s| format!("{s:.1}px"))
        .unwrap_or_default();
    format!(
        "{} {} {}",
        t.font_family.as_deref().unwrap_or(""),
        weight,
        size
    )
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ")
}

fn matrix_differs(a: Option<ponte_core::Matrix2D>, b: Option<ponte_core::Matrix2D>) -> bool {
    match (a, b) {
        (None, None) => false,
        (Some(ma), Some(mb)) => {
            f32_differs(ma.m00, mb.m00, 0.001)
                || f32_differs(ma.m01, mb.m01, 0.001)
                || f32_differs(ma.m02, mb.m02, 0.1)
                || f32_differs(ma.m10, mb.m10, 0.001)
                || f32_differs(ma.m11, mb.m11, 0.001)
                || f32_differs(ma.m12, mb.m12, 0.1)
        }
        _ => true,
    }
}

fn stops_differ(a: &[ponte_core::ColorStop], b: &[ponte_core::ColorStop]) -> bool {
    a.len() != b.len()
        || a.iter().zip(b).any(|(sa, sb)| {
            f32_differs(sa.position, sb.position, 0.001)
                || color_differs(Some(sa.color), Some(sb.color))
        })
}

fn paint_differs(a: &Paint, b: &Paint) -> bool {
    match (a, b) {
        (
            Paint::Solid {
                color: ca,
                opacity: oa,
                visible: va,
                blend_mode: bma,
                variable_ref: vra,
            },
            Paint::Solid {
                color: cb,
                opacity: ob,
                visible: vb,
                blend_mode: bmb,
                variable_ref: vrb,
            },
        ) => {
            va != vb
                || bma != bmb
                || vra != vrb
                || f32_differs(*oa, *ob, 0.004)
                || color_differs(Some(*ca), Some(*cb))
        }
        (
            Paint::GradientLinear {
                stops: sa,
                opacity: oa,
                visible: va,
                transform: ta,
            },
            Paint::GradientLinear {
                stops: sb,
                opacity: ob,
                visible: vb,
                transform: tb,
            },
        )
        | (
            Paint::GradientRadial {
                stops: sa,
                opacity: oa,
                visible: va,
                transform: ta,
            },
            Paint::GradientRadial {
                stops: sb,
                opacity: ob,
                visible: vb,
                transform: tb,
            },
        )
        | (
            Paint::GradientAngular {
                stops: sa,
                opacity: oa,
                visible: va,
                transform: ta,
            },
            Paint::GradientAngular {
                stops: sb,
                opacity: ob,
                visible: vb,
                transform: tb,
            },
        ) => va != vb || f32_differs(*oa, *ob, 0.004) || stops_differ(sa, sb) || matrix_differs(*ta, *tb),
        (
            Paint::Image {
                hash: ha,
                opacity: oa,
                visible: va,
                scale_mode: sma,
                transform: ta,
            },
            Paint::Image {
                hash: hb,
                opacity: ob,
                visible: vb,
                scale_mode: smb,
                transform: tb,
            },
        ) => {
            va != vb
                || ha != hb
                || sma != smb
                || f32_differs(*oa, *ob, 0.004)
                || matrix_differs(*ta, *tb)
        }
        (
            Paint::Video {
                hash: ha,
                opacity: oa,
                visible: va,
            },
            Paint::Video {
                hash: hb,
                opacity: ob,
                visible: vb,
            },
        ) => va != vb || ha != hb || f32_differs(*oa, *ob, 0.004),
        (
            Paint::Other {
                paint_type: ta,
                visible: va,
            },
            Paint::Other {
                paint_type: tb,
                visible: vb,
            },
        ) => va != vb || ta != tb,
        _ => true,
    }
}

fn paints_structurally_differ(a: &[Paint], b: &[Paint]) -> bool {
    a.len() != b.len() || a.iter().zip(b).any(|(pa, pb)| paint_differs(pa, pb))
}

pub fn diff_documents(old_doc: &FigDocument, new_doc: &FigDocument, max_items: usize) -> DesignDiff {
    let old_guids: BTreeSet<Guid> = old_doc.guid_to_idx.keys().copied().collect();
    let new_guids: BTreeSet<Guid> = new_doc.guid_to_idx.keys().copied().collect();

    let mut added_sample = Vec::new();
    let mut added_count = 0usize;
    for g in new_guids.difference(&old_guids) {
        added_count += 1;
        if added_sample.len() < 15
            && let Some(n) = new_doc.get_node(g)
        {
            added_sample.push(format!("{} {} \"{}\"", n.guid, n.node_type, n.name));
        }
    }

    let mut removed_sample = Vec::new();
    let mut removed_count = 0usize;
    for g in old_guids.difference(&new_guids) {
        removed_count += 1;
        if removed_sample.len() < 15
            && let Some(n) = old_doc.get_node(g)
        {
            removed_sample.push(format!("{} {} \"{}\"", n.guid, n.node_type, n.name));
        }
    }

    let mut changes = Vec::new();
    let mut changed_count = 0usize;
    let mut truncated = false;
    for g in old_guids.intersection(&new_guids) {
        if let (Some(a), Some(b)) = (old_doc.get_node(g), new_doc.get_node(g)) {
            let before_len = changes.len();
            diff_pair(a, b, &mut changes);
            if changes.len() > before_len {
                changed_count += 1;
                if changes.len() > max_items {
                    changes.truncate(max_items);
                    truncated = true;
                }
            }
        }
    }

    DesignDiff {
        added_count,
        removed_count,
        changed_count,
        truncated,
        added_sample,
        removed_sample,
        changes,
    }
}

#[allow(clippy::too_many_arguments)]
fn diff_subtrees_rec(
    doc: &FigDocument,
    a: &DesignNode,
    b: &DesignNode,
    depth: usize,
    seen: &mut BTreeSet<(Guid, Guid)>,
    out: &mut DesignDiff,
) {
    if depth > 64 || !seen.insert((a.guid, b.guid)) {
        return;
    }
    let before_len = out.changes.len();
    diff_pair(a, b, &mut out.changes);
    if out.changes.len() > before_len {
        out.changed_count += 1;
    }
    let pair_len = a.children.len().min(b.children.len());
    for i in 0..pair_len {
        if let (Some(ca), Some(cb)) = (doc.get_node(&a.children[i]), doc.get_node(&b.children[i])) {
            diff_subtrees_rec(doc, ca, cb, depth + 1, seen, out);
        }
    }
    if b.children.len() > pair_len {
        for cg in &b.children[pair_len..] {
            out.added_count += 1;
            if out.added_sample.len() < 15
                && let Some(n) = doc.get_node(cg)
            {
                out.added_sample
                    .push(format!("{} {} \"{}\"", n.guid, n.node_type, n.name));
            }
        }
    }
    if a.children.len() > pair_len {
        for cg in &a.children[pair_len..] {
            out.removed_count += 1;
            if out.removed_sample.len() < 15
                && let Some(n) = doc.get_node(cg)
            {
                out.removed_sample
                    .push(format!("{} {} \"{}\"", n.guid, n.node_type, n.name));
            }
        }
    }
}

pub fn diff_subtrees(doc: &FigDocument, guid_a: Guid, guid_b: Guid) -> Result<DesignDiff> {
    let a = doc
        .get_node(&guid_a)
        .ok_or_else(|| PonteError::NodeNotFound(guid_a.to_string()))?;
    let b = doc
        .get_node(&guid_b)
        .ok_or_else(|| PonteError::NodeNotFound(guid_b.to_string()))?;
    let mut out = DesignDiff {
        added_count: 0,
        removed_count: 0,
        changed_count: 0,
        truncated: false,
        added_sample: Vec::new(),
        removed_sample: Vec::new(),
        changes: Vec::new(),
    };
    let mut seen = BTreeSet::new();
    diff_subtrees_rec(doc, a, b, 0, &mut seen, &mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FigMeta, LoadTimings, MediaStats, VariableTable};
    use std::collections::HashMap;

    fn make_doc(nodes: Vec<DesignNode>) -> FigDocument {
        let guid_to_idx = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.guid, i))
            .collect::<HashMap<_, _>>();
        FigDocument {
            path: "t.fig".into(),
            meta: FigMeta {
                file_name: None,
                exported_at: None,
            },
            version: 110,
            origin_file_key: None,
            nodes,
            guid_to_idx,
            blobs: Vec::new(),
            pages: Vec::new(),
            internal_canvas: None,
            variables: VariableTable::default(),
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
        }
    }

    #[test]
    fn diff_is_deterministic_ignores_float_jitter_and_detects_nan_and_missing() {
        let mut a = DesignNode::empty(Guid::new(1, 1), "RECTANGLE");
        a.width = 100.0;
        a.fills.push(Paint::Solid {
            color: Color::new(0.5, 0.5, 0.5, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });
        let mut b = a.clone();
        b.fills = vec![Paint::Solid {
            color: Color::new(0.49999997, 0.5, 0.5, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        }];
        let d_jitter = diff_documents(&make_doc(vec![a.clone()]), &make_doc(vec![b]), 10);
        assert_eq!(d_jitter.changed_count, 0);

        let mut c = a.clone();
        c.width = f32::NAN;
        let d_nan = diff_documents(&make_doc(vec![a.clone()]), &make_doc(vec![c]), 10);
        assert_eq!(d_nan.changed_count, 1);

        let doc_a = make_doc(vec![a]);
        assert!(matches!(
            diff_subtrees(&doc_a, Guid::new(999, 999), Guid::new(1, 1)),
            Err(PonteError::NodeNotFound(_))
        ));
    }

    #[test]
    fn diff_detects_visibility_position_overrides_and_recursive_subtree_changes() {
        let mut inst_a = DesignNode::empty(Guid::new(1, 1), "INSTANCE");
        inst_a.visible = true;
        inst_a.symbol_overrides.push(ponte_core::SymbolOverride {
            guid_path: vec![Guid::new(2, 1)],
            text: Some("Buy now".into()),
            ..Default::default()
        });

        let mut inst_b = inst_a.clone();
        inst_b.visible = false;
        inst_b.transform.m02 = 5000.0;
        inst_b.symbol_overrides[0].text = Some("DELETE ACCOUNT".into());

        let d = diff_documents(&make_doc(vec![inst_a]), &make_doc(vec![inst_b]), 20);
        assert_eq!(d.changed_count, 1);
        let fields: Vec<&str> = d.changes.iter().map(|c| c.field.as_str()).collect();
        assert!(fields.contains(&"visible"));
        assert!(fields.contains(&"position"));
        assert!(fields.contains(&"symbol_overrides"));

        let mut f1 = DesignNode::empty(Guid::new(10, 1), "FRAME");
        f1.children = vec![Guid::new(10, 2)];
        let mut c1 = DesignNode::empty(Guid::new(10, 2), "TEXT");
        c1.parent = Some(Guid::new(10, 1));
        c1.text = Some("Old".into());

        let mut f2 = DesignNode::empty(Guid::new(20, 1), "FRAME");
        f2.children = vec![Guid::new(20, 2)];
        let mut c2 = DesignNode::empty(Guid::new(20, 2), "TEXT");
        c2.parent = Some(Guid::new(20, 1));
        c2.text = Some("New".into());

        let doc = make_doc(vec![f1, c1, f2, c2]);
        let sub = diff_subtrees(&doc, Guid::new(10, 1), Guid::new(20, 1)).unwrap();
        assert!(sub.changed_count >= 1);
        assert!(sub.changes.iter().any(|c| c.field == "text"));
    }

    #[test]
    fn diff_detects_text_style_nan_vs_inf_and_sets_truncated_flag() {
        let mut t1 = DesignNode::empty(Guid::new(5, 1), "TEXT");
        t1.text_style = Some(ponte_core::TextStyle {
            font_family: Some("Inter".into()),
            font_weight: Some(400),
            font_size: Some(16.0),
            ..Default::default()
        });
        let mut t2 = t1.clone();
        t2.text_style.as_mut().unwrap().font_size = Some(20.0);
        t2.blend_mode = Some("MULTIPLY".into());
        t2.width = f32::INFINITY;
        t1.width = f32::NAN;

        let d = diff_documents(&make_doc(vec![t1.clone()]), &make_doc(vec![t2.clone()]), 10);
        assert!(!d.truncated);
        let fields: Vec<&str> = d.changes.iter().map(|c| c.field.as_str()).collect();
        assert!(fields.contains(&"text_style"), "fields={fields:?}");
        assert!(fields.contains(&"blend_mode"), "fields={fields:?}");
        assert!(fields.contains(&"size"), "fields={fields:?}");

        let d_trunc = diff_documents(&make_doc(vec![t1]), &make_doc(vec![t2]), 1);
        assert!(d_trunc.truncated);
        assert_eq!(d_trunc.changes.len(), 1);
    }
}
