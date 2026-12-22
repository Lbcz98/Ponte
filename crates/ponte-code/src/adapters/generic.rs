use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::{Expression, ObjectExpression, ObjectPropertyKind, PropertyKey, Statement};
use oxc_parser::Parser;
use oxc_span::SourceType;
use ponte_core::{DesignToken, Result, TokenCategory, TokenTier};
use walkdir::WalkDir;

use crate::guard::{is_inside, parse_bounded};
use crate::workspace::DesignSystemWorkspace;

fn key_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
        PropertyKey::StaticStringLiteral(s) | PropertyKey::StringLiteral(s) => {
            s.value.as_str().map(str::to_string)
        }
        PropertyKey::StaticNumericLiteral(n) | PropertyKey::NumericLiteral(n) => Some(
            n.raw
                .as_ref()
                .map(|r| r.to_string())
                .unwrap_or_else(|| n.value.to_string()),
        ),
        _ => None,
    }
}

fn unwrap_obj_expr<'a>(mut expr: &'a Expression<'a>) -> Option<&'a ObjectExpression<'a>> {
    for _ in 0..8 {
        match expr {
            Expression::ObjectExpression(obj) => return Some(obj),
            Expression::TSSatisfiesExpression(e) => expr = &e.expression,
            Expression::TSAsExpression(e) => expr = &e.expression,
            Expression::ParenthesizedExpression(e) => expr = &e.expression,
            Expression::CallExpression(call) => {
                expr = call.arguments.first().and_then(|a| a.as_expression())?;
            }
            _ => return None,
        }
    }
    None
}

fn find_module_exports_object<'a>(body: &'a [Statement<'a>]) -> Option<&'a ObjectExpression<'a>> {
    let mut const_objs: HashMap<&'a str, &'a ObjectExpression<'a>> = HashMap::new();
    for stmt in body {
        if let Statement::VariableDeclaration(decl) = stmt {
            for d in &decl.declarations {
                if let oxc_ast::ast::BindingPattern::BindingIdentifier(id) = &d.id
                    && let Some(init) = &d.init
                    && let Some(obj) = unwrap_obj_expr(init)
                {
                    const_objs.insert(id.name.as_str(), obj);
                }
            }
        }
    }

    for stmt in body {
        if let Statement::ExpressionStatement(es) = stmt
            && let Expression::AssignmentExpression(assign) = &es.expression
        {
            if let Some(obj) = unwrap_obj_expr(&assign.right) {
                return Some(obj);
            }
            if let Expression::Identifier(id) = &assign.right
                && let Some(obj) = const_objs.get(id.name.as_str())
            {
                return Some(obj);
            }
        }
        if let Statement::ExportDefaultDeclaration(ed) = stmt {
            if let oxc_ast::ast::ExportDefaultDeclarationKind::Identifier(id) = &ed.declaration
                && let Some(obj) = const_objs.get(id.name.as_str())
            {
                return Some(obj);
            }
            if let Some(expr) = ed.declaration.as_expression() {
                if let Some(obj) = unwrap_obj_expr(expr) {
                    return Some(obj);
                }
                if let Expression::Identifier(id) = expr
                    && let Some(obj) = const_objs.get(id.name.as_str())
                {
                    return Some(obj);
                }
            }
        }
    }
    None
}

fn tw_category_and_prefix(section: &str) -> (TokenCategory, &'static str) {
    match section {
        "colors" => (TokenCategory::Color, "bg-"),
        "borderRadius" => (TokenCategory::Radius, "rounded-"),
        "width" => (TokenCategory::Size, "w-"),
        "height" => (TokenCategory::Size, "h-"),
        "minHeight" => (TokenCategory::Size, "min-h-"),
        "maxHeight" => (TokenCategory::Size, "max-h-"),
        "padding" => (TokenCategory::Spacing, "p-"),
        "spacing" => (TokenCategory::Spacing, "space-"),
        "fontSize" => (TokenCategory::FontSize, "text-"),
        _ => (TokenCategory::Other, ""),
    }
}

#[allow(clippy::too_many_arguments)]
fn extract_tw_entries(
    obj: &ObjectExpression<'_>,
    section: &str,
    cat: TokenCategory,
    prefix: &str,
    path_prefix: &str,
    tw_prefix: &str,
    rel: &str,
    depth: usize,
    workspace: &mut DesignSystemWorkspace,
) {
    if depth > 8 {
        return;
    }
    for item in &obj.properties {
        let ObjectPropertyKind::ObjectProperty(item) = item else {
            continue;
        };
        let Some(name) = key_name(&item.key) else {
            continue;
        };
        let full_path = if path_prefix.is_empty() {
            name.clone()
        } else {
            format!("{path_prefix}.{name}")
        };
        let tw_key = if name == "DEFAULT" && !tw_prefix.is_empty() {
            tw_prefix.to_string()
        } else if tw_prefix.is_empty() {
            name.clone()
        } else {
            format!("{tw_prefix}-{name}")
        };

        let val_expr = match &item.value {
            Expression::TSSatisfiesExpression(e) => &e.expression,
            Expression::TSAsExpression(e) => &e.expression,
            Expression::ParenthesizedExpression(e) => &e.expression,
            other => other,
        };

        match val_expr {
            Expression::StringLiteral(val) => {
                workspace.tokens.push(DesignToken {
                    path: format!("tailwind.{section}.{full_path}"),
                    css_var: None,
                    tailwind_class: Some(format!("{prefix}{tw_key}")),
                    tier: TokenTier::Semantic,
                    category: cat,
                    value: val.value.as_str().unwrap_or_default().to_string(),
                    description: Some(format!("From {rel}")),
                    usage: None,
                    source: "tailwind".to_string(),
                });
            }
            Expression::ArrayExpression(arr) => {
                if let Some(first) = arr.elements.first().and_then(|e| e.as_expression())
                    && let Expression::StringLiteral(val) = first
                {
                    workspace.tokens.push(DesignToken {
                        path: format!("tailwind.{section}.{full_path}"),
                        css_var: None,
                        tailwind_class: Some(format!("{prefix}{tw_key}")),
                        tier: TokenTier::Semantic,
                        category: cat,
                        value: val.value.as_str().unwrap_or_default().to_string(),
                        description: Some(format!("From {rel}")),
                        usage: None,
                        source: "tailwind".to_string(),
                    });
                }
            }
            Expression::ObjectExpression(nested) => {
                extract_tw_entries(
                    nested,
                    section,
                    cat,
                    prefix,
                    &full_path,
                    &tw_key,
                    rel,
                    depth + 1,
                    workspace,
                );
            }
            _ => {}
        }
    }
}

fn parse_tailwind_src(src: &str, path: &Path, root: &Path, workspace: &mut DesignSystemWorkspace) {
    let parsed = parse_bounded(src, || {
        extract_tailwind(src, path, root, workspace);
    });
    if parsed.is_none() {
        eprintln!("ponte: skipped {}: too large or too deeply nested", path.display());
    }
}

fn extract_tailwind(src: &str, path: &Path, root: &Path, workspace: &mut DesignSystemWorkspace) {
    let alloc = Allocator::default();
    let st = SourceType::from_path(path).unwrap_or_default();
    let parsed = Parser::new(&alloc, src, st).parse();

    let Some(root_obj) = find_module_exports_object(&parsed.program.body) else {
        return;
    };

    let rel = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");

    for prop in &root_obj.properties {
        let ObjectPropertyKind::ObjectProperty(p) = prop else {
            continue;
        };
        if key_name(&p.key).as_deref() != Some("theme") {
            continue;
        }
        let Some(theme_obj) = unwrap_obj_expr(&p.value) else {
            continue;
        };
        for tp in &theme_obj.properties {
            let ObjectPropertyKind::ObjectProperty(tp) = tp else {
                continue;
            };
            let Some(tkey) = key_name(&tp.key) else {
                continue;
            };
            let Some(tobj) = unwrap_obj_expr(&tp.value) else {
                continue;
            };
            if tkey == "extend" {
                for ep in &tobj.properties {
                    let ObjectPropertyKind::ObjectProperty(ep) = ep else {
                        continue;
                    };
                    let Some(section) = key_name(&ep.key) else {
                        continue;
                    };
                    let Some(sec_obj) = unwrap_obj_expr(&ep.value) else {
                        continue;
                    };
                    let (cat, prefix) = tw_category_and_prefix(&section);
                    if matches!(cat, TokenCategory::Other) {
                        continue;
                    }
                    extract_tw_entries(sec_obj, &section, cat, prefix, "", "", &rel, 0, workspace);
                }
            } else {
                let (cat, prefix) = tw_category_and_prefix(&tkey);
                if matches!(cat, TokenCategory::Other) {
                    continue;
                }
                extract_tw_entries(tobj, &tkey, cat, prefix, "", "", &rel, 0, workspace);
            }
        }
    }
}

fn parse_tailwind_config(path: &Path, root: &Path, workspace: &mut DesignSystemWorkspace) {
    let Ok(src) = fs::read_to_string(path) else {
        return;
    };
    parse_tailwind_src(&src, path, root, workspace);
}

fn strip_css_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = &rest[start + 2..];
        if let Some(end) = rest.find("*/") {
            rest = &rest[end + 2..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn classify_css_var(name: &str, value: &str) -> TokenCategory {
    let vl = value.to_ascii_lowercase();
    if vl.starts_with('#')
        || vl.starts_with("rgb")
        || vl.starts_with("hsl")
        || vl.starts_with("oklch")
        || vl == "transparent"
    {
        return TokenCategory::Color;
    }
    if vl.ends_with("ms") || (vl.ends_with('s') && vl.trim_end_matches('s').parse::<f32>().is_ok()) {
        return TokenCategory::Duration;
    }
    if vl.ends_with("px") || vl.ends_with("rem") {
        let nl = name.to_ascii_lowercase();
        if nl.contains("radius") || nl.contains("rounded") {
            return TokenCategory::Radius;
        }
        if nl.contains("line-height") || nl.contains("lineheight") || nl.contains("leading") {
            return TokenCategory::LineHeight;
        }
        if nl.contains("font-size") || nl.contains("fontsize") || nl.contains("text-") {
            return TokenCategory::FontSize;
        }
        if nl.contains("border") || nl.contains("stroke") {
            return TokenCategory::BorderWidth;
        }
        if nl.contains("width") || nl.contains("height") || nl.contains("size") {
            return TokenCategory::Size;
        }
        return TokenCategory::Spacing;
    }
    TokenCategory::Other
}

/// Splits CSS at `{`, `}` and `;`, each piece with the character that ended it.
fn split_css_decls(src: &str) -> Vec<(&str, u8)> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    let mut paren_depth = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'(' => paren_depth += 1,
                b')' => paren_depth = paren_depth.saturating_sub(1),
                b'{' | b'}' | b';' if paren_depth == 0 => {
                    out.push((&src[start..i], b));
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    if start < src.len() {
        out.push((&src[start..], b';'));
    }
    out
}

/// A custom property and whether it applies everywhere or only under some theme or selector.
struct CssVar {
    name: String,
    value: String,
    rel: String,
    global: bool,
    dark: bool,
}

/// Whether declarations inside this rule apply to the whole page in its default theme.
fn is_global_rule(selector: &str) -> bool {
    ["@layer", "@theme", "@supports"]
        .iter()
        .any(|at| selector.starts_with(at))
        || selector
            .split(',')
            .any(|s| matches!(s.trim(), ":root" | "html" | "body" | ":host" | "*"))
}

fn scan_css_src(src: &str, rel: &str, vars: &mut Vec<CssVar>) {
    let cleaned = strip_css_comments(src);
    let mut rules: Vec<&str> = Vec::new();
    for (piece, end) in split_css_decls(&cleaned) {
        let trimmed = piece.trim();
        if end == b'{' {
            rules.push(trimmed);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("--")
            && let Some((name, val_part)) = rest.split_once(':')
        {
            let name = name.trim();
            let value = val_part.trim();
            if !(name.is_empty()
                || value.is_empty()
                || value.starts_with("theme(")
                || value.starts_with("var("))
            {
                vars.push(CssVar {
                    name: name.to_string(),
                    value: value.to_string(),
                    rel: rel.to_string(),
                    global: rules.iter().all(|r| is_global_rule(r)),
                    dark: rules.iter().any(|r| r.to_ascii_lowercase().contains("dark")),
                });
            }
        }
        if end == b'}' {
            rules.pop();
        }
    }
}

/// Code that uses `var(--x)` gets the value of the default theme, so that is the only value a
/// token may stand for. A property defined only under a selector keeps that definition.
fn add_css_tokens(vars: Vec<CssVar>, workspace: &mut DesignSystemWorkspace) {
    let global: HashSet<String> = vars
        .iter()
        .filter(|v| v.global)
        .map(|v| v.name.clone())
        .collect();
    for var in vars {
        if !var.global && (var.dark || global.contains(&var.name)) {
            continue;
        }
        let CssVar { name, value, rel, .. } = var;
        workspace.tokens.push(DesignToken {
            path: format!("css.{name}"),
            css_var: Some(format!("--{name}")),
            tailwind_class: None,
            tier: TokenTier::Semantic,
            category: classify_css_var(&name, &value),
            value,
            description: Some(format!("CSS var from {rel}")),
            usage: None,
            source: "css".to_string(),
        });
    }
}

fn scan_css_custom_props(path: &Path, root: &Path, vars: &mut Vec<CssVar>) {
    let Ok(src) = fs::read_to_string(path) else {
        return;
    };
    let rel = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    scan_css_src(&src, &rel, vars);
}

/// Generic repository scanner extracting Tailwind v2/v3 theme tokens and CSS custom properties.
pub fn load_generic_repo(root: impl AsRef<Path>, workspace: &mut DesignSystemWorkspace) -> Result<()> {
    let root = root.as_ref();
    if !root.exists() {
        return Err(ponte_core::PonteError::DesignSystem(format!(
            "Repository path does not exist: {}",
            root.display()
        )));
    }
    workspace.sources.push(format!("repo:{}", root.display()));
    let real_root = fs::canonicalize(root)?;
    let mut css = Vec::new();

    for entry in WalkDir::new(root)
        .follow_links(true)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            // Links that leave the repository are not followed.
            if e.path_is_symlink() && !is_inside(&real_root, e.path()) {
                return false;
            }
            let name = e.file_name().to_string_lossy();
            !matches!(
                name.as_ref(),
                "node_modules" | ".git" | "dist" | "build" | "storybook-static" | ".turbo"
            )
        })
        .filter_map(|e| e.ok())
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if fname.starts_with("tailwind.config.")
            && (fname.ends_with(".cjs")
                || fname.ends_with(".js")
                || fname.ends_with(".mjs")
                || fname.ends_with(".ts")
                || fname.ends_with(".mts"))
        {
            parse_tailwind_config(path, root, workspace);
        } else if fname.ends_with(".css") && !fname.ends_with(".min.css") {
            scan_css_custom_props(path, root, &mut css);
        }
    }
    add_css_tokens(css, workspace);
    crate::code_connect::try_load_default_code_connect(root, workspace)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ts_satisfies_nested_colors_default_and_tuple_font_size() {
        let src = r##"
const config = {
  theme: {
    colors: {
      brand: {
        DEFAULT: "#0055ff",
        500: "#0044dd",
      },
    },
    extend: {
      fontSize: {
        body: ["14px", { lineHeight: "20px" }],
      },
    },
  },
} satisfies Config;
export default config;
"##;
        let mut ws = DesignSystemWorkspace::new();
        parse_tailwind_src(src, Path::new("tailwind.config.ts"), Path::new("."), &mut ws);
        assert!(ws.tokens.iter().any(|t| {
            t.tailwind_class.as_deref() == Some("bg-brand") && t.value == "#0055ff"
        }));
        assert!(
            ws.tokens.iter().any(|t| {
                t.tailwind_class.as_deref() == Some("bg-brand-500") && t.value == "#0044dd"
            }),
            "tokens: {:?}",
            ws.tokens
                .iter()
                .map(|t| (&t.path, &t.tailwind_class, &t.value))
                .collect::<Vec<_>>()
        );
        assert!(ws.tokens.iter().any(|t| {
            t.category == TokenCategory::FontSize
                && t.tailwind_class.as_deref() == Some("text-body")
                && t.value == "14px"
        }));
    }

    #[test]
    fn scans_single_line_and_multi_decl_css_custom_props_with_categories() {
        let css = r#":root { --radius-md: 8px; --space-sm: 4px; /* comment */ --font-size-lg: 20px; }"#;
        let mut ws = DesignSystemWorkspace::new();
        let mut vars = Vec::new();
        scan_css_src(css, "tokens.css", &mut vars);
        add_css_tokens(vars, &mut ws);
        assert!(ws.tokens.iter().any(|t| {
            t.css_var.as_deref() == Some("--radius-md") && t.category == TokenCategory::Radius
        }));
        assert!(ws.tokens.iter().any(|t| {
            t.css_var.as_deref() == Some("--space-sm") && t.category == TokenCategory::Spacing
        }));
        assert!(ws.tokens.iter().any(|t| {
            t.css_var.as_deref() == Some("--font-size-lg") && t.category == TokenCategory::FontSize
        }));
    }

    #[test]
    fn tokens_take_the_value_of_the_default_theme() {
        let mut vars = Vec::new();
        scan_css_src(
            ".dark { --bg: #000000; --only-dark: #111111; }\n\
             @media (min-width: 40em) { :root { --gap: 24px; } }",
            "theme.css",
            &mut vars,
        );
        scan_css_src(
            "@layer base { :root { --bg: #ffffff; --gap: 8px } } .card { --card: 4px; }",
            "base.css",
            &mut vars,
        );
        let mut ws = DesignSystemWorkspace::new();
        add_css_tokens(vars, &mut ws);
        let found: Vec<_> = ws
            .tokens
            .iter()
            .map(|t| (t.path.as_str(), t.value.as_str()))
            .collect();
        assert_eq!(
            found,
            [("css.bg", "#ffffff"), ("css.gap", "8px"), ("css.card", "4px")]
        );
    }
}
