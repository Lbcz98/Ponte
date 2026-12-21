use std::collections::BTreeMap;

use ponte_core::{ComponentMatch, Guid};

use crate::code_connect::normalize_component_key;
use crate::workspace::DesignSystemWorkspace;

fn map_variant_props(variant_props: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (k, v) in variant_props {
        let kl = k.to_ascii_lowercase();
        let vl = v.to_ascii_lowercase();
        if kl.contains("focus") || kl.contains("foco") {
            let b = matches!(vl.as_str(), "on" | "true" | "yes" | "focused");
            out.insert("focused".to_string(), b.to_string());
        } else if kl == "state" || kl == "estado" {
            if vl == "disabled" {
                out.insert("disabled".to_string(), "true".to_string());
            } else if vl == "loading" {
                out.insert("loading".to_string(), "true".to_string());
            } else if vl == "selected" {
                out.insert("selected".to_string(), "true".to_string());
            }
        } else if kl == "size" || kl == "tamanho" {
            out.insert("size".to_string(), vl);
        } else if kl == "width" || kl == "largura" {
            out.insert("width".to_string(), vl);
        }
    }
    out
}

fn apply_rule_props(
    variant_props: &BTreeMap<String, String>,
    prop_map: &BTreeMap<String, String>,
    default_props: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut out = default_props.clone();
    let base = map_variant_props(variant_props);
    for (k, v) in base {
        out.entry(k).or_insert(v);
    }
    for (figma_key, code_prop) in prop_map {
        if let Some((_, val)) = variant_props
            .iter()
            .find(|(k, _)| normalize_component_key(k) == normalize_component_key(figma_key))
        {
            let vl = val.to_ascii_lowercase();
            let mapped = match vl.as_str() {
                "on" | "yes" | "true" | "focused" => "true".to_string(),
                "off" | "no" | "false" => "false".to_string(),
                _ => val.clone(),
            };
            out.insert(code_prop.clone(), mapped);
        }
    }
    out
}

fn find_code_component<'a>(
    name: &str,
    workspace: &'a DesignSystemWorkspace,
) -> Option<(&'a String, &'a ponte_core::CodeComponent)> {
    let want = normalize_component_key(name);
    workspace
        .components
        .iter()
        .find(|(k, _)| normalize_component_key(k) == want)
}

/// Resolve a Figma node/instance against Storybook links, Open Code Connect rules/aliases, and name matching.
pub fn resolve_component(
    node_guid: Guid,
    candidate_names: &[&str],
    variant_props: &BTreeMap<String, String>,
    workspace: &DesignSystemWorkspace,
) -> Option<ComponentMatch> {
    // 1. Exact Storybook Figma URL link (`node-id=X-Y`).
    if let Some((comp_name, story)) = workspace.figma_node_links.get(&node_guid) {
        let comp = workspace.components.get(comp_name);
        return Some(ComponentMatch {
            component_name: comp_name.clone(),
            file: comp.and_then(|c| c.file.clone()),
            confidence: 1.0,
            match_reason: format!("storybook-figma-link ({})", story.file),
            suggested_props: map_variant_props(variant_props),
            stories: comp
                .map(|c| c.stories.iter().map(|s| s.name.clone()).collect())
                .unwrap_or_else(|| vec![story.name.clone()]),
            anti_patterns: comp.map(|c| c.anti_patterns.clone()).unwrap_or_default(),
        });
    }

    // 2. Explicit Open Code Connect rules and aliases (case/diacritic-normalized).
    for raw in candidate_names {
        let n = normalize_component_key(raw);
        if n.is_empty() {
            continue;
        }
        if let Some(rule) = workspace
            .code_connect
            .rules
            .iter()
            .find(|r| normalize_component_key(&r.figma_component) == n)
        {
            let comp = find_code_component(&rule.code_component, workspace).map(|(_, c)| c);
            return Some(ComponentMatch {
                component_name: comp
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| rule.code_component.clone()),
                file: comp.and_then(|c| c.file.clone()),
                confidence: 0.98,
                match_reason: format!(
                    "code-connect-rule ('{raw}' -> '{}')",
                    rule.code_component
                ),
                suggested_props: apply_rule_props(
                    variant_props,
                    &rule.prop_map,
                    &rule.default_props,
                ),
                stories: comp
                    .map(|c| c.stories.iter().map(|s| s.name.clone()).collect())
                    .unwrap_or_default(),
                anti_patterns: comp.map(|c| c.anti_patterns.clone()).unwrap_or_default(),
            });
        }
        if let Some((_, target_name)) = workspace
            .code_connect
            .aliases
            .iter()
            .find(|(k, _)| normalize_component_key(k) == n)
        {
            let comp = find_code_component(target_name, workspace).map(|(_, c)| c);
            return Some(ComponentMatch {
                component_name: comp
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| target_name.clone()),
                file: comp.and_then(|c| c.file.clone()),
                confidence: 0.98,
                match_reason: format!("code-connect-alias ('{raw}' -> '{target_name}')"),
                suggested_props: map_variant_props(variant_props),
                stories: comp
                    .map(|c| c.stories.iter().map(|s| s.name.clone()).collect())
                    .unwrap_or_default(),
                anti_patterns: comp.map(|c| c.anti_patterns.clone()).unwrap_or_default(),
            });
        }
    }

    // 3. Normalized name match (exact first, then Component suffix stripping, then generic alias match).
    let aliases = [
        ("buttoncomponent", "button"),
        ("cta", "button"),
        ("card", "cardposter"),
        ("tag", "badge"),
        ("loader", "spinner"),
    ];
    for raw in candidate_names {
        let n = normalize_component_key(raw);
        if n.is_empty() {
            continue;
        }
        let target = aliases
            .iter()
            .find(|(from, _)| *from == n)
            .map(|(_, to)| *to)
            .unwrap_or(n.as_str());

        for (cname, comp) in &workspace.components {
            let cn = normalize_component_key(cname);
            let cn_trimmed = cn.strip_suffix("component").unwrap_or(&cn);
            if cn == target || cn_trimmed == target || cn == n {
                return Some(ComponentMatch {
                    component_name: cname.clone(),
                    file: comp.file.clone(),
                    confidence: if cn == n { 0.92 } else { 0.80 },
                    match_reason: format!("name-match ('{raw}' -> '{cname}')"),
                    suggested_props: map_variant_props(variant_props),
                    stories: comp.stories.iter().map(|s| s.name.clone()).collect(),
                    anti_patterns: comp.anti_patterns.clone(),
                });
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_connect::{CodeConnectConfig, CodeConnectRule};
    use ponte_core::CodeComponent;

    #[test]
    fn resolves_code_connect_rule_with_prop_map() {
        let mut ws = DesignSystemWorkspace::new();
        ws.components.insert(
            "IconButton".into(),
            CodeComponent {
                name: "IconButton".into(),
                file: Some("src/IconButton.tsx".into()),
                styles: None,
                summary: None,
                when_to_use: Vec::new(),
                when_not_to_use: Vec::new(),
                props: Vec::new(),
                states: Vec::new(),
                stories: Vec::new(),
                anti_patterns: Vec::new(),
                source: "test".into(),
            },
        );
        ws.code_connect = CodeConnectConfig {
            schema_version: 1,
            aliases: BTreeMap::new(),
            rules: vec![CodeConnectRule {
                figma_component: "Circular Action".into(),
                code_component: "IconButton".into(),
                prop_map: BTreeMap::from([("Focus".into(), "focused".into())]),
                default_props: BTreeMap::from([("variant".into(), "round".into())]),
            }],
        };
        let variants = BTreeMap::from([("Focus".into(), "off".into())]);
        let m = resolve_component(Guid::new(1, 2), &["Circular Action"], &variants, &ws).unwrap();
        assert_eq!(m.component_name, "IconButton");
        assert!((m.confidence - 0.98).abs() < 1e-4);
        assert_eq!(m.suggested_props.get("focused").map(String::as_str), Some("false"));
        assert_eq!(m.suggested_props.get("variant").map(String::as_str), Some("round"));
    }
}
