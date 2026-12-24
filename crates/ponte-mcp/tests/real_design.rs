//! Tries the edits that add, remove and move layers on a real design:
//!
//! ```sh
//! PONTE_TEST_DESIGN=design.fig cargo test --release -p ponte-mcp --test real_design -- --ignored --nocapture
//! ```
//!
//! The design is only read. It prints GUIDs and counts, never names or text.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::time::Instant;

use ponte_core::{Color, Guid};
use ponte_doc::{Document, Edit, LayerKind, NewLayer, Opened};
use ponte_fig::{FigArchive, FigDocument};
use ponte_render::{GlyphPathCache, ImageCache, SkiaTextMeasurer};

const SEQUENCES: u64 = 12;
const EDITS: usize = 40;
const PICTURES: usize = 40;

fn design() -> PathBuf {
    std::env::var_os("PONTE_TEST_DESIGN").expect("PONTE_TEST_DESIGN names a .fig file").into()
}

fn open(path: &std::path::Path) -> Opened {
    Document::open(path, None, Box::new(SkiaTextMeasurer)).unwrap()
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
        match self.below(11) {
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
            _ => Edit::Visible { guid, visible: self.below(2) == 0 },
        }
    }
}

/// The layers on the pages that people see, and those of them that can hold others.
fn on_pages(doc: &Document) -> (Vec<Guid>, Vec<Guid>) {
    let mut layers = Vec::new();
    let mut stack: Vec<Guid> = doc.visible_pages().iter().flat_map(|p| &p.children).copied().collect();
    while let Some(guid) = stack.pop() {
        let Some(node) = doc.get_node(&guid) else { continue };
        layers.push(guid);
        // The inside of components is refused, which other tests cover.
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
    let (mut fig, mut archive) = FigDocument::open_with_archive(design()).unwrap();
    // Many designs only use components of libraries, which cannot be deleted. Under another name,
    // the page that Figma keeps them on is one like any other.
    if let Some(page) = fig.internal_canvas {
        fig.nodes[page].name = "Library".into();
    }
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
