use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use ponte_core::Result;
use serde::{Deserialize, Serialize};

use crate::guard::is_inside;
use crate::workspace::DesignSystemWorkspace;

/// Explicit mapping rule from a Figma component/set name to a codebase component.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CodeConnectRule {
    pub figma_component: String,
    pub code_component: String,
    #[serde(default)]
    pub prop_map: BTreeMap<String, String>,
    #[serde(default)]
    pub default_props: BTreeMap<String, String>,
}

/// Configurable Open Code Connect file (`.ponte/code-connect.json` or `--code-connect <path>`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CodeConnectConfig {
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema_url: Option<String>,
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub aliases: BTreeMap<String, String>,
    #[serde(default)]
    pub rules: Vec<CodeConnectRule>,
}

impl Default for CodeConnectConfig {
    fn default() -> Self {
        Self {
            schema_url: None,
            schema_version: 1,
            aliases: BTreeMap::new(),
            rules: Vec::new(),
        }
    }
}

fn default_schema_version() -> u32 {
    1
}

/// Load a `.ponte/code-connect.json` file into `workspace`.
pub fn load_code_connect(
    path: impl AsRef<Path>,
    workspace: &mut DesignSystemWorkspace,
) -> Result<()> {
    let path = path.as_ref();
    let cfg = read_code_connect(path)?;
    workspace.sources.push(format!("code-connect:{}", path.display()));
    workspace.code_connect.merge(cfg);
    Ok(())
}

pub fn read_code_connect(path: &Path) -> Result<CodeConnectConfig> {
    let raw = fs::read_to_string(path).map_err(|e| {
        ponte_core::PonteError::DesignSystem(format!(
            "Failed to read code-connect config {}: {e}",
            path.display()
        ))
    })?;
    let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let cfg: CodeConnectConfig = serde_json::from_str(text).map_err(|e| {
        ponte_core::PonteError::DesignSystem(format!(
            "Invalid JSON in code-connect config {}: {e}",
            path.display()
        ))
    })?;
    if cfg.schema_version != 1 {
        return Err(ponte_core::PonteError::DesignSystem(format!(
            "Unsupported code-connect schemaVersion {} in {}",
            cfg.schema_version,
            path.display()
        )));
    }
    Ok(cfg)
}

/// Auto-load `<root>/.ponte/code-connect.json` if present without erroring when absent.
/// Rejects symlinks that resolve outside `<root>`.
pub fn try_load_default_code_connect(
    root: impl AsRef<Path>,
    workspace: &mut DesignSystemWorkspace,
) -> Result<()> {
    let root = root.as_ref();
    let candidate = root.join(".ponte/code-connect.json");
    if fs::symlink_metadata(&candidate).is_err() {
        return Ok(());
    }
    // The file or any folder above it may be a link.
    let root_canon = fs::canonicalize(root).map_err(|e| {
        ponte_core::PonteError::DesignSystem(format!(
            "Failed to resolve root {}: {e}",
            root.display()
        ))
    })?;
    if !is_inside(&root_canon, &candidate) {
        return Err(ponte_core::PonteError::DesignSystem(format!(
            "Refusing code-connect link that is broken or escapes the repo root: {}",
            candidate.display()
        )));
    }
    if candidate.is_file() {
        load_code_connect(candidate, workspace)?;
    }
    Ok(())
}

impl CodeConnectConfig {
    pub fn merge(&mut self, other: Self) {
        for (k, v) in other.aliases {
            let nk = normalize_component_key(&k);
            self.aliases
                .retain(|existing_k, _| normalize_component_key(existing_k) != nk);
            self.aliases.insert(k, v);
        }
        for rule in other.rules {
            let rk = normalize_component_key(&rule.figma_component);
            if let Some(existing) = self
                .rules
                .iter_mut()
                .find(|r| normalize_component_key(&r.figma_component) == rk)
            {
                *existing = rule;
            } else {
                self.rules.push(rule);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.aliases.is_empty() && self.rules.is_empty()
    }
}

/// A full title such as `Atoms / Button`, with each part as [`normalize_component_key`] writes it.
pub fn normalize_title(title: &str) -> String {
    title.split('/').map(normalize_component_key).collect::<Vec<_>>().join("/")
}

/// Normalize a component name by stripping diacritics (common Latin accents) and non-alphanumerics.
pub fn normalize_component_key(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'a',
            'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => 'i',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => 'u',
            'ç' | 'Ç' => 'c',
            'ñ' | 'Ñ' => 'n',
            other => other,
        })
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
