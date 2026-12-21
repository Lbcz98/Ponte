use std::fs;
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::{Expression, ObjectExpression, ObjectPropertyKind, PropertyKey, Statement};
use oxc_parser::Parser;
use oxc_span::SourceType;
use ponte_core::{DesignToken, Result, TokenCategory, TokenTier};
use walkdir::WalkDir;

use crate::workspace::DesignSystemWorkspace;

fn key_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
        PropertyKey::StringLiteral(s) => s.value.as_str().map(str::to_string),
        PropertyKey::NumericLiteral(n) => Some(n.raw.as_ref().map(|r| r.to_string()).unwrap_or_else(|| n.value.to_string())),
        _ => None,
    }
}

fn find_module_exports_object<'a>(body: &'a [Statement<'a>]) -> Option<&'a ObjectExpression<'a>> {
    for stmt in body {
        if let Statement::ExpressionStatement(es) = stmt
            && let Expression::AssignmentExpression(assign) = &es.expression
            && let Expression::ObjectExpression(obj) = &assign.right
        {
            return Some(obj);
        }
        if let Statement::ExportDefaultDeclaration(ed) = stmt
            && let Some(Expression::ObjectExpression(obj)) = ed.declaration.as_expression()
        {
            return Some(obj);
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

fn parse_tailwind_config(path: &Path, root: &Path, workspace: &mut DesignSystemWorkspace) {
    let Ok(src) = fs::read_to_string(path) else {
        return;
    };
    let alloc = Allocator::default();
    let st = SourceType::from_path(path).unwrap_or_default();
    let parsed = Parser::new(&alloc, &src, st).parse();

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
        let Expression::ObjectExpression(theme_obj) = &p.value else {
            continue;
        };
        for tp in &theme_obj.properties {
            let ObjectPropertyKind::ObjectProperty(tp) = tp else {
                continue;
            };
            if key_name(&tp.key).as_deref() != Some("extend") {
                continue;
            }
            let Expression::ObjectExpression(extend_obj) = &tp.value else {
                continue;
            };
            for ep in &extend_obj.properties {
                let ObjectPropertyKind::ObjectProperty(ep) = ep else {
                    continue;
                };
                let Some(section) = key_name(&ep.key) else {
                    continue;
                };
                let Expression::ObjectExpression(sec_obj) = &ep.value else {
                    continue;
                };
                let (cat, prefix) = tw_category_and_prefix(&section);
                if matches!(cat, TokenCategory::Other) {
                    continue;
                }
                for item in &sec_obj.properties {
                    let ObjectPropertyKind::ObjectProperty(item) = item else {
                        continue;
                    };
                    let Some(name) = key_name(&item.key) else {
                        continue;
                    };
                    let Expression::StringLiteral(val) = &item.value else {
                        continue;
                    };
                    workspace.tokens.push(DesignToken {
                        path: format!("tailwind.{section}.{name}"),
                        css_var: None,
                        tailwind_class: Some(format!("{prefix}{name}")),
                        tier: TokenTier::Semantic,
                        category: cat,
                        value: val.value.as_str().unwrap_or_default().to_string(),
                        description: Some(format!("From {rel}")),
                        usage: None,
                        source: "tailwind".to_string(),
                    });
                }
            }
        }
    }
}

fn scan_css_custom_props(path: &Path, root: &Path, workspace: &mut DesignSystemWorkspace) {
    let Ok(src) = fs::read_to_string(path) else {
        return;
    };
    let rel = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    for line in src.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("--")
            && let Some((name, val_part)) = rest.split_once(':')
        {
            let value = val_part.trim().trim_end_matches(';').trim();
            if value.is_empty() || value.starts_with("theme(") || value.starts_with("var(") {
                continue;
            }
            let cat = if value.starts_with('#')
                || value.starts_with("rgb")
                || value.starts_with("hsl")
            {
                TokenCategory::Color
            } else if value.ends_with("px") || value.ends_with("rem") {
                TokenCategory::Spacing
            } else if value.ends_with("ms") {
                TokenCategory::Duration
            } else {
                TokenCategory::Other
            };
            let var_name = format!("--{}", name.trim());
            workspace.tokens.push(DesignToken {
                path: format!("css.{}", name.trim()),
                css_var: Some(var_name),
                tailwind_class: None,
                tier: TokenTier::Semantic,
                category: cat,
                value: value.to_string(),
                description: Some(format!("CSS var from {rel}")),
                usage: None,
                source: "css".to_string(),
            });
        }
    }
}

/// Generic repository scanner extracting Tailwind v2/v3 theme tokens and CSS custom properties.
pub fn load_generic_repo(root: impl AsRef<Path>, workspace: &mut DesignSystemWorkspace) -> Result<()> {
    let root = root.as_ref();
    workspace.sources.push(format!("repo:{}", root.display()));

    for entry in WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| {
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
            && (fname.ends_with(".cjs") || fname.ends_with(".js") || fname.ends_with(".ts"))
        {
            parse_tailwind_config(path, root, workspace);
        } else if fname.ends_with(".css") && !fname.ends_with(".min.css") {
            scan_css_custom_props(path, root, workspace);
        }
    }
    crate::code_connect::try_load_default_code_connect(root, workspace)?;
    Ok(())
}
