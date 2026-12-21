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
    if a.is_nan() || b.is_nan() {
        a.is_nan() != b.is_nan()
    } else {
        (a - b).abs() > eps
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
    for g in old_guids.intersection(&new_guids) {
        if let (Some(a), Some(b)) = (old_doc.get_node(g), new_doc.get_node(g)) {
            let before_len = changes.len();
            diff_pair(a, b, &mut changes);
            if changes.len() > before_len {
                changed_count += 1;
                if changes.len() >= max_items {
                    changes.truncate(max_items);
                }
            }
        }
    }

    DesignDiff {
        added_count,
        removed_count,
        changed_count,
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
}
