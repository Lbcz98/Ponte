use crate::guard::is_inside;
use std::fs;
use std::path::Path;

use ponte_core::{
    AntiPattern, CodeComponent, ComponentProp, CssBaseline, DesignToken, PlatformRules, PonteError,
    Result, TokenCategory, TokenTier,
};
use serde_json::Value;

use crate::workspace::{DesignSystemWorkspace, PatternSummary};

fn map_category(t: &str, path: &str) -> TokenCategory {
    let pl = path.to_ascii_lowercase();
    match t {
        "color" => TokenCategory::Color,
        "dimension" => {
            if pl.contains("radius") || pl.contains("rounded") {
                TokenCategory::Radius
            } else if pl.contains("stroke") || pl.contains("border") || pl.contains("focus.width") {
                TokenCategory::BorderWidth
            } else if pl.contains("line-height")
                || pl.contains("line_height")
                || pl.contains("lineheight")
                || pl.contains("leading")
            {
                TokenCategory::LineHeight
            } else if pl.contains("font") || pl.contains("text.") {
                TokenCategory::FontSize
            } else if pl.contains("size") || pl.contains("width") || pl.contains("height") {
                TokenCategory::Size
            } else {
                TokenCategory::Spacing
            }
        }
        "fontWeight" => TokenCategory::FontWeight,
        "fontFamily" => TokenCategory::FontFamily,
        "duration" => TokenCategory::Duration,
        "gradient" => TokenCategory::Gradient,
        "shadow" => TokenCategory::Shadow,
        "number" if pl.contains("opacity") => TokenCategory::Opacity,
        "number" if pl.contains("z.") || pl.contains("z-index") => TokenCategory::ZIndex,
        "number" if pl.contains("line") => TokenCategory::LineHeight,
        _ => TokenCategory::Other,
    }
}

fn map_tier(t: &str) -> TokenTier {
    match t.to_ascii_lowercase().as_str() {
        "core" | "primitive" | "primitives" | "base" | "reference" => TokenTier::Core,
        "component" => TokenTier::Component,
        _ => TokenTier::Semantic,
    }
}

fn format_manifest_value(v: &Value) -> String {
    match v {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.starts_with("var(") || trimmed.starts_with("theme(") {
                String::new()
            } else {
                s.clone()
            }
        }
        Value::Object(map) => {
            if let (Some(num), Some(unit)) = (
                map.get("value").and_then(Value::as_f64),
                map.get("unit").and_then(Value::as_str),
            ) && num.is_finite()
            {
                if (num - num.round()).abs() < 1e-6 {
                    format!("{}{unit}", num.round() as i64)
                } else {
                    format!("{num}{unit}")
                }
            } else {
                String::new()
            }
        }
        Value::Null | Value::Array(_) => String::new(),
        other => other.to_string(),
    }
}

fn read_json_with_path(path: &Path) -> Result<Value> {
    let text = fs::read_to_string(path).map_err(|e| {
        PonteError::DesignSystem(format!("Failed to read {}: {e}", path.display()))
    })?;
    serde_json::from_str(&text).map_err(|e| {
        PonteError::DesignSystem(format!("Invalid JSON in {}: {e}", path.display()))
    })
}

/// Load a structured design-system studio (Chroma-compatible layout) into `workspace`.
pub fn load_chroma(root: impl AsRef<Path>, workspace: &mut DesignSystemWorkspace) -> Result<()> {
    let root = root.as_ref();
    let real_root = fs::canonicalize(root).ok();
    for rel in [
        "brand/chroma.config.json",
        "packages/tokens/dist/manifest.json",
        "packages/tokens/dist/registry.json",
        "packages/tokens/dist/DESIGN.md",
    ] {
        let path = root.join(rel);
        if path.exists() && !real_root.as_ref().is_some_and(|r| is_inside(r, &path)) {
            return Err(PonteError::DesignSystem(format!(
                "Refusing to read outside the repo root: {}",
                path.display()
            )));
        }
    }
    let config_path = root.join("brand/chroma.config.json");
    if !config_path.exists() {
        return Err(PonteError::DesignSystem(format!(
            "Missing brand/chroma.config.json under {}",
            root.display()
        )));
    }
    let cfg = read_json_with_path(&config_path)?;
    workspace.sources.push(format!("chroma:{}", root.display()));

    let mut rules = PlatformRules::default();
    if let Some(modes) = cfg.get("modes").and_then(Value::as_array) {
        let m: Vec<String> = modes
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        if !m.is_empty() {
            rules.modes = m;
        }
    }
    if let Some(plat) = cfg.get("platform") {
        rules.css_baseline = match plat
            .get("cssBaseline")
            .and_then(Value::as_str)
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("legacy") => CssBaseline::Legacy,
            _ => CssBaseline::Modern,
        };
        if let Some(rfs) = plat.get("rootFontSize").and_then(Value::as_f64) {
            let rfs32 = rfs as f32;
            if rfs32.is_finite() && rfs32 > 0.0 {
                rules.root_font_size = rfs32;
            }
        }
        if let Some(unit) = plat.get("dimensionUnit").and_then(Value::as_str) {
            rules.dimension_unit = unit.to_ascii_lowercase();
        }
        if let Some(scale) = plat.get("rootScale").and_then(Value::as_array) {
            for item in scale {
                if let (Some(mw), Some(fs)) = (
                    item.get("minWidth").and_then(Value::as_u64),
                    item.get("fontSize").and_then(Value::as_f64),
                ) {
                    let fs32 = fs as f32;
                    if fs32.is_finite() && fs32 > 0.0 {
                        rules.root_scale.push((mw.min(u32::MAX as u64) as u32, fs32));
                    }
                }
            }
        }
        rules.picture_backdrop = plat
            .get("pictureBackdrop")
            .and_then(Value::as_str)
            .map(str::to_string);
    }
    workspace.platform = rules;

    let default_mode = cfg
        .get("defaultMode")
        .and_then(Value::as_str)
        .or_else(|| workspace.platform.modes.first().map(String::as_str))
        .unwrap_or("default");

    // Tokens from dist/manifest.json (richest source: includes tier, cssVar, description, usage).
    let manifest_path = root.join("packages/tokens/dist/manifest.json");
    if manifest_path.exists() {
        let manifest = read_json_with_path(&manifest_path)?;
        if let Some(tokens) = manifest.get("tokens").and_then(Value::as_array) {
            for t in tokens {
                let Some(path) = t.get("path").and_then(Value::as_str) else {
                    continue;
                };
                let ttype = t.get("type").and_then(Value::as_str).unwrap_or("other");
                let tier = t.get("tier").and_then(Value::as_str).unwrap_or("semantic");
                let value = t
                    .get("resolved")
                    .and_then(|r| {
                        r.get(default_mode).or_else(|| {
                            r.get("default")
                                .or_else(|| r.as_object().and_then(|m| {
                                    if m.len() == 1 { m.values().next() } else { None }
                                }))
                        })
                    })
                    .map(format_manifest_value)
                    .unwrap_or_default();
                if value.is_empty() {
                    continue;
                }
                let tw = t
                    .get("tailwind")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let css_var = t
                    .get("cssVar")
                    .and_then(Value::as_str)
                    .and_then(crate::codegen::sanitize_css_var);
                workspace.tokens.push(DesignToken {
                    path: path.to_string(),
                    css_var,
                    tailwind_class: tw,
                    tier: map_tier(tier),
                    category: map_category(ttype, path),
                    value,
                    description: t
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    usage: t.get("usage").and_then(Value::as_str).map(str::to_string),
                    source: "chroma".to_string(),
                });
            }
        }
    }

    // Components & patterns from dist/registry.json.
    let registry_path = root.join("packages/tokens/dist/registry.json");
    if registry_path.exists() {
        let registry = read_json_with_path(&registry_path)?;
        if let Some(comps) = registry.get("components").and_then(Value::as_object) {
            for (name, c) in comps {
                let mut props = Vec::new();
                if let Some(pm) = c.get("props").and_then(Value::as_object) {
                    for (pname, pv) in pm {
                        let allowed_values: Vec<String> = pv
                            .get("enum")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default();
                        let prop_type = pv
                            .get("type")
                            .and_then(Value::as_str)
                            .or_else(|| (!allowed_values.is_empty()).then_some("enum"))
                            .unwrap_or("unknown")
                            .to_string();
                        props.push(ComponentProp {
                            name: pname.clone(),
                            prop_type,
                            allowed_values,
                            default_value: pv.get("default").map(|v| match v {
                                Value::String(s) => s.clone(),
                                other => other.to_string(),
                            }),
                            description: pv
                                .get("description")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                        });
                    }
                }
                let anti_patterns = c
                    .get("antiPatterns")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|ap| {
                                Some(AntiPattern {
                                    wrong: ap.get("wrong")?.as_str()?.to_string(),
                                    right: ap.get("right")?.as_str()?.to_string(),
                                    why: ap.get("why")?.as_str()?.to_string(),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let str_vec = |key: &str| -> Vec<String> {
                    c.get(key)
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                        .unwrap_or_default()
                };
                workspace.upsert_component(CodeComponent {
                    name: name.clone(),
                    file: c.get("file").and_then(Value::as_str).map(str::to_string),
                    styles: c.get("styles").and_then(Value::as_str).map(str::to_string),
                    summary: c.get("summary").and_then(Value::as_str).map(str::to_string),
                    when_to_use: str_vec("whenToUse"),
                    when_not_to_use: str_vec("whenNotToUse"),
                    props,
                    states: str_vec("states"),
                    stories: Vec::new(),
                    anti_patterns,
                    source: "chroma".to_string(),
                });
            }
        }
        if let Some(patterns) = registry.get("patterns").and_then(Value::as_object) {
            for (name, p) in patterns {
                let slot_names = p
                    .get("slots")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|s| s.get("name").and_then(Value::as_str).map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                workspace.patterns.push(PatternSummary {
                    name: name.clone(),
                    summary: p
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    slot_names,
                });
            }
        }
    }

    let design_md = root.join("packages/tokens/dist/DESIGN.md");
    if design_md.exists() {
        workspace.design_md = Some(fs::read_to_string(&design_md)?);
    }

    crate::code_connect::try_load_default_code_connect(root, workspace)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn formats_dtcg_dimension_and_duration_objects() {
        assert_eq!(
            format_manifest_value(&json!({"value": 16, "unit": "px"})),
            "16px"
        );
        assert_eq!(
            format_manifest_value(&json!({"value": 2.4, "unit": "px"})),
            "2.4px"
        );
        assert_eq!(
            format_manifest_value(&json!({"value": 150, "unit": "ms"})),
            "150ms"
        );
        assert_eq!(format_manifest_value(&json!("#35c7f3")), "#35c7f3");
    }

    #[test]
    fn classifies_font_size_line_height_and_primitive_tiers() {
        assert_eq!(map_category("dimension", "font.size.body"), TokenCategory::FontSize);
        assert_eq!(map_category("dimension", "font.line-height.body"), TokenCategory::LineHeight);
        assert_eq!(map_category("dimension", "icon.size.md"), TokenCategory::Size);
        assert_eq!(map_tier("primitive"), TokenTier::Core);
        assert_eq!(map_tier("base"), TokenTier::Core);
        assert_eq!(map_tier("reference"), TokenTier::Core);
    }
}
