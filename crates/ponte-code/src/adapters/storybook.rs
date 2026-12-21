use std::collections::HashMap;
use std::fs;
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    Declaration, ExportDefaultDeclarationKind, Expression, ImportDeclarationSpecifier,
    ObjectExpression, ObjectPropertyKind, PropertyKey, Statement,
};
use oxc_parser::Parser;
use oxc_span::SourceType;
use ponte_core::{CodeComponent, Guid, Result, StoryRef};
use walkdir::WalkDir;

use crate::workspace::DesignSystemWorkspace;

fn prop_key_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
        PropertyKey::StringLiteral(s) => s.value.as_str().map(str::to_string),
        _ => None,
    }
}

fn unwrap_expr<'a>(mut expr: &'a Expression<'a>) -> &'a Expression<'a> {
    loop {
        match expr {
            Expression::TSSatisfiesExpression(e) => expr = &e.expression,
            Expression::TSAsExpression(e) => expr = &e.expression,
            Expression::ParenthesizedExpression(e) => expr = &e.expression,
            _ => return expr,
        }
    }
}

fn extract_figma_node_id(url: &str) -> Option<Guid> {
    if !url.contains("figma.com") {
        return None;
    }
    let after = url.split("node-id=").nth(1)?;
    let raw = after.split('&').next()?;
    let decoded = raw.replace("%3A", ":").replace("%3a", ":");
    decoded.parse::<Guid>().ok()
}

fn collect_figma_urls(expr: &Expression<'_>, out: &mut Vec<Guid>) {
    match unwrap_expr(expr) {
        Expression::StringLiteral(s) => {
            if let Some(url) = s.value.as_str()
                && let Some(g) = extract_figma_node_id(url)
            {
                out.push(g);
            }
        }
        Expression::ObjectExpression(obj) => {
            for prop in &obj.properties {
                if let ObjectPropertyKind::ObjectProperty(p) = prop {
                    collect_figma_urls(&p.value, out);
                }
            }
        }
        Expression::ArrayExpression(arr) => {
            for el in &arr.elements {
                if let Some(e) = el.as_expression() {
                    collect_figma_urls(e, out);
                }
            }
        }
        _ => {}
    }
}

struct MetaInfo {
    title: Option<String>,
    component: Option<String>,
    figma_ids: Vec<Guid>,
}

fn extract_meta_info(obj: &ObjectExpression<'_>) -> MetaInfo {
    let mut title = None;
    let mut component = None;
    let mut figma_ids = Vec::new();
    for prop in &obj.properties {
        let ObjectPropertyKind::ObjectProperty(p) = prop else {
            continue;
        };
        let Some(k) = prop_key_name(&p.key) else {
            continue;
        };
        match k.as_str() {
            "title" => {
                if let Expression::StringLiteral(s) = unwrap_expr(&p.value) {
                    title = s.value.as_str().map(str::to_string);
                }
            }
            "component" => {
                if let Expression::Identifier(id) = unwrap_expr(&p.value) {
                    component = Some(id.name.to_string());
                }
            }
            "parameters" => {
                collect_figma_urls(&p.value, &mut figma_ids);
            }
            _ => {}
        }
    }
    MetaInfo {
        title,
        component,
        figma_ids,
    }
}

/// Parse CSF2/CSF3 Storybook files (`*.stories.{ts,tsx,js,jsx}`) with `oxc_parser`.
pub fn load_storybook(root: impl AsRef<Path>, workspace: &mut DesignSystemWorkspace) -> Result<()> {
    let root = root.as_ref();
    workspace
        .sources
        .push(format!("storybook:{}", root.display()));

    let mut scanned = 0usize;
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
        if !(fname.contains(".stories.")
            && (fname.ends_with(".tsx")
                || fname.ends_with(".ts")
                || fname.ends_with(".jsx")
                || fname.ends_with(".js")))
        {
            continue;
        }
        let Ok(src) = fs::read_to_string(path) else {
            continue;
        };
        scanned += 1;

        let rel_file = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");

        parse_story_file(&src, &rel_file, path, workspace);
    }
    workspace.storybook_files_scanned += scanned;
    Ok(())
}

fn parse_story_file(
    src: &str,
    rel_file: &str,
    abs_path: &Path,
    workspace: &mut DesignSystemWorkspace,
) {
    let alloc = Allocator::default();
    let st = SourceType::from_path(abs_path).unwrap_or_default();
    let parsed = Parser::new(&alloc, src, st).parse();

    let mut imports: HashMap<String, String> = HashMap::new();
    let mut const_objs: HashMap<String, MetaInfo> = HashMap::new();
    let mut meta_title = None;
    let mut meta_comp = None;
    let mut meta_figma_ids = Vec::new();
    let mut stories: Vec<(String, Vec<Guid>)> = Vec::new();

    for stmt in &parsed.program.body {
        match stmt {
            Statement::ImportDeclaration(imp) => {
                if let Some(specs) = &imp.specifiers {
                    for s in specs {
                        let local = match s {
                            ImportDeclarationSpecifier::ImportSpecifier(sp) => {
                                sp.local.name.to_string()
                            }
                            ImportDeclarationSpecifier::ImportDefaultSpecifier(sp) => {
                                sp.local.name.to_string()
                            }
                            ImportDeclarationSpecifier::ImportNamespaceSpecifier(sp) => {
                                sp.local.name.to_string()
                            }
                        };
                        if let Some(src_str) = imp.source.value.as_str() {
                            imports.insert(local, src_str.to_string());
                        }
                    }
                }
            }
            Statement::VariableDeclaration(decl) => {
                for d in &decl.declarations {
                    if let oxc_ast::ast::BindingPattern::BindingIdentifier(id) = &d.id
                        && let Some(init) = &d.init
                        && let Expression::ObjectExpression(obj) = unwrap_expr(init)
                    {
                        const_objs.insert(id.name.to_string(), extract_meta_info(obj));
                    }
                }
            }
            Statement::ExportDefaultDeclaration(exp) => match &exp.declaration {
                ExportDefaultDeclarationKind::Identifier(id) => {
                    if let Some(info) = const_objs.get(id.name.as_str()) {
                        meta_title = info.title.clone();
                        meta_comp = info.component.clone();
                        meta_figma_ids = info.figma_ids.clone();
                    }
                }
                _ => {
                    if let Some(expr) = exp.declaration.as_expression()
                        && let Expression::ObjectExpression(obj) = unwrap_expr(expr)
                    {
                        let info = extract_meta_info(obj);
                        meta_title = info.title;
                        meta_comp = info.component;
                        meta_figma_ids = info.figma_ids;
                    }
                }
            },
            Statement::ExportDeclaration(exp) => match &exp.declaration {
                Declaration::VariableDeclaration(vd) => {
                    for d in &vd.declarations {
                        if let oxc_ast::ast::BindingPattern::BindingIdentifier(id) = &d.id {
                            let mut figma_ids = Vec::new();
                            if let Some(init) = &d.init {
                                collect_figma_urls(init, &mut figma_ids);
                            }
                            stories.push((id.name.to_string(), figma_ids));
                        }
                    }
                }
                Declaration::FunctionDeclaration(fd) => {
                    if let Some(id) = &fd.id {
                        stories.push((id.name.to_string(), Vec::new()));
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    let comp_name = meta_comp
        .or_else(|| {
            meta_title
                .as_deref()
                .and_then(|t| t.rsplit('/').next().map(str::to_string))
        })
        .unwrap_or_else(|| {
            Path::new(rel_file)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown")
                .trim_end_matches(".stories")
                .to_string()
        });

    let normalized_file = imports
        .get(&comp_name)
        .map(|src_mod| {
            if src_mod.starts_with('.') {
                let dir = Path::new(rel_file).parent().unwrap_or(Path::new(""));
                dir.join(src_mod).to_string_lossy().replace('\\', "/")
            } else {
                src_mod.clone()
            }
        });

    for g in meta_figma_ids {
        workspace.figma_node_links.insert(
            g,
            (
                comp_name.clone(),
                StoryRef {
                    name: "meta".to_string(),
                    title: meta_title.clone().unwrap_or_else(|| comp_name.clone()),
                    file: rel_file.to_string(),
                    figma_node_ids: vec![g],
                },
            ),
        );
    }

    let mut story_refs = Vec::new();
    for (sname, figma_ids) in stories {
        let sref = StoryRef {
            name: sname,
            title: meta_title.clone().unwrap_or_else(|| comp_name.clone()),
            file: rel_file.to_string(),
            figma_node_ids: figma_ids.clone(),
        };
        for g in figma_ids {
            workspace
                .figma_node_links
                .insert(g, (comp_name.clone(), sref.clone()));
        }
        story_refs.push(sref);
    }

    workspace.upsert_component(CodeComponent {
        name: comp_name,
        file: normalized_file,
        styles: None,
        summary: meta_title.map(|t| format!("Storybook: {t}")),
        when_to_use: Vec::new(),
        when_not_to_use: Vec::new(),
        props: Vec::new(),
        states: Vec::new(),
        stories: story_refs,
        anti_patterns: Vec::new(),
        source: "storybook".to_string(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_csf3_story_with_figma_design_link() {
        let src = r#"
import type { Meta, StoryObj } from "@storybook/react-vite";
import { IconButton } from "./IconButton";
const meta = {
  title: "Components/IconButton",
  component: IconButton,
  parameters: {
    design: {
      type: "figma",
      url: "https://www.figma.com/design/abc/Sample?node-id=56-72860",
    },
  },
} satisfies Meta<typeof IconButton>;
export default meta;
type Story = StoryObj<typeof meta>;
export const Default: Story = {
  parameters: {
    design: {
      type: "figma",
      url: "https://www.figma.com/design/abc/Sample?node-id=56-72867",
    },
  },
};
"#;
        let mut ws = DesignSystemWorkspace::new();
        parse_story_file(src, "src/IconButton/IconButton.stories.tsx", Path::new("IconButton.stories.tsx"), &mut ws);
        let comp = ws.components.get("IconButton").expect("IconButton parsed");
        assert_eq!(comp.stories.len(), 1);
        assert_eq!(comp.stories[0].name, "Default");
        assert!(ws.figma_node_links.contains_key(&Guid::new(56, 72860)));
        assert!(ws.figma_node_links.contains_key(&Guid::new(56, 72867)));
    }
}
