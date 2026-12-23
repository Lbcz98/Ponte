use std::collections::BTreeMap;

use ponte_core::{ComponentMatch, Guid, StoryRef};

use crate::code_connect::{normalize_component_key, normalize_title};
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
    let mapped_keys: Vec<String> = prop_map
        .keys()
        .map(|k| normalize_component_key(k))
        .collect();
    let unmapped: BTreeMap<String, String> = variant_props
        .iter()
        .filter(|(k, _)| !mapped_keys.contains(&normalize_component_key(k)))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (k, v) in map_variant_props(&unmapped) {
        out.insert(k, v);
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

/// The component that a rule or an alias names, by its name or by the full title of its stories.
fn find_code_component<'a>(
    name: &str,
    workspace: &'a DesignSystemWorkspace,
) -> Option<(&'a String, &'a ponte_core::CodeComponent)> {
    let components = &workspace.components;
    let title = name.contains('/').then(|| normalize_title(name));
    let by_title = title.and_then(|title| {
        let named = components.iter().find(|(k, _)| normalize_title(k) == title);
        // One that has the stories of other titles too may be several.
        named.or_else(|| {
            let is_titled = |s: &StoryRef| normalize_title(&s.title) == title;
            components.iter().find(|(_, c)| !c.stories.is_empty() && c.stories.iter().all(is_titled))
        })
    });
    let want = normalize_component_key(name);
    let by_name = || components.iter().find(|(k, _)| normalize_component_key(k) == want);
    components.get_key_value(name).or(by_title).or_else(by_name)
}

/// Resolve a Figma node/instance against Storybook links, Open Code Connect rules/aliases, and name matching.
pub fn resolve_component(
    node_guid: Guid,
    candidate_names: &[&str],
    variant_props: &BTreeMap<String, String>,
    workspace: &DesignSystemWorkspace,
) -> Option<ComponentMatch> {
    resolve_component_for_file(node_guid, None, candidate_names, variant_props, workspace)
}

/// Resolve a Figma node/instance, verifying Storybook link `file_key` compatibility when both sides provide one.
pub fn resolve_component_for_file(
    node_guid: Guid,
    file_key: Option<&str>,
    candidate_names: &[&str],
    variant_props: &BTreeMap<String, String>,
    workspace: &DesignSystemWorkspace,
) -> Option<ComponentMatch> {
    // 1. Exact Storybook Figma URL link (`node-id=X-Y`), checking file_key when known on both sides.
    if let Some((comp_name, story)) = workspace.figma_node_links.get(&node_guid) {
        let key_ok = match (file_key, story.figma_file_key.as_deref()) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };
        if key_ok {
            let comp = workspace.components.get(comp_name);
            let comp_norm = normalize_component_key(comp_name);
            let matched_rule = workspace.code_connect.rules.iter().find(|r| {
                let target_norm = normalize_component_key(&r.code_component);
                let fig_norm = normalize_component_key(&r.figma_component);
                target_norm == comp_norm
                    || candidate_names
                        .iter()
                        .any(|c| normalize_component_key(c) == fig_norm)
            });
            let suggested_props = if let Some(rule) = matched_rule {
                apply_rule_props(variant_props, &rule.prop_map, &rule.default_props)
            } else {
                map_variant_props(variant_props)
            };
            return Some(ComponentMatch {
                component_name: comp_name.clone(),
                file: comp.and_then(|c| c.file.clone()),
                confidence: 1.0,
                match_reason: format!("storybook-figma-link ({})", story.file),
                suggested_props,
                stories: comp
                    .map(|c| c.stories.iter().map(|s| s.name.clone()).collect())
                    .unwrap_or_else(|| vec![story.name.clone()]),
                anti_patterns: comp.map(|c| c.anti_patterns.clone()).unwrap_or_default(),
            });
        }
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

    // 3. Normalized name match: exact pass first, then `Component` suffix-stripped pass.
    for raw in candidate_names {
        let n = normalize_component_key(raw);
        if n.is_empty() {
            continue;
        }
        for (cname, comp) in &workspace.components {
            if normalize_component_key(cname) == n {
                return Some(ComponentMatch {
                    component_name: cname.clone(),
                    file: comp.file.clone(),
                    confidence: 0.92,
                    match_reason: format!("name-match ('{raw}' -> '{cname}')"),
                    suggested_props: map_variant_props(variant_props),
                    stories: comp.stories.iter().map(|s| s.name.clone()).collect(),
                    anti_patterns: comp.anti_patterns.clone(),
                });
            }
        }
        let n_trimmed = n.strip_suffix("component").unwrap_or(&n);
        for (cname, comp) in &workspace.components {
            let cn = normalize_component_key(cname);
            let cn_trimmed = cn.strip_suffix("component").unwrap_or(&cn);
            if cn_trimmed == n_trimmed {
                return Some(ComponentMatch {
                    component_name: cname.clone(),
                    file: comp.file.clone(),
                    confidence: 0.85,
                    match_reason: format!("name-match-suffix ('{raw}' -> '{cname}')"),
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
            schema_url: None,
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

    #[test]
    fn a_rule_may_name_the_full_title() {
        let mut ws = DesignSystemWorkspace::new();
        let mut add = |name: &str, titles: &[&str]| {
            let story = |title: &&str| StoryRef {
                name: "Default".into(),
                title: title.to_string(),
                file: "a.stories.tsx".into(),
                figma_node_ids: Vec::new(),
                figma_file_key: None,
            };
            let component = CodeComponent {
                name: name.into(),
                file: None,
                styles: None,
                summary: None,
                when_to_use: Vec::new(),
                when_not_to_use: Vec::new(),
                props: Vec::new(),
                states: Vec::new(),
                stories: titles.iter().map(story).collect(),
                anti_patterns: Vec::new(),
                source: "test".into(),
            };
            ws.components.insert(name.into(), component);
        };
        add("AtomsTag", &["Labels/Atoms Tag"]);
        add("Tag", &["Atoms/Tag"]);
        add("Button", &["Atoms/Button", "Molecules/Button"]);
        add("Molecules/Card", &["Molecules/Card"]);
        add("Card", &["Molecules/Card"]);
        let mut target = |code: &str| {
            ws.code_connect.aliases.insert("Design".into(), code.into());
            resolve_component(Guid::new(9, 9), &["Design"], &BTreeMap::new(), &ws).unwrap().component_name
        };
        assert_eq!(target("atoms / tag"), "Tag");
        assert_eq!(target("Atoms Tag"), "AtomsTag");
        assert_eq!(target("molecules / card"), "Molecules/Card", "a name comes first");
        // Which of the two it is, only the title says.
        assert_eq!(target("Molecules/Button"), "Molecules/Button");
    }

    #[test]
    fn exact_match_beats_aliases_defaults_and_checks_file_key() {
        let mut ws = DesignSystemWorkspace::new();
        for name in ["Badge", "Tag", "Button"] {
            ws.components.insert(
                name.into(),
                CodeComponent {
                    name: name.into(),
                    file: None,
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
        }
        // Tag must resolve to Tag, not Badge.
        let m = resolve_component(Guid::new(9, 9), &["Tag"], &BTreeMap::new(), &ws).unwrap();
        assert_eq!(m.component_name, "Tag");

        // Non-Latin alias works.
        ws.code_connect.aliases.insert("ボタン".into(), "Button".into());
        let ja = resolve_component(Guid::new(9, 10), &["ボタン"], &BTreeMap::new(), &ws).unwrap();
        assert_eq!(ja.component_name, "Button");

        // propMap suppresses built-in `focused` and variant overrides defaultProps.
        ws.code_connect.rules.push(CodeConnectRule {
            figma_component: "CustomBtn".into(),
            code_component: "Button".into(),
            prop_map: BTreeMap::from([("Focus".into(), "hasFocus".into())]),
            default_props: BTreeMap::from([("size".into(), "md".into())]),
        });
        let vp = BTreeMap::from([
            ("Focus".into(), "On".into()),
            ("Size".into(), "Large".into()),
        ]);
        let r = resolve_component(Guid::new(9, 11), &["CustomBtn"], &vp, &ws).unwrap();
        assert_eq!(r.suggested_props.get("hasFocus").map(String::as_str), Some("true"));
        assert!(!r.suggested_props.contains_key("focused"));
        assert_eq!(r.suggested_props.get("size").map(String::as_str), Some("large"));

        // Storybook link rejects mismatched file_key.
        ws.figma_node_links.insert(
            Guid::new(1, 2),
            (
                "Badge".into(),
                ponte_core::StoryRef {
                    name: "Default".into(),
                    title: "Badge".into(),
                    file: "Badge.stories.tsx".into(),
                    figma_node_ids: vec![Guid::new(1, 2)],
                    figma_file_key: Some("fileA".into()),
                },
            ),
        );
        assert!(resolve_component_for_file(Guid::new(1, 2), Some("fileB"), &[], &BTreeMap::new(), &ws).is_none());
        assert_eq!(
            resolve_component_for_file(Guid::new(1, 2), Some("fileA"), &[], &BTreeMap::new(), &ws)
                .unwrap()
                .component_name,
            "Badge"
        );

        // Storybook link + matching Code Connect rule preserves prop_map and default_props.
        ws.code_connect.rules.push(CodeConnectRule {
            figma_component: "Badge".into(),
            code_component: "Badge".into(),
            prop_map: BTreeMap::from([("Focus".into(), "hasFocus".into())]),
            default_props: BTreeMap::from([("tone".into(), "neutral".into())]),
        });
        let sb_rule = resolve_component_for_file(
            Guid::new(1, 2),
            Some("fileA"),
            &["Badge"],
            &BTreeMap::from([("Focus".into(), "on".into())]),
            &ws,
        )
        .unwrap();
        assert_eq!(sb_rule.component_name, "Badge");
        assert_eq!(sb_rule.suggested_props.get("hasFocus").map(String::as_str), Some("true"));
        assert_eq!(sb_rule.suggested_props.get("tone").map(String::as_str), Some("neutral"));
    }
}
