//! Tries the edits that add, remove and move layers, and those of their settings, on a real design:
//!
//! ```sh
//! PONTE_TEST_DESIGN=design.fig cargo test --release -p ponte-mcp --test real_design -- --ignored --nocapture
//! ```
//!
//! The design is only read. It prints GUIDs and counts, never names or text.

#[path = "../../ponte-doc/tests/common/mod.rs"]
mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::time::Instant;

use common::random_setting;
use ponte_code::DesignSystemWorkspace;
use ponte_core::{
    BooleanOperation, Color, CounterAlign, DesignNode, GeometryRef, Guid, LayoutSettings, PrimaryAlign, SizeSettings, Sizing, StrokeAlign,
    StrokeSettings, TextSettings,
};
use ponte_doc::{Document, Dragged, Edit, LayerKind, NewLayer, Opened};
use ponte_fig::{FigArchive, FigDocument};
use ponte_layout::{audit, LayoutTree, TextMeasurer};
use ponte_render::{font_installed, looks_different, GlyphPathCache, ImageCache, LivePicture, SkiaTextMeasurer};

const SEQUENCES: u64 = 60;
const EDITS: usize = 40;
const PICTURES: usize = 40;

fn design() -> PathBuf {
    std::env::var_os("PONTE_TEST_DESIGN").expect("PONTE_TEST_DESIGN names a .fig file").into()
}

fn open(path: &std::path::Path) -> Opened {
    Document::open(path, None, Box::new(SkiaTextMeasurer)).unwrap()
}

/// Many designs only use components of libraries, which cannot be edited. Under another name, the page
/// that Figma keeps them on is one like any other.
fn open_with_library() -> (FigDocument, FigArchive) {
    let (mut fig, archive) = FigDocument::open_with_archive(design()).unwrap();
    if let Some(page) = fig.internal_canvas {
        fig.nodes[page].name = "Library".into();
    }
    (fig, archive)
}

/// A checksum of each layer, with outlines by what they hold instead of where that is stored.
fn layers(doc: &Document) -> BTreeMap<Guid, u64> {
    let blobs: Vec<u64> = doc.blobs.iter().map(checksum).collect();
    let layer = |&idx: &usize| {
        let node = &doc.nodes[idx];
        let text = format!("{node:?}");
        let mut hasher = DefaultHasher::new();
        for (i, part) in text.split("blob_index: ").enumerate() {
            let digits = if i == 0 { 0 } else { part.bytes().take_while(u8::is_ascii_digit).count() };
            let blob = part[..digits].parse().ok().and_then(|i: usize| blobs.get(i));
            blob.hash(&mut hasher);
            part[digits..].hash(&mut hasher);
        }
        (node.guid, hasher.finish())
    };
    doc.guid_to_idx.values().map(layer).collect()
}

fn checksum(of: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    of.hash(&mut hasher);
    hasher.finish()
}

#[track_caller]
fn assert_same(actual: &BTreeMap<Guid, u64>, expected: &BTreeMap<Guid, u64>, what: &str) {
    let differ: Vec<String> = actual
        .iter()
        .filter(|(g, v)| expected.get(g) != Some(v))
        .map(|(g, _)| g)
        .chain(expected.keys().filter(|g| !actual.contains_key(g)))
        .take(10)
        .map(Guid::to_string)
        .collect();
    assert!(differ.is_empty(), "{what}: these layers differ: {differ:?}");
}

/// Small deterministic generator, so that failures can be reproduced from the seed.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % n as u64) as usize
    }

    fn pick(&mut self, from: &[Guid]) -> Guid {
        from[self.below(from.len())]
    }

    fn edit(&mut self, doc: &mut Document, layers: &[Guid], parents: &[Guid]) -> Edit {
        let guid = self.pick(layers);
        let index = [None, Some(self.below(4))][self.below(2)];
        let v = self.below(400) as f32;
        match self.below(16) {
            0 | 1 => {
                let kinds = [LayerKind::Frame, LayerKind::Rectangle, LayerKind::Ellipse, LayerKind::Text];
                let kind = kinds[self.below(4)];
                let text = (kind == LayerKind::Text).then(|| "some words".into());
                let layer = NewLayer { x: v, text, ..NewLayer::new(kind) };
                Edit::Create { guid: doc.new_guid(), parent: self.pick(parents), index, layer }
            }
            2 | 3 => Edit::Duplicate { guid: doc.new_guid(), of: guid },
            4 | 5 => Edit::Delete { guid },
            6 | 7 => Edit::Reparent { guid, parent: self.pick(parents), index },
            8 => Edit::Resize { guid, width: v, height: 100.0 },
            9 => Edit::Move { guid, x: v, y: 3.0 },
            10 => Edit::Visible { guid, visible: self.below(2) == 0 },
            _ => self.setting(guid),
        }
    }

    /// A few layers that are not inside each other, mostly of the same parent.
    fn some(&mut self, doc: &Document, layers: &[Guid], parents: &[Guid]) -> Vec<Guid> {
        let children = doc.get_node(&self.pick(parents)).map(|n| n.children.clone()).unwrap_or_default();
        let from = if children.len() > 1 && self.below(4) > 0 { &children } else { layers };
        let some: BTreeSet<Guid> = (0..=self.below(5)).map(|_| self.pick(from)).collect();
        let parent = |g: &Guid| doc.get_node(g).and_then(|n| n.parent);
        let is_inside = |g: &Guid| std::iter::successors(parent(g), parent).any(|p| some.contains(&p));
        some.iter().copied().filter(|g| !is_inside(g)).collect()
    }

    /// What the app does with several layers at once. Returns what it was, whether it was done, how long it took,
    /// and the layers to go on with.
    fn act(&mut self, doc: &mut Document, layers: &[Guid], parents: &[Guid]) -> (&'static str, bool, u128, Vec<Guid>) {
        let some = self.some(doc, layers, parents);
        let parent = self.pick(parents);
        let (x, y) = (self.below(400) as f32, self.below(400) as f32);
        let operation = BooleanOperation::ALL[self.below(4)];
        let is_around = |g: &Guid| doc.get_node(g).is_some_and(|n| n.is_group() || n.is_boolean());
        let group = [some.clone(), layers.to_vec()].concat().into_iter().find(is_around);
        let kind = self.below(6);
        let start = Instant::now();
        let (name, result) = match (kind, group) {
            (0, _) => ("Paste several", doc.copy(&some).and_then(|copied| doc.paste(&copied, parent, None, (x, y)))),
            (1, _) => ("Group", doc.group(&some, None).map(|g| vec![g])),
            (2, _) => ("Combine", doc.group(&some, Some(operation)).map(|g| vec![g])),
            (3, Some(group)) => ("Ungroup", doc.ungroup(&[group])),
            (4, _) => {
                // Several steps of one drag.
                let to = |i: f32| some.iter().map(|g| Edit::Move { guid: *g, x: x * i, y }).collect::<Vec<_>>();
                let result = [0.5, 1.0].iter().map(|i| doc.drag_live(&to(*i))).last().unwrap();
                doc.end_gesture();
                ("Move several", result.map(|done| if done { some } else { Vec::new() }))
            }
            _ => {
                let to = |i: f32| some.iter().map(|g| Dragged { guid: *g, corner: (x * i, y), stays: false }).collect::<Vec<_>>();
                let result = [0.5, 1.0].iter().map(|i| doc.drag_into_live(parent, &[], &to(*i))).last().unwrap();
                doc.end_gesture();
                ("Drag several", result.map(|done| if done { some } else { Vec::new() }))
            }
        };
        let took = start.elapsed().as_millis();
        let made = result.unwrap_or_default();
        (name, !made.is_empty(), took, made)
    }

    fn setting(&mut self, guid: Guid) -> Edit {
        random_setting(&mut |n| self.below(n as usize) as u32, guid)
    }
}

/// The layers on the pages that people see, and those of them that can hold others.
fn on_pages(doc: &Document) -> (Vec<Guid>, Vec<Guid>) {
    let mut layers = Vec::new();
    let mut stack: Vec<Guid> = doc.visible_pages().iter().flat_map(|p| &p.children).copied().collect();
    while let Some(guid) = stack.pop() {
        let Some(node) = doc.get_node(&guid) else { continue };
        layers.push(guid);
        // Structural edits inside components have a separate test below.
        if node.node_type != "SYMBOL" && !node.is_state_group {
            stack.extend(&node.children);
        }
    }
    layers.sort();
    let is_parent = |g: &&Guid| doc.get_node(g).is_some_and(|n| matches!(n.node_type.as_str(), "FRAME" | "GROUP" | "SECTION"));
    let parents = layers.iter().filter(is_parent).copied().collect();
    (layers, parents)
}

#[test]
#[ignore = "needs a real design in PONTE_TEST_DESIGN"]
fn sequences_of_edits_can_be_undone_and_saved() {
    let path = design();
    let dir = std::env::temp_dir().join(format!("ponte-real-design-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut doc = open(&path).document;
    let before = layers(&doc);
    let (pickable, parents) = on_pages(&doc);
    println!("{} layers, {} of them to choose from, {} can hold others", before.len(), pickable.len(), parents.len());
    let mut done: BTreeMap<String, (usize, usize, u128)> = BTreeMap::new();
    for seed in 0..SEQUENCES {
        let mut rng = Rng(seed);
        let mut made = Vec::new();
        for _ in 0..EDITS {
            // Half of the time, go on with a layer from an earlier edit.
            let from = if !made.is_empty() && rng.below(2) == 0 { &made } else { &pickable };
            if rng.below(3) == 0 {
                let (name, changed, took, new) = rng.act(&mut doc, &from.clone(), &parents);
                let count = done.entry(name.into()).or_default();
                *count = (count.0 + usize::from(changed), count.1 + usize::from(!changed), count.2.max(took));
                made.extend(new);
                continue;
            }
            let edit = rng.edit(&mut doc, &from.clone(), &parents);
            let name = format!("{edit:?}").split_whitespace().next().unwrap().to_string();
            let start = Instant::now();
            let changed = doc.edit(&edit).unwrap_or(false);
            let took = start.elapsed().as_millis();
            let count = done.entry(name).or_default();
            *count = (count.0 + usize::from(changed), count.1 + usize::from(!changed), count.2.max(took));
            if changed && doc.get_node(&edit.guid()).is_some() {
                made.push(edit.guid());
            }
        }
        let after = layers(&doc);
        let file = dir.join(format!("{seed}.ponte"));
        doc.save(&file).unwrap();
        // The design is named by the file, so this also checks that the reference works.
        let again = open(&file);
        assert_eq!(again.missing, [], "seed {seed}");
        assert_same(&layers(&again.document), &after, &format!("seed {seed}, saved and opened"));
        drop(again);
        fs::remove_file(&file).unwrap();

        let mut steps = 0;
        while doc.undo().is_some() {
            steps += 1;
        }
        assert_same(&layers(&doc), &before, &format!("seed {seed}, undone"));
        for _ in 0..steps {
            doc.redo().unwrap();
        }
        assert_same(&layers(&doc), &after, &format!("seed {seed}, done again"));
        doc = open(&path).document;
    }
    let _ = fs::remove_dir_all(&dir);
    for (edit, (changed, not, slowest)) in done {
        println!("{edit}: {changed} done, {not} refused or without effect, the slowest took {slowest} ms");
    }
}

#[test]
#[ignore = "needs a real design in PONTE_TEST_DESIGN"]
fn duplicates_and_copies_of_deleted_components_look_the_same() {
    let (fig, mut archive) = open_with_library();
    let mut doc = Document::new(fig, Box::new(SkiaTextMeasurer));
    let (mut images, mut glyphs) = (ImageCache::new(), GlyphPathCache::default());
    let mut picture = |doc: &Document, archive: &mut FigArchive, guid: Guid| {
        let clear = Color::new(0.0, 0.0, 0.0, 0.0);
        let png = ponte_render::render_node_to_png(doc, Some(archive), &mut images, &mut glyphs, guid, 1.0, clear);
        checksum(png.unwrap().0)
    };
    let small = |doc: &Document, guid: &Guid| doc.get_node(guid).is_some_and(|n| n.visible && n.width.max(n.height) <= 2000.0);
    let (pickable, _) = on_pages(&doc);

    let mut duplicated = 0;
    let step = (pickable.len() / (PICTURES * 4)).max(1);
    for of in pickable.iter().step_by(step) {
        if duplicated == PICTURES || !small(&doc, of) {
            continue;
        }
        let guid = doc.new_guid();
        if !doc.edit(&Edit::Duplicate { guid, of: *of }).unwrap_or(false) {
            continue;
        }
        // Auto-layout can give both another size, so they are compared as they are now.
        assert_eq!(picture(&doc, &mut archive, guid), picture(&doc, &mut archive, *of), "the duplicate of {of}");
        doc.undo().unwrap();
        duplicated += 1;
    }

    let mut deleted = BTreeSet::new();
    for copy in &pickable {
        if deleted.len() == PICTURES || !small(&doc, copy) {
            continue;
        }
        let shown = doc.get_node(copy).and_then(|n| n.overridden_symbol_id.or(n.symbol_id));
        let Some(component) = shown.and_then(|s| doc.get_node(&s)) else { continue };
        let set = component.parent.filter(|p| doc.get_node(p).is_some_and(|p| p.is_state_group));
        let guid = set.unwrap_or(component.guid);
        if deleted.contains(&guid) {
            continue;
        }
        let before = picture(&doc, &mut archive, *copy);
        if !doc.edit(&Edit::Delete { guid }).unwrap_or(false) {
            continue;
        }
        if doc.get_node(copy).is_some() {
            assert!(doc.is_deleted(&guid));
            assert_eq!(picture(&doc, &mut archive, *copy), before, "{copy}, a copy of the deleted {guid}");
            deleted.insert(guid);
        }
        doc.undo().unwrap();
    }
    println!("{duplicated} duplicates and copies of {} deleted components look as before", deleted.len());
}

/// Grouping changes where layers are in the design, and not how it looks. Only layers next to each other
/// are grouped, because others change which one covers which.
#[test]
#[ignore = "needs a real design in PONTE_TEST_DESIGN"]
fn grouped_layers_look_the_same() {
    let (fig, mut archive) = FigDocument::open_with_archive(design()).unwrap();
    let mut doc = Document::new(fig, Box::new(SkiaTextMeasurer));
    let (mut images, mut glyphs) = (ImageCache::new(), GlyphPathCache::default());
    let mut picture = |doc: &Document, guid: Guid| {
        let (images, glyphs) = (&mut images, &mut glyphs);
        ponte_render::render_node_picture(doc, Some(&mut archive), images, glyphs, guid, 1.0, 2.0, 0.0).unwrap()
    };
    let before = layers(&doc);
    let (_, parents) = on_pages(&doc);
    let has_several = |g: &&Guid| {
        let node = doc.get_node(g).unwrap();
        node.visible && node.children.len() > 1 && node.width.max(node.height) <= 2000.0
    };
    let parents: Vec<Guid> = parents.iter().filter(has_several).copied().collect();
    let (mut tried, mut refused, mut unlike) = (0, 0, Vec::new());
    for (seed, parent) in parents.iter().step_by((parents.len() / (PICTURES * 2)).max(1)).enumerate() {
        let mut rng = Rng(seed as u64);
        let children = doc.get_node(parent).unwrap().children.clone();
        let first = rng.below(children.len() - 1);
        let last = first + 2 + rng.below(children.len() - first - 1);
        let old = picture(&doc, *parent);
        let Ok(group) = doc.group(&children[first..last], None) else {
            refused += 1;
            continue;
        };
        tried += 1;
        for (after, what) in [(false, "grouped"), (true, "ungrouped")] {
            if after {
                doc.ungroup(&[group]).unwrap();
            }
            let share = old.difference(&picture(&doc, *parent));
            if looks_different(share).is_some() {
                let al = doc.get_node(parent).unwrap().auto_layout.as_ref().map(|al| format!("{:?}", al.direction));
                unlike.push(format!("{parent} {what}, {al:?}: {:.0}%", share * 100.0));
            }
        }
        while doc.undo().is_some() {}
    }
    assert_same(&layers(&doc), &before, "undone");
    println!("{tried} groups, {refused} refused, {} pictures look different: {unlike:?}", unlike.len());
}

/// The first word of an edit, which holds nothing of the design.
fn kind(edit: &Edit) -> String {
    format!("{edit:?}").split_whitespace().next().unwrap().to_string()
}

/// The components that `layers` are copies of, with these copies.
fn copies_in(doc: &Document, layers: &[Guid]) -> BTreeMap<Guid, Vec<Guid>> {
    let mut out: BTreeMap<Guid, Vec<Guid>> = BTreeMap::new();
    for copy in layers {
        let shown = doc.get_node(copy).and_then(|n| n.overridden_symbol_id.or(n.symbol_id));
        if let Some(component) = shown.filter(|s| doc.get_node(s).is_some()) {
            out.entry(component).or_default().push(*copy);
        }
    }
    out
}

/// What the checks say about a setting has to be what happens, and what the Edit panel shows for a
/// copy has to be how it is, also after its component changed.
#[test]
#[ignore = "needs a real design in PONTE_TEST_DESIGN"]
fn the_checks_are_right_about_components_and_their_copies() {
    let mut doc = Document::new(open_with_library().0, Box::new(SkiaTextMeasurer));
    let ws = DesignSystemWorkspace::new();
    let (pickable, _) = on_pages(&doc);
    let mut copies = copies_in(&doc, &pickable);
    copies.retain(|component, _| doc.get_node(component).is_some_and(|n| n.auto_layout.is_some()));
    let stores = |g: &Guid| doc.get_node(g).is_some_and(|n| n.auto_layout.is_some());
    copies.values_mut().for_each(|all| all.sort_by_key(|g| !stores(g)));
    let storing = copies.values().flatten().filter(|g| stores(g)).count();
    let all = copies.values().map(Vec::len).sum::<usize>();
    let components = copies.len();
    println!("{components} components with auto-layout have {all} copies, {storing} of them with settings of their own");

    let (mut done, mut refused, mut same, mut shown, mut tried) = (0, 0, 0, 0, 0);
    let mut wrong = Vec::new();
    let step = (copies.len() / PICTURES).max(1);
    for (seed, (component, copies)) in copies.iter().step_by(step).enumerate() {
        tried += 1;
        let mut rng = Rng(seed as u64);
        // A copy with settings of its own follows its component when that begins or stops to hug.
        let sizing = |guid, to| Edit::Sizing { guid, sizing: SizeSettings { width: Some(to), height: Some(to) } };
        let is_hug = doc.get_node(component).and_then(|n| n.auto_layout.as_ref()).is_some_and(|al| al.hugs(0));
        let (now, other) = if is_hug { (Sizing::Hug, Sizing::Fixed) } else { (Sizing::Fixed, Sizing::Hug) };
        let first = [sizing(*component, other), sizing(copies[0], other), sizing(copies[0], now)];
        let edits = (0..EDITS / 4).map(|i| {
            let guid = if rng.below(2) == 0 { *component } else { rng.pick(copies) };
            first.get(i).cloned().unwrap_or_else(|| rng.setting(guid))
        });
        for edit in edits {
            let guid = edit.guid();
            let review = ponte_agent::review(&mut doc, &ws, std::slice::from_ref(&edit), &mut |_, _| None).unwrap();
            let result = doc.edit(&edit);
            let findings = review.edits.first().map(|e| e.findings.as_slice()).unwrap_or_default();
            let is_wrong = findings.iter().any(|f| format!("{:?}", f.severity) == "Error");
            let is_noted = findings.iter().any(|f| f.message == "The layer already has this value.");
            let is_right = review.edits.iter().all(|e| e.error.is_none())
                && match result {
                    Err(_) => is_wrong,
                    Ok(true) => !is_wrong && !is_noted,
                    Ok(false) => !is_wrong && !findings.is_empty(),
                };
            if !is_right {
                let happened = result.as_ref().map_err(|_| "refused");
                wrong.push(format!("seed {seed}, {guid}, {}: {happened:?}, error {is_wrong}, same {is_noted}", kind(&edit)));
            }
            match result {
                Err(_) => refused += 1,
                Ok(true) => done += 1,
                Ok(false) => same += 1,
            }
            for copy in copies.iter().take(3) {
                let node = doc.get_node(copy).unwrap();
                let parent = node.parent.and_then(|p| doc.get_node(&p));
                let own = doc.layout_of(node);
                let [width, height] = [0, 1].map(|axis| Some(node.sizing(axis, parent, own.as_ref())));
                let edit = Edit::Sizing { guid: *copy, sizing: SizeSettings { width, height } };
                if doc.edit(&edit).unwrap_or(false) {
                    wrong.push(format!("seed {seed}: {copy} is not {width:?} by {height:?}"));
                }
                shown += 1;
            }
        }
        while doc.undo().is_some() {}
    }
    println!("{tried} components tried: {done} settings done, {refused} refused, {same} without effect");
    println!("looked {shown} times at the sizing of a copy");
    assert!(wrong.is_empty(), "{} are wrong: {:#?}", wrong.len(), &wrong[..wrong.len().min(12)]);
}

/// A setting and the one that brings the old value back, for each kind that `node` has.
fn there_and_back(doc: &Document, node: &DesignNode) -> Vec<[Edit; 2]> {
    let guid = node.guid;
    let mut out = Vec::new();
    if let Some(al) = node.editable_layout().filter(|_| node.symbol_id.is_none()) {
        let layout = |layout| Edit::AutoLayout { guid, layout };
        let p = al.padding;
        let padding = |by: f32| layout(LayoutSettings { padding: Some(p.map(|p| p + by)), ..Default::default() });
        out.push([padding(5.0), padding(0.0)]);
        let primary = |to| layout(LayoutSettings { primary_align: Some(to), ..Default::default() });
        let now = al.primary_align.as_deref().map_or(Some(PrimaryAlign::Min), PrimaryAlign::from_stored);
        let other = if now == Some(PrimaryAlign::Max) { PrimaryAlign::Min } else { PrimaryAlign::Max };
        out.extend(now.map(|now| [primary(other), primary(now)]));
        let counter = |to| layout(LayoutSettings { counter_align: Some(to), ..Default::default() });
        let now = al.counter_align.as_deref().map_or(Some(CounterAlign::Min), CounterAlign::from_stored);
        let other = if now == Some(CounterAlign::Max) { CounterAlign::Min } else { CounterAlign::Max };
        out.extend(now.map(|now| [counter(other), counter(now)]));
        let parent = node.parent.and_then(|p| doc.get_node(&p));
        for axis in [0, 1] {
            let sizing = |to| {
                let side = |a| (a == axis).then_some(to);
                Edit::Sizing { guid, sizing: SizeSettings { width: side(0), height: side(1) } }
            };
            if node.sizing(axis, parent, Some(al)) == Sizing::Hug {
                out.push([sizing(Sizing::Fixed), sizing(Sizing::Hug)]);
            }
        }
    }
    let align = node.stroke_align.as_deref().and_then(StrokeAlign::from_stored);
    if let Some(now) = align.filter(|_| !node.strokes.is_empty()) {
        let stroke = |align, weight| {
            Edit::Stroke { guid, stroke: StrokeSettings { align, weight, ..Default::default() } }
        };
        let other = if now == StrokeAlign::Outside { StrokeAlign::Inside } else { StrokeAlign::Outside };
        out.push([stroke(Some(other), None), stroke(Some(now), None)]);
        out.push([stroke(None, Some(node.stroke_weight + 2.0)), stroke(None, Some(node.stroke_weight))]);
    }
    if let Some(size) = node.text_style.as_ref().and_then(|s| s.font_size) {
        let style = |size| {
            Edit::TextStyle { guid, style: TextSettings { font_size: Some(size), ..Default::default() } }
        };
        out.push([style(size + 4.0), style(size)]);
    }
    out
}

/// Ponte lays a design out by itself after an edit, so this compares it with Figma.
#[test]
#[ignore = "needs a real design in PONTE_TEST_DESIGN"]
fn settings_changed_and_changed_back_leave_the_design_as_it_was() {
    let mut doc = open(&design()).document;
    let (pickable, _) = on_pages(&doc);
    let boxes = |doc: &Document| -> BTreeMap<Guid, [f32; 4]> {
        let nodes = pickable.iter().filter_map(|g| doc.get_node(g));
        nodes.map(|n| (n.guid, [n.transform.m02, n.transform.m12, n.width, n.height])).collect()
    };
    let stroke = |doc: &Document, guid: &Guid| {
        let node = doc.get_node(guid).unwrap();
        checksum(format!("{:?}", (&node.strokes, node.stroke_weight, &node.stroke_align, &node.stroke_geometry)))
    };
    let before = boxes(&doc);
    let mut kinds: BTreeMap<String, (usize, Vec<Moved>)> = BTreeMap::new();
    let step = (pickable.len() / 2000).max(1);
    for guid in pickable.iter().step_by(step) {
        let old = stroke(&doc, guid);
        for [there, back] in there_and_back(&doc, doc.get_node(guid).unwrap()) {
            // Leaves out the values, which are of the design.
            let set: Vec<String> = match serde_json::to_value(&there).unwrap() {
                serde_json::Value::Object(fields) => fields
                    .values()
                    .filter_map(|v| v.as_object())
                    .flat_map(|v| v.keys().cloned())
                    .collect(),
                _ => Vec::new(),
            };
            let count = kinds.entry(format!("{} {}", kind(&there), set.join(" "))).or_default();
            if !doc.edit(&there).unwrap_or(false) {
                continue;
            }
            count.0 += 1;
            doc.edit(&back).unwrap();
            let after = boxes(&doc);
            let far = |g: &Guid| after[g].iter().zip(before[g]).fold(0.0, |far: f32, (a, b)| far.max((a - b).abs()));
            // Only a layer of another size gets another outline.
            assert!(far(guid) > 0.01 || stroke(&doc, guid) == old, "{guid}, {}: another stroke", kind(&there));
            let first = before.keys().max_by(|a, b| far(a).total_cmp(&far(b))).unwrap();
            if far(first) > 0.01 {
                let is_font_missing = lacks_font(&doc, *guid, 0);
                count.1.push(Moved { edited: *guid, furthest: *first, by: far(first), is_font_missing });
            }
            while doc.undo().is_some() {}
        }
    }
    assert!(boxes(&doc) == before, "undone");
    for (kind, (tried, mut moved)) in kinds {
        moved.sort_by(|a, b| b.by.total_cmp(&a.by));
        let more_than = |by: f32| moved.iter().filter(|m| m.by > by).count();
        let fonts = moved.iter().filter(|m| m.is_font_missing).count();
        println!(
            "{kind}: {tried} tried. Off by more than 0.01 px: {}, 0.5 px: {}, 2 px: {}. {fonts} of them lack a font.",
            moved.len(), more_than(0.5), more_than(2.0),
        );
        for m in moved.iter().filter(|m| m.by > 0.5).take(5) {
            let node_type = |g| doc.get_node(&g).map(|n| n.node_type.as_str()).unwrap_or_default();
            let (edited, furthest) = (node_type(m.edited), node_type(m.furthest));
            println!("    {edited} {}: {furthest} {} by {:.2} px, font missing: {}", m.edited, m.furthest, m.by, m.is_font_missing);
        }
    }
}

/// Compares the first baseline that Ponte measures with that of the letters that Figma drew, and the
/// rows that are aligned on it with how Figma placed them.
#[test]
#[ignore = "needs a real design in PONTE_TEST_DESIGN"]
fn baselines_are_where_figma_has_them() {
    let doc = open(&design()).document;
    let (pickable, _) = on_pages(&doc);
    let nodes = || pickable.iter().filter_map(|g| doc.get_node(g));
    let (mut measured, mut font_sizes) = (Vec::new(), Vec::new());
    for node in nodes().filter(|n| n.node_type == "TEXT" && !lacks_font(&doc, n.guid, 0)) {
        let (Some(style), Some(figma)) = (&node.text_style, doc.baseline_of(node)) else { continue };
        let own = SkiaTextMeasurer.measure(node.text.as_deref().unwrap_or(""), style, None).baseline;
        measured.push(((own - figma).abs(), node.guid));
        font_sizes.push(((style.font_size.unwrap_or(16.0) - figma).abs(), node.guid));
    }
    for (what, mut off) in [("measured", measured), ("the font size", font_sizes)] {
        off.sort_by(|a, b| b.0.total_cmp(&a.0));
        let more_than = |by: f32| off.iter().filter(|(o, _)| *o > by).count();
        println!(
            "{} texts, baseline is {what}: off by more than 0.01 px: {}, 0.1 px: {}, 0.5 px: {}, 2 px: {}. Most: {:?}",
            off.len(), more_than(0.01), more_than(0.1), more_than(0.5), more_than(2.0),
            off.iter().take(3).map(|(by, guid)| format!("{guid} {by:.2}")).collect::<Vec<_>>(),
        );
    }

    let is_aligned = |n: &&DesignNode| {
        let layout = doc.layout_of(n);
        let mut children = n.children.iter().filter_map(|c| doc.get_node(c));
        layout.is_some_and(|al| al.main_axis() == 0 && children.any(|c| c.cross_align(&al) == "BASELINE"))
    };
    let rows: Vec<Guid> = nodes().filter(is_aligned).map(|n| n.guid).collect();
    let mut off = [0, 0];
    for page in doc.visible_pages() {
        let tree = || LayoutTree::new(page.guid, |g| doc.get_node(g));
        for (off, tree) in off.iter_mut().zip([tree().with_known_baselines(|n| doc.baseline_of(n)), tree()]) {
            let report = audit(&tree, 0.01, &mut SkiaTextMeasurer);
            *off += report.mismatches.iter().filter(|m| rows.contains(&m.guid)).count();
        }
    }
    println!(
        "{} rows are aligned on their baseline. Off by more than 0.01 px with those of Figma: {}, measured: {}",
        rows.len(), off[0], off[1],
    );
}

/// What is not where it was after a setting was changed and changed back.
struct Moved {
    edited: Guid,
    furthest: Guid,
    by: f32,
    is_font_missing: bool,
}

/// Whether a text in the layer has a font that is not on this computer, so that it cannot be measured.
fn lacks_font(doc: &Document, guid: Guid, depth: usize) -> bool {
    let Some(node) = doc.get_node(&guid).filter(|_| depth < 40) else { return false };
    let component = node.overridden_symbol_id.or(node.symbol_id);
    node.text_style.as_ref().is_some_and(|style| !font_installed(style))
        || node.children.iter().chain(&component).any(|child| lacks_font(doc, *child, depth + 1))
}

/// How many closed lines an outline has. A plain stroke of a closed shape has two, a dashed one many.
fn pieces(fig: &FigDocument, outline: &GeometryRef) -> usize {
    let blob = fig.blobs.get(outline.blob_index as usize).map(|b| &b[..]).unwrap_or_default();
    let (mut at, mut count) = (0, 0);
    while let Some(op) = blob.get(at) {
        count += usize::from(*op == 1);
        at += 1 + [0, 8, 8, 16, 24].get(usize::from(*op)).copied().unwrap_or(blob.len());
    }
    count
}

/// After an edit, Ponte draws strokes by itself. They have to look like the outlines that Figma stored.
#[test]
#[ignore = "needs a real design in PONTE_TEST_DESIGN"]
fn strokes_look_like_those_of_figma() {
    let (mut fig, mut archive) = FigDocument::open_with_archive(design()).unwrap();
    let has_stroke =
        |n: &DesignNode| n.visible && !n.strokes.is_empty() && n.stroke_weight > 0.0 && n.node_type != "TEXT";
    let is_beside = |n: &DesignNode| matches!(n.stroke_align.as_deref(), Some("INSIDE" | "OUTSIDE"));
    let without = fig.nodes.iter().filter(|n| has_stroke(n) && n.stroke_geometry.is_empty());
    let (mut unlike, mut middle) = (0, 0);
    without.for_each(|n| if is_beside(n) { unlike += 1 } else { middle += 1 });
    println!("without an outline from Figma: {unlike} strokes inside or outside, {middle} along the middle");

    let (mut images, mut glyphs) = (ImageCache::new(), GlyphPathCache::default());
    let mut sides: BTreeMap<String, (usize, Vec<String>)> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for idx in 0..fig.nodes.len() {
        let node = &fig.nodes[idx];
        let side = node.width.max(node.height);
        // A stroke on the wrong side only shows if it is wide enough for the size of the picture.
        if !has_stroke(node) || node.stroke_geometry.is_empty() || side > 1000.0 || node.stroke_weight < side / 32.0 {
            continue;
        }
        let align = format!("{} {}", node.node_type, node.stroke_align.as_deref().unwrap_or("none"));
        // Real designs repeat the same few.
        let look = format!("{align} {} {} {} {:?}", node.width, node.height, node.stroke_weight, node.corner_radii);
        let guid = node.guid;
        if seen.len() == PICTURES * 10 || !seen.insert(look) {
            continue;
        }
        let mut picture = |fig: &FigDocument| {
            let (images, glyphs) = (&mut images, &mut glyphs);
            ponte_render::render_node_picture(fig, Some(&mut archive), images, glyphs, guid, 1.0, 2.0, 20.0).unwrap()
        };
        let figma: LivePicture = picture(&fig);
        let pieces: usize = fig.nodes[idx].stroke_geometry.iter().map(|g| pieces(&fig, g)).sum();
        let stored = std::mem::take(&mut fig.nodes[idx].stroke_geometry);
        let share = figma.difference(&picture(&fig));
        fig.nodes[idx].stroke_geometry = stored;
        let count = sides.entry(align).or_default();
        count.0 += 1;
        if looks_different(share).is_some() {
            count.1.push(format!("{guid} {:.0}%, {pieces} pieces", share * 100.0));
        }
    }
    for (align, (compared, differ)) in sides {
        let some: Vec<_> = differ.iter().take(8).collect();
        println!("{align}: {compared} compared, {} look different {some:?}", differ.len());
    }
}

/// A new, unmodified copy has the same pixels as the main, including for library symbols.
#[test]
#[ignore = "needs a real design in PONTE_TEST_DESIGN"]
fn place_components_from_the_design() {
    let Opened { mut document, mut archive, .. } = open(&design());
    let page = document.nodes[document.pages[0]].guid;
    let symbols: Vec<Guid> = document.nodes.iter()
        .filter(|n| n.node_type == "SYMBOL" && n.visible && n.width.min(n.height) > 0.0 && n.width.max(n.height) <= 2000.0)
        .map(|n| n.guid).collect();
    let (mut images, mut glyphs) = (ImageCache::new(), GlyphPathCache::default());
    let mut picture = |doc: &Document, guid: Guid| {
        ponte_render::render_node_picture(doc, Some(&mut archive), &mut images, &mut glyphs, guid, 1.0, 2.0, 0.0).unwrap()
    };
    let before = layers(&document);
    let mut compared = 0;
    let mut different = Vec::new();
    for &component in symbols.iter().step_by((symbols.len() / PICTURES).max(1)) {
        let guid = document.new_guid();
        document.edit(&Edit::Place { guid, component, parent: page, index: None, x: 0.0, y: 0.0 }).unwrap();
        let resolved = ponte_fig::LibraryIndex::new().resolve_instance(&document, &guid).unwrap();
        assert_eq!(resolved.local_symbol_guid, Some(component));
        let share = picture(&document, component).difference(&picture(&document, guid));
        if looks_different(share).is_some() {
            different.push((component, share));
        }
        document.undo().unwrap();
        compared += 1;
    }
    println!("Compared {compared} placements from {} symbols", symbols.len());
    assert!(compared > 0 && different.is_empty(), "{different:?}");

    // Also compare directly with Figma instances where the export includes a default copy.
    // Figma stores the box separately, even when no child has overrides.
    let mut defaults = BTreeMap::new();
    for node in document.nodes.iter().filter(|n| n.node_type == "INSTANCE" && n.visible) {
        let Some(component) = node.symbol_id else { continue };
        if !node.symbol_overrides.is_empty() || !node.component_prop_assignments.is_empty()
            || node.overridden_symbol_id.is_some() || node.instance_scale.unwrap_or(1.0) != 1.0
            || node.transform.m00 != 1.0 || node.transform.m11 != 1.0 || !symbols.contains(&component)
        {
            continue;
        }
        let main = document.get_node(&component).unwrap();
        if node.width == main.width && node.height == main.height && node.opacity == main.opacity
            && node.fills == main.fills && node.strokes == main.strokes && node.effects == main.effects
            && node.clips_content == main.clips_content && node.corner_radii == main.corner_radii
            && node.stroke_weight == main.stroke_weight && node.stroke_align == main.stroke_align
        {
            defaults.insert(component, node.guid);
        }
    }
    println!("Comparing with {} imported default instances", defaults.len().min(PICTURES));
    for (component, imported) in defaults.into_iter().take(PICTURES) {
        let guid = document.new_guid();
        document.edit(&Edit::Place { guid, component, parent: page, index: None, x: 0.0, y: 0.0 }).unwrap();
        let share = picture(&document, imported).difference(&picture(&document, guid));
        assert!(looks_different(share).is_none(), "copy of {component} differs from {imported} by {share:?}");
        document.undo().unwrap();
    }
    assert_same(&layers(&document), &before, "undo placement");

    // Reopen a mix of placements at another size. Only visible-page mains can be edited.
    let file = std::env::temp_dir().join(format!("ponte-placements-{}.ponte", std::process::id()));
    let mut edited = 0;
    for &component in symbols.iter().step_by((symbols.len() / PICTURES).max(1)) {
        let guid = document.new_guid();
        document.edit(&Edit::Place { guid, component, parent: page, index: None, x: 5.0, y: 7.0 }).unwrap();
        let node = document.get_node(&guid).unwrap();
        document.edit(&Edit::Resize { guid, width: node.width + 10.0, height: node.height }).unwrap();
        let main = document.get_node(&component).unwrap();
        if ponte_core::why_not_a_parent(main, |g| document.get_node(g)).is_none() {
            let child = document.new_guid();
            let layer = NewLayer::new(LayerKind::Rectangle);
            document.edit(&Edit::Create { guid: child, parent: component, index: None, layer }).unwrap();
            edited += 1;
        }
    }
    document.save(&file).unwrap();
    let reopened = open(&file);
    fs::remove_file(&file).unwrap();
    assert!(reopened.missing.is_empty());
    assert_same(&layers(&reopened.document), &layers(&document), "reopen real placements");
    println!("Reopened placements with edits to {edited} editable mains");
}

/// Exercise changes of membership with the text, swaps and sizes that Figma actually saved.
/// As in the other component tests, expose the internal page only in memory.
#[test]
#[ignore = "needs a real design in PONTE_TEST_DESIGN"]
fn copies_follow_structural_edits_of_real_components() {
    let mut doc = Document::new(open_with_library().0, Box::new(SkiaTextMeasurer));
    let page = doc.nodes[doc.pages[0]].guid;
    let before = layers(&doc);
    let instances: Vec<_> = doc.nodes.iter().filter(|n| n.node_type == "INSTANCE").map(|n| n.guid).collect();
    let copies = copies_in(&doc, &instances);
    let (mut tried, mut resized, mut overridden) = (0, 0, 0);
    let marker = "Ponte structural test";
    let contents = |doc: &Document, g: &Guid| ponte_fig::instance_contents(doc, doc.get_node(g).unwrap());
    for (parent, instances) in copies {
        let main = doc.get_node(&parent).unwrap();
        if main.node_type != "SYMBOL" || ponte_core::why_not_a_parent(main, |g| doc.get_node(g)).is_some() {
            continue;
        }
        let size = (main.width, main.height);
        for g in &instances {
            let copy = doc.get_node(g).unwrap();
            resized += usize::from((copy.width, copy.height) != size);
            overridden += usize::from(!copy.symbol_overrides.is_empty() || !copy.component_prop_assignments.is_empty());
        }
        let original: Vec<_> = instances.iter().map(|g| contents(&doc, g)).collect();
        let guid = doc.new_guid();
        let layer = NewLayer { text: Some(marker.into()), ..NewLayer::new(LayerKind::Text) };
        doc.edit(&Edit::Create { guid, parent, index: Some(0), layer }).unwrap();
        for (g, old) in instances.iter().zip(&original) {
            let mut new = contents(&doc, g);
            assert!(new.texts.first().is_some_and(|(_, text)| text == marker), "missing added child in {g}");
            new.texts.remove(0);
            assert!(new.texts == old.texts && new.components == old.components, "overrides changed in {g}");
        }
        doc.edit(&Edit::Reparent { guid, parent: page, index: None }).unwrap();
        for (g, old) in instances.iter().zip(&original) {
            assert!(contents(&doc, g).texts == old.texts, "child still in {g} after moving out");
        }
        doc.edit(&Edit::Reparent { guid, parent, index: None }).unwrap();
        doc.edit(&Edit::Delete { guid }).unwrap();
        for (g, old) in instances.iter().zip(&original) {
            assert!(contents(&doc, g).texts == old.texts, "child still in {g} after deletion");
        }
        for _ in 0..4 {
            doc.undo().unwrap();
        }
        tried += 1;
    }
    println!("{tried} mains, {resized} copies of another size, {overridden} with overrides");
    assert!(tried > 0);
    assert_same(&layers(&doc), &before, "undo component edits");
}

/// The same symbol in two independent documents must resolve to the same outlines, pictures,
/// properties and nested components, even though every ID in the receiving document is different.
#[test]
#[ignore = "needs a real design in PONTE_TEST_DESIGN"]
fn unused_components_of_a_real_library_render_after_reopening() {
    let path = design();
    let (original, mut source) = FigDocument::open_with_archive(&path).unwrap();
    let mut doc = Document::blank(None, Box::new(SkiaTextMeasurer));
    let mut media = FigArchive::none();
    let mut index = ponte_fig::LibraryIndex::new();
    let count = doc.attach_library(&mut media, &mut index, &path).unwrap();
    let symbols = |fig: &FigDocument| fig.nodes.iter().filter(|n| n.node_type == "SYMBOL")
        .map(|n| n.guid).collect::<Vec<_>>();
    let mains = symbols(&original);
    let mounted = symbols(&doc);
    assert_eq!(count, mains.len());
    assert_eq!(count, mounted.len());
    let mut copies = vec![];
    for (&main, component) in mains.iter().zip(mounted).step_by((count / PICTURES).max(1)) {
        let node = original.get_node(&main).unwrap();
        if !node.visible || node.width.min(node.height) <= 0.0 || node.width.max(node.height) > 2000.0 {
            continue;
        }
        let guid = doc.new_guid();
        let parent = ponte_fig::FIRST_PAGE;
        doc.edit(&Edit::Place { guid, component, parent, index: None, x: 0.0, y: 0.0 }).unwrap();
        copies.push((main, guid));
    }
    assert!(!copies.is_empty());
    let file = std::env::temp_dir().join(format!("ponte-library-{}.ponte", std::process::id()));
    doc.save(&file).unwrap();
    let mut reopened = open(&file);
    fs::remove_file(&file).unwrap();
    assert!(reopened.missing.is_empty());
    assert_same(&layers(&doc), &layers(&reopened.document), "reopen attached components");
    let picture = |fig: &FigDocument, archive: &mut FigArchive, guid| {
        ponte_render::render_node_picture(fig, Some(archive), &mut ImageCache::new(),
            &mut GlyphPathCache::default(), guid, 1.0, 2.0, 0.0).unwrap()
    };
    println!("Comparing {} attached placements from {count} symbols", copies.len());
    for (main, guid) in copies {
        let a = picture(&original, &mut source, main);
        let b = picture(&reopened.document, &mut reopened.archive, guid);
        let share = a.difference(&b);
        assert!(looks_different(share).is_none(), "library symbol {main} differs by {share}");
    }
}
