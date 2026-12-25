//! Opening designs with many copies of components, and with many changes in one copy.

mod common;

use std::time::{Duration, Instant};

use common::design::{write_fig, Change, Node};
use ponte_core::{DesignNode, Guid};
use ponte_fig::FigDocument;

const PAGE: u32 = 2;
const COMPONENT: u32 = 10;
const FIRST_COPY: u32 = 1_000_000;

fn layer(id: u32, parent: u32, kind: &str, size: f32) -> Node {
    let node = Node::new(id, Some(parent), kind).pair("size", size, size);
    node.name("horizontalConstraint", "SCALE").name("verticalConstraint", "SCALE")
}

/// A page with a component of 100 by 100, which holds `layers` texts from id 11 on.
fn component(layers: u32) -> Vec<Node> {
    let mut nodes = vec![Node::new(1, None, "DOCUMENT"), Node::new(PAGE, Some(1), "CANVAS")];
    nodes.push(layer(COMPONENT, PAGE, "SYMBOL", 100.0));
    nodes.extend((1..=layers).map(|i| layer(COMPONENT + i, COMPONENT, "TEXT", 10.0)));
    nodes
}

fn text(path: &[u32]) -> Change {
    Change { path: path.to_vec(), text: Some("New".into()), ..Change::default() }
}

fn sized(path: &[u32], size: f32, place: f32) -> Change {
    Change { path: path.to_vec(), size: Some([size; 2]), place: Some([place; 2]), ..Change::default() }
}

fn open(name: &str, nodes: Vec<Node>) -> (FigDocument, Duration) {
    let path = common::temp_fig_path(name);
    write_fig(&path, nodes);
    // The fastest of a few, so that other work on the machine counts for little.
    let runs = (0..3).map(|_| {
        let start = Instant::now();
        (FigDocument::open(&path).unwrap(), start.elapsed())
    });
    let fastest = runs.min_by_key(|r| r.1).unwrap();
    std::fs::remove_file(&path).ok();
    fastest
}

fn node(doc: &FigDocument, id: u32) -> &DesignNode {
    doc.get_node(&Guid::new(1, id)).unwrap()
}

/// Path, width and x of what is known about the layers in a copy.
fn derived(doc: &FigDocument, id: u32) -> Vec<(Vec<u32>, Option<f32>, Option<f32>)> {
    let entry = |o: &ponte_core::SymbolOverride| {
        (o.guid_path.iter().map(|g| g.local_id).collect(), o.width, o.transform.map(|t| t.m02))
    };
    node(doc, id).derived_symbol_data.iter().map(entry).collect()
}

#[test]
fn copies_of_a_large_component_open_as_fast_as_those_of_a_small_one() {
    let design = |layers: u32| {
        let mut nodes = component(layers);
        nodes.extend((0..3000).map(|i| {
            let copy = layer(FIRST_COPY + i, PAGE, "INSTANCE", 100.0);
            copy.changed_copy_of(COMPONENT, &[text(&[COMPONENT + 7])], &[])
        }));
        nodes
    };
    let (_, small) = open("copies-small", design(20));
    let (_, large) = open("copies-large", design(10_000));
    // It took hundreds of times as long when every copy looked at all layers.
    assert!(large < small * 16, "{large:?} for a large component, {small:?} for a small one");
}

#[test]
fn what_a_copy_inside_changes_is_read_once_for_all_copies_around_it() {
    let design = |changes: u32| {
        let mut nodes = component(changes);
        let inside: Vec<Change> = (1..=changes).map(|i| text(&[COMPONENT + i])).collect();
        nodes.push(layer(5000, PAGE, "SYMBOL", 100.0));
        nodes.push(layer(5001, 5000, "INSTANCE", 100.0).changed_copy_of(COMPONENT, &inside, &[]));
        nodes.extend((0..3000).map(|i| {
            let copy = layer(FIRST_COPY + i, PAGE, "INSTANCE", 100.0);
            copy.changed_copy_of(5000, &[text(&[5001, COMPONENT + 7])], &[])
        }));
        nodes
    };
    let (_, few) = open("inside-few", design(10));
    let (_, many) = open("inside-many", design(4000));
    assert!(many < few * 16, "{many:?} with many changes, {few:?} with few");
}

#[test]
fn one_large_copy_takes_as_long_as_many_small_ones() {
    let design = |layers: u32, copies: u32| {
        let mut nodes = component(layers);
        let copy = |i| layer(FIRST_COPY + i, PAGE, "INSTANCE", 50.0).copy_of(COMPONENT, &[]);
        nodes.extend((0..copies).map(copy));
        nodes
    };
    let (_, many) = open("resized-many", design(190, 100));
    let (doc, one) = open("resized-one", design(19_000, 1));
    assert_eq!(derived(&doc, FIRST_COPY).len(), 19_000);
    assert!(one < many * 14, "{one:?} for one copy, {many:?} for many");
}

#[test]
fn layers_around_a_changed_one_are_found_in_a_copy_of_the_same_size() {
    let mut nodes = component(3);
    nodes.push(layer(20, COMPONENT, "FRAME", 80.0));
    nodes.push(layer(21, 20, "FRAME", 60.0));
    nodes.push(layer(22, 21, "FRAME", 40.0));
    nodes.push(layer(23, 22, "TEXT", 20.0));
    nodes.push(layer(24, 21, "FRAME", 40.0));
    let changes = [sized(&[22], 20.0, 0.0), sized(&[24], 40.0, 0.0), text(&[COMPONENT + 2])];
    let copy = |i, changes: &[Change]| {
        layer(FIRST_COPY + i, PAGE, "INSTANCE", 100.0).changed_copy_of(COMPONENT, changes, &[])
    };
    nodes.extend([copy(0, &changes), copy(1, &changes[1..]), copy(2, &[])]);
    let (doc, _) = open("around", nodes);
    assert_eq!(derived(&doc, FIRST_COPY), [(vec![23], Some(10.0), Some(0.0))]);
    assert_eq!(derived(&doc, FIRST_COPY + 1), []);
    assert_eq!(derived(&doc, FIRST_COPY + 2), []);
}

#[test]
fn what_is_left_out_counts_for_the_limits() {
    // 10,000 frames with something inside, and 500 copies: as much as one design can have.
    let design = |copies: u32| {
        let mut nodes = component(0);
        for i in 0..10_000 {
            nodes.push(layer(100 + 2 * i, COMPONENT, "FRAME", 10.0));
            nodes.push(layer(101 + 2 * i, 100 + 2 * i, "TEXT", 10.0));
        }
        let copy = |i, size| layer(FIRST_COPY + i, PAGE, "INSTANCE", size).copy_of(COMPONENT, &[]);
        nodes.extend((0..copies).map(|i| copy(i, 100.0)));
        nodes.push(copy(copies, 50.0));
        derived(&open("limits", nodes).0, FIRST_COPY + copies).len()
    };
    assert_eq!(design(500), 20_000);
    assert_eq!(design(501), 0);
}

#[test]
fn what_resized_copies_keep_is_limited() {
    // Each layer of a resized copy is kept with its new place, which takes memory.
    let mut nodes = component(2_000);
    nodes.extend((0..600).map(|i| layer(FIRST_COPY + i, PAGE, "INSTANCE", 150.0).copy_of(COMPONENT, &[])));
    let (doc, _) = open("kept", nodes);
    let kept: usize = (0..600).map(|i| derived(&doc, FIRST_COPY + i).len()).sum();
    assert_eq!(kept, 1_000_000);
    // A copy has all of its layers or none.
    assert!((0..600).all(|i| [0, 2_000].contains(&derived(&doc, FIRST_COPY + i).len())));
}
