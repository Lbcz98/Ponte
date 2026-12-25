use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::{Expression, ObjectExpression, ObjectPropertyKind, PropertyKey, Statement, StringLiteral};
use oxc_parser::Parser;
use ponte_core::{printable, DesignToken, Result, TailwindConfig, TailwindPackage, TailwindRules, TokenCategory, TokenTier};
use walkdir::WalkDir;

use super::root_size::{self, RootSizes};
use crate::guard::{is_inside, parse_bounded};
use crate::matcher::parse_dimension_px;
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

pub(crate) fn tw_category_and_prefix(section: &str) -> (TokenCategory, &'static str) {
    match section {
        "colors" => (TokenCategory::Color, "bg-"),
        "borderRadius" => (TokenCategory::Radius, "rounded-"),
        "width" => (TokenCategory::Size, "w-"),
        "height" => (TokenCategory::Size, "h-"),
        "minWidth" => (TokenCategory::Size, "min-w-"),
        "maxWidth" => (TokenCategory::Size, "max-w-"),
        "minHeight" => (TokenCategory::Size, "min-h-"),
        "maxHeight" => (TokenCategory::Size, "max-h-"),
        "padding" => (TokenCategory::Spacing, "p-"),
        "margin" => (TokenCategory::Spacing, "m-"),
        "gap" => (TokenCategory::Spacing, "gap-"),
        "inset" => (TokenCategory::Spacing, "inset-"),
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

/// What all Tailwind configurations of a repository say together.
#[derive(Default)]
struct TailwindConfigs {
    /// The lowest major version in the `package.json`s closest to the root.
    version: Option<u32>,
    /// For each configuration with settings of its own: JIT mode, and options that only exist
    /// in Tailwind 2.
    modes: Vec<(bool, bool)>,
    replaced: BTreeSet<String>,
    screens: HashMap<String, f32>,
    all: Vec<TailwindConfig>,
    css_configs: Vec<(String, String)>,
    css_imports: Vec<(String, String)>,
    theme_names: BTreeSet<String>,
    has_dark_class: bool,
}

impl TailwindConfigs {
    /// `@config "../tailwind.config.js";`, and `@import "tailwindcss" prefix(tw);`, after which no class
    /// has its usual name. Also what else it imports.
    fn add_css_configs(&mut self, src: &str, path: &str) {
        if !src.contains("@config") && !src.contains("@import") {
            return;
        }
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let src = strip_css_comments(src);
        for (at, word) in src.match_indices("@config") {
            let named = src[at + word.len()..].split([';', '\n']).next().unwrap_or("").trim().trim_matches(['"', '\'']);
            self.css_configs.push((path.to_string(), neighbour(folder, named).unwrap_or_default()));
        }
        for import in src.split("@import").skip(1).map(|rest| rest.split(';').next().unwrap_or("")) {
            // `"a.css"`, `url("a.css")` or `url(a.css)`
            let name = import.split(['"', '\'']).nth(1).or_else(|| import.split_once("url(")?.1.split(')').next()).unwrap_or("").trim();
            if name.is_empty() || name.contains("://") || name.starts_with("//") {
                continue;
            }
            if name.starts_with("tailwindcss") && import.contains("prefix(") {
                self.css_configs.push((path.to_string(), String::new()));
            }
            self.css_imports.push((path.to_string(), name.trim_start_matches('~').to_string()));
        }
    }

    /// Reads one configuration. `modules` are the names in its file that stand for other files.
    fn read(&mut self, config: &ObjectExpression<'_>, modules: &HashMap<&str, &str>, mut own: TailwindConfig) {
        let (mut jit, mut v2, mut shares, mut has_theme, mut is_spread) = (false, false, false, false, false);
        let folder = own.path.rsplit_once('/').map_or("", |(folder, _)| folder).to_string();
        let based_on = |expression: &Expression<'_>| module_name(expression, modules).and_then(|name| neighbour(&folder, name));
        for prop in &config.properties {
            let p = match prop {
                ObjectPropertyKind::ObjectProperty(p) => p,
                ObjectPropertyKind::SpreadProperty(s) => {
                    (shares, is_spread) = (true, true);
                    match based_on(&s.argument) {
                        Some(base) => own.based_on.push(base),
                        None => own.is_unclear = true,
                    }
                    continue;
                }
                _ => {
                    (shares, own.is_unclear) = (true, true);
                    continue;
                }
            };
            let Some(name) = key_name(&p.key) else {
                own.is_unclear = true;
                continue;
            };
            match name.as_str() {
                "presets" => {
                    shares = true;
                    match &p.value {
                        // An empty list turns Tailwind's own theme off.
                        Expression::ArrayExpression(list) if !list.elements.is_empty() => {
                            for preset in &list.elements {
                                match preset.as_expression().and_then(based_on) {
                                    Some(base) => own.based_on.push(base),
                                    None => own.is_unclear = true,
                                }
                            }
                        }
                        _ => own.is_unclear = true,
                    }
                }
                "mode" => jit = matches!(&p.value, Expression::StringLiteral(s) if s.value.as_str() == Some("jit")),
                "purge" | "variants" => v2 = true,
                "darkMode" => {
                    let mode = match &p.value {
                        Expression::ArrayExpression(list) if list.elements.len() == 1 => list.elements[0].as_expression(),
                        other => Some(other),
                    };
                    let is_class = |s: &StringLiteral<'_>| matches!(s.value.as_str(), Some("class" | "selector"));
                    self.has_dark_class |= matches!(mode, Some(Expression::StringLiteral(s)) if is_class(s));
                }
                "prefix" => own.is_unusual |= !matches!(&p.value, Expression::StringLiteral(s) if s.value.is_empty()),
                "important" => own.is_unusual |= !matches!(&p.value, Expression::BooleanLiteral(b) if !b.value),
                "separator" => own.is_unusual |= !matches!(&p.value, Expression::StringLiteral(s) if s.value.as_str() == Some(":")),
                "corePlugins" => own.is_unclear = true,
                "theme" => {
                    has_theme = true;
                    match unwrap_obj_expr(&p.value) {
                        Some(theme) => self.read_theme(theme, modules, &mut own),
                        None => own.is_unclear = true,
                    }
                }
                _ => {}
            }
        }
        // A theme of its own takes the place of the whole theme that was spread before it.
        own.is_unusual |= is_spread && has_theme;
        // A configuration built on another one has that one's mode.
        if jit || v2 || !shares {
            self.modes.push((jit, v2));
        }
        // Completed with the version in `package.json`.
        (own.version, own.is_jit) = (v2.then_some(2), jit);
        self.all.push(own);
    }

    fn read_theme(&mut self, theme: &ObjectExpression<'_>, modules: &HashMap<&str, &str>, own: &mut TailwindConfig) {
        for prop in &theme.properties {
            let ObjectPropertyKind::ObjectProperty(p) = prop else {
                own.is_unclear = true;
                continue;
            };
            let Some(name) = key_name(&p.key) else {
                own.is_unclear = true;
                continue;
            };
            let section = unwrap_obj_expr(&p.value);
            match (name.as_str(), section) {
                ("screens", Some(screens)) => self.read_screens(screens),
                ("extend", Some(extend)) => {
                    for prop in &extend.properties {
                        let ObjectPropertyKind::ObjectProperty(p) = prop else {
                            own.is_unclear = true;
                            continue;
                        };
                        let (Some(name), section) = (key_name(&p.key), unwrap_obj_expr(&p.value)) else {
                            own.is_unclear = true;
                            continue;
                        };
                        match section {
                            Some(screens) if name == "screens" => self.read_screens(screens),
                            Some(section) if is_plain_object(&p.value) => {
                                let steps = after_defaults(section, &name, modules).unwrap_or(&section.properties);
                                add_unread_steps(steps, &name, own, 0);
                            }
                            _ => {
                                own.replaced.insert(name);
                            }
                        }
                    }
                }
                ("extend", None) => own.is_unclear = true,
                (_, section) => {
                    let steps = section.filter(|_| is_plain_object(&p.value)).and_then(|s| after_defaults(s, &name, modules));
                    match steps {
                        Some(steps) => add_unread_steps(steps, &name, own, 0),
                        None => _ = own.replaced.insert(name.clone()),
                    }
                    if own.replaced.iter().any(|what| what.split('.').next() == Some(&name)) {
                        self.replaced.insert(name);
                    }
                }
            }
        }
    }

    fn read_screens(&mut self, screens: &ObjectExpression<'_>) {
        for prop in &screens.properties {
            let ObjectPropertyKind::ObjectProperty(p) = prop else {
                continue;
            };
            let value = match &p.value {
                Expression::ObjectExpression(range) => range.properties.iter().find_map(|r| match r {
                    ObjectPropertyKind::ObjectProperty(r) if key_name(&r.key).as_deref() == Some("min") => {
                        Some(&r.value)
                    }
                    _ => None,
                }),
                other => Some(other),
            };
            if let (Some(name), Some(Expression::StringLiteral(value))) = (key_name(&p.key), value)
                && let Some(px) = value.value.as_str().and_then(|v| parse_dimension_px(v, 16.0))
            {
                self.screens.insert(name, px);
            }
        }
    }

    fn rules(self) -> Option<TailwindRules> {
        if self.all.is_empty() && self.version.is_none() {
            return None;
        }
        // A configuration says more than a package elsewhere in the repository, such as an example.
        let depth = |config: &TailwindConfig| config.path.matches('/').count();
        let versioned = self.all.iter().filter(|c| c.version.is_some());
        let top = versioned.clone().map(depth).min();
        let version = versioned.filter(|c| Some(depth(c)) == top).filter_map(|c| c.version).min();
        let version = version.or(self.version);
        let old = |v2: bool| version.map_or(v2, |v| v < 3);
        let arbitrary_values = if self.modes.is_empty() {
            !old(false)
        } else {
            self.modes.iter().all(|&(jit, v2)| jit || !old(v2))
        };
        Some(TailwindRules {
            arbitrary_values,
            replaced: self.replaced,
            version,
            configs: self.all,
            packages: Vec::new(),
            css_configs: self.css_configs,
            css_imports: self.css_imports,
            theme_names: self.theme_names,
            has_dark_class: self.has_dark_class,
        })
    }
}

/// The module that an expression stands for: `require('./a')`, or a name for it.
fn module_name<'a>(expression: &'a Expression<'_>, modules: &HashMap<&str, &'a str>) -> Option<&'a str> {
    match expression {
        Expression::Identifier(id) => modules.get(id.name.as_str()).copied(),
        Expression::CallExpression(call) => match (&call.callee, call.arguments.first()?.as_expression()?) {
            (Expression::Identifier(id), Expression::StringLiteral(name)) if id.name == "require" => name.value.as_str(),
            _ => None,
        },
        Expression::ParenthesizedExpression(e) => module_name(&e.expression, modules),
        _ => None,
    }
}

/// The path that `./name` means in a file of `folder`, without its extension.
fn neighbour(folder: &str, name: &str) -> Option<String> {
    if !name.starts_with('.') {
        return None;
    }
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    let path = parts.join("/");
    let end = [".cjs", ".mjs", ".mts", ".js", ".ts"].iter().find_map(|end| path.strip_suffix(end));
    Some(end.unwrap_or(&path).to_string())
}

/// Whether it is an object as it is written, and not one that goes through a function.
fn is_plain_object(expression: &Expression<'_>) -> bool {
    match expression {
        Expression::ObjectExpression(_) => true,
        Expression::TSSatisfiesExpression(e) => is_plain_object(&e.expression),
        Expression::TSAsExpression(e) => is_plain_object(&e.expression),
        Expression::ParenthesizedExpression(e) => is_plain_object(&e.expression),
        _ => false,
    }
}

/// What a section adds to Tailwind's own steps if it starts with those: `{ ...defaultTheme.spacing, a: … }`.
fn after_defaults<'a, 'b>(
    section: &'b ObjectExpression<'a>,
    name: &str,
    modules: &HashMap<&str, &str>,
) -> Option<&'b [ObjectPropertyKind<'a>]> {
    // The others are functions since Tailwind 3 or before, such as `width`: spreading one adds nothing.
    const WITH_STEPS: [&str; 8] =
        ["spacing", "borderRadius", "borderWidth", "fontSize", "fontWeight", "lineHeight", "letterSpacing", "opacity"];
    let (ObjectPropertyKind::SpreadProperty(first), rest) = section.properties.split_first()? else {
        return None;
    };
    let Expression::StaticMemberExpression(from) = &first.argument else {
        return None;
    };
    let module = module_name(&from.object, modules)?;
    let is_same = from.property.name == name && module.trim_end_matches(".js") == "tailwindcss/defaultTheme";
    (is_same && WITH_STEPS.contains(&name)).then_some(rest)
}

/// Adds the steps of a section whose values are not written there. They may take the place of
/// Tailwind's own.
fn add_unread_steps(section: &[ObjectPropertyKind<'_>], path: &str, own: &mut TailwindConfig, depth: usize) {
    for prop in section {
        let name = match prop {
            ObjectPropertyKind::ObjectProperty(p) => key_name(&p.key).map(|name| (name, &p.value)),
            _ => None,
        };
        let Some((name, value)) = name.filter(|_| depth < 8) else {
            own.replaced.insert(path.split('.').next().unwrap_or(path).to_string());
            continue;
        };
        let path = format!("{path}.{name}");
        let is_written = |e: &Expression<'_>| matches!(e, Expression::StringLiteral(_));
        match value {
            Expression::ArrayExpression(list) if list.elements.first().and_then(|e| e.as_expression()).is_some_and(is_written) => {}
            value if is_written(value) => {}
            value => match unwrap_obj_expr(value).filter(|_| is_plain_object(value)) {
                Some(inner) => add_unread_steps(&inner.properties, &path, own, depth + 1),
                None => {
                    own.replaced.insert(path);
                }
            },
        }
    }
}

/// The major version of Tailwind in a range such as `^2.2.16`. `None` for anything that could be
/// more than one, or a name for a version that stands elsewhere.
fn major_version(range: &str) -> Option<u32> {
    let range = range.trim();
    // `npm:@tailwindcss/postcss7-compat@^2.0.0`
    let range = range.strip_prefix("npm:").map_or(Some(range), |other| Some(other.rsplit_once('@')?.1))?;
    let number = range.strip_prefix("workspace:").unwrap_or(range).trim_start_matches(['^', '~', '=', 'v', ' ']);
    let is_plain = !number.is_empty() && number.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '*'));
    let major = number.split('.').next().filter(|_| is_plain)?;
    major.parse().ok()
}

/// The major version of Tailwind that a `package.json` asks for, or that is installed for it.
/// Whether it asks for Tailwind at all.
fn tailwind_version(package: &serde_json::Value, path: &Path, root: &Path) -> (bool, Option<u32>) {
    let read = |path: &Path| -> Option<serde_json::Value> { serde_json::from_str(&fs::read_to_string(path).ok()?).ok() };
    let range = ["dependencies", "devDependencies", "peerDependencies"].iter().find_map(|kind| package[kind]["tailwindcss"].as_str());
    let Some(range) = range else {
        return (false, None);
    };
    if let Some(version) = major_version(range) {
        return (true, Some(version));
    }
    let folders = path.ancestors().skip(1).take_while(|folder| folder.starts_with(root));
    let installed = folders.map(|folder| folder.join("node_modules/tailwindcss/package.json")).find_map(|path| {
        major_version(read(&path)?["version"].as_str()?)
    });
    // pnpm: `catalog:name` stands for a version in the workspace file.
    let from_catalog = || {
        range.strip_prefix("catalog:")?;
        let catalog = fs::read_to_string(root.join("pnpm-workspace.yaml")).ok()?;
        let versions = catalog.lines().filter_map(|line| {
            let (name, version) = line.trim().split_once(':')?;
            let name = name.trim_matches(['"', '\'']);
            let version = version.split('#').next()?.trim().trim_matches(['"', '\'']);
            (name == "tailwindcss" && !version.is_empty()).then(|| major_version(version))
        });
        let mut versions: Vec<Option<u32>> = versions.collect();
        versions.dedup();
        if let [only] = versions.as_slice() { *only } else { None }
    };
    (true, installed.or_else(from_catalog))
}

fn parse_tailwind_src(
    src: &str,
    path: &Path,
    root: &Path,
    workspace: &mut DesignSystemWorkspace,
    configs: &mut TailwindConfigs,
) {
    let parsed = parse_bounded(src, || {
        extract_tailwind(src, path, root, workspace, configs);
    });
    if parsed.is_none() {
        eprintln!("ponte: skipped {}: too large or too deeply nested", printable(&path.to_string_lossy()));
    }
}

fn extract_tailwind(
    src: &str,
    path: &Path,
    root: &Path,
    workspace: &mut DesignSystemWorkspace,
    configs: &mut TailwindConfigs,
) {
    let alloc = Allocator::default();
    let st = crate::guard::source_type(path);
    let parsed = Parser::new(&alloc, src, st).parse();

    let rel = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    let own = TailwindConfig { path: rel.clone(), ..TailwindConfig::default() };
    let Some(root_obj) = find_module_exports_object(&parsed.program.body) else {
        configs.all.push(TailwindConfig { is_unclear: true, ..own });
        return;
    };
    // `withPreset({ … })` may add anything.
    let before = src.get(..root_obj.span.start as usize).unwrap_or("").trim_end();
    let is_wrapped = before.ends_with('(') && !before.ends_with("defineConfig(") && !before.ends_with("=(") && !before.ends_with("= (");
    let own = TailwindConfig { is_unclear: is_wrapped, ..own };
    let mut modules: HashMap<&str, &str> = HashMap::new();
    for statement in &parsed.program.body {
        match statement {
            Statement::VariableDeclaration(variables) => {
                for d in &variables.declarations {
                    if let (oxc_ast::ast::BindingPattern::BindingIdentifier(id), Some(init)) = (&d.id, &d.init)
                        && let Some(name) = module_name(init, &HashMap::new())
                    {
                        modules.insert(id.name.as_str(), name);
                    }
                }
            }
            Statement::ImportDeclaration(import) => {
                for specifier in import.specifiers.iter().flatten() {
                    if let (oxc_ast::ast::ImportDeclarationSpecifier::ImportDefaultSpecifier(s), Some(name)) =
                        (specifier, import.source.value.as_str())
                    {
                        modules.insert(s.local.name.as_str(), name);
                    }
                }
            }
            _ => {}
        }
    }
    configs.read(root_obj, &modules, own);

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

fn parse_tailwind_config(
    path: &Path,
    root: &Path,
    workspace: &mut DesignSystemWorkspace,
    configs: &mut TailwindConfigs,
) {
    let Ok(src) = fs::read_to_string(path) else {
        return;
    };
    parse_tailwind_src(&src, path, root, workspace, configs);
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

fn scan_css_src(src: &str, rel: &str, vars: &mut Vec<CssVar>, theme_names: &mut BTreeSet<String>) -> RootSizes {
    let mut root_sizes = RootSizes::default();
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
            if rules.iter().any(|rule| rule.starts_with("@theme")) {
                theme_names.insert(format!("--{name}"));
            }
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
        } else {
            root_sizes.read(trimmed, &rules);
        }
        if end == b'}' {
            rules.pop();
        }
    }
    root_sizes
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

fn scan_css_file(path: &Path, root: &Path, vars: &mut Vec<CssVar>, configs: &mut TailwindConfigs) -> RootSizes {
    let Ok(src) = fs::read_to_string(path) else {
        return RootSizes::default();
    };
    let rel = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    configs.add_css_configs(&src, &rel);
    // `@custom-variant dark (&:where(.dark, .dark *));`
    let mut variants = src.match_indices("@custom-variant").filter_map(|(at, _)| src[at..].split([';', '{']).next());
    configs.has_dark_class |= variants.any(|v| v.split_whitespace().nth(1) == Some("dark") && v.contains(".dark"));
    scan_css_src(&src, &rel, vars, &mut configs.theme_names)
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
    let mut root_sizes = Vec::new();
    let mut configs = TailwindConfigs::default();
    // Folder of a `package.json` that asks for Tailwind, and the version.
    let mut versions: Vec<(String, Option<u32>)> = Vec::new();
    // Packages of this repository, and those that it asks for.
    let (mut own_packages, mut others) = (BTreeSet::new(), BTreeSet::new());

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
            parse_tailwind_config(path, root, workspace, &mut configs);
        } else if fname.ends_with(".css") && !fname.ends_with(".min.css") {
            root_sizes.push(scan_css_file(path, root, &mut css, &mut configs));
        } else if [".scss", ".sass", ".less", ".pcss", ".postcss"].iter().any(|end| fname.ends_with(end)) {
            if let (Ok(src), Ok(path)) = (fs::read_to_string(path), path.strip_prefix(root)) {
                configs.add_css_configs(&src, &path.to_string_lossy().replace('\\', "/"));
            }
        } else if fname == "package.json" {
            let package = fs::read_to_string(path).ok().and_then(|src| serde_json::from_str(&src).ok()).unwrap_or_default();
            if let (true, version) = tailwind_version(&package, path, root) {
                let folder = path.parent().and_then(|p| p.strip_prefix(root).ok()).unwrap_or(Path::new(""));
                versions.push((folder.to_string_lossy().replace('\\', "/"), version));
            }
            own_packages.extend(package["name"].as_str().map(String::from));
            for kind in ["dependencies", "devDependencies", "peerDependencies", "optionalDependencies"] {
                for (name, version) in package[kind].as_object().into_iter().flatten() {
                    let is_here = ["file:", "link:", "portal:", "workspace:"].iter().any(|start| version.as_str().is_some_and(|v| v.starts_with(start)));
                    let to = if is_here { &mut own_packages } else { &mut others };
                    to.insert(name.clone());
                }
            }
        }
    }
    configs.css_imports.retain_mut(|(css, import)| {
        let folder = css.rsplit_once('/').map_or("", |(folder, _)| folder);
        let is_next_to_it = !import.starts_with(['.', '/', '@']) && root.join(folder).join(&*import).is_file();
        if import.starts_with('.') || is_next_to_it {
            *import = neighbour(folder, &format!("./{import}")).map(|path| format!("./{path}")).unwrap_or_default();
            return true;
        }
        // A package from elsewhere says nothing about the Tailwind of this repository. Another name can
        // stand for a folder in it.
        let end = import.match_indices('/').nth(usize::from(import.starts_with('@'))).map_or(import.len(), |(at, _)| at);
        import.starts_with("tailwindcss") || own_packages.contains(&import[..end]) || !others.contains(&import[..end])
    });
    let depth = |folder: &str| if folder.is_empty() { 0 } else { 1 + folder.matches('/').count() };
    let known = versions.iter().filter_map(|(folder, version)| Some((depth(folder), (*version)?)));
    configs.version = known.min().map(|(_, version)| version);
    for config in &mut configs.all {
        // The package that the configuration is in, or the only version there is.
        let holds = |folder: &str| folder.is_empty() || config.path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'));
        let nearest = versions.iter().filter(|(folder, _)| holds(folder)).max_by_key(|(folder, _)| folder.len());
        let is_one = versions.iter().all(|(_, version)| *version == versions[0].1);
        let version = nearest.or(versions.first().filter(|_| is_one)).and_then(|(_, version)| *version);
        config.version = version.or(config.version);
    }
    add_css_tokens(css, workspace);
    root_size::apply(root_sizes, &configs.screens, workspace);
    if workspace.platform.tailwind.is_none() {
        let packages = versions.into_iter().map(|(folder, version)| TailwindPackage { folder, version }).collect();
        workspace.platform.tailwind = configs.rules().map(|rules| TailwindRules { packages, ..rules });
    }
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
        parse_tailwind_src(src, Path::new("tailwind.config.ts"), Path::new("."), &mut ws, &mut TailwindConfigs::default());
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
        scan_css_src(css, "tokens.css", &mut vars, &mut BTreeSet::new());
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

    /// A small repository with these files.
    fn repo(name: &str, files: &[(&str, &str)]) -> DesignSystemWorkspace {
        let root = std::env::temp_dir().join(format!("ponte-repo-{name}-{}", std::process::id()));
        for (path, text) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let mut ws = DesignSystemWorkspace::new();
        let result = load_generic_repo(&root, &mut ws);
        fs::remove_dir_all(&root).unwrap();
        result.unwrap();
        ws
    }

    #[test]
    fn root_sizes_and_tailwind_rules_come_from_the_project() {
        let app = "module.exports = { purge: [], theme: {
            screens: { desk: '1280px', wall: { min: '1920px' } },
            padding: { card: '1rem' },
            extend: { width: { panel: '18.75rem' }, spacing: { gutter: '0.8125rem' }, minWidth: { row: '7rem' } },
        } }";
        let files = [
            ("app/tailwind.config.cjs", app),
            ("ui/tailwind.config.cjs", "module.exports = { ...require('../app/tailwind.config.cjs') }"),
            ("app/package.json", r#"{ "devDependencies": { "tailwindcss": "^2.2.19" } }"#),
            (
                "app/base.css",
                "@layer base { html { font-size: 16px; } .small, p { font-size: 4px }
                 @screen wall { html, body { color: red; font-size: 24px } } }
                 @media screen and (min-width: 3840px) { :root { font-size: 48px !important; } }
                 @media (max-width: 300px) { html { font-size: 2px } }
                 @media print { html { font-size: 3px } }",
            ),
            ("app/other.css", "html { font-size: 62.5% }"),
        ];
        let ws = repo("legacy", &files);
        assert_eq!(ws.platform.root_font_size, 16.0);
        assert_eq!(ws.platform.root_scale, [(1920, 24.0), (3840, 48.0)]);
        assert_eq!(ws.platform.dimension_unit, "rem");
        let tailwind = ws.platform.tailwind.clone().unwrap();
        assert!(!tailwind.arbitrary_values);
        assert_eq!(tailwind.replaced, BTreeSet::from(["padding".to_string()]));

        let class = |prefix: &str, px: f32| crate::tailwind::tw_space(prefix, px, &ws);
        assert_eq!(class("w", 16.0), "w-4");
        assert_eq!(class("w", 300.0), "w-panel");
        assert_eq!(class("h", 300.0), "h-[18.75rem]", "a width is no height");
        assert_eq!(class("ml", -13.0), "-ml-gutter");
        assert_eq!(class("max-h", 13.0), "max-h-gutter");
        assert_eq!(class("min-w", 112.0), "min-w-row");
        assert_eq!(class("max-w", 16.0), "max-w-[1rem]", "Tailwind 2 has no such step");
        // The project replaced the steps for padding.
        assert_eq!(class("px", 16.0), "px-card");
        assert_eq!(class("p", 8.0), "p-[0.5rem]");
    }

    #[test]
    fn a_section_that_starts_with_the_default_theme_keeps_its_steps() {
        let classes = |config: String| {
            let ws = repo("defaults", &[("tailwind.config.js", &config)]);
            let replaced = ws.platform.tailwind.as_ref().unwrap().configs[0].replaced.iter().cloned().collect::<Vec<_>>();
            ([40.0, 13.0, 16.0].map(|px| crate::tailwind::tw_space("h", px, &ws)), replaced.join(" "))
        };
        let of = |head: &str, theme: &str| classes(format!("{head}; module.exports = {{ theme: {{ {theme} }} }}"));
        let by_name = "const other = require('./other'); const defaultTheme = require('tailwindcss/defaultTheme')";
        let is_kept = |found: ([String; 3], String)| assert_eq!(found, (["h-10", "h-gutter", "h-4"].map(String::from), String::new()));
        is_kept(of(by_name, "spacing: { ...defaultTheme.spacing, gutter: '13px' }"));
        is_kept(of("import d from 'tailwindcss/defaultTheme.js'", "spacing: { ...d.spacing, gutter: '13px' }"));
        is_kept(of("", "spacing: { ...require('tailwindcss/defaultTheme').spacing, gutter: '13px' }"));
        is_kept(of(by_name, "extend: { spacing: { ...defaultTheme.spacing, gutter: '13px' } }"));

        // A step that the project sets itself has another value.
        let (found, _) = of(by_name, "spacing: { ...defaultTheme.spacing, 4: '13px' }");
        assert_eq!(found, ["h-10", "h-4", "h-[16px]"]);
        let (found, _) = of("", "extend: { height: { 4: '13px' } }");
        assert_eq!(found, ["h-10", "h-4", "h-[16px]"]);
        for (theme, replaced) in [
            ("spacing: { gutter: '13px' }", "spacing"),
            ("extend: { spacing: other }, spacing: { gutter: '13px' }", "spacing"),
            ("spacing: { ...other.spacing, gutter: '13px' }", "spacing"),
            ("spacing: { ...defaultTheme.other, gutter: '13px' }", "spacing"),
            // What comes later counts, and here that is not known.
            ("spacing: { ...defaultTheme.spacing, ...other, gutter: '13px' }", "spacing"),
            ("spacing: { ...defaultTheme.spacing, 10: other, gutter: '13px' }", "spacing.10"),
            ("spacing: { 10: '1px', ...defaultTheme.spacing, gutter: '13px' }", "spacing"),
            ("spacing: only({ ...defaultTheme.spacing, gutter: '13px' })", "spacing"),
            // This one is a function in Tailwind 3, so it has no steps to spread.
            ("height: { ...defaultTheme.height, gutter: '13px' }", "height"),
        ] {
            let found = of(by_name, theme);
            assert_eq!(found, (["h-[40px]", "h-gutter", "h-[16px]"].map(String::from), replaced.to_string()), "{theme}");
        }
    }

    #[test]
    fn an_older_package_elsewhere_does_not_take_brackets_away() {
        let package = |version: &str| format!(r#"{{ "dependencies": {{ "tailwindcss": "{version}" }} }}"#);
        let (new, old) = (package("^3.4.1"), package("^1.9.0"));
        let files = [
            ("tailwind.config.js", "export default { content: [] }"),
            ("package.json", new.as_str()),
            ("examples/old/package.json", old.as_str()),
        ];
        let tailwind = repo("examples", &files).platform.tailwind.unwrap();
        assert_eq!((tailwind.version, tailwind.arbitrary_values), (Some(3), true));
        // Without a configuration, as with Tailwind 4, the package closest to the root counts.
        let tailwind = repo("css-only", &files[1..]).platform.tailwind.unwrap();
        assert_eq!((tailwind.version, tailwind.arbitrary_values), (Some(3), true));
    }

    #[test]
    fn tailwind_4_counts_steps_in_its_own_spacing() {
        let package = r#"{ "dependencies": { "tailwindcss": "^4.0.0" } }"#;
        let classes = |name: &str, css: &str| {
            let ws = repo(name, &[("package.json", package), ("app.css", css)]);
            [("h", 40.0), ("p", 4.0)].map(|(prefix, px)| crate::tailwind::tw_space(prefix, px, &ws))
        };
        assert_eq!(classes("unit", "@theme { --spacing: 1px }"), ["h-40", "p-4"]);
        assert_eq!(classes("rem", "@theme { --spacing: 0.5rem }"), ["h-5", "p-0.5"]);
        // A unit that cannot be read leaves no step to name.
        assert_eq!(classes("calc", "@theme { --spacing: calc(1px * var(--x)) }"), ["h-[40px]", "p-[4px]"]);
        assert_eq!(classes("var", "@theme { --spacing: var(--unit) }"), ["h-[40px]", "p-[4px]"]);
        assert_eq!(classes("own", ":root { --spacing: 1px }"), ["h-10", "p-1"]);
    }

    #[test]
    fn a_root_size_can_come_with_a_range_of_widths() {
        let css = "html { font-size: 16px }
            @media (width >= 1920px) { html { font-size: 24px } }
            @media screen and (3840px <= width) { :root { font-size: 48px } }
            @media (width <= 300px) { html { font-size: 2px } }
            @media (1000px <= width <= 1200px) { html { font-size: 3px } }";
        let ws = repo("ranges", &[("a.css", css)]);
        assert_eq!(ws.platform.root_scale, [(1920, 24.0), (3840, 48.0)]);
    }

    #[test]
    fn brackets_work_in_jit_mode_and_since_tailwind_3() {
        let brackets = |name: &str, config: &str, version: &str| {
            let package = format!(r#"{{ "dependencies": {{ "tailwindcss": "{version}" }} }}"#);
            let ws = repo(name, &[("tailwind.config.js", config), ("package.json", &package)]);
            ws.platform.tailwind.unwrap().arbitrary_values
        };
        assert!(brackets("jit", "module.exports = { mode: 'jit', purge: [] }", "2.2.16"));
        assert!(!brackets("v2", "module.exports = { theme: {} }", "~2.2.16"));
        assert!(brackets("v3", "export default { content: [] }", "^3.4.1"));
        // Without a version that can be read, `purge` tells.
        assert!(!brackets("catalog", "module.exports = { purge: [] }", "catalog:"));
        let ws = repo("percent", &[("a.css", "html { font-size: 62.5% }")]);
        assert_eq!((ws.platform.root_font_size, ws.platform.tailwind), (10.0, None));
        assert_eq!(ws.platform.dimension_unit, "px");
    }

    #[test]
    fn tokens_take_the_value_of_the_default_theme() {
        let mut vars = Vec::new();
        scan_css_src(
            ".dark { --bg: #000000; --only-dark: #111111; }\n\
             @media (min-width: 40em) { :root { --gap: 24px; } }",
            "theme.css",
            &mut vars,
            &mut BTreeSet::new(),
        );
        scan_css_src(
            "@layer base { :root { --bg: #ffffff; --gap: 8px } } .card { --card: 4px; }",
            "base.css",
            &mut vars,
            &mut BTreeSet::new(),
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
