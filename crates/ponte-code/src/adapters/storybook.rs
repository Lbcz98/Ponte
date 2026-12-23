use std::collections::HashMap;
use std::fs;
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    Declaration, ExportDefaultDeclarationKind, Expression, ImportDeclarationSpecifier,
    ObjectExpression, ObjectPropertyKind, PropertyKey, Statement,
};
use oxc_parser::Parser;
use ponte_core::{printable, CodeComponent, Guid, Result, StoryRef};
use walkdir::WalkDir;

use crate::guard::{is_inside, parse_bounded};
use crate::workspace::DesignSystemWorkspace;

/// Figma node links with an optional display name.
type FigmaLinks = Vec<(Option<String>, Guid)>;

fn prop_key_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
        PropertyKey::StaticStringLiteral(s) | PropertyKey::StringLiteral(s) => {
            s.value.as_str().map(str::to_string)
        }
        _ => None,
    }
}

fn unwrap_expr<'a>(mut expr: &'a Expression<'a>) -> &'a Expression<'a> {
    loop {
        match expr {
            Expression::TSSatisfiesExpression(e) => expr = &e.expression,
            Expression::TSAsExpression(e) => expr = &e.expression,
            Expression::ParenthesizedExpression(e) => expr = &e.expression,
            Expression::CallExpression(call) if call.arguments.len() == 1 => {
                if let Some(arg) = call.arguments[0].as_expression() {
                    expr = arg;
                } else {
                    return expr;
                }
            }
            _ => return expr,
        }
    }
}

fn extract_figma_file_key(url: &str) -> Option<String> {
    for marker in ["/design/", "/file/", "/proto/"] {
        if let Some(rest) = url.split(marker).nth(1) {
            let key = rest.split(['/', '?', '#']).next().unwrap_or("");
            if !key.is_empty() {
                return Some(key.to_string());
            }
        }
    }
    None
}

fn extract_figma_link(url: &str) -> Option<(Option<String>, Guid)> {
    if !url.contains("figma.com") {
        return None;
    }
    let (_, query) = url.split_once('?')?;
    let query = query.split('#').next().unwrap_or(query);
    let mut node_id_raw = None;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "node-id"
        {
            node_id_raw = Some(v);
            break;
        }
    }
    let decoded = node_id_raw?.replace("%3A", ":").replace("%3a", ":");
    let guid = decoded.parse::<Guid>().ok()?;
    Some((extract_figma_file_key(url), guid))
}

fn collect_figma_urls(expr: &Expression<'_>, out: &mut FigmaLinks) {
    match unwrap_expr(expr) {
        Expression::StringLiteral(s) => {
            if let Some(url) = s.value.as_str()
                && let Some(link) = extract_figma_link(url)
            {
                out.push(link);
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
    figma_links: FigmaLinks,
}

fn extract_meta_info(obj: &ObjectExpression<'_>) -> MetaInfo {
    let mut title = None;
    let mut component = None;
    let mut figma_links = Vec::new();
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
                collect_figma_urls(&p.value, &mut figma_links);
            }
            _ => {}
        }
    }
    MetaInfo {
        title,
        component,
        figma_links,
    }
}

fn sanitize_title_component_name(raw: &str) -> String {
    let mut out = String::new();
    for part in raw.split(|c: char| !c.is_ascii_alphanumeric()) {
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
    if out.is_empty() {
        raw.to_string()
    } else {
        out
    }
}

fn normalize_rel_path(base_dir: &Path, rel_mod: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for seg in base_dir
        .to_string_lossy()
        .replace('\\', "/")
        .split('/')
        .chain(rel_mod.replace('\\', "/").split('/'))
    {
        match seg {
            "" | "." => {}
            ".." => {
                if let Some(last) = parts.last()
                    && last != ".."
                {
                    parts.pop();
                } else {
                    parts.push("..".to_string());
                }
            }
            other => parts.push(other.to_string()),
        }
    }
    parts.join("/")
}

/// Parse CSF2/CSF3 Storybook files (`*.stories.{ts,tsx,js,jsx}`) with `oxc_parser`.
pub fn load_storybook(root: impl AsRef<Path>, workspace: &mut DesignSystemWorkspace) -> Result<()> {
    let root = root.as_ref();
    if !root.exists() {
        return Err(ponte_core::PonteError::DesignSystem(format!(
            "Storybook path does not exist: {}",
            root.display()
        )));
    }
    workspace
        .sources
        .push(format!("storybook:{}", root.display()));

    let real_root = fs::canonicalize(root)?;
    let mut scanned = 0usize;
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

        let parsed = parse_bounded(&src, || {
            parse_story_file(&src, &rel_file, path, workspace);
        });
        if parsed.is_none() {
            eprintln!("ponte: skipped {}: too large or too deeply nested", printable(&path.to_string_lossy()));
        }
    }
    workspace.storybook_files_scanned += scanned;
    crate::code_connect::try_load_default_code_connect(root, workspace)?;
    Ok(())
}

fn parse_story_file(
    src: &str,
    rel_file: &str,
    abs_path: &Path,
    workspace: &mut DesignSystemWorkspace,
) {
    let alloc = Allocator::default();
    let st = crate::guard::source_type(abs_path);
    let parsed = Parser::new(&alloc, src, st).parse();

    let mut imports: HashMap<String, (Option<String>, String)> = HashMap::new();
    let mut const_objs: HashMap<String, MetaInfo> = HashMap::new();
    let mut default_export_ident: Option<String> = None;
    let mut meta_title = None;
    let mut meta_comp = None;
    let mut meta_figma_links = Vec::new();
    let mut stories: Vec<(String, FigmaLinks)> = Vec::new();

    for stmt in &parsed.program.body {
        match stmt {
            Statement::ImportDeclaration(imp) => {
                if let Some(specs) = &imp.specifiers {
                    for s in specs {
                        let (local, exported) = match s {
                            ImportDeclarationSpecifier::ImportSpecifier(sp) => {
                                let exp = match &sp.imported {
                                    oxc_ast::ast::ModuleExportName::IdentifierName(id) => {
                                        Some(id.name.to_string())
                                    }
                                    oxc_ast::ast::ModuleExportName::IdentifierReference(id) => {
                                        Some(id.name.to_string())
                                    }
                                    oxc_ast::ast::ModuleExportName::StringLiteral(sl) => {
                                        sl.value.as_str().map(str::to_string)
                                    }
                                };
                                (sp.local.name.to_string(), exp)
                            }
                            ImportDeclarationSpecifier::ImportDefaultSpecifier(sp) => {
                                (sp.local.name.to_string(), None)
                            }
                            ImportDeclarationSpecifier::ImportNamespaceSpecifier(sp) => {
                                (sp.local.name.to_string(), None)
                            }
                        };
                        if let Some(src_str) = imp.source.value.as_str() {
                            imports.insert(local, (exported, src_str.to_string()));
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
                    default_export_ident = Some(id.name.to_string());
                    if let Some(info) = const_objs.get(id.name.as_str()) {
                        meta_title = info.title.clone();
                        meta_comp = info.component.clone();
                        meta_figma_links = info.figma_links.clone();
                    }
                }
                _ => {
                    if let Some(expr) = exp.declaration.as_expression()
                        && let Expression::ObjectExpression(obj) = unwrap_expr(expr)
                    {
                        let info = extract_meta_info(obj);
                        meta_title = info.title;
                        meta_comp = info.component;
                        meta_figma_links = info.figma_links;
                    }
                }
            },
            Statement::ExportDeclaration(exp) => match &exp.declaration {
                Declaration::VariableDeclaration(vd) => {
                    for d in &vd.declarations {
                        if let oxc_ast::ast::BindingPattern::BindingIdentifier(id) = &d.id {
                            let mut figma_links = Vec::new();
                            if let Some(init) = &d.init {
                                if let Expression::ObjectExpression(obj) = unwrap_expr(init) {
                                    const_objs
                                        .insert(id.name.to_string(), extract_meta_info(obj));
                                }
                                collect_figma_urls(init, &mut figma_links);
                            }
                            stories.push((id.name.to_string(), figma_links));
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

    // Handle `export const meta = {...}; export default meta;` regardless of declaration order.
    if let Some(ref def_name) = default_export_ident {
        if meta_title.is_none()
            && meta_comp.is_none()
            && meta_figma_links.is_empty()
            && let Some(info) = const_objs.get(def_name.as_str())
        {
            meta_title = info.title.clone();
            meta_comp = info.component.clone();
            meta_figma_links = info.figma_links.clone();
        }
        stories.retain(|(sname, _)| sname != def_name);
    }

    let local_comp = meta_comp.clone();
    let (comp_name, normalized_file) = if let Some(ref local) = local_comp {
        if let Some((exported, src_mod)) = imports.get(local) {
            let resolved_name = exported.clone().unwrap_or_else(|| local.clone());
            let norm_path = if src_mod.starts_with('.') {
                let dir = Path::new(rel_file).parent().unwrap_or(Path::new(""));
                normalize_rel_path(dir, src_mod)
            } else {
                src_mod.clone()
            };
            (resolved_name, Some(norm_path))
        } else {
            (local.clone(), None)
        }
    } else {
        let name = meta_title
            .as_deref()
            .and_then(|t| t.rsplit('/').next().map(sanitize_title_component_name))
            .unwrap_or_else(|| {
                Path::new(rel_file)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Unknown")
                    .trim_end_matches(".stories")
                    .to_string()
            });
        let norm_file = imports.get(&name).map(|(_, src_mod)| {
            if src_mod.starts_with('.') {
                let dir = Path::new(rel_file).parent().unwrap_or(Path::new(""));
                normalize_rel_path(dir, src_mod)
            } else {
                src_mod.clone()
            }
        });
        (name, norm_file)
    };

    for (file_key, g) in meta_figma_links {
        workspace.figma_node_links.insert(
            g,
            (
                comp_name.clone(),
                StoryRef {
                    name: "meta".to_string(),
                    title: meta_title.clone().unwrap_or_else(|| comp_name.clone()),
                    file: rel_file.to_string(),
                    figma_node_ids: vec![g],
                    figma_file_key: file_key,
                },
            ),
        );
    }

    let mut story_refs = Vec::new();
    for (sname, figma_links) in stories {
        let first_file_key = figma_links.iter().find_map(|(k, _)| k.clone());
        let figma_node_ids: Vec<Guid> = figma_links.iter().map(|(_, g)| *g).collect();
        let sref = StoryRef {
            name: sname,
            title: meta_title.clone().unwrap_or_else(|| comp_name.clone()),
            file: rel_file.to_string(),
            figma_node_ids,
            figma_file_key: first_file_key,
        };
        for (file_key, g) in figma_links {
            let mut per_link = sref.clone();
            per_link.figma_file_key = file_key;
            workspace
                .figma_node_links
                .insert(g, (comp_name.clone(), per_link));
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

    #[test]
    fn a_story_with_elements_can_be_in_a_js_file() {
        let src = "export default { title: \"Card\", component: Card };\nexport const Plain = () => <Card />;\n";
        let mut ws = DesignSystemWorkspace::new();
        parse_story_file(src, "src/Card.stories.js", Path::new("Card.stories.js"), &mut ws);
        assert_eq!(ws.components.get("Card").expect("Card parsed").stories.len(), 1);
    }

    #[test]
    fn ignores_starting_point_node_id_and_handles_export_const_meta() {
        let src = r#"
export const meta = {
  title: "Forms/Text Field",
  parameters: {
    design: {
      url: "https://www.figma.com/proto/fileXYZ/App?starting-point-node-id=3-4&node-id=1-2",
    },
  },
};
export default meta;
export const Primary = {};
"#;
        let mut ws = DesignSystemWorkspace::new();
        parse_story_file(src, "src/TextField.stories.tsx", Path::new("TextField.stories.tsx"), &mut ws);
        let comp = ws.components.get("TextField").expect("TextField sanitized");
        assert_eq!(comp.stories.len(), 1);
        assert_eq!(comp.stories[0].name, "Primary");
        assert!(ws.figma_node_links.contains_key(&Guid::new(1, 2)));
        assert!(!ws.figma_node_links.contains_key(&Guid::new(3, 4)));
        assert_eq!(
            ws.figma_node_links[&Guid::new(1, 2)].1.figma_file_key.as_deref(),
            Some("fileXYZ")
        );
    }

    #[test]
    fn resolves_aliased_import_and_normalizes_relative_path() {
        let src = r#"
import { Button as DSButton } from "../Button/Button";
export default {
  title: "Actions/Button",
  component: DSButton,
};
export const Primary = {};
"#;
        let mut ws = DesignSystemWorkspace::new();
        parse_story_file(
            src,
            "src/Alias/Button.stories.tsx",
            Path::new("Button.stories.tsx"),
            &mut ws,
        );
        let comp = ws.components.get("Button").expect("keyed by exported name Button");
        assert!(!ws.components.contains_key("DSButton"));
        assert_eq!(comp.file.as_deref(), Some("src/Button/Button"));
    }
}
