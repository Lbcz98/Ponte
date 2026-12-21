use std::collections::HashSet;

use ponte_core::{DesignNode, Guid, Paint};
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

fn primary_fill_hex(node: &DesignNode) -> String {
    node.fills
        .iter()
        .find_map(|p| match p {
            Paint::Solid {
                color,
                opacity,
                visible: true,
                ..
            } => Some(color.with_opacity(*opacity).to_hex_rgba()),
            _ => None,
        })
        .unwrap_or_default()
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
    if (old.width - new.width).abs() > 0.1 || (old.height - new.height).abs() > 0.1 {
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
    let of = primary_fill_hex(old);
    let nf = primary_fill_hex(new);
    if of != nf {
        out.push(NodeFieldDiff {
            guid: new.guid,
            name: new.name.clone(),
            field: "fill".into(),
            before: of,
            after: nf,
        });
    }
    if (old.opacity - new.opacity).abs() > 0.01 {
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
}

pub fn diff_documents(old_doc: &FigDocument, new_doc: &FigDocument, max_items: usize) -> DesignDiff {
    let old_guids: HashSet<Guid> = old_doc.guid_to_idx.keys().copied().collect();
    let new_guids: HashSet<Guid> = new_doc.guid_to_idx.keys().copied().collect();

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

pub fn diff_subtrees(doc: &FigDocument, guid_a: Guid, guid_b: Guid) -> DesignDiff {
    let mut changes = Vec::new();
    let (Some(a), Some(b)) = (doc.get_node(&guid_a), doc.get_node(&guid_b)) else {
        return DesignDiff {
            added_count: 0,
            removed_count: 0,
            changed_count: 0,
            added_sample: Vec::new(),
            removed_sample: Vec::new(),
            changes,
        };
    };
    diff_pair(a, b, &mut changes);
    let changed_count = usize::from(!changes.is_empty());
    DesignDiff {
        added_count: b.children.len().saturating_sub(a.children.len()),
        removed_count: a.children.len().saturating_sub(b.children.len()),
        changed_count,
        added_sample: Vec::new(),
        removed_sample: Vec::new(),
        changes,
    }
}
