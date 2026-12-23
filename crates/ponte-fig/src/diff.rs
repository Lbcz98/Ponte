use std::collections::{BTreeSet, HashMap, VecDeque};
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};

use ponte_core::{Color, DesignNode, GeometryRef, Guid, Paint, PonteError, Result, SymbolOverride};
use serde::{Deserialize, Serialize};

use crate::scene::FigDocument;
use crate::variables::{VariableDef, VariableValue};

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

/// Blob indices mean nothing outside their own file, so geometry is compared by content.
struct Blobs(Vec<u64>);

impl Blobs {
    fn of(doc: &FigDocument) -> Self {
        let hasher = BuildHasherDefault::<DefaultHasher>::default();
        Self(doc.blobs.iter().map(|blob| hasher.hash_one(blob)).collect())
    }

    fn get(&self, index: u32) -> Option<u64> {
        self.0.get(index as usize).copied()
    }

    fn geometry(&self, refs: &[GeometryRef]) -> Vec<(bool, Option<u64>)> {
        refs.iter()
            .map(|r| (r.winding_nonzero, self.get(r.blob_index)))
            .collect()
    }

    fn glyphs(&self, node: &DesignNode) -> Vec<(Option<u64>, [u32; 4])> {
        node.derived_glyphs
            .iter()
            .map(|g| {
                let placement = [g.x, g.y, g.font_size, g.rotation].map(f32::to_bits);
                (self.get(g.blob_index), placement)
            })
            .collect()
    }

    /// Overrides in layer order, with every blob index replaced by what it points at.
    fn overrides(&self, list: &[SymbolOverride]) -> Vec<String> {
        let mut sorted: Vec<&SymbolOverride> = list.iter().collect();
        sorted.sort_by(|a, b| a.guid_path.cmp(&b.guid_path));
        sorted
            .into_iter()
            .map(|entry| {
                let mut plain = entry.clone();
                let mut content = Vec::new();
                let geometry = [&mut plain.fill_geometry, &mut plain.stroke_geometry];
                for r in geometry.into_iter().flatten().flatten() {
                    content.push(self.get(std::mem::take(&mut r.blob_index)));
                }
                for g in plain.derived_glyphs.iter_mut().flatten() {
                    content.push(self.get(std::mem::take(&mut g.blob_index)));
                }
                plain.component_prop_assignments.sort_by_key(|a| a.def_id);
                format!("{}{content:?}", serde_json::to_string(&plain).unwrap_or_default())
            })
            .collect()
    }
}

struct Sides {
    old: Blobs,
    new: Blobs,
    /// Comparing two subtrees of one file, where matching layers have different GUIDs.
    subtrees: bool,
}

fn push(out: &mut Vec<NodeFieldDiff>, node: &DesignNode, field: &str, before: String, after: String) {
    out.push(NodeFieldDiff {
        guid: node.guid,
        name: node.name.clone(),
        field: field.into(),
        before,
        after,
    });
}

fn json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// Fields that are compared exactly and have no summary of their own.
fn diff_exact_fields(
    sides: &Sides,
    old: &DesignNode,
    new: &DesignNode,
    out: &mut Vec<NodeFieldDiff>,
) {
    macro_rules! exact {
        ($field:ident) => {
            if old.$field != new.$field {
                push(out, new, stringify!($field), json(&old.$field), json(&new.$field));
            }
        };
    }
    exact!(node_type);
    exact!(is_mask);
    exact!(mask_type);
    exact!(instance_scale);
    exact!(clips_content);
    exact!(resize_to_fit);
    exact!(stroke_align);
    exact!(overridden_symbol_id);
    exact!(component_key);
    exact!(source_library_key);
    exact!(is_state_group);
    exact!(style_type);
    exact!(style_refs);
    exact!(component_props);

    let prop_refs = |node: &DesignNode| {
        let mut refs: Vec<String> = node.component_prop_refs.iter().map(json).collect();
        refs.sort();
        refs
    };
    if prop_refs(old) != prop_refs(new) {
        push(
            out,
            new,
            "component_prop_refs",
            json(&old.component_prop_refs),
            json(&new.component_prop_refs),
        );
    }
    let prop_defs = |node: &DesignNode| {
        let mut defs = node.component_prop_defs.clone();
        defs.sort_by_key(|d| d.def_id);
        json(&defs)
    };
    if prop_defs(old) != prop_defs(new) {
        push(out, new, "component_prop_defs", prop_defs(old), prop_defs(new));
    }

    let network = |blobs: &Blobs, node: &DesignNode| {
        node.vector_network.map(|n| {
            let size = [n.normalized_width, n.normalized_height].map(f32::to_bits);
            (blobs.get(n.blob_index), size)
        })
    };
    let shapes = [
        (
            "fill_geometry",
            sides.old.geometry(&old.fill_geometry) != sides.new.geometry(&new.fill_geometry),
        ),
        (
            "stroke_geometry",
            sides.old.geometry(&old.stroke_geometry) != sides.new.geometry(&new.stroke_geometry),
        ),
        (
            "vector_network",
            network(&sides.old, old) != network(&sides.new, new),
        ),
        ("glyphs", sides.old.glyphs(old) != sides.new.glyphs(new)),
    ];
    for (field, differs) in shapes {
        if differs {
            push(out, new, field, String::new(), "changed".into());
        }
    }
    if sides.old.overrides(&old.derived_symbol_data) != sides.new.overrides(&new.derived_symbol_data)
    {
        push(
            out,
            new,
            "derived_symbol_data",
            format!("{} entries", old.derived_symbol_data.len()),
            format!("{} entries", new.derived_symbol_data.len()),
        );
    }
}

/// `root` marks the two layers a subtree comparison started from: where they sit is not a change.
fn diff_pair(
    sides: &Sides,
    root: bool,
    old: &DesignNode,
    new: &DesignNode,
    out: &mut Vec<NodeFieldDiff>,
) {
    diff_exact_fields(sides, old, new, out);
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
    let placement = sides.subtrees && root;
    if !placement
        && (f32_differs(old.transform.m02, new.transform.m02, 0.1)
            || f32_differs(old.transform.m12, new.transform.m12, 0.1))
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
    if old.boolean_operation != new.boolean_operation {
        let label = |n: &DesignNode| n.boolean_operation.map_or("", |o| o.label()).to_lowercase();
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "boolean_operation".into(),
            before: label(old),
            after: label(new),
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
    if sides.old.overrides(&old.symbol_overrides) != sides.new.overrides(&new.symbol_overrides) {
        push(
            out,
            new,
            "symbol_overrides",
            format!("{} overrides", old.symbol_overrides.len()),
            format!("{} overrides", new.symbol_overrides.len()),
        );
    }
    let assignments = |node: &DesignNode| {
        let mut list = node.component_prop_assignments.clone();
        list.sort_by_key(|a| a.def_id);
        json(&list)
    };
    if assignments(old) != assignments(new) {
        push(
            out,
            new,
            "component_prop_assignments",
            format!("{} props", old.component_prop_assignments.len()),
            format!("{} props", new.component_prop_assignments.len()),
        );
    }
    // Between two subtrees the GUIDs differ by construction; the recursion reports their order.
    if !sides.subtrees {
        if old.parent != new.parent {
            push(
                out,
                new,
                "parent",
                old.parent.map(|g| g.to_string()).unwrap_or_default(),
                new.parent.map(|g| g.to_string()).unwrap_or_default(),
            );
        }
        let kept = |list: &[Guid], other: &[Guid]| {
            let other: BTreeSet<&Guid> = other.iter().collect();
            list.iter().filter(|g| other.contains(g)).copied().collect::<Vec<_>>()
        };
        if kept(&old.children, &new.children) != kept(&new.children, &old.children) {
            push(
                out,
                new,
                "children_order",
                format!("{} children", old.children.len()),
                "reordered".into(),
            );
        }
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
                scale_mode: sma,
                transform: ta,
            },
            Paint::Video {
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
            Paint::Shader { source: sa, opacity: oa, visible: va },
            Paint::Shader { source: sb, opacity: ob, visible: vb },
        ) => va != vb || sa != sb || f32_differs(*oa, *ob, 0.004),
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

    let sides = Sides {
        old: Blobs::of(old_doc),
        new: Blobs::of(new_doc),
        subtrees: false,
    };
    let mut changes = Vec::new();
    let mut changed_count = diff_variables(old_doc, new_doc, &mut changes);
    let mut truncated = changes.len() > max_items;
    changes.truncate(max_items);
    for g in old_guids.intersection(&new_guids) {
        if let (Some(a), Some(b)) = (old_doc.get_node(g), new_doc.get_node(g)) {
            let before_len = changes.len();
            diff_pair(&sides, false, a, b, &mut changes);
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

fn value_differs(a: Option<&VariableValue>, b: Option<&VariableValue>) -> bool {
    match (a, b) {
        (Some(VariableValue::Color { value: a }), Some(VariableValue::Color { value: b })) => {
            color_differs(Some(*a), Some(*b))
        }
        _ => a.map(|v| json(&v)) != b.map(|v| json(&v)),
    }
}

fn value_text(value: Option<&VariableValue>) -> String {
    match value {
        None => String::new(),
        Some(VariableValue::Color { value }) => value.to_hex_rgba(),
        Some(VariableValue::Alias { target }) => format!("alias {target}"),
        Some(other) => json(&other),
    }
}

/// Appends variable changes and returns how many variables they touch.
fn diff_variables(
    old_doc: &FigDocument,
    new_doc: &FigDocument,
    out: &mut Vec<NodeFieldDiff>,
) -> usize {
    let (old, new) = (&old_doc.variables.by_guid, &new_doc.variables.by_guid);
    let guids: BTreeSet<Guid> = old.keys().chain(new.keys()).copied().collect();
    let mut changed = 0;
    for guid in guids {
        let before_len = out.len();
        let mut add = |def: &VariableDef, field: String, before: String, after: String| {
            out.push(NodeFieldDiff {
                guid,
                name: def.name.clone(),
                field,
                before,
                after,
            });
        };
        match (old.get(&guid), new.get(&guid)) {
            (Some(a), Some(b)) => {
                if a.name != b.name {
                    add(b, "variable_name".into(), a.name.clone(), b.name.clone());
                }
                if a.default_mode != b.default_mode {
                    add(
                        b,
                        "variable_default_mode".into(),
                        a.default_mode.clone().unwrap_or_default(),
                        b.default_mode.clone().unwrap_or_default(),
                    );
                }
                let modes: BTreeSet<&String> =
                    a.values_by_mode.keys().chain(b.values_by_mode.keys()).collect();
                for mode in modes {
                    let (x, y) = (a.values_by_mode.get(mode), b.values_by_mode.get(mode));
                    if value_differs(x, y) {
                        add(b, format!("variable[{mode}]"), value_text(x), value_text(y));
                    }
                }
            }
            (Some(a), None) => add(a, "variable".into(), "present".into(), "removed".into()),
            (None, Some(b)) => add(b, "variable".into(), "absent".into(), "added".into()),
            (None, None) => {}
        }
        changed += usize::from(out.len() > before_len);
    }
    changed
}

/// Which old child each new child is: the same content first, then the same name and type, then
/// the same type, so inserting or removing a layer does not shift every pair after it.
fn match_children(old: &[&DesignNode], new: &[&DesignNode]) -> Vec<Option<usize>> {
    let keys: [fn(&DesignNode) -> String; 3] = [
        |n| {
            format!(
                "{:?}",
                (&n.node_type, &n.name, n.width.to_bits(), n.height.to_bits(), &n.text)
            )
        },
        |n| format!("{:?}", (&n.node_type, &n.name)),
        |n| n.node_type.clone(),
    ];
    let mut matched: Vec<Option<usize>> = vec![None; new.len()];
    let mut used = vec![false; old.len()];
    for key in keys {
        let mut free: HashMap<String, VecDeque<usize>> = HashMap::new();
        for (i, node) in old.iter().enumerate().filter(|(i, _)| !used[*i]) {
            free.entry(key(node)).or_default().push_back(i);
        }
        for (j, node) in new.iter().enumerate() {
            if matched[j].is_none()
                && let Some(i) = free.get_mut(&key(node)).and_then(VecDeque::pop_front)
            {
                matched[j] = Some(i);
                used[i] = true;
            }
        }
    }
    matched
}

fn sample(list: &mut Vec<String>, node: &DesignNode) {
    if list.len() < 15 {
        list.push(format!("{} {} \"{}\"", node.guid, node.node_type, node.name));
    }
}

fn diff_subtrees_rec(
    sides: &Sides,
    doc: &FigDocument,
    a: &DesignNode,
    b: &DesignNode,
    depth: usize,
    seen: &mut BTreeSet<(Guid, Guid)>,
    out: &mut DesignDiff,
) {
    if depth > 64 {
        out.truncated = true;
        return;
    }
    if !seen.insert((a.guid, b.guid)) {
        return;
    }
    let before_len = out.changes.len();
    diff_pair(sides, depth == 0, a, b, &mut out.changes);

    let children = |node: &DesignNode| -> Vec<&DesignNode> {
        node.children.iter().filter_map(|g| doc.get_node(g)).collect()
    };
    let (old, new) = (children(a), children(b));
    let matched = match_children(&old, &new);
    if !matched.iter().flatten().is_sorted() {
        push(
            &mut out.changes,
            b,
            "children_order",
            format!("{} children", old.len()),
            "reordered".into(),
        );
    }
    if out.changes.len() > before_len {
        out.changed_count += 1;
    }
    let mut kept = BTreeSet::new();
    for (child, old_index) in new.iter().zip(&matched) {
        match old_index {
            Some(i) => {
                kept.insert(*i);
                diff_subtrees_rec(sides, doc, old[*i], child, depth + 1, seen, out);
            }
            None => {
                out.added_count += 1;
                sample(&mut out.added_sample, child);
            }
        }
    }
    for (_, child) in old.iter().enumerate().filter(|(i, _)| !kept.contains(i)) {
        out.removed_count += 1;
        sample(&mut out.removed_sample, child);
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
    let sides = Sides {
        old: Blobs::of(doc),
        new: Blobs::of(doc),
        subtrees: true,
    };
    let mut seen = BTreeSet::new();
    diff_subtrees_rec(&sides, doc, a, b, 0, &mut seen, &mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FigMeta, LoadTimings, MediaStats, VariableTable};
    use std::collections::{BTreeMap, HashMap};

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

    #[test]
    fn diff_reports_structural_and_variable_changes_but_not_reordering() {
        let mut node = DesignNode::empty(Guid::new(1, 1), "INSTANCE");
        node.fill_geometry = vec![GeometryRef {
            blob_index: 0,
            winding_nonzero: true,
        }];
        node.symbol_overrides = [2, 3]
            .map(|id| SymbolOverride {
                guid_path: vec![Guid::new(id, 1)],
                ..Default::default()
            })
            .to_vec();
        let mut old = make_doc(vec![node.clone()]);
        old.blobs = vec![vec![1, 2, 3]];

        // The same content under another blob index, with the overrides swapped, is no change.
        let mut same = node.clone();
        same.symbol_overrides.reverse();
        same.fill_geometry[0].blob_index = 1;
        let mut new = make_doc(vec![same]);
        new.blobs = vec![vec![9], vec![1, 2, 3]];
        assert_eq!(diff_documents(&old, &new, 20).changed_count, 0);

        let mut changed = node;
        changed.is_mask = true;
        changed.clips_content = true;
        changed.component_key = Some("k".into());
        changed.overridden_symbol_id = Some(Guid::new(9, 9));
        let mut new = make_doc(vec![changed]);
        new.blobs = vec![vec![3, 2, 1]];
        let var = Guid::new(4, 4);
        for (doc, value) in [(&mut old, 1.0), (&mut new, 2.0)] {
            let def = VariableDef {
                guid: var,
                name: "gap".into(),
                collection: None,
                resolved_type: None,
                default_mode: None,
                values_by_mode: BTreeMap::from([("M".into(), VariableValue::Float { value })]),
            };
            doc.variables.by_guid.insert(var, def);
        }
        let diff = diff_documents(&old, &new, 20);
        let fields: Vec<&str> = diff.changes.iter().map(|c| c.field.as_str()).collect();
        for field in [
            "is_mask",
            "clips_content",
            "component_key",
            "overridden_symbol_id",
            "fill_geometry",
            "variable[M]",
        ] {
            assert!(fields.contains(&field), "{field} missing from {fields:?}");
        }
        assert_eq!(diff.changed_count, 2);
    }

    #[test]
    fn subtree_diff_matches_children_across_copies_and_insertions() {
        let mut nodes = Vec::new();
        for (session, names) in [(1, &["a", "b"][..]), (2, &["a", "b"]), (3, &["new", "a", "b"])] {
            let mut frame = DesignNode::empty(Guid::new(session, 0), "FRAME");
            frame.transform.m02 = session as f32 * 100.0;
            for (i, name) in names.iter().enumerate() {
                let mut child = DesignNode::empty(Guid::new(session, i as u32 + 1), "RECTANGLE");
                child.name = (*name).into();
                child.parent = Some(frame.guid);
                frame.children.push(child.guid);
                nodes.push(child);
            }
            nodes.push(frame);
        }
        let doc = make_doc(nodes);
        let copy = diff_subtrees(&doc, Guid::new(1, 0), Guid::new(2, 0)).unwrap();
        assert_eq!((copy.changed_count, copy.added_count, copy.removed_count), (0, 0, 0));
        let inserted = diff_subtrees(&doc, Guid::new(1, 0), Guid::new(3, 0)).unwrap();
        assert_eq!((inserted.changed_count, inserted.added_count), (0, 1));
    }
}
