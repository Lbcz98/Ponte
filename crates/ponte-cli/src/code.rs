//! `ponte code`: where the source code sets what a design shows, and how it could change there.
//! Nothing is written.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use ponte_code::source::{
    Answer, How, Named, NewFile, Placed, Places, Plan, Refusal, Shared, Source, Spot, Value, Wish,
};
use ponte_code::{load_code_connect, load_generic_repo, DesignSystemWorkspace};
use ponte_core::{check_png_output, Color, DesignNode, Guid, PonteError, Rect, Result};
use ponte_fig::{FigArchive, FigDocument};
use ponte_render::{mark_boxes, render_node_to_png, GlyphPathCache, ImageCache};
use serde_json::json;

#[derive(Subcommand)]
pub enum CodeCommands {
    /// Find the file and line that sets each text, colour and size of a design. Only reads
    Places {
        file: PathBuf,
        /// The folder with the source code
        #[arg(long, value_name = "FOLDER")]
        repo: PathBuf,
        /// Only this layer and what is in it, with every value listed. Can be given more than once
        #[arg(long = "node")]
        nodes: Vec<String>,
        /// Links between components of the design and of the code
        #[arg(long = "code-connect")]
        code_connect: Option<PathBuf>,
        /// Picture of the --node: green where all values were found, amber for some, red for none
        #[arg(long, requires = "nodes")]
        out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Suggest how the code could change to look like the design: texts, colours, corners and padding.
    /// Nothing is written. Check the suggestion before you use it
    Change {
        file: PathBuf,
        /// The folder with the source code
        #[arg(long, value_name = "FOLDER")]
        repo: PathBuf,
        /// This layer and what is in it. Can be given more than once
        #[arg(long = "node", required = true)]
        nodes: Vec<String>,
        /// Only the layers themselves, not what is in them
        #[arg(long)]
        only: bool,
        /// Only values of this kind. Can be given more than once
        #[arg(long = "value", value_enum)]
        values: Vec<Writable>,
        /// Links between components of the design and of the code
        #[arg(long = "code-connect")]
        code_connect: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

/// What to do with the result of `ponte code change`.
const SUGGESTION: &str = "This is a suggestion, and nothing was written. Check it first: the code was read, not run, so \
    what a script or another package does to the page is not known, and a text can be matched with an unrelated one.";

/// The values that can change.
#[derive(Clone, Copy, PartialEq, clap::ValueEnum)]
pub enum Writable {
    Text,
    TextColor,
    Fill,
    CornerRadius,
    Padding,
}

impl Writable {
    const ALL: [Self; 5] = [Self::Text, Self::TextColor, Self::Fill, Self::CornerRadius, Self::Padding];

    fn value(self) -> Value {
        match self {
            Self::Text => Value::Text,
            Self::TextColor => Value::TextColor,
            Self::Fill => Value::Fill,
            Self::CornerRadius => Value::CornerRadius,
            Self::Padding => Value::Padding,
        }
    }
}

pub fn run(action: CodeCommands) -> Result<()> {
    match action {
        CodeCommands::Places { file, repo, nodes, code_connect, out, json } => {
            if let Some(out) = &out {
                check_png_output(out, [Some(&file), code_connect.as_ref()].into_iter().flatten().map(PathBuf::as_path))?;
            }
            print_places(file, repo, nodes, code_connect, out, json)
        }
        CodeCommands::Change { file, repo, nodes, only, values, code_connect, json } => {
            let values = if values.is_empty() { Vec::from(Writable::ALL) } else { values };
            change(Read::new(&file, &repo, code_connect.as_deref())?, &nodes, only, &values, json)
        }
    }
}

/// The design and the source code.
struct Read {
    doc: FigDocument,
    archive: FigArchive,
    source: Source,
}

impl Read {
    fn new(file: &Path, repo: &Path, code_connect: Option<&Path>) -> Result<Self> {
        let mut ws = DesignSystemWorkspace::new();
        load_generic_repo(repo, &mut ws)?;
        if let Some(path) = code_connect {
            load_code_connect(path, &mut ws)?;
        }
        let (doc, archive) = FigDocument::open_with_archive(file)?;
        Ok(Self { doc, archive, source: Source::read(repo, &ws)? })
    }

    fn nodes(&self, nodes: &[String]) -> Result<Vec<Guid>> {
        let nodes = nodes.iter().map(|n| n.parse()).collect::<Result<Vec<Guid>>>()?;
        match nodes.iter().find(|g| self.doc.get_node(g).is_none()) {
            Some(missing) => Err(PonteError::NodeNotFound(missing.to_string())),
            None => Ok(nodes),
        }
    }

    /// All frames of the design, and the components used in them.
    fn roots(&self) -> (Vec<Guid>, Vec<Guid>) {
        let frames: Vec<Guid> = self.doc.visible_pages().iter().flat_map(|page| frames(&self.doc, page)).collect();
        let components = used_components(&self.doc, &frames);
        (frames, components)
    }
}

fn change(read: Read, nodes: &[String], only: bool, values: &[Writable], json: bool) -> Result<()> {
    let nodes = read.nodes(nodes)?;
    // The whole design is compared, to tell what else would no longer be like it.
    let (mut roots, components) = read.roots();
    roots.extend(components);
    let Read { doc, source, .. } = read;
    let get = |guid: &Guid| doc.get_node(guid);
    roots.extend(nodes.iter().filter(|n| !around(&doc, **n).any(|g| roots.contains(&g))).copied().collect::<Vec<_>>());
    let places = source.places(&roots, &get)?;
    let is_chosen = |guid: Guid| if only { nodes.contains(&guid) } else { around(&doc, guid).any(|g| nodes.contains(&g)) };
    let chosen: Vec<&Placed> = places
        .values
        .iter()
        .filter(|p| is_chosen(p.guid) && values.iter().any(|v| v.value() == p.value))
        .collect();
    let wishes: Vec<Wish> =
        chosen.iter().filter_map(|p| Some(Wish { guid: p.guid, value: p.value, to: doc.get_node(&p.guid)? })).collect();
    let plan = source.plan(&places, &wishes)?;

    if json {
        let diffs: Vec<String> = plan.files.iter().map(NewFile::diff).collect();
        println!("{}", serde_json::to_string_pretty(&json!({ "note": SUGGESTION, "plan": plan, "diffs": diffs }))?);
    } else {
        print_plan(&plan);
    }
    Ok(())
}

fn print_plan(plan: &Plan) {
    plan.files.iter().for_each(|file| println!("{}", file.diff()));
    // Rows of a list are the same change.
    let mut shown: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for change in &plan.changes {
        let mut line = format!("{}:{} `{}` -> `{}`", change.file, change.line, change.before, change.after);
        if let Some(shared) = &change.shared {
            line += &format!("\n    changes {}", all_uses(shared));
        }
        if change.is_conditional {
            line += "\n    only counts in some states of the component";
        }
        if let Some(dark) = &change.dark {
            line += &format!("\n    only the light colour changes: `{dark}` stays for dark mode");
        }
        if !change.same_value.is_empty() {
            line += &format!("\n    the same value: {}", change.same_value.join(", "));
        }
        shown.entry(line).or_default().push(format!("{} {} ({:?})", change.guid, change.layer, change.value));
    }
    for (line, layers) in shown {
        println!("{line}\n    for {}", layers.join(", "));
    }
    let name = |n: &Named| format!("{} {} ({:?})", n.guid, n.layer, n.value);
    if !plan.no_longer_same.is_empty() {
        println!("\nLike the design now, but not after this:");
        plan.no_longer_same.iter().for_each(|n| println!("  {}", name(n)));
    }
    if !plan.refused.is_empty() {
        println!("\nNot changed:");
        plan.refused.iter().for_each(|r| println!("  {}: {}", name(&r.what), r.why));
    }
    let count = |n: usize, what: &str| format!("{n} {what}");
    println!("\n{}, {}, {}", count(plan.changes.len(), "to change"), count(plan.same.len(), "the same already"), count(plan.refused.len(), "not possible"));
    if !plan.files.is_empty() {
        println!("{SUGGESTION}");
    }
}

/// A layer and those around it.
fn around(doc: &FigDocument, guid: Guid) -> impl Iterator<Item = Guid> + '_ {
    std::iter::successors(doc.get_node(&guid), |n| n.parent.and_then(|p| doc.get_node(&p))).map(|n| n.guid).take(1000)
}

fn print_places(
    file: PathBuf,
    repo: PathBuf,
    nodes: Vec<String>,
    code_connect: Option<PathBuf>,
    out: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let read = Read::new(&file, &repo, code_connect.as_deref())?;
    let chosen = read.nodes(&nodes)?;
    let (frames, components) = if chosen.is_empty() { read.roots() } else { (chosen.clone(), Vec::new()) };
    let Read { doc, mut archive, source } = read;
    let get = |guid: &Guid| doc.get_node(guid);
    let roots: Vec<Guid> = frames.iter().chain(&components).copied().collect();
    let places = source.places(&roots, &get)?;

    if let Some(out) = &out {
        let root = doc.get_node(&chosen[0]).ok_or_else(|| PonteError::NodeNotFound(chosen[0].to_string()))?;
        let scale = (1600.0 / root.width.max(root.height).max(1.0)).clamp(0.5, 3.0);
        let (mut images, mut glyphs) = (ImageCache::new(), GlyphPathCache::default());
        let dark = Color::new(0.08, 0.08, 0.08, 1.0);
        let archive = Some(&mut archive);
        let (png, _) = render_node_to_png(&doc, archive, &mut images, &mut glyphs, root.guid, scale, dark)?;
        fs::write(out, mark_boxes(&png, &boxes(&doc, root, &places, scale))?)?;
    }
    if json {
        let total = Count::of(places.values.iter());
        let report = json!({
            "files": source.files(), "components": source.components(), "total": total.json(), "places": places,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    println!("{} source files, {} components", source.files(), source.components());
    println!("\nShown by the code:");
    for found in &places.matches {
        let name = doc.get_node(&found.guid).map_or(found.layer.clone(), |n| full_name(&doc, n));
        println!("  {} {name}: {} ({}), {} layers, score {:.1}", found.guid, found.component, found.file, found.layers, found.score);
    }
    if !chosen.is_empty() {
        println!();
        places.values.iter().for_each(print_value);
    }
    println!("\nValues that can be edited:");
    let root_of = |placed: &Placed| {
        let mut node = doc.get_node(&placed.guid);
        while let Some(n) = node {
            if roots.contains(&n.guid) {
                return Some(n.guid);
            }
            node = n.parent.and_then(|p| doc.get_node(&p));
        }
        None
    };
    let mut by_root: BTreeMap<Guid, Count> = BTreeMap::new();
    for placed in &places.values {
        if let Some(root) = root_of(placed) {
            by_root.entry(root).or_default().add(placed);
        }
    }
    for guid in &frames {
        if let (Some(node), Some(count)) = (doc.get_node(guid), by_root.get(guid)) {
            println!("  {guid} {}: {}", node.name, count.line());
        }
    }
    let is_component = |p: &&Placed| root_of(p).is_some_and(|root| components.contains(&root));
    if !components.is_empty() {
        println!("  {} components used in them: {}", components.len(), Count::of(places.values.iter().filter(is_component)).line());
    }
    let total = Count::of(places.values.iter());
    println!("\nAll: {}", total.line());
    let known = |p: &&Placed| p.answer != Answer::Refused { why: Refusal::NoComponent };
    println!("Where the component is known: {}", Count::of(places.values.iter().filter(known)).line());
    for (why, count) in &total.refused {
        println!("  {count} not found: {}", why.reason());
    }
    let mut by_value: BTreeMap<_, Count> = BTreeMap::new();
    for placed in places.values.iter().filter(known) {
        by_value.entry(placed.value).or_default().add(placed);
    }
    println!("\nBy kind, where the component is known:");
    for (value, count) in by_value {
        println!("  {value:?}: {}", count.line());
    }
    if let Some(out) = out {
        println!("\n{}", out.display());
    }
    Ok(())
}

/// The frames of a page. Sections only group them.
fn frames(doc: &FigDocument, page: &DesignNode) -> Vec<Guid> {
    let children = page.children.iter().filter_map(|c| doc.get_node(c)).filter(|c| c.visible);
    children.flat_map(|c| if c.node_type == "SECTION" { frames(doc, c) } else { vec![c.guid] }).collect()
}

/// The components of all copies in these layers, and of copies in those components.
fn used_components(doc: &FigDocument, frames: &[Guid]) -> Vec<Guid> {
    let (mut open, mut seen, mut used) = (frames.to_vec(), HashSet::new(), BTreeSet::new());
    while let Some(node) = open.pop().and_then(|g| doc.get_node(&g)) {
        if !node.visible || !seen.insert(node.guid) {
            continue;
        }
        open.extend(&node.children);
        if let Some(component) = node.overridden_symbol_id.or(node.symbol_id).filter(|c| doc.get_node(c).is_some()) {
            used.insert(component);
            open.push(component);
        }
    }
    let is_in_frame = |guid: &Guid| around(doc, *guid).any(|g| frames.contains(&g));
    used.into_iter().filter(|c| !is_in_frame(c)).collect()
}

fn full_name(doc: &FigDocument, node: &DesignNode) -> String {
    let set = node.parent.and_then(|p| doc.get_node(&p)).filter(|p| p.is_state_group);
    set.map_or(node.name.clone(), |set| format!("{} / {}", set.name, node.name))
}

#[derive(Default)]
struct Count {
    all: usize,
    same: usize,
    other: usize,
    not_set: usize,
    refused: BTreeMap<Refusal, usize>,
}

impl Count {
    fn of<'a>(values: impl Iterator<Item = &'a Placed>) -> Self {
        let mut count = Self::default();
        values.for_each(|v| count.add(v));
        count
    }

    fn add(&mut self, placed: &Placed) {
        self.all += 1;
        match &placed.answer {
            Answer::Found { agrees: true, .. } => self.same += 1,
            Answer::Found { .. } => self.other += 1,
            Answer::NotSet { .. } => self.not_set += 1,
            Answer::Refused { why } => *self.refused.entry(*why).or_default() += 1,
        }
    }

    fn line(&self) -> String {
        let found = self.same + self.other;
        format!(
            "{found} of {} found ({:.0}%), {} with the design's value and {} with another; {} not set in the code, {} refused",
            self.all,
            100.0 * found as f32 / self.all.max(1) as f32,
            self.same,
            self.other,
            self.not_set,
            self.refused.values().sum::<usize>(),
        )
    }

    fn json(&self) -> serde_json::Value {
        json!({
            "values": self.all, "found_same": self.same, "found_other": self.other, "not_set": self.not_set,
            "refused": self.refused,
        })
    }
}

fn print_value(placed: &Placed) {
    let design: String = placed.design.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(40).collect();
    let answer = match &placed.answer {
        Answer::Found { spots, agrees } => {
            let sign = if *agrees { "=" } else { "≠" };
            format!("{sign} {}", spots.iter().map(spot).collect::<Vec<_>>().join(" and "))
        }
        Answer::NotSet { element } => format!("- not set at {}:{}", element.file, element.line),
        Answer::Refused { why } => format!("x {}", why.reason()),
    };
    println!("{} {} | {:?} {design}\n    {answer}", placed.guid, placed.layer, placed.value);
}

fn spot(spot: &Spot) -> String {
    let what = match &spot.how {
        How::Written | How::Css => format!("`{}`", spot.code),
        How::Option { options } => {
            let options: Vec<&str> = options.keys().map(String::as_str).collect();
            format!("`{}` out of {}", spot.code, options.join(", "))
        }
        How::NewProp { prop, default } => format!("add {prop}, now `{default}` by default"),
    };
    let shared = spot.shared.as_ref().map(|s| format!(", changes {}", all_uses(s)));
    format!("{}:{}:{} {what}{}", spot.file, spot.line, spot.column, shared.unwrap_or_default())
}

fn all_uses(shared: &Shared) -> String {
    let places = if shared.places > shared.uses { format!(", {} places in all", shared.places) } else { String::new() };
    format!("all {} uses of {}{places}", shared.uses, shared.component)
}

/// A box for each layer with values: green where all were found, amber for some, red for none.
fn boxes(doc: &FigDocument, root: &DesignNode, places: &Places, scale: f32) -> Vec<(Rect, Color)> {
    let mut by_layer: BTreeMap<Guid, (usize, usize)> = BTreeMap::new();
    for placed in &places.values {
        let count = by_layer.entry(placed.guid).or_default();
        count.0 += usize::from(matches!(placed.answer, Answer::Found { .. }));
        count.1 += 1;
    }
    let mark = |(guid, (found, all)): (Guid, (usize, usize))| {
        let place = doc.get_node(&guid)?.abs_bounds;
        let color = match found {
            0 => Color::new(0.94, 0.27, 0.27, 1.0),
            f if f == all => Color::new(0.13, 0.77, 0.37, 1.0),
            _ => Color::new(0.96, 0.62, 0.04, 1.0),
        };
        let (x, y) = (place.x - root.abs_bounds.x, place.y - root.abs_bounds.y);
        Some((Rect::new(x * scale, y * scale, place.width * scale, place.height * scale), color))
    };
    by_layer.into_iter().filter_map(mark).collect()
}
