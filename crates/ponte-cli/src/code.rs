//! `ponte code`: where the source code sets what a design shows.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::PathBuf;

use clap::Subcommand;
use ponte_code::source::{Answer, How, Placed, Places, Refusal, Source, Spot};
use ponte_code::{load_code_connect, load_generic_repo, DesignSystemWorkspace};
use ponte_core::{check_png_output, Color, DesignNode, Guid, PonteError, Rect, Result};
use ponte_fig::FigDocument;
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
}

pub fn run(action: CodeCommands) -> Result<()> {
    let CodeCommands::Places { file, repo, nodes, code_connect, out, json } = action;
    if let Some(out) = &out {
        check_png_output(out, [Some(&file), code_connect.as_ref()].into_iter().flatten().map(PathBuf::as_path))?;
    }
    let mut ws = DesignSystemWorkspace::new();
    load_generic_repo(&repo, &mut ws)?;
    if let Some(path) = &code_connect {
        load_code_connect(path, &mut ws)?;
    }
    let (doc, mut archive) = FigDocument::open_with_archive(&file)?;
    let chosen = nodes.iter().map(|n| n.parse()).collect::<Result<Vec<Guid>>>()?;
    if let Some(missing) = chosen.iter().find(|g| doc.get_node(g).is_none()) {
        return Err(PonteError::NodeNotFound(missing.to_string()));
    }
    let frames = if chosen.is_empty() {
        doc.visible_pages().iter().flat_map(|page| frames(&doc, page)).collect()
    } else {
        chosen.clone()
    };
    let components = if chosen.is_empty() { used_components(&doc, &frames) } else { Vec::new() };
    let source = Source::read(&repo, &ws)?;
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
    let is_in_frame = |guid: &Guid| {
        let mut node = doc.get_node(guid);
        std::iter::from_fn(|| {
            let guid = node?.guid;
            node = node?.parent.and_then(|p| doc.get_node(&p));
            Some(guid)
        })
        .any(|g| frames.contains(&g))
    };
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
    let shared = spot.shared.as_ref().map(|s| format!(", changes all {} uses of {}", s.uses, s.component));
    format!("{}:{}:{} {what}{}", spot.file, spot.line, spot.column, shared.unwrap_or_default())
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
