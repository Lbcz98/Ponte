//! The source files of a project and how they import each other.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

use oxc_span::SourceType;
use ponte_core::{PonteError, Result};
use walkdir::WalkDir;

use super::classes::{ANY, CssRule, Themes, css_imports, css_rules};
use super::syntax::{Expr, Kind, Module, Step, Taken, Span};
use crate::guard::is_inside;

/// More files than this are not read.
const MAX_FILES: usize = 20_000;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// How many modules may pass on an export before it is given up.
const MAX_STEPS: usize = 1_000;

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
    /// What CSS files set for a class, with the file.
    css: HashMap<String, Vec<(usize, CssRule)>>,
    /// Classes that a stylesheet has a rule for, whatever it sets.
    css_classes: HashMap<String, Vec<usize>>,
    /// The classes that a stylesheet which nothing loads asks for around an element.
    asked: HashMap<String, Asked>,
    /// For every file, those that import it.
    loaded_by: Vec<Vec<usize>>,
    loads: Vec<Vec<usize>>,
    /// For every CSS file, those that are on a page together with it: a bit for each file.
    together: HashMap<usize, OnceLock<Vec<u64>>>,
    /// Where each value is used as an element.
    uses: HashMap<Named, Vec<(usize, Span)>>,
    /// Values made from another one, such as `const Card = withFocus(CardBase)`, by the other one.
    made_from: HashMap<Named, Vec<Named>>,
}

#[derive(Clone, Default)]
struct Asked {
    /// JavaScript files that write the class.
    files: Vec<usize>,
    /// These files with all that they load: a bit for each file.
    below: OnceLock<Vec<u64>>,
}

/// A value at the top of a file.
type Named = (usize, String);

/// What an import leads to.
#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    Value(usize, String),
    Module(usize),
}

fn has_bit(bits: &[u64], file: usize) -> bool {
    bits.get(file / 64).is_some_and(|word| word >> (file % 64) & 1 == 1)
}

fn is_source(name: &str) -> bool {
    let is_script = [".tsx", ".jsx", ".ts", ".js", ".mts", ".mjs"].iter().any(|end| name.ends_with(end));
    let is_about_code = [".test.", ".spec.", ".stories.", ".config.", ".min.", ".d."].iter().any(|m| name.contains(m));
    is_script && !is_about_code
}

impl Project {
    pub fn read(root: &Path, themes: &Themes) -> Result<Self> {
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
            project.add(path, src, themes);
        }
        project.link();
        project.count_uses();
        project.find_asked();
        Ok(project)
    }

    /// The same project with other text in some files.
    pub fn with(&self, changed: &BTreeMap<usize, String>, themes: &Themes) -> Self {
        let mut project = Self { packages: self.packages.clone(), asked: self.asked.clone(), ..Self::default() };
        for (index, file) in self.files.iter().enumerate() {
            match changed.get(&index) {
                Some(src) => project.add(file.path.clone(), src.clone(), themes),
                None => project.add_file(file.clone(), themes),
            }
        }
        project.link();
        project.count_uses();
        project
    }

    /// Files that a change of some others can matter for: those which import them, and so on. All
    /// files if a stylesheet is among them.
    pub fn affected(&self, changed: impl Iterator<Item = usize> + Clone) -> HashSet<usize> {
        if changed.clone().any(|file| self.files[file].path.ends_with(".css")) {
            return (0..self.files.len()).collect();
        }
        self.importers(changed)
    }

    /// Some files with all that import them, directly or not.
    fn importers(&self, files: impl Iterator<Item = usize>) -> HashSet<usize> {
        let mut open: Vec<usize> = files.collect();
        let mut all: HashSet<usize> = open.iter().copied().collect();
        while let Some(file) = open.pop() {
            open.extend(self.loaded_by[file].iter().copied().filter(|by| all.insert(*by)));
        }
        all
    }

    /// Finds out which file imports which.
    fn link(&mut self) {
        self.loaded_by = vec![Vec::new(); self.files.len()];
        self.loads = self.loaded_by.clone();
        for index in 0..self.files.len() {
            let file = &self.files[index];
            let loads = match &file.module {
                Some(module) => module.loads.clone(),
                None if file.path.ends_with(".css") => css_imports(&file.src),
                None => Vec::new(),
            };
            for name in &loads {
                let is_css = file.path.ends_with(".css");
                let near = is_css.then(|| self.resolve(index, &format!("./{name}"))).flatten();
                if let Some(loaded) = near.or_else(|| self.resolve(index, name)) {
                    self.loaded_by[loaded].push(index);
                    self.loads[index].push(loaded);
                }
            }
        }
        let with_rules = self.css.values().flatten().map(|(file, _)| *file);
        let with_rules: HashSet<usize> = with_rules.chain(self.css_classes.values().flatten().copied()).collect();
        self.together = with_rules.into_iter().map(|file| (file, OnceLock::new())).collect();
    }

    /// Whether a page that shows something of `file` also loads the stylesheet `css`.
    fn is_with(&self, file: usize, css: usize) -> bool {
        let Some(together) = self.together.get(&css) else {
            return false;
        };
        let bits = together.get_or_init(|| {
            // Nothing imports it, so it is not known where it counts.
            if self.loaded_by[css].is_empty() {
                return Vec::new();
            }
            self.all_loaded(self.importers(std::iter::once(css)).into_iter().collect())
        });
        has_bit(bits, file)
    }

    /// Some files with all that they load, directly or not: a bit for each file.
    fn all_loaded(&self, mut open: Vec<usize>) -> Vec<u64> {
        let mut bits = vec![0u64; self.files.len().div_ceil(64)];
        while let Some(file) = open.pop() {
            let (word, bit) = (&mut bits[file / 64], 1 << (file % 64));
            if *word & bit == 0 {
                *word |= bit;
                open.extend(&self.loads[file]);
            }
        }
        bits
    }

    /// What CSS files set for a class on an element that is written in `file`, and whether the
    /// stylesheet is known to be loaded there. Those of other pages are left out.
    pub fn css_of(&self, file: usize, class: &str) -> Vec<(usize, &CssRule, bool)> {
        let Some(rules) = self.css.get(class) else {
            return Vec::new();
        };
        let all = rules.iter().map(|(css, rule)| (*css, rule, self.is_with(file, *css)));
        let all: Vec<_> = all.collect();
        let is_known = all.iter().any(|(.., is_loaded)| *is_loaded);
        let is_orphan = |css: usize| self.loaded_by[css].is_empty();
        all.into_iter().filter(|(css, _, is_loaded)| *is_loaded || !is_known || is_orphan(*css)).collect()
    }

    /// Whether a class is one of the project's own, from a stylesheet that is loaded with `file`.
    pub fn is_own_class(&self, file: usize, class: &str) -> bool {
        self.css_classes.get(class).is_some_and(|files| files.iter().any(|css| self.is_with(file, *css)))
    }

    /// What CSS files set for elements without naming a class, and whether they are known to be loaded
    /// with `file`. An HTML page can load one that nothing imports. Its rules count if they are for
    /// elements in one with a class that is `around` this one, or that code which uses the file has.
    pub fn css_without_class<'a>(
        &'a self, file: usize, names: &'a [String], around: &'a HashMap<Box<str>, usize>,
    ) -> impl Iterator<Item = (usize, &'a CssRule, bool)> {
        let rules = names.iter().filter_map(|name| self.css.get(name)).flatten();
        rules.filter_map(move |(css, rule)| {
            let is_loaded = self.is_with(file, *css);
            let may_count = || self.loaded_by[*css].is_empty() && self.may_be_in(file, rule, around);
            (is_loaded || may_count()).then_some((*css, rule, is_loaded))
        })
    }

    fn may_be_in(&self, file: usize, rule: &CssRule, around: &HashMap<Box<str>, usize>) -> bool {
        let Some(class) = rule.around.as_deref() else {
            return false;
        };
        let is_below = |asked: &Asked| has_bit(asked.below.get_or_init(|| self.all_loaded(asked.files.clone())), file);
        class == ANY || around.contains_key(class) || self.asked.get(class).is_some_and(is_below)
    }

    fn find_asked(&mut self) {
        let lost = self.css.values().flatten().filter(|(css, _)| self.loaded_by[*css].is_empty());
        let names = lost.filter_map(|(_, rule)| rule.around.clone()).filter(|name| name != ANY);
        let mut asked: HashMap<String, Asked> = names.map(|name| (name, Asked::default())).collect();
        if asked.is_empty() {
            return;
        }
        let is_end = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '{' | '}' | '<' | '>');
        for (index, file) in self.files.iter().enumerate().filter(|(_, file)| file.module.is_some()) {
            for word in file.src.split(is_end) {
                if let Some(asked) = asked.get_mut(word).filter(|asked| asked.files.last() != Some(&index)) {
                    asked.files.push(index);
                }
            }
        }
        asked.retain(|_, asked| !asked.files.is_empty());
        self.asked = asked;
    }

    fn add(&mut self, path: String, src: String, themes: &Themes) {
        let source_type = SourceType::from_path(Path::new(&path)).unwrap_or_default();
        let module = if path.ends_with(".css") { None } else { Module::parse(&src, source_type).map(Arc::new) };
        self.add_file(SourceFile { path, src: src.into(), module }, themes);
    }

    fn add_file(&mut self, file: SourceFile, themes: &Themes) {
        let index = self.files.len();
        // The classes of a CSS module get other names.
        if file.path.ends_with(".css") && !file.path.ends_with(".module.css") {
            let css = css_rules(&file.src, themes.of(&file.path));
            for rule in css.rules {
                self.css.entry(rule.class.clone()).or_default().push((index, rule));
            }
            for class in css.classes {
                self.css_classes.entry(class).or_default().push(index);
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

    /// The range of the component that a place is in.
    pub fn component_around(&self, file: usize, at: Span) -> Option<Span> {
        let (_, name) = self.holder(file, at).filter(|_| self.is_in_component(file, at))?;
        self.module(file)?.values.get(&name).map(|value| value.at)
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
        self.follow_steps(from, name, taken, &mut HashSet::new())
    }

    fn follow_steps(&self, from: usize, name: &str, taken: &Taken, seen: &mut HashSet<Named>) -> Option<Found> {
        let file = self.resolve(from, name)?;
        match taken {
            Taken::All => Some(Found::Module(file)),
            Taken::Name(name) => self.export(file, name, seen),
        }
    }

    /// The file with the value that `name` stands for in `file`, and its name there.
    pub fn definition(&self, file: usize, name: &str) -> Option<(usize, String)> {
        let module = self.module(file)?;
        // `<UI.Card>` with `import * as UI`.
        if let Some((group, name)) = name.split_once('.') {
            let (from, taken) = module.imports.get(group)?;
            return match self.follow(file, from, taken)? {
                Found::Module(module) => match self.exported(module, name)? {
                    Found::Value(file, name) => Some((file, name)),
                    Found::Module(_) => None,
                },
                Found::Value(..) => None,
            };
        }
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
        self.export(file, name, &mut HashSet::new())
    }

    fn export(&self, file: usize, name: &str, seen: &mut HashSet<Named>) -> Option<Found> {
        let module = self.module(file)?;
        if seen.len() >= MAX_STEPS || !seen.insert((file, name.to_string())) {
            return None;
        }
        if let Some(local) = module.exports.get(name) {
            // An import can be exported again under its local name.
            return match module.imports.get(local) {
                Some((from, taken)) if !module.values.contains_key(local) => {
                    self.follow_steps(file, from, taken, seen)
                }
                _ => Some(Found::Value(file, local.clone())),
            };
        }
        if let Some((from, taken)) = module.passed_on.get(name) {
            return self.follow_steps(file, from, taken, seen);
        }
        let mut from_all = |from: &String| self.export(self.resolve(file, from)?, name, seen);
        module.passes_all.iter().find_map(&mut from_all)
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
                Step::Throw => {}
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
