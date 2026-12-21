use std::fmt::Write;

use ponte_core::{
    AutoLayoutDirection, ComponentMatch, CssBaseline, DesignNode, Paint, TokenCategory,
    TokenMatch, TokenMatchVerdict,
};
use serde::{Deserialize, Serialize};

use crate::matcher::{match_color, match_dimension};
use crate::workspace::DesignSystemWorkspace;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeCodeSnippets {
    pub css_baseline: CssBaseline,
    pub css: String,
    pub tailwind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub react_jsx: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scale_notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub token_matches: Vec<TokenMatch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drift_warnings: Vec<String>,
}

fn fmt_rem_number(rem: f32) -> String {
    let s = format!("{rem:.3}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}rem")
}

fn fmt_dim(px: f32, ws: &DesignSystemWorkspace) -> String {
    if ws.platform.dimension_unit == "rem" && ws.platform.root_font_size > 0.0 {
        fmt_rem_number(px / ws.platform.root_font_size)
    } else if (px - px.round()).abs() < 0.01 {
        format!("{}px", px.round() as i32)
    } else {
        format!("{px:.2}px")
    }
}

pub(crate) fn sanitize_css_var(var: &str) -> Option<String> {
    let trimmed = var.trim();
    let name = trimmed.strip_prefix("--").unwrap_or(trimmed);
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(format!("--{name}"))
}

fn escape_jsx_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '{' => out.push_str("{'{'}"),
            '}' => out.push_str("{'}'}"),
            other => out.push(other),
        }
    }
    out
}

fn escape_css_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\a "),
            '\r' => out.push_str("\\d "),
            '\0' => out.push_str("\\fffd "),
            '\u{2028}' => out.push_str("\\2028 "),
            '\u{2029}' => out.push_str("\\2029 "),
            '<' => out.push_str("\\3c "),
            '*' if chars.peek() == Some(&'/') => {
                chars.next();
                out.push_str("*\\2f ");
            }
            other => out.push(other),
        }
    }
    out
}

fn is_valid_jsx_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn is_valid_jsx_prop_name(s: &str) -> bool {
    if is_valid_jsx_ident(s) {
        return true;
    }
    // Allow standard hyphenated attributes such as data-* and aria-*.
    if (s.starts_with("data-") || s.starts_with("aria-"))
        && s.len() > 5
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return true;
    }
    false
}

fn sanitize_jsx_component_name(name: &str) -> String {
    if name.split('.').all(is_valid_jsx_ident) {
        return name.to_string();
    }
    let mut out = String::new();
    for part in name.split(|c: char| !c.is_ascii_alphanumeric()) {
        if part.is_empty() {
            continue;
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            if out.is_empty() && first.is_ascii_digit() {
                out.push('C');
            }
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    if out.is_empty() || !is_valid_jsx_ident(&out) {
        "Component".to_string()
    } else {
        out
    }
}

fn format_jsx_prop_value(k: &str, v: &str) -> String {
    if v == "true" {
        k.to_string()
    } else if v == "false" {
        format!("{k}={{false}}")
    } else if v.contains('"') || v.contains('\n') || v.contains('\r') || v.contains('\\') {
        let escaped = serde_json::to_string(v).unwrap_or_else(|_| "\"\"".to_string());
        format!("{k}={{{escaped}}}")
    } else {
        format!("{k}=\"{v}\"")
    }
}

fn css_dim_or_var(px: f32, m: &TokenMatch, ws: &DesignSystemWorkspace) -> String {
    if m.verdict == TokenMatchVerdict::ExactSemantic
        && let Some(ref var) = m.css_var
        && let Some(safe) = sanitize_css_var(var)
    {
        return format!("var({safe})");
    }
    fmt_dim(px, ws)
}

fn push_drift(warnings: &mut Vec<String>, label: &str, m: &TokenMatch) {
    match m.verdict {
        TokenMatchVerdict::NearDrift => {
            let tok = m.token_path.as_deref().unwrap_or("?");
            let tv = m.token_value.as_deref().unwrap_or("?");
            let dist = m.distance.unwrap_or(0.0);
            warnings.push(format!(
                "{label} {} is near token `{tok}` ({tv}, delta {dist:.2})",
                m.observed
            ));
        }
        TokenMatchVerdict::CoreOnly => {
            let tok = m.token_path.as_deref().unwrap_or("?");
            warnings.push(format!(
                "{label} {} matches core token `{tok}` without a semantic alias",
                m.observed
            ));
        }
        _ => {}
    }
}

fn scale_note_for(label: &str, px: f32, ws: &DesignSystemWorkspace) -> Option<String> {
    if ws.platform.root_scale.is_empty()
        || ws.platform.dimension_unit != "rem"
        || ws.platform.root_font_size <= 0.0
    {
        return None;
    }
    let rem = px / ws.platform.root_font_size;
    let mut parts = vec![format!("{px:.0}px @ base")];
    for &(min_w, rfs) in &ws.platform.root_scale {
        let scaled = rem * rfs;
        parts.push(format!("{scaled:.0}px @ {min_w}px"));
    }
    Some(format!("{label}: {} ({})", fmt_rem_number(rem), parts.join(" · ")))
}

fn nearest_tw_space_step(px: f32) -> String {
    let step = px / 4.0;
    if (step - step.round()).abs() < 0.01 {
        format!("{}", step.round() as i32)
    } else if matches!(
        (step * 2.0).round() as i32,
        1 | 3 | 5 | 7
    ) && ((step * 2.0) - (step * 2.0).round()).abs() < 0.01
    {
        format!("{step:.1}")
    } else if (px - px.round()).abs() < 0.01 {
        format!("[{}px]", px.round() as i32)
    } else {
        let s = format!("{px:.2}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        format!("[{trimmed}px]")
    }
}

/// Generate CSS, Tailwind, and optional React JSX snippets respecting `PlatformRules.css_baseline`.
pub fn generate_node_snippets(
    node: &DesignNode,
    comp_match: Option<&ComponentMatch>,
    workspace: &DesignSystemWorkspace,
) -> NodeCodeSnippets {
    let legacy = workspace.platform.css_baseline == CssBaseline::Legacy;
    let mut css = String::new();
    let mut tw_classes: Vec<String> = Vec::new();
    let mut scale_notes = Vec::new();
    let mut token_matches = Vec::new();
    let mut drift_warnings = Vec::new();

    if node.width > 0.0 {
        let _ = writeln!(css, "width: {};", fmt_dim(node.width, workspace));
        if let Some(n) = scale_note_for("width", node.width, workspace) {
            scale_notes.push(n);
        }
    }
    if node.height > 0.0 {
        let _ = writeln!(css, "height: {};", fmt_dim(node.height, workspace));
    }

    // Top-most visible solid paint (matching ponte-render paint order).
    if let Some(Paint::Solid {
        color,
        opacity,
        visible: true,
        ..
    }) = node
        .fills
        .iter()
        .rfind(|p| matches!(p, Paint::Solid { visible: true, .. }))
    {
        let resolved = color.with_opacity(*opacity);
        let m = match_color(workspace, resolved);
        let css_val = if m.verdict == TokenMatchVerdict::ExactSemantic {
            m.css_var
                .as_deref()
                .and_then(sanitize_css_var)
                .map(|v| format!("var({v})"))
                .unwrap_or_else(|| resolved.to_css_rgba())
        } else {
            resolved.to_css_rgba()
        };
        if node.node_type == "TEXT" {
            let _ = writeln!(css, "color: {css_val};");
            if m.verdict == TokenMatchVerdict::ExactSemantic
                && let Some(ref tw) = m.tailwind_class
            {
                tw_classes.push(tw.replacen("bg-", "text-", 1));
            } else {
                tw_classes.push(format!("text-[{}]", resolved.to_hex_rgba()));
            }
            push_drift(&mut drift_warnings, "color", &m);
        } else {
            let _ = writeln!(css, "background-color: {css_val};");
            if m.verdict == TokenMatchVerdict::ExactSemantic
                && let Some(ref tw) = m.tailwind_class
            {
                tw_classes.push(tw.clone());
            } else {
                tw_classes.push(format!("bg-[{}]", resolved.to_hex_rgba()));
            }
            push_drift(&mut drift_warnings, "background", &m);
        }
        token_matches.push(m);
    }

    // Corner radius.
    if let Some(r) = node.corner_radii.uniform_value()
        && r > 0.0
    {
        let m = match_dimension(workspace, TokenCategory::Radius, r);
        let _ = writeln!(css, "border-radius: {};", css_dim_or_var(r, &m, workspace));
        if m.verdict == TokenMatchVerdict::ExactSemantic
            && let Some(ref tw) = m.tailwind_class
        {
            tw_classes.push(tw.clone());
        } else {
            tw_classes.push(format!("rounded-[{}]", fmt_dim(r, workspace)));
        }
        push_drift(&mut drift_warnings, "radius", &m);
        token_matches.push(m);
    }

    // Auto-layout rules (never emit `gap` when css_baseline == Legacy!).
    if let Some(ref al) = node.auto_layout {
        let _ = writeln!(css, "display: flex;");
        tw_classes.push("flex".to_string());
        match al.direction {
            AutoLayoutDirection::Horizontal => {
                let _ = writeln!(css, "flex-direction: row;");
                tw_classes.push("flex-row".to_string());
            }
            AutoLayoutDirection::Vertical => {
                let _ = writeln!(css, "flex-direction: column;");
                tw_classes.push("flex-col".to_string());
            }
            AutoLayoutDirection::Grid => {
                let _ = writeln!(css, "flex-wrap: wrap;");
                tw_classes.push("flex-wrap".to_string());
            }
        }
        if al.spacing > 0.0 {
            let m = match_dimension(workspace, TokenCategory::Spacing, al.spacing);
            let sv = css_dim_or_var(al.spacing, &m, workspace);
            if legacy {
                let prop = match al.direction {
                    AutoLayoutDirection::Horizontal => "margin-left",
                    _ => "margin-top",
                };
                let _ = writeln!(css, "/* legacy baseline: use sibling margin, not gap */");
                let _ = writeln!(css, "/* > * + * {{ {prop}: {sv}; }} */");
                let axis = match al.direction {
                    AutoLayoutDirection::Horizontal => "space-x",
                    _ => "space-y",
                };
                tw_classes.push(format!("{axis}-{}", nearest_tw_space_step(al.spacing)));
            } else {
                let _ = writeln!(css, "gap: {sv};");
                tw_classes.push(format!("gap-{}", nearest_tw_space_step(al.spacing)));
            }
            push_drift(&mut drift_warnings, "spacing", &m);
            token_matches.push(m);
        }
        let [pt, pr, pb, pl] = al.padding;
        if pt > 0.0 || pr > 0.0 || pb > 0.0 || pl > 0.0 {
            let _ = writeln!(
                css,
                "padding: {} {} {} {};",
                fmt_dim(pt, workspace),
                fmt_dim(pr, workspace),
                fmt_dim(pb, workspace),
                fmt_dim(pl, workspace)
            );
        }
    }

    // Typography.
    if let Some(ref ts) = node.text_style {
        if let Some(ref fam) = ts.font_family {
            let _ = writeln!(css, "font-family: \"{}\", sans-serif;", escape_css_string(fam));
        }
        if let Some(fs) = ts.font_size
            && fs > 0.0
        {
            let m = match_dimension(workspace, TokenCategory::FontSize, fs);
            let _ = writeln!(css, "font-size: {};", css_dim_or_var(fs, &m, workspace));
            if let Some(n) = scale_note_for("font-size", fs, workspace) {
                scale_notes.push(n);
            }
            push_drift(&mut drift_warnings, "fontSize", &m);
            token_matches.push(m);
        }
        if let Some(fw) = ts.font_weight {
            let _ = writeln!(css, "font-weight: {fw};");
        }
    }

    if node.opacity >= 0.0 && node.opacity < 0.999 {
        let _ = writeln!(css, "opacity: {:.2};", node.opacity);
    }

    let react_jsx = comp_match.map(|cm| {
        let comp_name = sanitize_jsx_component_name(&cm.component_name);
        let props_str = cm
            .suggested_props
            .iter()
            .filter(|(k, _)| is_valid_jsx_prop_name(k))
            .map(|(k, v)| format_jsx_prop_value(k, v))
            .collect::<Vec<_>>()
            .join(" ");
        let child = escape_jsx_text(node.text.as_deref().unwrap_or(""));
        if child.is_empty() {
            if props_str.is_empty() {
                format!("<{comp_name} />")
            } else {
                format!("<{comp_name} {props_str} />")
            }
        } else if props_str.is_empty() {
            format!("<{comp_name}>{child}</{comp_name}>")
        } else {
            format!("<{comp_name} {props_str}>{child}</{comp_name}>")
        }
    });

    NodeCodeSnippets {
        css_baseline: workspace.platform.css_baseline,
        css,
        tailwind: tw_classes.join(" "),
        react_jsx,
        scale_notes,
        token_matches,
        drift_warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ponte_core::{AutoLayout, Guid, PlatformRules};

    #[test]
    fn legacy_baseline_never_emits_forbidden_properties() {
        let mut ws = DesignSystemWorkspace::new();
        ws.platform = PlatformRules {
            css_baseline: CssBaseline::Legacy,
            root_font_size: 16.0,
            dimension_unit: "rem".into(),
            root_scale: vec![(1920, 24.0), (3840, 48.0)],
            modes: vec!["dark".into()],
            picture_backdrop: Some("#ffffff".into()),
        };
        let mut node = DesignNode::empty(Guid::new(1, 1), "FRAME");
        node.width = 240.0;
        node.height = 48.0;
        node.auto_layout = Some(AutoLayout {
            direction: AutoLayoutDirection::Horizontal,
            spacing: 12.0,
            counter_spacing: 0.0,
            padding: [8.0, 16.0, 8.0, 16.0],
            primary_align: None,
            counter_align: None,
            primary_sizing: None,
            counter_sizing: None,
            wrap: false,
        });

        let sn = generate_node_snippets(&node, None, &ws);
        assert!(!sn.css.contains("\ngap:"), "CSS leaked gap: {}", sn.css);
        assert!(!sn.css.contains("inset:"), "CSS leaked inset: {}", sn.css);
        assert!(!sn.css.contains("@layer"), "CSS leaked @layer");
        assert!(!sn.css.contains("color-mix("), "CSS leaked color-mix");
        assert!(!sn.css.contains(":has("), "CSS leaked :has()");
        assert!(sn.tailwind.contains("space-x-3"), "tailwind={}", sn.tailwind);
        assert!(!sn.scale_notes.is_empty());
    }

    #[test]
    fn fmt_dim_strips_trailing_zeros() {
        let mut ws = DesignSystemWorkspace::new();
        ws.platform.dimension_unit = "rem".into();
        ws.platform.root_font_size = 16.0;
        assert_eq!(fmt_dim(88.0, &ws), "5.5rem");
        assert_eq!(fmt_dim(224.0, &ws), "14rem");
        assert_eq!(fmt_dim(6.0, &ws), "0.375rem");
        assert_eq!(nearest_tw_space_step(6.0), "1.5");
        assert_eq!(nearest_tw_space_step(10.5), "[10.5px]");
    }

    #[test]
    fn escapes_jsx_normalizes_css_var_and_gates_tailwind_on_exact_match() {
        let mut ws = DesignSystemWorkspace::new();
        ws.platform.dimension_unit = "rem".into();
        ws.platform.root_font_size = 0.0;
        ws.platform.root_scale = vec![(1920, 24.0)];
        ws.tokens.push(ponte_core::DesignToken {
            path: "color.primary".into(),
            css_var: Some("color-primary".into()),
            tailwind_class: Some("bg-primary".into()),
            tier: ponte_core::TokenTier::Semantic,
            category: TokenCategory::Color,
            value: "#0055ff".into(),
            description: None,
            usage: None,
            source: "test".into(),
        });

        let mut node = DesignNode::empty(Guid::new(1, 1), "TEXT");
        node.width = 100.0;
        node.opacity = 0.0;
        node.text = Some("Total: {x} </Button>".into());
        node.fills.push(ponte_core::Paint::Solid {
            color: ponte_core::Color::new(1.0, 1.0, 1.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });
        node.fills.push(ponte_core::Paint::Solid {
            color: ponte_core::Color::new(1.0, 0.0, 0.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        });
        let cm = ComponentMatch {
            component_name: "Text Field".into(),
            file: None,
            confidence: 0.9,
            match_reason: "test".into(),
            suggested_props: std::collections::BTreeMap::from([
                ("label".into(), "Say \"hi\"".into()),
                ("Show Icon".into(), "true".into()),
            ]),
            stories: Vec::new(),
            anti_patterns: Vec::new(),
        };
        let sn = generate_node_snippets(&node, Some(&cm), &ws);
        // Top-most fill (#ff0000), not bottom fill (#ffffff).
        assert!(sn.css.contains("color: #ff0000;"), "css={}", sn.css);
        // Unmatched color must NOT emit `text-primary`.
        assert!(!sn.tailwind.contains("primary"), "tw={}", sn.tailwind);
        assert!(sn.tailwind.contains("text-[#ff0000]"), "tw={}", sn.tailwind);
        // Opacity 0 must be emitted.
        assert!(sn.css.contains("opacity: 0.00;"), "css={}", sn.css);
        // root_font_size == 0 must not produce infrem/NaN.
        assert!(sn.scale_notes.is_empty());
        // JSX must be sanitized and escaped.
        let jsx = sn.react_jsx.unwrap();
        assert!(jsx.starts_with("<TextField "), "jsx={jsx}");
        assert!(!jsx.contains("Show Icon"), "jsx={jsx}");
        assert!(jsx.contains("label={\"Say \\\"hi\\\"\"}"), "jsx={jsx}");
        assert!(jsx.contains("{'{'}x{'}'} &lt;/Button&gt;"), "jsx={jsx}");
    }

    #[test]
    fn sanitize_css_var_blocks_injection_and_empty_names() {
        assert_eq!(sanitize_css_var("color-bg").as_deref(), Some("--color-bg"));
        assert_eq!(sanitize_css_var("--color-bg").as_deref(), Some("--color-bg"));
        assert_eq!(sanitize_css_var(""), None);
        assert_eq!(sanitize_css_var("--"), None);
        assert_eq!(sanitize_css_var("--x);background:url(//evil"), None);
    }

    #[test]
    fn escapes_css_font_family_and_jsx_ampersand_entities() {
        let ws = DesignSystemWorkspace::new();
        let mut node = ponte_core::DesignNode::empty(ponte_core::Guid::new(1, 2), "TEXT");
        node.text = Some("AT&amp;T <ok>".into());
        node.text_style = Some(ponte_core::TextStyle {
            font_family: Some("X\"; } body { color: red; } /* </style>\n".into()),
            font_size: Some(16.0),
            ..Default::default()
        });
        let cm = ComponentMatch {
            component_name: "Label".into(),
            file: None,
            confidence: 1.0,
            match_reason: "test".into(),
            suggested_props: std::collections::BTreeMap::new(),
            stories: Vec::new(),
            anti_patterns: Vec::new(),
        };
        let sn = generate_node_snippets(&node, Some(&cm), &ws);
        let font_line = sn
            .css
            .lines()
            .find(|l| l.starts_with("font-family:"))
            .expect("font-family line");
        // Must not contain an unescaped closing quote, raw newline, or raw </style> / */.
        assert!(!font_line.contains("X\""), "font_line={font_line}");
        assert!(!font_line.contains("</style>"), "font_line={font_line}");
        assert!(!font_line.contains("*/"), "font_line={font_line}");
        assert!(font_line.ends_with("\", sans-serif;"), "font_line={font_line}");

        let jsx = sn.react_jsx.unwrap();
        assert!(jsx.contains("AT&amp;amp;T &lt;ok&gt;"), "jsx={jsx}");
    }
}
