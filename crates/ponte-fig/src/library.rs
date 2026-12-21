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
    by_publish_id: HashMap<Guid, LibrarySymbolEntry>,
    by_guid: HashMap<Guid, LibrarySymbolEntry>,
}

impl LibraryIndex {
    pub fn new() -> Self {
        Self::default()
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
                self.by_publish_id.insert(pid, entry.clone());
            }
            self.by_guid.insert(node.guid, entry);
        }
    }

    pub fn symbol_count(&self) -> usize {
        self.by_guid.len()
    }

    pub fn resolve_instance(&self, doc: &FigDocument, inst_guid: &Guid) -> Option<ResolvedInstance> {
        let inst = doc.get_node(inst_guid)?;
        if inst.node_type != "INSTANCE" {
            return None;
        }
        let local_sym = inst.symbol_id.and_then(|sid| doc.get_node(&sid));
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
            let matched = sym
                .component_key
                .as_deref()
                .and_then(|ck| self.by_component_key.get(ck).map(|e| (e, "componentKey")))
                .or_else(|| {
                    sym.publish_id
                        .and_then(|pid| self.by_publish_id.get(&pid).map(|e| (e, "publishID")))
                })
                .or_else(|| {
                    sym.publish_id
                        .and_then(|pid| self.by_guid.get(&pid).map(|e| (e, "publishID->guid")))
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
