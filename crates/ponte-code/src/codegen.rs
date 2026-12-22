use std::fmt::Write;

use ponte_core::{
    ComponentMatch, CssBaseline, DesignNode, Paint, TokenCategory, TokenMatch, TokenMatchVerdict,
};
use serde::{Deserialize, Serialize};

use crate::box_model::{write_box, NodeLookup};
use crate::tailwind::{has_arbitrary_values, tw_space};
use crate::matcher::{match_color, match_dimension};
use crate::workspace::DesignSystemWorkspace;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeCodeSnippets {
    pub css_baseline: CssBaseline,
    /// Declarations for the layer itself.
    pub css: String,
    /// Complete rules for the layer's children, with the layer as `.its-name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_css: Option<String>,
    pub tailwind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub react_jsx: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scale_notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub token_matches: Vec<TokenMatch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drift_warnings: Vec<String>,
    /// What the snippets cannot express, and what to do about it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layout_notes: Vec<String>,
}

/// Snippets under construction.
pub(crate) struct Snippet<'w> {
    pub ws: &'w DesignSystemWorkspace,
    css: String,
    child_css: String,
    class_name: String,
    classes: Vec<String>,
    /// Classes that the project's Tailwind would not generate.
    missing_classes: Vec<String>,
    scale_notes: Vec<String>,
    token_matches: Vec<TokenMatch>,
    drift_warnings: Vec<String>,
    pub notes: Vec<String>,
}

impl<'w> Snippet<'w> {
    fn new(node: &DesignNode, ws: &'w DesignSystemWorkspace) -> Self {
        Self {
            ws,
            css: String::new(),
            child_css: String::new(),
            class_name: class_name(&node.name),
            classes: Vec::new(),
            missing_classes: Vec::new(),
            scale_notes: Vec::new(),
            token_matches: Vec::new(),
            drift_warnings: Vec::new(),
            notes: Vec::new(),
        }
    }

    pub fn css_line(&mut self, declaration: &str) {
        let _ = writeln!(self.css, "{declaration};");
    }

    pub fn class(&mut self, class: impl Into<String>) {
        let arbitrary = has_arbitrary_values(self.ws);
        for class in class.into().split_whitespace() {
            let works = arbitrary || !class.contains("-[");
            let list = if works { &mut self.classes } else { &mut self.missing_classes };
            list.push(class.to_string());
        }
    }

    /// The same declaration as CSS and as Tailwind classes.
    pub fn rule(&mut self, css: impl AsRef<str>, class: impl Into<String>) {
        self.css_line(css.as_ref());
        self.class(class);
    }

    pub fn length(&mut self, property: &str, class: &str, px: f32) {
        self.css_line(&format!("{property}: {}", fmt_dim(px, self.ws)));
        self.class(tw_space(class, px, self.ws));
    }

    pub fn child_rule(&mut self, selector: &str, declaration: &str) {
        let name = &self.class_name;
        let _ = writeln!(self.child_css, ".{name} {selector} {{ {declaration}; }}");
    }

    pub fn scale_note(&mut self, label: &str, px: f32) {
        self.scale_notes.extend(scale_note_for(label, px, self.ws));
    }

    pub fn token(&mut self, label: &str, m: TokenMatch) {
        push_drift(&mut self.drift_warnings, label, &m);
        self.token_matches.push(m);
    }
}

/// A CSS class name for a layer name.
fn class_name(name: &str) -> String {
    let words: Vec<String> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let slug = words.join("-");
    if slug.starts_with(|c: char| c.is_ascii_alphabetic()) {
        slug
    } else if slug.is_empty() {
        "layer".into()
    } else {
        format!("layer-{slug}")
    }
}

/// Up to three decimals, without trailing zeros.
pub(crate) fn trim_number(v: f32) -> String {
    let s = format!("{v:.3}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" { "0".into() } else { trimmed.into() }
}

fn fmt_rem_number(rem: f32) -> String {
    format!("{}rem", trim_number(rem))
}

pub(crate) fn fmt_dim(px: f32, ws: &DesignSystemWorkspace) -> String {
    if px.abs() < 0.005 {
        "0".into()
    } else if ws.platform.dimension_unit == "rem" && ws.platform.root_font_size > 0.0 {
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
    // JSX trims lines and collapses line breaks, but keeps a string expression as written.
    let trimmed_away = s.starts_with(char::is_whitespace) || s.ends_with(char::is_whitespace);
    if trimmed_away || s.contains(['\n', '\r', '\t', '\u{2028}', '\u{2029}']) {
        let literal = serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string());
        return format!("{{{literal}}}");
    }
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

/// Letters and digits of any script, with the accents that may follow a letter.
fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || ('\u{300}'..='\u{36f}').contains(&c)
}

fn is_valid_jsx_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_alphabetic() || first == '_' || first == '$') {
        return false;
    }
    chars.all(|c| is_name_char(c) || c == '_' || c == '$')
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
    for part in name.split(|c: char| !is_name_char(c)) {
        if part.is_empty() {
            continue;
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            if out.is_empty() && first.is_numeric() {
                out.push('C');
            }
            out.extend(first.to_uppercase());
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

pub(crate) fn css_dim_or_var(px: f32, m: &TokenMatch, ws: &DesignSystemWorkspace) -> String {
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

/// Generate CSS, Tailwind, and optional React JSX snippets respecting `PlatformRules.css_baseline`.
///
/// `get` looks up other layers of the same document: how a layer is sized and placed depends on
/// its parent, and its spacing rules on its children.
pub fn generate_node_snippets(
    node: &DesignNode,
    get: NodeLookup<'_, '_>,
    comp_match: Option<&ComponentMatch>,
    workspace: &DesignSystemWorkspace,
) -> NodeCodeSnippets {
    let mut out = Snippet::new(node, workspace);
    write_box(node, get, &mut out);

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
            out.css_line(&format!("color: {css_val}"));
            if m.verdict == TokenMatchVerdict::ExactSemantic
                && let Some(ref tw) = m.tailwind_class
            {
                out.class(tw.replacen("bg-", "text-", 1));
            } else {
                out.class(format!("text-[{}]", resolved.to_hex_rgba()));
            }
            out.token("color", m);
        } else {
            out.css_line(&format!("background-color: {css_val}"));
            if m.verdict == TokenMatchVerdict::ExactSemantic
                && let Some(ref tw) = m.tailwind_class
            {
                out.class(tw.clone());
            } else {
                out.class(format!("bg-[{}]", resolved.to_hex_rgba()));
            }
            out.token("background", m);
        }
    }

    // Corner radius.
    if let Some(r) = node.corner_radii.uniform_value()
        && r > 0.0
    {
        let m = match_dimension(workspace, TokenCategory::Radius, r);
        out.css_line(&format!("border-radius: {}", css_dim_or_var(r, &m, workspace)));
        if m.verdict == TokenMatchVerdict::ExactSemantic
            && let Some(ref tw) = m.tailwind_class
        {
            out.class(tw.clone());
        } else {
            out.class(format!("rounded-[{}]", fmt_dim(r, workspace)));
        }
        out.token("radius", m);
    }

    // Typography.
    if let Some(ref ts) = node.text_style {
        if let Some(ref fam) = ts.font_family {
            out.css_line(&format!("font-family: \"{}\", sans-serif", escape_css_string(fam)));
        }
        if let Some(fs) = ts.font_size
            && fs > 0.0
        {
            let m = match_dimension(workspace, TokenCategory::FontSize, fs);
            out.css_line(&format!("font-size: {}", css_dim_or_var(fs, &m, workspace)));
            out.scale_note("font-size", fs);
            out.token("fontSize", m);
        }
        if let Some(fw) = ts.font_weight {
            out.css_line(&format!("font-weight: {fw}"));
        }
        // Written out even when automatic, because pages usually set another one.
        let line_height = ts.resolved_line_height_px();
        let line_height = line_height.map_or("normal".into(), |lh| fmt_dim(lh, workspace));
        out.css_line(&format!("line-height: {line_height}"));
        if let Some(spacing) = ts.resolved_letter_spacing_px().filter(|v| v.abs() >= 0.005) {
            out.css_line(&format!("letter-spacing: {}", fmt_dim(spacing, workspace)));
        }
    }

    if node.opacity >= 0.0 && node.opacity < 0.999 {
        out.css_line(&format!("opacity: {:.2}", node.opacity));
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

    if !out.missing_classes.is_empty() {
        out.notes.push(format!(
            "This project's Tailwind has no JIT mode, so classes with values in brackets do \
             nothing. Use the CSS for what is left out: {}.",
            out.missing_classes.join(" ")
        ));
    }

    NodeCodeSnippets {
        css_baseline: workspace.platform.css_baseline,
        css: out.css,
        child_css: (!out.child_css.is_empty()).then_some(out.child_css),
        tailwind: out.classes.join(" "),
        react_jsx,
        scale_notes: out.scale_notes,
        token_matches: out.token_matches,
        drift_warnings: out.drift_warnings,
        layout_notes: out.notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ponte_core::{AutoLayout, AutoLayoutDirection, Guid, PlatformRules, TailwindRules};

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
            tailwind: None,
        };
        let mut node = DesignNode::empty(Guid::new(1, 1), "FRAME");
        node.width = 240.0;
        node.height = 48.0;
        node.auto_layout = Some(AutoLayout {
            direction: AutoLayoutDirection::Horizontal,
            spacing: 12.0,
            counter_spacing: 0.0,
            padding: [8.0, 16.0, 8.0, 16.0],
            ..AutoLayout::default()
        });

        let sn = generate_node_snippets(&node, &|_| None, None, &ws);
        assert!(!sn.css.contains("\ngap:"), "CSS leaked gap: {}", sn.css);
        assert!(!sn.css.contains("inset:"), "CSS leaked inset: {}", sn.css);
        assert!(!sn.css.contains("@layer"), "CSS leaked @layer");
        assert!(!sn.css.contains("color-mix("), "CSS leaked color-mix");
        assert!(!sn.css.contains(":has("), "CSS leaked :has()");
        assert!(sn.tailwind.contains("space-x-3"), "tailwind={}", sn.tailwind);
        assert!(!sn.scale_notes.is_empty());
    }

    #[test]
    fn classes_that_need_jit_mode_are_left_out_with_a_note() {
        let mut ws = DesignSystemWorkspace::new();
        let mut node = DesignNode::empty(Guid::new(1, 1), "FRAME");
        (node.width, node.height) = (13.0, 48.0);
        let sn = generate_node_snippets(&node, &|_| None, None, &ws);
        assert!(sn.tailwind.contains("w-[13px]"), "{}", sn.tailwind);

        ws.platform.tailwind =
            Some(TailwindRules { arbitrary_values: false, replaced: Default::default() });
        let sn = generate_node_snippets(&node, &|_| None, None, &ws);
        assert_eq!(sn.tailwind, "h-12");
        assert!(sn.css.contains("width: 13px;"), "{}", sn.css);
        assert!(sn.layout_notes[0].contains("JIT") && sn.layout_notes[0].contains("w-[13px]"));
    }

    #[test]
    fn fmt_dim_strips_trailing_zeros() {
        let mut ws = DesignSystemWorkspace::new();
        ws.platform.dimension_unit = "rem".into();
        ws.platform.root_font_size = 16.0;
        assert_eq!(fmt_dim(88.0, &ws), "5.5rem");
        assert_eq!(fmt_dim(224.0, &ws), "14rem");
        assert_eq!(fmt_dim(6.0, &ws), "0.375rem");
        assert_eq!(fmt_dim(0.0, &ws), "0");
        assert_eq!(tw_space("p", 6.0, &ws), "p-1.5");
        assert_eq!(tw_space("p", -8.0, &ws), "-p-2");
        // Steps that Tailwind 2 does not have, such as 4.5 and 17.
        assert_eq!(tw_space("p", 18.0, &ws), "p-[1.125rem]");
        assert_eq!(tw_space("p", 68.0, &ws), "p-[4.25rem]");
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
        let sn = generate_node_snippets(&node, &|_| None, Some(&cm), &ws);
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
        let sn = generate_node_snippets(&node, &|_| None, Some(&cm), &ws);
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

    #[test]
    fn jsx_keeps_names_breaks_and_outer_spaces() {
        assert_eq!(sanitize_jsx_component_name("Botão primário"), "BotãoPrimário");
        assert_eq!(sanitize_jsx_component_name("Карточка"), "Карточка");
        assert_eq!(sanitize_jsx_component_name("2 columns"), "C2Columns");
        assert_eq!(escape_jsx_text("  a\n<b>"), "{\"  a\\n<b>\"}");
        assert_eq!(escape_jsx_text("a  b"), "a  b");
    }
}
