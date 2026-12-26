use std::collections::{BTreeMap, HashMap};

use ponte_core::Guid;
use serde::{Deserialize, Serialize};

use crate::scene::FigDocument;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibrarySymbolEntry {
    pub library_name: String,
    pub symbol_guid: Guid,
    pub symbol_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_set_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_key: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variant_props: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedInstance {
    pub instance_guid: Guid,
    pub instance_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_symbol_guid: Option<Guid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_set_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_method: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variant_props: BTreeMap<String, String>,
    pub raw_overrides_count: usize,
}

/// Multi-library index enabling cross-file `componentKey` and `publishID` resolution.
#[derive(Debug, Default)]
pub struct LibraryIndex {
    pub libraries: Vec<String>,
    by_component_key: HashMap<String, LibrarySymbolEntry>,
    by_publish_id: HashMap<Guid, Vec<LibrarySymbolEntry>>,
    by_guid: HashMap<Guid, Vec<LibrarySymbolEntry>>,
    total_symbols: usize,
    attachments: HashMap<u32, String>,
}

fn pick_entry<'a>(
    entries: &'a [LibrarySymbolEntry],
    symbol_name: &str,
    component_set_name: Option<&str>,
) -> Option<&'a LibrarySymbolEntry> {
    if entries.len() == 1 {
        return Some(&entries[0]);
    }
    let matches: Vec<&LibrarySymbolEntry> = entries
        .iter()
        .filter(|e| {
            e.symbol_name == symbol_name
                || (component_set_name.is_some()
                    && e.component_set_name.as_deref() == component_set_name)
        })
        .collect();
    if matches.len() == 1 {
        Some(matches[0])
    } else {
        None
    }
}

impl LibraryIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Linked instances know their source even if the library has never been published.
    pub fn register_attachment(&mut self, session: u32, name: String) {
        self.attachments.insert(session, name);
    }

    pub fn add_library(&mut self, doc: &FigDocument) {
        let lib_name = doc
            .meta
            .file_name
            .clone()
            .unwrap_or_else(|| doc.path.clone());
        self.libraries.push(lib_name.clone());

        for node in &doc.nodes {
            if node.node_type != "SYMBOL" {
                continue;
            }
            let component_set_name = node
                .parent
                .and_then(|pg| doc.get_node(&pg))
                .filter(|p| p.is_state_group)
                .map(|p| p.name.clone());
            let variant_props = FigDocument::parse_variant_props(&node.name);
            let entry = LibrarySymbolEntry {
                library_name: lib_name.clone(),
                symbol_guid: node.guid,
                symbol_name: node.name.clone(),
                component_set_name,
                component_key: node.component_key.clone(),
                variant_props,
            };
            if let Some(ref ck) = node.component_key
                && !ck.is_empty()
            {
                self.by_component_key.insert(ck.clone(), entry.clone());
            }
            if let Some(pid) = node.publish_id {
                self.by_publish_id
                    .entry(pid)
                    .or_default()
                    .push(entry.clone());
            }
            self.by_guid.entry(node.guid).or_default().push(entry);
            self.total_symbols += 1;
        }
    }

    pub fn symbol_count(&self) -> usize {
        self.total_symbols
    }

    pub fn resolve_instance(&self, doc: &FigDocument, inst_guid: &Guid) -> Option<ResolvedInstance> {
        let inst = doc.get_node(inst_guid)?;
        if inst.node_type != "INSTANCE" {
            return None;
        }
        let local_sym = inst
            .overridden_symbol_id
            .or(inst.symbol_id)
            .and_then(|sid| doc.get_node(&sid));
        let mut out = ResolvedInstance {
            instance_guid: inst.guid,
            instance_name: inst.name.clone(),
            local_symbol_guid: local_sym.map(|s| s.guid),
            symbol_name: local_sym.map(|s| s.name.clone()),
            component_set_name: local_sym
                .and_then(|s| s.parent.and_then(|p| doc.get_node(&p)))
                .filter(|p| p.is_state_group)
                .map(|p| p.name.clone()),
            library_name: None,
            match_method: None,
            variant_props: local_sym
                .map(|s| FigDocument::parse_variant_props(&s.name))
                .unwrap_or_default(),
            raw_overrides_count: inst.raw_overrides_count,
        };

        if let Some(sym) = local_sym {
            if let Some(name) = self.attachments.get(&sym.guid.session_id) {
                out.library_name = Some(name.clone());
                out.match_method = Some("attachment".into());
                return Some(out);
            }
            let cs_name = out.component_set_name.as_deref();
            let matched = sym
                .component_key
                .as_deref()
                .and_then(|ck| self.by_component_key.get(ck).map(|e| (e, "componentKey")))
                .or_else(|| {
                    sym.publish_id
                        .and_then(|pid| self.by_publish_id.get(&pid))
                        .and_then(|entries| pick_entry(entries, &sym.name, cs_name))
                        .map(|e| (e, "publishID"))
                })
                .or_else(|| {
                    sym.publish_id
                        .and_then(|pid| self.by_guid.get(&pid))
                        .and_then(|entries| pick_entry(entries, &sym.name, cs_name))
                        .map(|e| (e, "publishID->guid"))
                });
            if let Some((entry, method)) = matched {
                out.library_name = Some(entry.library_name.clone());
                out.match_method = Some(method.to_string());
                if out.component_set_name.is_none() {
                    out.component_set_name = entry.component_set_name.clone();
                }
                if out.variant_props.is_empty() {
                    out.variant_props = entry.variant_props.clone();
                }
            }
        }

        Some(out)
    }

    pub fn summarize_matches(&self, doc: &FigDocument) -> (usize, usize, usize, usize) {
        let mut by_key = 0usize;
        let mut by_pid = 0usize;
        let mut by_pid_guid = 0usize;
        let mut other = 0usize;
        for n in &doc.nodes {
            if n.node_type != "INSTANCE" {
                continue;
            }
            match self
                .resolve_instance(doc, &n.guid)
                .and_then(|r| r.match_method)
                .as_deref()
            {
                Some("componentKey") => by_key += 1,
                Some("publishID") => by_pid += 1,
                Some("publishID->guid") => by_pid_guid += 1,
                _ => other += 1,
            }
        }
        (by_key, by_pid, by_pid_guid, other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FigMeta, LoadTimings, MediaStats, VariableTable};
    use ponte_core::DesignNode;

    fn make_doc(name: &str, nodes: Vec<DesignNode>) -> FigDocument {
        let guid_to_idx: HashMap<Guid, usize> =
            nodes.iter().enumerate().map(|(i, n)| (n.guid, i)).collect();
        FigDocument {
            path: format!("{name}.fig"),
            meta: FigMeta {
                file_name: Some(name.into()),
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
            symbols_count: 1,
            instances_count: 0,
            instances_resolved_locally: 0,
            instances_via_internal_canvas: 0,
        }
    }

    #[test]
    fn disambiguates_colliding_symbol_guids_across_libraries() {
        let shared_guid = Guid::new(1, 23);

        let mut sym_a = DesignNode::empty(shared_guid, "SYMBOL");
        sym_a.name = "Button".into();
        let lib_a = make_doc("LibA", vec![sym_a]);

        let mut sym_b = DesignNode::empty(shared_guid, "SYMBOL");
        sym_b.name = "Avatar".into();
        let lib_b = make_doc("LibB", vec![sym_b]);

        let mut idx = LibraryIndex::new();
        idx.add_library(&lib_a);
        idx.add_library(&lib_b);
        assert_eq!(idx.symbol_count(), 2);

        let mut local_sym = DesignNode::empty(Guid::new(5, 1), "SYMBOL");
        local_sym.name = "Button".into();
        local_sym.publish_id = Some(shared_guid);

        let mut inst = DesignNode::empty(Guid::new(5, 2), "INSTANCE");
        inst.symbol_id = Some(Guid::new(5, 1));
        let app_doc = make_doc("App", vec![local_sym, inst]);

        let resolved = idx.resolve_instance(&app_doc, &Guid::new(5, 2)).unwrap();
        assert_eq!(resolved.library_name.as_deref(), Some("LibA"));
        assert_eq!(resolved.match_method.as_deref(), Some("publishID->guid"));
    }

    #[test]
    fn swapped_instance_names_the_component_it_shows() {
        let nodes = [(1, "Old"), (2, "New")].map(|(id, name)| {
            let mut symbol = DesignNode::empty(Guid::new(1, id), "SYMBOL");
            symbol.name = name.into();
            symbol
        });
        let mut inst = DesignNode::empty(Guid::new(1, 3), "INSTANCE");
        inst.symbol_id = Some(Guid::new(1, 1));
        inst.overridden_symbol_id = Some(Guid::new(1, 2));
        let [old, new] = nodes;
        let doc = make_doc("App", vec![old, new, inst]);
        let resolved = LibraryIndex::new()
            .resolve_instance(&doc, &Guid::new(1, 3))
            .unwrap();
        assert_eq!(resolved.symbol_name.as_deref(), Some("New"));
    }
}
