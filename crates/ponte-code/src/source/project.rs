//! The source files of a project and how they import each other.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use oxc_span::SourceType;
use ponte_core::{PonteError, Result};
use walkdir::WalkDir;

use super::classes::{css_rules, CssRule, Theme};
use super::syntax::{Expr, Kind, Module, Step, Taken, Span};
use crate::guard::is_inside;

/// More files than this are not read.
const MAX_FILES: usize = 20_000;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// How many modules may pass on an export before it is given up.
const MAX_STEPS: usize = 32;

#[derive(Clone)]
pub struct SourceFile {
    /// Relative to the project, with `/`.
    pub path: String,
    pub src: Arc<str>,
    pub module: Option<Arc<Module>>,
}

#[derive(Default)]
pub struct Project {
    pub files: Vec<SourceFile>,
    by_path: HashMap<String, usize>,
    /// Name of a package of the workspace to its folder and its main file.
    packages: BTreeMap<String, (String, Option<String>)>,
    /// Declarations of plain CSS classes, with their file.
    pub css: HashMap<String, Vec<(usize, CssRule)>>,
    /// Where each value is used as an element.
    uses: HashMap<Named, Vec<(usize, Span)>>,
    /// Values made from another one, such as `const Card = withFocus(CardBase)`, by the other one.
    made_from: HashMap<Named, Vec<Named>>,
}

/// A value at the top of a file.
type Named = (usize, String);

/// What an import leads to.
#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    Value(usize, String),
    Module(usize),
}

fn is_source(name: &str) -> bool {
    let is_script = [".tsx", ".jsx", ".ts", ".js", ".mts", ".mjs"].iter().any(|end| name.ends_with(end));
    let is_about_code = [".test.", ".spec.", ".stories.", ".config.", ".min.", ".d."].iter().any(|m| name.contains(m));
    is_script && !is_about_code
}

impl Project {
    pub fn read(root: &Path, theme: &Theme) -> Result<Self> {
        let failed = |e: std::io::Error| PonteError::DesignSystem(format!("Cannot read {}: {e}", root.display()));
        let real_root = fs::canonicalize(root).map_err(failed)?;
        let mut project = Self::default();
        let walk = WalkDir::new(&real_root).sort_by_file_name().into_iter().filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            let is_skipped = name.starts_with('.')
                || matches!(
                    name.as_ref(),
                    "node_modules" | "dist" | "build" | "coverage" | "storybook-static" | "__tests__" | "__mocks__"
                );
            e.depth() == 0 || !is_skipped
        });
        for entry in walk.filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()) {
            let name = entry.file_name().to_string_lossy();
            let is_css = name.ends_with(".css") && !name.ends_with(".min.css");
            if !is_css && name != "package.json" && !is_source(&name) {
                continue;
            }
            let is_small = entry.metadata().is_ok_and(|m| m.len() <= MAX_FILE_BYTES);
            if !is_small || !is_inside(&real_root, entry.path()) {
                continue;
            }
            let (Ok(src), Ok(path)) = (fs::read_to_string(entry.path()), entry.path().strip_prefix(&real_root)) else {
                continue;
            };
            let path = path.to_string_lossy().replace('\\', "/");
            if name == "package.json" {
                project.add_package(&path, &src);
                continue;
            }
            if project.files.len() == MAX_FILES {
                break;
            }
            project.add(path, src, theme);
        }
        project.count_uses();
        Ok(project)
    }

    /// The same project with other text in some files.
    pub fn with(&self, changed: &BTreeMap<usize, String>, theme: &Theme) -> Self {
        let mut project = Self { packages: self.packages.clone(), ..Self::default() };
        for (index, file) in self.files.iter().enumerate() {
            match changed.get(&index) {
                Some(src) => project.add(file.path.clone(), src.clone(), theme),
                None => project.add_file(file.clone(), theme),
            }
        }
        project.count_uses();
        project
    }

    fn add(&mut self, path: String, src: String, theme: &Theme) {
        let source_type = SourceType::from_path(Path::new(&path)).unwrap_or_default();
        let module = if path.ends_with(".css") { None } else { Module::parse(&src, source_type).map(Arc::new) };
        self.add_file(SourceFile { path, src: src.into(), module }, theme);
    }

    fn add_file(&mut self, file: SourceFile, theme: &Theme) {
        let index = self.files.len();
        if file.path.ends_with(".css") {
            for rule in css_rules(&file.src, theme) {
                self.css.entry(rule.class.clone()).or_default().push((index, rule));
            }
        }
        self.by_path.insert(file.path.clone(), index);
        self.files.push(file);
    }

    fn count_uses(&mut self) {
        for file in 0..self.files.len() {
            let Some(module) = &self.files[file].module else {
                continue;
            };
            let mut elements = Vec::new();
            let mut made = Vec::new();
            for (name, value) in &module.values {
                find_elements(value, &mut elements);
                let mut open = vec![&**value];
                while let Some(expr) = open.pop() {
                    match &expr.kind {
                        Kind::Call(_, args) => open.extend(args),
                        Kind::Name(from) if from != name => made.push((name.clone(), from.clone())),
                        _ => {}
                    }
                }
            }
            for (name, at) in elements {
                if let Some(used) = self.definition(file, &name) {
                    self.uses.entry(used).or_default().push((file, at));
                }
            }
            for (name, from) in made {
                if let Some(from) = self.definition(file, &from) {
                    self.made_from.entry(from).or_default().push((file, name));
                }
            }
        }
    }

    /// Whether a place is in a component, and not in a table of values.
    pub fn is_in_component(&self, file: usize, at: Span) -> bool {
        let values = self.files[file].module.iter().flat_map(|m| m.values.values());
        values.filter(|v| v.at.start <= at.start && at.end <= v.at.end).any(|value| {
            let mut elements = Vec::new();
            find_elements(value, &mut elements);
            !elements.is_empty()
        })
    }

    /// The component that shows this place of the code in more than one place, how often it is used
    /// there, and how many places that makes with those that use its users.
    pub fn shared(&self, file: usize, at: Span) -> Option<(String, usize, usize)> {
        let (mut file, mut at) = (file, at);
        let mut seen = HashSet::new();
        loop {
            let holder = self.holder(file, at)?;
            // The same component again, or going round in circles.
            if !seen.insert(holder.clone()) {
                return None;
            }
            let (sites, name) = self.sites(&holder);
            match sites.as_slice() {
                [] => return None,
                [site] => (file, at) = *site,
                _ => {
                    let mut known = HashMap::from([(holder, 0)]);
                    let all = sites.iter().map(|(file, at)| self.reach(*file, *at, &mut known)).sum();
                    return Some((name, sites.len(), all));
                }
            }
        }
    }

    /// The value at the top of a file that has this place in it.
    fn holder(&self, file: usize, at: Span) -> Option<Named> {
        let values = self.files[file].module.as_ref()?.values.iter();
        let around = values.filter(|(_, v)| v.at.start <= at.start && at.end <= v.at.end);
        around.map(|(name, _)| name).min().map(|name| (file, name.clone()))
    }

    /// Where a component is used, also through wrappers, and the name that is used most.
    fn sites(&self, holder: &Named) -> (Vec<(usize, Span)>, String) {
        let (mut open, mut sites, mut best) = (vec![holder.clone()], Vec::new(), (0, String::new()));
        let mut names = HashSet::new();
        while let Some(named) = open.pop() {
            if !names.insert(named.clone()) {
                continue;
            }
            open.extend(self.made_from.get(&named).into_iter().flatten().cloned());
            let own = self.uses.get(&named).map_or(&[][..], Vec::as_slice);
            if own.len() > best.0 {
                best = (own.len(), self.shown_name(&named));
            }
            sites.extend(own);
        }
        (sites, best.1)
    }

    /// In how many places of the project something shows up in the end. A component that nothing
    /// uses, such as a page, is one place.
    fn reach(&self, file: usize, at: Span, known: &mut HashMap<Named, usize>) -> usize {
        let Some(holder) = self.holder(file, at) else {
            return 1;
        };
        if let Some(reach) = known.get(&holder) {
            return *reach;
        }
        // In case a component shows itself.
        known.insert(holder.clone(), 0);
        let (sites, _) = self.sites(&holder);
        let all = sites.iter().fold(0usize, |all, (file, at)| all.saturating_add(self.reach(*file, *at, known)));
        let all = if sites.is_empty() { 1 } else { all };
        known.insert(holder, all);
        all
    }

    /// The name, or that of the file for a value without one.
    pub fn shown_name(&self, (file, name): &(usize, String)) -> String {
        if name != "default" {
            return name.clone();
        }
        let path = &self.files[*file].path;
        let stem = path.rsplit('/').next().unwrap_or(path).split('.').next();
        stem.unwrap_or(path).to_string()
    }

    fn add_package(&mut self, path: &str, src: &str) {
        let Ok(json) = serde_json::from_str::<serde_json::Value>(src) else {
            return;
        };
        let text = |key: &str| json.get(key).and_then(|v| v.as_str()).map(str::to_string);
        if let Some(name) = text("name") {
            let folder = path.strip_suffix("package.json").unwrap_or("").trim_end_matches('/');
            let main = text("source").or_else(|| text("main")).or_else(|| text("module"));
            self.packages.insert(name, (folder.to_string(), main));
        }
    }

    pub fn module(&self, index: usize) -> Option<&Module> {
        self.files.get(index)?.module.as_deref()
    }

    /// The file that an import in the file `from` names.
    fn resolve(&self, from: usize, name: &str) -> Option<usize> {
        let own = &self.files.get(from)?.path;
        if name.starts_with('.') {
            let folder = own.rsplit_once('/').map_or("", |(folder, _)| folder);
            return self.file(&format!("{folder}/{name}"));
        }
        // The usual short names for the source folder.
        if let Some(rest) = name.strip_prefix("@/").or_else(|| name.strip_prefix("~/")) {
            let folder = own.rfind("src/").map_or("", |i| &own[..i + 4]);
            return self.file(&format!("{folder}{rest}"));
        }
        let package = self.packages.iter().rev().find_map(|(package, place)| {
            let rest = name.strip_prefix(package.as_str())?;
            (rest.is_empty() || rest.starts_with('/')).then_some((rest, place))
        });
        let (rest, (folder, main)) = package?;
        if rest.is_empty() {
            let main = main.as_ref().and_then(|main| self.file(&format!("{folder}/{main}")));
            return main.or_else(|| self.file(&format!("{folder}/src"))).or_else(|| self.file(folder));
        }
        self.file(&format!("{folder}{rest}")).or_else(|| self.file(&format!("{folder}/src{rest}")))
    }

    /// The file at `path`, whose extension or `/index` may be missing.
    fn file(&self, path: &str) -> Option<usize> {
        let mut clean = PathBuf::new();
        for part in Path::new(path).components() {
            match part {
                Component::ParentDir => {
                    if !clean.pop() {
                        return None;
                    }
                }
                Component::Normal(part) => clean.push(part),
                _ => {}
            }
        }
        let clean = clean.to_string_lossy().replace('\\', "/");
        // `./a.js` may stand for `./a.ts`.
        let bare = clean.strip_suffix(".js").or_else(|| clean.strip_suffix(".jsx"));
        let ends = ["", ".tsx", ".ts", ".jsx", ".js", ".mts", ".mjs"];
        let indexes = ["/index.tsx", "/index.ts", "/index.jsx", "/index.js"];
        let names = [Some(clean.as_str()), bare].into_iter().flatten();
        names
            .flat_map(|name| ends.iter().chain(&indexes).map(move |end| format!("{name}{end}")))
            .find_map(|path| self.by_path.get(path.trim_start_matches('/')).copied())
    }

    /// Follows an import. `None` if it leaves the project.
    pub fn follow(&self, from: usize, name: &str, taken: &Taken) -> Option<Found> {
        self.follow_steps(from, name, taken, &mut 0)
    }

    fn follow_steps(&self, from: usize, name: &str, taken: &Taken, steps: &mut usize) -> Option<Found> {
        let file = self.resolve(from, name)?;
        match taken {
            Taken::All => Some(Found::Module(file)),
            Taken::Name(name) => self.export(file, name, steps),
        }
    }

    /// The file with the value that `name` stands for in `file`, and its name there.
    pub fn definition(&self, file: usize, name: &str) -> Option<(usize, String)> {
        let module = self.module(file)?;
        if module.values.contains_key(name) {
            return Some((file, name.to_string()));
        }
        let (from, taken) = module.imports.get(name)?;
        match self.follow(file, from, taken)? {
            Found::Value(file, name) => Some((file, name)),
            Found::Module(_) => None,
        }
    }

    pub fn exported(&self, file: usize, name: &str) -> Option<Found> {
        self.export(file, name, &mut 0)
    }

    fn export(&self, file: usize, name: &str, steps: &mut usize) -> Option<Found> {
        *steps += 1;
        let module = self.module(file).filter(|_| *steps < MAX_STEPS)?;
        if let Some(local) = module.exports.get(name) {
            // An import can be exported again under its local name.
            return match module.imports.get(local) {
                Some((from, taken)) if !module.values.contains_key(local) => {
                    self.follow_steps(file, from, taken, steps)
                }
                _ => Some(Found::Value(file, local.clone())),
            };
        }
        if let Some((from, taken)) = module.passed_on.get(name) {
            return self.follow_steps(file, from, taken, steps);
        }
        let from_all = |from: &String| self.export(self.resolve(file, from)?, name, steps);
        module.passes_all.iter().find_map(from_all)
    }
}

fn find_elements(expr: &Expr, found: &mut Vec<(String, Span)>) {
    let mut open = vec![expr];
    let mut steps: Vec<&Step> = Vec::new();
    loop {
        if let Some(step) = steps.pop() {
            match step {
                Step::Let(_, value) => open.extend(value),
                Step::Return(value) => open.extend(value),
                Step::If(test, yes, no) => {
                    open.push(test);
                    steps.extend(yes.iter().chain(no));
                }
                Step::Maybe(inner) => steps.extend(inner),
            }
            continue;
        }
        let Some(expr) = open.pop() else {
            return;
        };
        match &expr.kind {
            Kind::Join(list) | Kind::List(list) => open.extend(list),
            Kind::Choose(parts) => open.extend(parts.iter()),
            Kind::And(two) | Kind::Or(two) | Kind::Else(two) | Kind::Equal(two, _) | Kind::Index(two) => {
                open.extend(two.iter());
            }
            Kind::Object(fields) => open.extend(fields.iter().map(|(_, value)| value)),
            Kind::Not(inner) | Kind::Member(inner, _) => open.push(inner),
            Kind::Call(callee, arguments) => {
                open.push(callee);
                open.extend(arguments);
            }
            Kind::Function(function) => steps.extend(&function.body),
            Kind::Element(element) => {
                if let Some(name) = &element.name {
                    found.push((name.clone(), element.at));
                }
                open.extend(element.props.iter().map(|(_, value)| value).chain(&element.children));
            }
            Kind::Text(_) | Kind::Number(_) | Kind::Bool(_) | Kind::Nothing | Kind::Name(_) | Kind::Other => {}
        }
    }
}
