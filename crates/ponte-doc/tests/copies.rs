//! Edits of a component reach its copies, laid out for each copy's own size.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use ponte_core::{
    ComponentPropAssignment, ComponentPropField, ComponentPropRef, ComponentPropVal, CornerRadii, DesignNode, Guid,
    CounterAlign, LayoutConstraint, LayoutDirection, LayoutSettings, PrimaryAlign, SizeSettings, Sizing, SymbolOverride,
    TextStyle,
};
use ponte_doc::{Document, Edit};
use ponte_fig::{apply_override_chain_with_props, ComponentPropMap, InstanceOverrideMap, OverrideChain};
use ponte_layout::{TextMeasurer, TextMetrics};
use LayoutConstraint::{Center, Max, Min, Scale, Stretch};

fn shift(n: u32, x: f32, y: f32) -> Edit {
    Edit::Move { guid: id(n), x, y }
}

fn resize(n: u32, width: f32, height: f32) -> Edit {
    Edit::Resize { guid: id(n), width, height }
}

fn text(n: u32, text: &str) -> Edit {
    Edit::Text { guid: id(n), text: text.into() }
}

fn show(n: u32, visible: bool) -> Edit {
    Edit::Visible { guid: id(n), visible }
}

fn path(path: &[u32]) -> Vec<Guid> {
    path.iter().map(|n| id(*n)).collect()
}

/// What a copy stores for the layer at `layer`.
fn stored(layer: &[u32], [x, y, width, height]: [f32; 4]) -> SymbolOverride {
    let mut transform = DesignNode::empty(id(0), "NONE").transform;
    (transform.m02, transform.m12) = (x, y);
    SymbolOverride {
        guid_path: path(layer),
        transform: Some(transform),
        width: Some(width),
        height: Some(height),
        ..SymbolOverride::default()
    }
}

/// A copy of component `of`, with what it stores for the layers inside.
fn copy(d: &mut Doc, n: u32, of: u32, size: [f32; 2], inside: Vec<SymbolOverride>) {
    let inst = d.add(n, None, "INSTANCE", [0.0, 1000.0 * n as f32, size[0], size[1]]);
    inst.symbol_id = Some(id(of));
    inst.derived_symbol_data = inside;
}

/// Where the layer at `layer` is drawn in copy `n`: position and size. The path names only the
/// copies on the way and the layer itself, as overrides do.
#[track_caller]
fn drawn(doc: &Document, n: u32, layer: &[u32]) -> [f32; 4] {
    let copies: Vec<&DesignNode> =
        [n].iter().chain(&layer[..layer.len() - 1]).map(|c| doc.get_node(&id(*c)).unwrap()).collect();
    let node = doc.get_node(&id(layer[layer.len() - 1])).unwrap();
    let props = ComponentPropMap::new();
    let mut chain = OverrideChain::root(InstanceOverrideMap::from_instance(copies[0]));
    let outer;
    if let Some(inner) = copies.get(1) {
        outer = chain;
        chain = outer.push_nested(inner, 1);
    }
    assert!(copies.len() <= 2, "deeper paths need a longer chain");
    let layer = path(layer);
    let e = apply_override_chain_with_props(node, &layer, &chain, &props);
    [e.transform.m02, e.transform.m12, e.width, e.height]
}

fn entry(doc: &Document, n: u32, layer: &[u32]) -> SymbolOverride {
    let layer = path(layer);
    let inside = &doc.get_node(&id(n)).unwrap().derived_symbol_data;
    inside.iter().find(|o| o.guid_path == layer).cloned().unwrap_or_default()
}

/// Undoing `steps` edits gives back `before` exactly, and redoing them what is there now.
#[track_caller]
fn undoes(doc: &mut Document, steps: usize, before: &str) {
    let after = state(doc);
    for _ in 0..steps {
        doc.undo().unwrap();
    }
    assert_same(&state(doc), before);
    for _ in 0..steps {
        doc.redo().unwrap();
    }
    assert_same(&state(doc), &after);
}

/// Component 1 is 100 x 100, with a layer for each constraint. Copy 10 is twice as wide, 11 twice
/// as high, and 12 has the size of the component.
fn constrained() -> Doc {
    let mut d = Doc::default();
    d.add(1, None, "SYMBOL", [0.0, 0.0, 100.0, 100.0]);
    let layers = [(2, Stretch, 10.0, 80.0), (3, Center, 40.0, 20.0), (4, Max, 70.0, 20.0)];
    for (n, rule, x, size) in layers.into_iter().chain([(5, Scale, 10.0, 20.0), (6, Min, 10.0, 20.0)]) {
        let node = d.add(n, Some(1), "ELLIPSE", [x, x, size, size]);
        (node.layout_child.horizontal, node.layout_child.vertical) = (rule, rule);
    }
    let after = [(2, 10.0, 180.0), (3, 90.0, 20.0), (4, 170.0, 20.0), (5, 20.0, 40.0)];
    let before = |n: u32| [(2, 10.0, 80.0), (3, 40.0, 20.0), (4, 70.0, 20.0), (5, 10.0, 20.0)][n as usize - 2];
    let wide = after.map(|(n, x, w)| stored(&[n], [x, before(n).1, w, before(n).2]));
    let high = after.map(|(n, y, h)| stored(&[n], [before(n).1, y, before(n).2, h]));
    copy(&mut d, 10, 1, [200.0, 100.0], wide.to_vec());
    copy(&mut d, 11, 1, [100.0, 200.0], high.to_vec());
    copy(&mut d, 12, 1, [100.0, 100.0], vec![stored(&[2], [10.0, 10.0, 80.0, 80.0])]);
    d
}

#[test]
fn a_moved_layer_keeps_to_its_constraints_in_resized_copies() {
    let mut doc = constrained().open();
    let before = state(&doc);
    for n in 2..=6 {
        let [x, y, ..] = rect(&doc, n);
        doc.edit(&shift(n, x + 5.0, y + 3.0)).unwrap();
    }
    assert_rect(drawn(&doc, 10, &[2]), [15.0, 13.0, 180.0, 80.0]);
    assert_rect(drawn(&doc, 10, &[3]), [95.0, 43.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 10, &[4]), [175.0, 73.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 10, &[5]), [30.0, 13.0, 40.0, 20.0]);
    assert_rect(drawn(&doc, 10, &[6]), [15.0, 13.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 11, &[2]), [15.0, 13.0, 80.0, 180.0]);
    assert_rect(drawn(&doc, 11, &[3]), [45.0, 93.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 11, &[4]), [75.0, 173.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 11, &[5]), [15.0, 26.0, 20.0, 40.0]);
    undoes(&mut doc, 5, &before);
}

#[test]
fn a_resized_layer_keeps_to_its_constraints_in_resized_copies() {
    let mut doc = constrained().open();
    let before = state(&doc);
    doc.edit(&resize(2, 60.0, 70.0)).unwrap();
    for n in 3..=6 {
        doc.edit(&resize(n, 10.0, 20.0)).unwrap();
    }
    assert_rect(drawn(&doc, 10, &[2]), [10.0, 10.0, 160.0, 70.0]);
    assert_rect(drawn(&doc, 10, &[3]), [90.0, 40.0, 10.0, 20.0]);
    assert_rect(drawn(&doc, 10, &[4]), [170.0, 70.0, 10.0, 20.0]);
    assert_rect(drawn(&doc, 10, &[5]), [20.0, 10.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 11, &[2]), [10.0, 10.0, 60.0, 170.0]);
    // The copy with the component's size shows the component.
    assert_rect(drawn(&doc, 12, &[2]), [10.0, 10.0, 60.0, 70.0]);
    assert_eq!((entry(&doc, 12, &[2]).width, entry(&doc, 12, &[2]).height), (None, None));
    undoes(&mut doc, 5, &before);
}

#[test]
fn a_copy_keeps_a_size_of_its_own_that_its_component_comes_to_have() {
    // Copy 10 has another size in the `.fig`, and copy 12 gets one here.
    let mut doc = constrained().open();
    doc.edit(&resize(12, 200.0, 100.0)).unwrap();
    let before = state(&doc);
    doc.edit(&resize(1, 200.0, 100.0)).unwrap();
    let met = state(&doc);
    assert!([10, 12].iter().all(|n| !doc.changed_layers(1).contains(&id(*n))));
    doc.edit(&resize(1, 150.0, 100.0)).unwrap();
    let widths = |doc: &Document| [10, 12].map(|n| rect(doc, n)[2]);
    assert_eq!(widths(&doc), [200.0; 2]);
    doc.undo();
    assert_same(&state(&doc), &met);
    // It is remembered through undo and redo too.
    doc.undo();
    assert_same(&state(&doc), &before);
    for _ in 0..2 {
        doc.redo();
    }
    doc.edit(&resize(1, 200.0, 100.0)).unwrap();
    doc.edit(&resize(1, 120.0, 100.0)).unwrap();
    assert_eq!(widths(&doc), [200.0; 2]);
    // One that is given the size of its component by hand follows it again.
    doc.edit(&resize(12, 120.0, 100.0)).unwrap();
    doc.edit(&resize(1, 130.0, 100.0)).unwrap();
    assert_eq!(widths(&doc), [200.0, 130.0]);
    // So does one that had only one side in common with its component before.
    doc.edit(&resize(1, 200.0, 130.0)).unwrap();
    doc.edit(&resize(10, 200.0, 130.0)).unwrap();
    doc.edit(&resize(1, 150.0, 150.0)).unwrap();
    assert_eq!(widths(&doc), [150.0; 2]);
    // Both sides can come to be the same at once.
    doc.edit(&resize(12, 170.0, 170.0)).unwrap();
    doc.edit(&resize(1, 170.0, 170.0)).unwrap();
    doc.edit(&resize(1, 150.0, 150.0)).unwrap();
    assert_eq!(widths(&doc), [150.0, 170.0]);
}

/// Component 30 holds two copies of component 1, and 32 has a text of its own. An edit of text 3 makes
/// 30 wider for copy 31 first, and once more for 32.
#[test]
fn a_component_that_is_resized_twice_in_one_edit_leaves_sizes_of_their_own_alone() {
    let mut d = Doc::default();
    d.add(1, None, "SYMBOL", [0.0, 0.0, 40.0, 20.0]).auto_layout = Some(hug(row(0.0, 0.0)));
    d.text(2, 1, "aa", "WIDTH_AND_HEIGHT", [0.0, 0.0, 20.0, 20.0]);
    d.text(3, 1, "bb", "WIDTH_AND_HEIGHT", [20.0, 0.0, 20.0, 20.0]);
    d.add(30, None, "SYMBOL", [0.0, 100.0, 100.0, 20.0]).auto_layout = Some(hug(row(0.0, 0.0)));
    let own = SymbolOverride { guid_path: path(&[2]), text: Some("aaaa".into()), ..Default::default() };
    copy(&mut d, 31, 1, [40.0, 20.0], Vec::new());
    copy(&mut d, 32, 1, [60.0, 20.0], vec![stored(&[2], [0.0, 0.0, 40.0, 20.0]), stored(&[3], [40.0, 0.0, 20.0, 20.0])]);
    d.at(32).symbol_overrides = vec![own];
    for (n, x) in [(31, 0.0), (32, 40.0)] {
        d.at(n).parent = Some(id(30));
        (d.at(n).transform.m02, d.at(n).transform.m12) = (x, 0.0);
        d.at(30).children.push(id(n));
    }
    // Copy 40 gets the size that 30 comes to have, 41 the one in between, and 42 follows.
    for n in 40..43 {
        copy(&mut d, n, 30, [100.0, 20.0], Vec::new());
    }
    let mut doc = d.open();
    doc.edit(&resize(40, 140.0, 20.0)).unwrap();
    doc.edit(&resize(41, 120.0, 20.0)).unwrap();
    let before = state(&doc);
    let widths = |doc: &Document| [30, 40, 41, 42].map(|n| rect(doc, n)[2]);
    for (letters, width) in [("bbbb", 140.0), ("bb", 100.0), ("bbb", 120.0), ("bbbb", 140.0), ("bb", 100.0)] {
        doc.edit(&text(3, letters)).unwrap();
        assert_eq!(widths(&doc), [width, 140.0, 120.0, width], "{letters}");
    }
    undoes(&mut doc, 5, &before);
}

/// Component 30 holds copies of 5 and 6, which each hold one of component 1. So text 3 makes 30 wider
/// for copy 31 and for copy 32.
#[test]
fn a_copy_follows_a_component_that_grows_for_two_copies_inside_it() {
    let mut d = Doc::default();
    d.add(1, None, "SYMBOL", [0.0, 0.0, 30.0, 20.0]).auto_layout = Some(hug(row(0.0, 0.0)));
    d.text(3, 1, "bbb", "WIDTH_AND_HEIGHT", [0.0, 0.0, 30.0, 20.0]);
    for (n, width) in [(5, 30.0), (6, 30.0), (30, 60.0)] {
        d.add(n, None, "SYMBOL", [0.0, 100.0 * n as f32, width, 20.0]).auto_layout = Some(hug(row(0.0, 0.0)));
    }
    for (n, of, into, x) in [(15, 1, 5, 0.0), (16, 1, 6, 0.0), (31, 5, 30, 0.0), (32, 6, 30, 30.0)] {
        copy(&mut d, n, of, [30.0, 20.0], Vec::new());
        d.at(n).parent = Some(id(into));
        (d.at(n).transform.m02, d.at(n).transform.m12) = (x, 0.0);
        d.at(into).children.push(id(n));
    }
    copy(&mut d, 40, 30, [60.0, 20.0], Vec::new());
    copy(&mut d, 41, 30, [60.0, 20.0], Vec::new());
    let mut doc = d.open();
    // Copy 40 has a fixed width from now on, which is that of its component again.
    doc.edit(&resize(40, 90.0, 20.0)).unwrap();
    doc.edit(&resize(40, 60.0, 20.0)).unwrap();
    let before = state(&doc);
    for (letters, width) in [("bbbbb", 100.0), ("b", 20.0), ("bb", 40.0)] {
        doc.edit(&text(3, letters)).unwrap();
        assert_eq!([30, 40, 41].map(|n| rect(&doc, n)[2]), [width; 3], "{letters}");
    }
    undoes(&mut doc, 3, &before);
}

/// Component 1 is the text 9. 2 holds copies 21 and 22 of it, 3 a copy of 1 and one of 2, 4 a copy of 3,
/// and 50 is a copy of 4. Three of the copies have a text of their own in a copy inside.
#[test]
fn a_copy_gets_the_size_of_its_content_again_after_it_got_another_one() {
    let mut d = Doc::default();
    for (n, width) in [(1, 20.0), (2, 40.0), (3, 70.0), (4, 60.0)] {
        d.add(n, None, "SYMBOL", [0.0, 100.0 * n as f32, width, 20.0]).auto_layout = Some(hug(row(0.0, 0.0)));
    }
    d.text(9, 1, "aa", "WIDTH_AND_HEIGHT", [0.0, 0.0, 20.0, 20.0]);
    let at = |layer: &[u32], x: f32, width: f32| stored(layer, [x, 0.0, width, 20.0]);
    let inside_32 = vec![at(&[21], 0.0, 30.0), at(&[21, 9], 0.0, 30.0), at(&[22], 30.0, 20.0)];
    let inside_41 =
        vec![at(&[32], 20.0, 40.0), at(&[32, 21], 0.0, 20.0), at(&[32, 21, 9], 0.0, 20.0), at(&[32, 22], 20.0, 20.0)];
    let inside_50 =
        vec![at(&[41], 0.0, 90.0), at(&[41, 31], 0.0, 50.0), at(&[41, 31, 9], 0.0, 50.0), at(&[41, 32], 50.0, 40.0)];
    for (n, of, into, x, width, inside) in [
        (21, 1, 2, 0.0, 20.0, vec![]),
        (22, 1, 2, 20.0, 20.0, vec![]),
        (31, 1, 3, 0.0, 20.0, vec![]),
        (32, 2, 3, 20.0, 50.0, inside_32),
        (41, 3, 4, 0.0, 60.0, inside_41),
    ] {
        copy(&mut d, n, of, [width, 20.0], inside);
        d.at(n).parent = Some(id(into));
        (d.at(n).transform.m02, d.at(n).transform.m12) = (x, 0.0);
        d.at(into).children.push(id(n));
    }
    copy(&mut d, 50, 4, [90.0, 20.0], inside_50);
    for (n, layer, letters) in [(32, vec![21, 9], "bbb"), (41, vec![32, 21, 9], "cc"), (50, vec![41, 31, 9], "ddddd")] {
        d.at(n).symbol_overrides =
            vec![SymbolOverride { guid_path: path(&layer), text: Some(letters.into()), ..Default::default() }];
    }
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&text(9, "aaa")).unwrap();
    assert_eq!([1, 2, 3, 4].map(|n| rect(&doc, n)[2]), [30.0, 60.0, 90.0, 80.0]);
    assert_eq!([32, 41, 50].map(|n| rect(&doc, n)[2]), [60.0, 80.0, 100.0]);
    undoes(&mut doc, 1, &before);
}

/// The time that an edit of the text 3 in component 1 takes, with `count` copies of it that hug a text of
/// their own. They are on the page, or each in another component.
fn time_of_an_edit(count: u32, in_components: bool) -> Duration {
    let mut d = Doc::default();
    d.add(1, None, "SYMBOL", [0.0, 0.0, 40.0, 20.0]).auto_layout = Some(hug(row(0.0, 0.0)));
    d.text(2, 1, "aa", "WIDTH_AND_HEIGHT", [0.0, 0.0, 20.0, 20.0]);
    d.text(3, 1, "bb", "WIDTH_AND_HEIGHT", [20.0, 0.0, 20.0, 20.0]);
    for n in 10_000..10_000 + count {
        let inside = vec![stored(&[2], [0.0, 0.0, 40.0, 20.0]), stored(&[3], [40.0, 0.0, 20.0, 20.0])];
        copy(&mut d, n, 1, [60.0, 20.0], inside);
        d.at(n).symbol_overrides =
            vec![SymbolOverride { guid_path: path(&[2]), text: Some("cccc".into()), ..Default::default() }];
        if in_components {
            let around = n + 10_000;
            d.add(around, None, "SYMBOL", [0.0, 0.0, 60.0, 20.0]).auto_layout = Some(hug(row(0.0, 0.0)));
            d.at(around).children.push(id(n));
            d.at(n).parent = Some(id(around));
        }
    }
    let mut doc = d.open();
    // The fastest of a few, so that other work on the machine counts for little.
    let times = ["bbb", "bbbb", "bbbbb"].map(|letters| {
        let start = Instant::now();
        doc.edit(&text(3, letters)).unwrap();
        start.elapsed()
    });
    let last = 10_000 + count - 1;
    assert_eq!(rect(&doc, if in_components { last + 10_000 } else { last })[2], 90.0);
    times.into_iter().min().unwrap()
}

#[test]
fn an_edit_takes_about_as_much_longer_as_there_are_more_copies() {
    for in_components in [false, true] {
        let [few, many] = [100, 1600].map(|count| time_of_an_edit(count, in_components));
        // It took about a hundred times as long when every resized copy looked at all others.
        assert!(many < few * 48, "{many:?} for 1600 copies, {few:?} for 100, in components: {in_components}");
    }
}

/// Not something that Figma makes, but a file can hold it.
#[test]
fn a_component_that_contains_a_copy_of_itself_is_edited_in_the_end() {
    let mut d = Doc::default();
    d.add(1, None, "SYMBOL", [0.0, 0.0, 50.0, 20.0]).auto_layout = Some(hug(row(0.0, 0.0)));
    d.text(2, 1, "a", "WIDTH_AND_HEIGHT", [0.0, 0.0, 10.0, 20.0]);
    copy(&mut d, 3, 1, [50.0, 20.0], Vec::new());
    d.at(3).parent = Some(id(1));
    (d.at(3).transform.m02, d.at(3).transform.m12) = (10.0, 0.0);
    d.at(1).children.push(id(3));
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&text(2, "aaa")).unwrap();
    assert_eq!(rect(&doc, 2)[2], 30.0);
    assert!(rect(&doc, 1)[2].is_finite());
    undoes(&mut doc, 1, &before);
}

#[test]
fn a_side_that_the_content_or_the_parent_decides_is_no_size_of_its_own() {
    // Copy 11 is as wide as the card, and higher only because of its own text.
    let mut d = card();
    let long = "one two three four five";
    let own = SymbolOverride { guid_path: path(&[2]), text: Some(long.into()), ..Default::default() };
    copy(&mut d, 11, 1, [200.0, 60.0], vec![stored(&[2], [10.0, 10.0, 180.0, 40.0])]);
    d.at(11).symbol_overrides = vec![own];
    let own_text = Doc { nodes: d.nodes.clone() };
    let mut doc = d.open();
    doc.edit(&text(2, long)).unwrap();
    assert_eq!(rect(&doc, 1)[2..], [200.0, 60.0]);
    doc.edit(&resize(1, 260.0, 60.0)).unwrap();
    assert_eq!((rect(&doc, 11)[2], rect(&doc, 10)[2]), (260.0, 100.0));
    // Its width is its own once it is resized, also when the height of the card is no longer its content's.
    let mut doc = own_text.open();
    for (n, width, height) in [(11, 150.0, 60.0), (1, 150.0, 40.0), (1, 150.0, 60.0), (1, 170.0, 60.0)] {
        doc.edit(&resize(n, width, height)).unwrap();
    }
    assert_eq!(rect(&doc, 11)[2], 150.0);

    // Copy 13 fills the width of column 20.
    let mut d = constrained();
    d.add(20, None, "FRAME", [500.0, 0.0, 150.0, 300.0]).auto_layout = Some(column(0.0, 0.0));
    copy(&mut d, 13, 1, [150.0, 100.0], Vec::new());
    d.at(13).parent = Some(id(20));
    d.at(13).transform.m12 = 0.0;
    d.at(13).layout_child.align_self = Some("STRETCH".into());
    d.at(20).children.push(id(13));
    let mut doc = d.open();
    doc.edit(&resize(1, 150.0, 100.0)).unwrap();
    doc.edit(&resize(1, 120.0, 130.0)).unwrap();
    assert_eq!(rect(&doc, 13)[2..], [150.0, 130.0]);
}

#[test]
fn a_component_that_grows_leaves_copies_of_another_size_alone() {
    let mut d = constrained();
    // As wide as in the component, so the file need not say it.
    d.at(11).derived_symbol_data[0].width = None;
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&resize(1, 150.0, 100.0)).unwrap();
    // The copy keeps its size. What the component changed around its layers does not show in it.
    assert_rect(rect(&doc, 10), [0.0, 10_000.0, 200.0, 100.0]);
    assert_rect(rect(&doc, 12), [0.0, 12_000.0, 150.0, 100.0]);
    for (n, x, w) in [(2, 10.0, 180.0), (3, 90.0, 20.0), (4, 170.0, 20.0), (5, 20.0, 40.0), (6, 10.0, 20.0)] {
        let [x2, _, w2, _] = drawn(&doc, 10, &[n]);
        assert!((x2 - x).abs() < 0.05 && (w2 - w).abs() < 0.05, "layer {n}: {x2} {w2}");
    }
    assert_rect(drawn(&doc, 11, &[2]), [10.0, 10.0, 80.0, 180.0]);
    assert_rect(drawn(&doc, 11, &[4]), [70.0, 170.0, 20.0, 20.0]);
    undoes(&mut doc, 1, &before);
}

#[test]
fn a_layer_without_stored_values_gets_them_when_it_needs_them() {
    let mut d = constrained();
    // At the left edge and empty, so its scaled place and size are the component's own.
    let dot = d.add(7, Some(1), "ELLIPSE", [0.0, 0.0, 0.0, 10.0]);
    dot.layout_child.horizontal = Scale;
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&resize(7, 10.0, 10.0)).unwrap();
    doc.edit(&shift(7, 5.0, 0.0)).unwrap();
    assert_rect(drawn(&doc, 10, &[7]), [10.0, 0.0, 20.0, 10.0]);
    undoes(&mut doc, 2, &before);
}

#[test]
fn sizes_that_the_design_set_for_the_copy_stay() {
    let mut d = constrained();
    let own = [90.0, 40.0, 70.0, 30.0];
    d.at(10).derived_symbol_data[1] = stored(&[3], own);
    d.at(10).symbol_overrides = vec![SymbolOverride { transform: None, ..stored(&[3], own) }];
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&resize(3, 50.0, 20.0)).unwrap();
    assert_rect(drawn(&doc, 10, &[3]), own);
    doc.edit(&shift(3, 44.0, 46.0)).unwrap();
    assert_rect(drawn(&doc, 10, &[3]), [94.0, 46.0, 70.0, 30.0]);
    undoes(&mut doc, 2, &before);
}

#[test]
fn a_position_that_the_design_set_for_the_copy_stays() {
    let mut d = constrained();
    let own = SymbolOverride { width: None, height: None, ..stored(&[3], [7.0, 8.0, 0.0, 0.0]) };
    d.at(10).symbol_overrides = vec![own];
    let mut doc = d.open();
    doc.edit(&shift(3, 50.0, 40.0)).unwrap();
    doc.edit(&resize(3, 30.0, 20.0)).unwrap();
    assert_rect(drawn(&doc, 10, &[3]), [7.0, 8.0, 30.0, 20.0]);
}

#[test]
fn scaled_copies_show_edits_at_their_scale() {
    let mut d = Doc::default();
    d.add(1, None, "SYMBOL", [0.0, 0.0, 100.0, 100.0]);
    d.add(2, Some(1), "ELLIPSE", [40.0, 40.0, 20.0, 20.0]);
    copy(&mut d, 10, 1, [50.0, 50.0], vec![stored(&[2], [20.0, 20.0, 10.0, 10.0])]);
    d.at(10).instance_scale = Some(0.5);
    let mut doc = d.open();
    doc.edit(&shift(2, 60.0, 40.0)).unwrap();
    doc.edit(&resize(2, 40.0, 20.0)).unwrap();
    assert_rect(drawn(&doc, 10, &[2]), [30.0, 20.0, 20.0, 10.0]);
}

/// Component 1 is a centered row of icon 2 and label 3. Copy 10 is wider.
fn centered_row() -> Doc {
    let mut d = Doc::default();
    let mut al = row(10.0, 0.0);
    al.primary_align = Some("CENTER".into());
    d.add(1, None, "SYMBOL", [0.0, 0.0, 100.0, 20.0]).auto_layout = Some(al);
    d.add(2, Some(1), "RECTANGLE", [10.0, 0.0, 20.0, 20.0]);
    d.text(3, 1, "Hello", "WIDTH_AND_HEIGHT", [40.0, 0.0, 50.0, 20.0]).derived_glyphs = vec![glyph(0.0)];
    let mut label = stored(&[3], [90.0, 0.0, 50.0, 20.0]);
    label.derived_glyphs = Some(vec![glyph(0.0)]);
    copy(&mut d, 10, 1, [200.0, 20.0], vec![stored(&[2], [60.0, 0.0, 20.0, 20.0]), label]);
    d
}

#[test]
fn text_edits_reflow_an_auto_layout_copy_of_another_size() {
    let mut doc = centered_row().open();
    let before = state(&doc);
    doc.edit(&text(3, "Hi")).unwrap();
    assert_rect(drawn(&doc, 10, &[2]), [75.0, 0.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 10, &[3]), [105.0, 0.0, 20.0, 20.0]);
    let glyphs = entry(&doc, 10, &[3]).derived_glyphs;
    assert!(glyphs.is_none_or(|g| g.is_empty()), "the old text must not be drawn");
    undoes(&mut doc, 1, &before);
}

#[test]
fn hidden_and_shown_layers_make_room_in_a_copy_of_another_size() {
    let mut doc = centered_row().open();
    let before = state(&doc);
    doc.edit(&show(2, false)).unwrap();
    assert_rect(drawn(&doc, 10, &[3]), [75.0, 0.0, 50.0, 20.0]);
    doc.edit(&show(2, true)).unwrap();
    assert_same(&state(&doc), &before);
    doc.edit(&Edit::Reorder { guid: id(2), index: 1 }).unwrap();
    assert_rect(drawn(&doc, 10, &[3]), [60.0, 0.0, 50.0, 20.0]);
    assert_rect(drawn(&doc, 10, &[2]), [120.0, 0.0, 20.0, 20.0]);
    doc.edit(&Edit::Spacing { guid: id(1), spacing: 30.0 }).unwrap();
    assert_rect(drawn(&doc, 10, &[3]), [50.0, 0.0, 50.0, 20.0]);
    undoes(&mut doc, 4, &before);
}

/// Component 1 is a row of 2 and 3, 10 apart. Copy 10 stores the same settings, 11 has a spacing of
/// its own, and 12 is wider and stores the same settings, but hugs its height.
fn rows_with_settings() -> Doc {
    let mut d = Doc::default();
    d.add(1, None, "SYMBOL", [0.0, 0.0, 100.0, 20.0]).auto_layout = Some(row(10.0, 0.0));
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
    d.add(3, Some(1), "RECTANGLE", [30.0, 0.0, 20.0, 20.0]);
    copy(&mut d, 10, 1, [100.0, 20.0], Vec::new());
    copy(&mut d, 11, 1, [100.0, 20.0], vec![stored(&[3], [25.0, 0.0, 20.0, 20.0])]);
    copy(&mut d, 12, 1, [200.0, 20.0], Vec::new());
    d.at(10).auto_layout = Some(row(10.0, 0.0));
    d.at(11).auto_layout = Some(row(5.0, 0.0));
    let mut hugs = row(10.0, 0.0);
    hugs.counter_sizing = Some("RESIZE_TO_FIT".into());
    d.at(12).auto_layout = Some(hugs);
    d
}

#[test]
fn a_copy_with_stored_settings_follows_those_that_it_does_not_change() {
    let mut doc = rows_with_settings().open();
    let before = state(&doc);
    doc.edit(&Edit::Spacing { guid: id(1), spacing: 40.0 }).unwrap();
    assert_rect(drawn(&doc, 10, &[3]), [60.0, 0.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 11, &[3]), [25.0, 0.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 12, &[3]), [60.0, 0.0, 20.0, 20.0]);
    doc.edit(&Edit::Padding { guid: id(1), padding: [3.0, 0.0, 1.0, 4.0] }).unwrap();
    assert_rect(drawn(&doc, 10, &[3]), [64.0, 3.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 11, &[3]), [29.0, 3.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 12, &[3]), [64.0, 3.0, 20.0, 20.0]);
    // Only the one that says so hugs its content.
    let height = |n| rect(&doc, n)[3];
    assert_eq!([10, 11, 12].map(height), [20.0, 20.0, 24.0]);
    // They are laid out in the same way when their own size changes.
    doc.edit(&resize(10, 150.0, 20.0)).unwrap();
    doc.edit(&resize(11, 150.0, 20.0)).unwrap();
    assert_rect(drawn(&doc, 10, &[3]), [64.0, 3.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 11, &[3]), [29.0, 3.0, 20.0, 20.0]);
    undoes(&mut doc, 4, &before);
}

#[test]
fn a_copy_with_stored_settings_follows_inside_other_copies() {
    let mut d = rows_with_settings();
    d.add(30, None, "SYMBOL", [0.0, 0.0, 120.0, 20.0]);
    for (n, spacing) in [(31, 10.0), (32, 5.0)] {
        let x = if n == 31 { 30.0 } else { 25.0 };
        copy(&mut d, n, 1, [100.0, 20.0], vec![stored(&[3], [x, 0.0, 20.0, 20.0])]);
        let inner = d.at(n);
        inner.auto_layout = Some(row(spacing, 0.0));
        inner.parent = Some(id(30));
        inner.transform.m12 = 0.0;
        inner.layout_child.horizontal = Stretch;
        d.at(30).children.push(id(n));
    }
    let inside = |x| {
        let wide = |n: u32| stored(&[n], [0.0, 0.0, 180.0, 20.0]);
        vec![wide(31), wide(32), stored(&[31, 3], [x, 0.0, 20.0, 20.0]), stored(&[32, 3], [25.0, 0.0, 20.0, 20.0])]
    };
    copy(&mut d, 40, 30, [200.0, 20.0], inside(30.0));
    copy(&mut d, 41, 30, [120.0, 20.0], Vec::new());
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&Edit::Spacing { guid: id(1), spacing: 40.0 }).unwrap();
    for n in [40, 41] {
        assert_rect(drawn(&doc, n, &[31, 3]), [60.0, 0.0, 20.0, 20.0]);
        assert_rect(drawn(&doc, n, &[32, 3]), [25.0, 0.0, 20.0, 20.0]);
    }
    doc.edit(&resize(40, 300.0, 20.0)).unwrap();
    doc.edit(&resize(41, 300.0, 20.0)).unwrap();
    for n in [40, 41] {
        assert_rect(drawn(&doc, n, &[31, 3]), [60.0, 0.0, 20.0, 20.0]);
        assert_rect(drawn(&doc, n, &[32, 3]), [25.0, 0.0, 20.0, 20.0]);
    }
    undoes(&mut doc, 3, &before);
}

#[test]
fn a_copy_that_was_resized_inside_a_component_still_follows() {
    let mut d = Doc::default();
    d.add(1, None, "SYMBOL", [0.0, 0.0, 50.0, 20.0]).auto_layout = Some(hug(row(10.0, 0.0)));
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
    d.add(3, Some(1), "RECTANGLE", [30.0, 0.0, 20.0, 20.0]);
    d.add(30, None, "SYMBOL", [0.0, 0.0, 300.0, 20.0]);
    // One stores the settings of its component, and one does not.
    for (n, own) in [(31, None), (32, Some(hug(row(10.0, 0.0))))] {
        copy(&mut d, n, 1, [50.0, 20.0], Vec::new());
        let inner = d.at(n);
        inner.auto_layout = own;
        inner.parent = Some(id(30));
        inner.transform.m12 = 0.0;
        inner.layout_child.horizontal = Stretch;
        d.at(30).children.push(id(n));
    }
    // They only stretch with it once they no longer hug their content.
    copy(&mut d, 40, 30, [400.0, 20.0], Vec::new());
    let mut doc = d.open();
    let before = state(&doc);
    let spacing = |doc: &mut Document, spacing: f32| doc.edit(&Edit::Spacing { guid: id(1), spacing }).unwrap();
    spacing(&mut doc, 20.0);
    // The document notes on them that they have a fixed size, with all other settings.
    doc.edit(&resize(31, 120.0, 20.0)).unwrap();
    doc.edit(&resize(32, 120.0, 20.0)).unwrap();
    for between in [40.0, 10.0, 25.0] {
        spacing(&mut doc, between);
        for n in [31, 32] {
            assert_rect(drawn(&doc, 40, &[n, 3]), [20.0 + between, 0.0, 20.0, 20.0]);
            assert_rect(drawn(&doc, n, &[3]), [20.0 + between, 0.0, 20.0, 20.0]);
            assert_eq!(rect(&doc, n)[2], 120.0);
            assert_eq!(drawn(&doc, 40, &[n])[2], 220.0);
        }
    }
    doc.edit(&Edit::Padding { guid: id(1), padding: [0.0, 0.0, 0.0, 7.0] }).unwrap();
    for n in [31, 32] {
        assert_rect(drawn(&doc, 40, &[n, 3]), [52.0, 0.0, 20.0, 20.0]);
    }
    undoes(&mut doc, 7, &before);
}

#[test]
fn own_text_stays_and_its_surroundings_follow() {
    let mut d = centered_row();
    let inside = &mut d.at(10).derived_symbol_data;
    inside[0] = stored(&[2], [75.0, 0.0, 20.0, 20.0]);
    inside[1] = SymbolOverride { derived_glyphs: Some(vec![glyph(3.0)]), ..stored(&[3], [105.0, 0.0, 20.0, 20.0]) };
    let own = SymbolOverride { guid_path: path(&[3]), text: Some("Hi".into()), ..SymbolOverride::default() };
    d.at(10).symbol_overrides = vec![own];
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&text(3, "Hello world")).unwrap();
    assert_rect(drawn(&doc, 10, &[2]), [75.0, 0.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 10, &[3]), [105.0, 0.0, 20.0, 20.0]);
    doc.edit(&resize(2, 40.0, 20.0)).unwrap();
    assert_rect(drawn(&doc, 10, &[2]), [65.0, 0.0, 40.0, 20.0]);
    assert_rect(drawn(&doc, 10, &[3]), [115.0, 0.0, 20.0, 20.0]);
    assert_eq!(entry(&doc, 10, &[3]).derived_glyphs, Some(vec![glyph(3.0)]));
    undoes(&mut doc, 2, &before);
}

/// Component 1 is a card that hugs the height of text 2, which fills its width. Copy 10 is
/// narrower, so that its text has two lines, and is above layer 21 in column 20.
fn card() -> Doc {
    let mut d = Doc::default();
    let mut al = hug(column(0.0, 10.0));
    al.counter_sizing = Some("FIXED".into());
    d.add(1, None, "SYMBOL", [0.0, 0.0, 200.0, 40.0]).auto_layout = Some(al);
    let label = d.text(2, 1, "one two three", "HEIGHT", [10.0, 10.0, 180.0, 20.0]);
    label.layout_child.align_self = Some("STRETCH".into());
    d.add(20, None, "FRAME", [500.0, 0.0, 100.0, 80.0]).auto_layout = Some(hug(column(0.0, 0.0)));
    copy(&mut d, 10, 1, [100.0, 60.0], vec![stored(&[2], [10.0, 10.0, 80.0, 40.0])]);
    d.at(10).parent = Some(id(20));
    d.at(10).transform.m12 = 0.0;
    d.at(20).children.push(id(10));
    d.add(21, Some(20), "RECTANGLE", [0.0, 60.0, 100.0, 20.0]);
    d
}

#[test]
fn a_copy_that_hugs_grows_with_its_own_content() {
    let mut doc = card().open();
    let before = state(&doc);
    // Still one line in the component, and three in the copy.
    doc.edit(&text(2, "one two three four")).unwrap();
    assert_rect(rect(&doc, 1), [0.0, 0.0, 200.0, 40.0]);
    assert_rect(drawn(&doc, 10, &[2]), [10.0, 10.0, 80.0, 60.0]);
    assert_rect(rect(&doc, 10), [0.0, 0.0, 100.0, 80.0]);
    assert_rect(rect(&doc, 21), [0.0, 80.0, 100.0, 20.0]);
    assert_rect(rect(&doc, 20), [500.0, 0.0, 100.0, 100.0]);
    undoes(&mut doc, 1, &before);
}

fn padding(n: u32, padding: [f32; 4]) -> Edit {
    Edit::Padding { guid: id(n), padding }
}

/// The component is exactly as in the `.fig` again, so nothing says any more that its copies have edits.
#[test]
fn a_copy_that_hugs_gets_its_size_back_with_its_component() {
    let mut doc = card().open();
    let before = state(&doc);
    let there_and_back = [
        (padding(1, [15.0; 4]), padding(1, [10.0; 4]), 70.0),
        (text(2, "one two three four"), text(2, "one two three"), 80.0),
        (show(2, false), show(2, true), 20.0),
    ];
    for (there, back, height) in &there_and_back {
        doc.edit(there).unwrap();
        assert_rect(rect(&doc, 10), [0.0, 0.0, 100.0, *height]);
        let changed = state(&doc);
        doc.edit(back).unwrap();
        assert_same(&state(&doc), &before);
        undoes(&mut doc, 1, &changed);
    }

    // The same in a drag that ends where it began, and with a copy that got wider meanwhile.
    for value in [12.0, 15.0, 10.0] {
        doc.edit_live(&padding(1, [value; 4])).unwrap();
    }
    doc.end_gesture();
    assert_same(&state(&doc), &before);
    doc.edit(&padding(1, [15.0; 4])).unwrap();
    doc.edit(&resize(10, 200.0, 70.0)).unwrap();
    doc.edit(&padding(1, [10.0; 4])).unwrap();
    assert_rect(rect(&doc, 10), [0.0, 0.0, 200.0, 40.0]);
    assert_rect(rect(&doc, 21), [0.0, 40.0, 100.0, 20.0]);
}

/// Neither the size that Figma gave copy 10, which is not quite what Ponte measures, nor the one that
/// copy 11 has here.
#[test]
fn an_edit_that_takes_no_room_leaves_the_size_of_a_copy_that_hugs() {
    let mut d = card();
    d.at(10).height = 59.0;
    d.at(10).derived_symbol_data = vec![stored(&[2], [10.0, 10.0, 80.0, 39.0])];
    copy(&mut d, 11, 1, [200.0, 40.0], Vec::new());
    let mut doc = d.open();
    doc.edit(&resize(11, 90.0, 40.0)).unwrap();
    let before = [10, 11, 20, 21].map(|n| rect(&doc, n));
    assert_eq!(before[1][2..], [90.0, 60.0]);
    doc.edit(&Edit::Opacity { guid: id(2), opacity: 0.5 }).unwrap();
    assert_eq!([10, 11, 20, 21].map(|n| rect(&doc, n)), before);
    assert_eq!(doc.changed_layers(1), [id(2)].into());
}

/// Copy 31 of the card is narrower and inside component 30, which hugs it. Copy 40 of 30 is wider.
#[test]
fn a_copy_that_hugs_gets_its_size_back_inside_other_copies() {
    let mut d = card();
    let mut al = hug(column(0.0, 5.0));
    al.counter_sizing = Some("FIXED".into());
    d.add(30, None, "SYMBOL", [0.0, 0.0, 110.0, 70.0]).auto_layout = Some(al);
    copy(&mut d, 31, 1, [100.0, 60.0], vec![stored(&[2], [10.0, 10.0, 80.0, 40.0])]);
    let inner = d.at(31);
    inner.parent = Some(id(30));
    (inner.transform.m02, inner.transform.m12) = (5.0, 5.0);
    d.at(30).children.push(id(31));
    copy(&mut d, 40, 30, [150.0, 70.0], Vec::new());
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&padding(1, [15.0; 4])).unwrap();
    assert_eq!([31, 30, 40].map(|n| rect(&doc, n)[3]), [70.0, 80.0, 80.0]);
    doc.edit(&padding(1, [10.0; 4])).unwrap();
    assert_same(&state(&doc), &before);
    undoes(&mut doc, 2, &before);
}

/// Component 30 holds copy 31 of component 1, which stretches with it. Copy 40 of 30 is wider
/// still, and 41 has the size of 30.
fn nested() -> Doc {
    let mut d = constrained();
    d.add(30, None, "SYMBOL", [0.0, 0.0, 220.0, 120.0]);
    copy(&mut d, 31, 1, [200.0, 100.0], Vec::new());
    let inside = d.at(10).derived_symbol_data.clone();
    let inner = d.at(31);
    inner.parent = Some(id(30));
    (inner.transform.m02, inner.transform.m12) = (10.0, 10.0);
    inner.layout_child.horizontal = Stretch;
    inner.derived_symbol_data = inside.clone();
    d.at(30).children.push(id(31));
    let within = |mut o: SymbolOverride, x: f32, w: f32| {
        o.guid_path.insert(0, id(31));
        o.transform.as_mut().unwrap().m02 = x;
        o.width = Some(w);
        o
    };
    let wider = [(10.0, 280.0), (140.0, 20.0), (270.0, 20.0), (30.0, 60.0)];
    let mut far: Vec<_> = inside.iter().cloned().zip(wider).map(|(o, (x, w))| within(o, x, w)).collect();
    far.push(stored(&[31], [10.0, 10.0, 300.0, 100.0]));
    copy(&mut d, 40, 30, [320.0, 120.0], far);
    let same = inside.iter().map(|o| within(o.clone(), o.transform.unwrap().m02, o.width.unwrap()));
    let same = same.collect();
    copy(&mut d, 41, 30, [220.0, 120.0], same);
    d
}

#[test]
fn copies_inside_copies_follow() {
    let mut doc = nested().open();
    let before = state(&doc);
    doc.edit(&resize(2, 60.0, 80.0)).unwrap();
    doc.edit(&shift(4, 60.0, 70.0)).unwrap();
    doc.edit(&shift(5, 5.0, 10.0)).unwrap();
    for (copy, w, x4, x5) in [(40, 260.0, 260.0, 15.0), (41, 160.0, 160.0, 10.0)] {
        assert_rect(drawn(&doc, copy, &[31, 2]), [10.0, 10.0, w, 80.0]);
        assert_rect(drawn(&doc, copy, &[31, 4]), [x4, 70.0, 20.0, 20.0]);
        assert_eq!(drawn(&doc, copy, &[31, 5])[0], x5);
    }
    // The copy inside the component gets smaller, and with it the ones inside its copies.
    doc.edit(&resize(31, 180.0, 100.0)).unwrap();
    assert_rect(drawn(&doc, 40, &[31]), [10.0, 10.0, 280.0, 100.0]);
    assert_rect(drawn(&doc, 40, &[31, 2]), [10.0, 10.0, 240.0, 80.0]);
    assert_rect(drawn(&doc, 41, &[31, 2]), [10.0, 10.0, 140.0, 80.0]);
    undoes(&mut doc, 4, &before);
}

#[test]
fn outlines_and_glyphs_follow_the_size_in_the_copy() {
    let mut d = constrained();
    d.at(2).fill_geometry = vec![outline(1)];
    d.at(10).derived_symbol_data[0].fill_geometry = Some(vec![outline(1)]);
    let label = d.text(8, 1, "Hi", "NONE", [10.0, 0.0, 80.0, 20.0]);
    label.layout_child.horizontal = Stretch;
    label.text_style.as_mut().unwrap().align_horizontal = Some("CENTER".into());
    label.derived_glyphs = vec![glyph(30.0)];
    let own = SymbolOverride { derived_glyphs: Some(vec![glyph(80.0)]), ..stored(&[8], [10.0, 0.0, 180.0, 20.0]) };
    d.at(10).derived_symbol_data.push(own);
    let mut doc = d.open();
    let before = state(&doc);
    // From 180 to 110 in the copy.
    doc.edit(&resize(2, 10.0, 80.0)).unwrap();
    let scaled = entry(&doc, 10, &[2]).fill_geometry.unwrap()[0].blob_index;
    assert_eq!(doc.blobs[scaled as usize], line_blob(10.0 * 110.0 / 180.0, 20.0));
    doc.edit(&resize(8, 60.0, 20.0)).unwrap();
    assert_eq!(doc.get_node(&id(8)).unwrap().derived_glyphs, [glyph(20.0)]);
    assert_eq!(entry(&doc, 10, &[8]).derived_glyphs, Some(vec![glyph(70.0)]));
    undoes(&mut doc, 2, &before);
}

#[test]
fn new_corners_reach_the_outline_of_a_copy_of_another_size() {
    let mut d = Doc::default();
    d.add(1, None, "SYMBOL", [0.0, 0.0, 100.0, 100.0]);
    let layer = d.add(2, Some(1), "RECTANGLE", [10.0, 10.0, 80.0, 80.0]);
    layer.layout_child.horizontal = Stretch;
    layer.fill_geometry = vec![outline(1)];
    let own = SymbolOverride { fill_geometry: Some(vec![outline(0)]), ..stored(&[2], [10.0, 10.0, 180.0, 80.0]) };
    copy(&mut d, 10, 1, [200.0, 100.0], vec![own]);
    let mut doc = d.open();
    let before = state(&doc);
    let radii = CornerRadii { top_left: 8.0, ..CornerRadii::default() };
    doc.edit(&Edit::CornerRadius { guid: id(2), radii }).unwrap();
    let own = entry(&doc, 10, &[2]);
    assert!(own.fill_geometry.is_none_or(|g| g.is_empty()), "drawn again with the new corners");
    assert_eq!(own.width, Some(180.0));
    undoes(&mut doc, 1, &before);
}

/// Component 1 is a button that hugs icon 2 and label 3. Copy 10 has a shorter label, and is alone
/// in component 30, which hugs it. Copy 40 of 30 is next to layer 41 in row 45.
fn buttons() -> Doc {
    let mut d = Doc::default();
    d.add(1, None, "SYMBOL", [0.0, 0.0, 80.0, 20.0]).auto_layout = Some(hug(row(10.0, 0.0)));
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
    d.text(3, 1, "Hello", "WIDTH_AND_HEIGHT", [30.0, 0.0, 50.0, 20.0]);
    let own = SymbolOverride { guid_path: path(&[3]), text: Some("Hi".into()), ..SymbolOverride::default() };
    d.add(30, None, "SYMBOL", [0.0, 100.0, 70.0, 40.0]).auto_layout = Some(hug(row(0.0, 10.0)));
    let inner = d.add(10, Some(30), "INSTANCE", [10.0, 10.0, 50.0, 20.0]);
    inner.symbol_id = Some(id(1));
    inner.derived_symbol_data = vec![stored(&[3], [30.0, 0.0, 20.0, 20.0])];
    inner.symbol_overrides = vec![own];
    d.add(45, None, "FRAME", [0.0, 200.0, 80.0, 40.0]).auto_layout = Some(hug(row(0.0, 0.0)));
    d.add(40, Some(45), "INSTANCE", [0.0, 0.0, 70.0, 40.0]).symbol_id = Some(id(30));
    d.add(41, Some(45), "RECTANGLE", [70.0, 0.0, 10.0, 40.0]);
    d
}

#[test]
fn a_copy_with_a_shorter_text_grows_with_its_icon() {
    let mut doc = buttons().open();
    let before = state(&doc);
    // Text that the copy does not show leaves it alone.
    doc.edit(&text(3, "Hello world")).unwrap();
    assert_rect(rect(&doc, 10), [10.0, 10.0, 50.0, 20.0]);
    doc.edit(&resize(2, 45.0, 20.0)).unwrap();
    assert_rect(rect(&doc, 10), [10.0, 10.0, 75.0, 20.0]);
    assert_rect(drawn(&doc, 10, &[3]), [55.0, 0.0, 20.0, 20.0]);
    // So do the component around it, its copy, and what is next to that.
    assert_rect(rect(&doc, 30), [0.0, 100.0, 95.0, 40.0]);
    assert_rect(rect(&doc, 40), [0.0, 0.0, 95.0, 40.0]);
    assert_rect(rect(&doc, 41), [95.0, 0.0, 10.0, 40.0]);
    undoes(&mut doc, 2, &before);
}

#[test]
fn edits_reach_a_component_that_a_copy_swapped_in() {
    let mut d = Doc::default();
    // Slot 2 in component 1 shows component 5, and in copy 10 component 7, which is 40 wide there.
    d.add(1, None, "SYMBOL", [0.0, 0.0, 100.0, 40.0]);
    let slot = d.add(2, Some(1), "INSTANCE", [40.0, 0.0, 20.0, 40.0]);
    slot.symbol_id = Some(id(5));
    slot.layout_child.horizontal = Stretch;
    d.add(5, None, "SYMBOL", [200.0, 0.0, 20.0, 40.0]);
    d.add(7, None, "SYMBOL", [300.0, 0.0, 80.0, 40.0]);
    d.add(8, Some(7), "ELLIPSE", [10.0, 0.0, 60.0, 40.0]).layout_child.horizontal = Scale;
    let swap = SymbolOverride {
        guid_path: path(&[2]),
        overridden_symbol_id: Some(id(7)),
        ..SymbolOverride::default()
    };
    let inside = vec![stored(&[2], [40.0, 0.0, 40.0, 40.0]), stored(&[2, 8], [5.0, 0.0, 30.0, 40.0])];
    copy(&mut d, 10, 1, [200.0, 40.0], inside);
    d.at(10).symbol_overrides = vec![swap];
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&resize(8, 50.0, 40.0)).unwrap();
    assert_rect(drawn(&doc, 10, &[2, 8]), [5.0, 0.0, 25.0, 40.0]);
    doc.edit(&shift(2, 45.0, 0.0)).unwrap();
    assert_rect(drawn(&doc, 10, &[2]), [45.0, 0.0, 40.0, 40.0]);
    assert_rect(drawn(&doc, 10, &[2, 8]), [5.0, 0.0, 25.0, 40.0]);
    undoes(&mut doc, 2, &before);
}

/// Slot 40 in component 21 shows component 20, and layer 6 is a quarter of component 22. All three
/// are 40 x 40 and scale. Copy 61 of 21 has another size, and shows 22 in the slot if it `swaps`.
fn scaled_slot(size: [f32; 2], swaps: bool) -> Doc {
    let mut d = Doc::default();
    let scales = |node: &mut DesignNode| (node.layout_child.horizontal, node.layout_child.vertical) = (Scale, Scale);
    d.add(20, None, "SYMBOL", [0.0, 0.0, 40.0, 40.0]);
    d.add(21, None, "SYMBOL", [100.0, 0.0, 40.0, 40.0]);
    d.add(22, None, "SYMBOL", [200.0, 0.0, 40.0, 40.0]);
    scales(d.add(6, Some(22), "FRAME", [0.0, 0.0, 20.0, 20.0]));
    let slot = d.add(40, Some(21), "INSTANCE", [0.0, 0.0, 40.0, 40.0]);
    slot.symbol_id = Some(id(if swaps { 20 } else { 22 }));
    scales(slot);
    let [w, h] = size;
    let inside = vec![stored(&[40], [0.0, 0.0, w, h]), stored(&[40, 6], [0.0, 0.0, w / 2.0, h / 2.0])];
    copy(&mut d, 61, 21, size, inside);
    if swaps {
        let own = SymbolOverride { guid_path: path(&[40]), ..SymbolOverride::default() };
        d.at(61).symbol_overrides = vec![SymbolOverride { overridden_symbol_id: Some(id(22)), ..own }];
    }
    d
}

#[test]
fn edits_of_a_swapped_in_component_are_scaled_once() {
    for size in [[80.0, 80.0], [120.0, 120.0], [60.0, 60.0], [40.0, 40.0], [20.0, 20.0], [60.0, 120.0]] {
        let [x, y] = size.map(|v| v / 40.0);
        for swaps in [true, false] {
            let mut doc = scaled_slot(size, swaps).open();
            let before = state(&doc);
            doc.edit(&shift(6, 0.0, 8.0)).unwrap();
            assert_rect(drawn(&doc, 61, &[40, 6]), [0.0, 8.0 * y, 20.0 * x, 20.0 * y]);
            undoes(&mut doc, 1, &before);
            doc.undo().unwrap();

            doc.edit(&resize(6, 20.0, 28.0)).unwrap();
            assert_rect(drawn(&doc, 61, &[40, 6]), [0.0, 0.0, 20.0 * x, 28.0 * y]);
            // The slot still moves as far as the copy is scaled, and keeps its size.
            doc.edit(&shift(40, 4.0, 8.0)).unwrap();
            assert_rect(drawn(&doc, 61, &[40]), [4.0 * x, 8.0 * y, size[0], size[1]]);
            assert_rect(drawn(&doc, 61, &[40, 6]), [0.0, 0.0, 20.0 * x, 28.0 * y]);
            undoes(&mut doc, 2, &before);
        }
    }
}

#[test]
fn edits_of_a_swapped_in_component_are_scaled_once_in_a_group() {
    // Layers in a group grow with it, whatever they say themselves.
    for rule in [Scale, Stretch, Min] {
        let mut d = scaled_slot([80.0, 80.0], true);
        d.at(21).children.clear();
        let group = d.add(23, Some(21), "GROUP", [0.0, 0.0, 40.0, 40.0]);
        (group.layout_child.horizontal, group.layout_child.vertical) = (Stretch, Stretch);
        group.children = vec![id(40)];
        let slot = d.at(40);
        slot.parent = Some(id(23));
        (slot.layout_child.horizontal, slot.layout_child.vertical) = (rule, rule);
        d.at(61).derived_symbol_data.push(stored(&[23], [0.0, 0.0, 80.0, 80.0]));
        let mut doc = d.open();
        let before = state(&doc);
        doc.edit(&shift(6, 0.0, 8.0)).unwrap();
        doc.edit(&resize(6, 20.0, 28.0)).unwrap();
        assert_rect(drawn(&doc, 61, &[40, 6]), [0.0, 16.0, 40.0, 56.0]);
        assert_rect(drawn(&doc, 61, &[40]), [0.0, 0.0, 80.0, 80.0]);
        assert_rect(drawn(&doc, 61, &[23]), [0.0, 0.0, 80.0, 80.0]);
        undoes(&mut doc, 2, &before);
    }
}

#[test]
fn edits_are_scaled_to_the_size_that_the_design_set_for_the_copy() {
    // The slot is three times as large as its component in a copy that is twice as large.
    let mut d = scaled_slot([80.0, 80.0], false);
    let own = stored(&[40], [0.0, 0.0, 120.0, 120.0]);
    d.at(61).derived_symbol_data = vec![own.clone(), stored(&[40, 6], [0.0, 0.0, 60.0, 60.0])];
    d.at(61).symbol_overrides = vec![SymbolOverride { transform: None, ..own }];
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&shift(6, 0.0, 8.0)).unwrap();
    assert_rect(drawn(&doc, 61, &[40, 6]), [0.0, 24.0, 60.0, 60.0]);
    doc.edit(&resize(6, 20.0, 28.0)).unwrap();
    assert_rect(drawn(&doc, 61, &[40, 6]), [0.0, 24.0, 60.0, 84.0]);
    assert_rect(drawn(&doc, 61, &[40]), [0.0, 0.0, 120.0, 120.0]);
    undoes(&mut doc, 2, &before);
}

#[test]
fn edits_reach_stretching_layers_of_a_swapped_in_component_in_a_smaller_copy() {
    // Component 22 is smaller than the slot. Half as large it would be 12 wide, and with the copy's
    // loss of 20 only 4: no room for layer 6 between its margins. In the copy it is 20 wide.
    for rule in [Scale, Stretch] {
        let mut d = scaled_slot([20.0, 20.0], true);
        (d.at(22).width, d.at(22).height) = (24.0, 24.0);
        let slot = &mut d.at(40).layout_child;
        (slot.horizontal, slot.vertical) = (rule, rule);
        let layer = d.at(6);
        (layer.transform.m02, layer.width, layer.height) = (8.0, 8.0, 24.0);
        (layer.layout_child.horizontal, layer.layout_child.vertical) = (Stretch, Stretch);
        d.at(61).derived_symbol_data[1] = stored(&[40, 6], [8.0, 0.0, 4.0, 20.0]);
        let mut doc = d.open();
        let before = state(&doc);
        doc.edit(&resize(6, 10.0, 24.0)).unwrap();
        assert_rect(drawn(&doc, 61, &[40, 6]), [8.0, 0.0, 6.0, 20.0]);
        // The slot itself still moves with its constraints.
        doc.edit(&shift(40, 8.0, 0.0)).unwrap();
        let x = if rule == Scale { 4.0 } else { 8.0 };
        assert_rect(drawn(&doc, 61, &[40]), [x, 0.0, 20.0, 20.0]);
        assert_rect(drawn(&doc, 61, &[40, 6]), [8.0, 0.0, 6.0, 20.0]);
        undoes(&mut doc, 2, &before);
    }
}

#[test]
fn a_swapped_in_component_that_fills_a_row_makes_room_in_the_copy() {
    let mut d = scaled_slot([80.0, 40.0], true);
    d.at(21).auto_layout = Some(row(0.0, 0.0));
    d.at(40).width = 30.0;
    d.at(40).layout_child.grow = 1.0;
    d.add(7, Some(21), "RECTANGLE", [30.0, 0.0, 10.0, 40.0]);
    d.at(61).derived_symbol_data = vec![
        stored(&[40], [0.0, 0.0, 70.0, 40.0]),
        stored(&[40, 6], [0.0, 0.0, 35.0, 20.0]),
        stored(&[7], [70.0, 0.0, 10.0, 40.0]),
    ];
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&resize(7, 20.0, 40.0)).unwrap();
    assert_rect(drawn(&doc, 61, &[7]), [60.0, 0.0, 20.0, 40.0]);
    assert_rect(drawn(&doc, 61, &[40]), [0.0, 0.0, 60.0, 40.0]);
    assert_rect(drawn(&doc, 61, &[40, 6]), [0.0, 0.0, 30.0, 20.0]);
    undoes(&mut doc, 1, &before);
}

#[test]
fn a_swapped_in_component_that_hugs_its_text_grows_in_the_copy() {
    // The copy has a shorter text, so component 22 is 40 wide and 20 in the slot.
    let mut d = scaled_slot([80.0, 80.0], true);
    d.at(22).children.clear();
    d.nodes.remove(&id(6));
    d.at(22).auto_layout = Some(hug(row(0.0, 0.0)));
    d.at(22).height = 20.0;
    d.text(6, 22, "four", "WIDTH_AND_HEIGHT", [0.0, 0.0, 40.0, 20.0]);
    let inside = &mut d.at(61).derived_symbol_data;
    *inside = vec![stored(&[40], [0.0, 0.0, 20.0, 20.0]), stored(&[40, 6], [0.0, 0.0, 20.0, 20.0])];
    let own = SymbolOverride { guid_path: path(&[40, 6]), text: Some("Hi".into()), ..SymbolOverride::default() };
    d.at(61).symbol_overrides.push(own);
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&Edit::Padding { guid: id(22), padding: [0.0, 0.0, 0.0, 10.0] }).unwrap();
    assert_rect(drawn(&doc, 61, &[40, 6]), [10.0, 0.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 61, &[40]), [0.0, 0.0, 30.0, 20.0]);
    undoes(&mut doc, 1, &before);
}

#[test]
fn a_slot_keeps_the_size_that_the_component_swapped_in_has_too() {
    // Without it, the slot would have the size of component 21's: 40 x 40.
    let mut d = scaled_slot([80.0, 80.0], true);
    d.at(22).children.clear();
    d.nodes.remove(&id(6));
    d.at(22).auto_layout = Some(hug(row(0.0, 0.0)));
    d.at(22).height = 20.0;
    d.text(6, 22, "four", "WIDTH_AND_HEIGHT", [0.0, 0.0, 40.0, 20.0]);
    d.at(61).derived_symbol_data = vec![stored(&[40], [0.0, 0.0, 40.0, 20.0])];
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&text(6, "longer")).unwrap();
    assert_rect(rect(&doc, 22), [200.0, 0.0, 60.0, 20.0]);
    assert_rect(drawn(&doc, 61, &[40]), [0.0, 0.0, 60.0, 20.0]);
    doc.edit(&Edit::Padding { guid: id(22), padding: [5.0, 0.0, 0.0, 0.0] }).unwrap();
    assert_rect(rect(&doc, 22), [200.0, 0.0, 60.0, 25.0]);
    assert_rect(drawn(&doc, 61, &[40]), [0.0, 0.0, 60.0, 25.0]);
    // As large as the slot of component 21, which may show through then.
    doc.edit(&text(6, "four")).unwrap();
    doc.edit(&Edit::Padding { guid: id(22), padding: [20.0, 0.0, 0.0, 0.0] }).unwrap();
    assert_rect(drawn(&doc, 61, &[40]), [0.0, 0.0, 40.0, 40.0]);
    undoes(&mut doc, 4, &before);
}

#[test]
fn a_slot_without_a_stored_size_does_not_get_that_of_the_component_swapped_in() {
    let mut d = scaled_slot([40.0, 40.0], true);
    (d.at(22).width, d.at(22).height) = (24.0, 24.0);
    d.at(61).derived_symbol_data.remove(0);
    // Copy 62 stores only the width.
    copy(&mut d, 62, 21, [40.0, 40.0], vec![SymbolOverride { height: None, ..stored(&[40], [0.0, 0.0, 30.0, 0.0]) }]);
    d.at(62).symbol_overrides = d.at(61).symbol_overrides.clone();
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&resize(22, 32.0, 28.0)).unwrap();
    assert_rect(drawn(&doc, 61, &[40]), [0.0, 0.0, 40.0, 40.0]);
    assert_eq!((entry(&doc, 61, &[40]).width, entry(&doc, 61, &[40]).height), (None, None));
    assert_rect(drawn(&doc, 62, &[40]), [0.0, 0.0, 30.0, 40.0]);
    undoes(&mut doc, 1, &before);
}

#[test]
fn a_slot_moves_in_a_group_as_far_as_the_copy_is_scaled() {
    // Slot 40 is the lower right quarter of a group. Layer 24 has the size of the group.
    let mut d = scaled_slot([80.0, 80.0], true);
    (d.at(22).width, d.at(22).height) = (20.0, 20.0);
    d.at(21).children.clear();
    d.add(23, Some(21), "GROUP", [0.0, 0.0, 40.0, 40.0]).layout_child.horizontal = Stretch;
    d.at(23).layout_child.vertical = Stretch;
    d.add(24, Some(23), "RECTANGLE", [0.0, 0.0, 40.0, 40.0]);
    d.at(23).children.push(id(40));
    let slot = d.at(40);
    slot.parent = Some(id(23));
    (slot.transform.m02, slot.transform.m12, slot.width, slot.height) = (20.0, 20.0, 20.0, 20.0);
    d.at(61).derived_symbol_data = vec![
        stored(&[23], [0.0, 0.0, 80.0, 80.0]),
        stored(&[24], [0.0, 0.0, 80.0, 80.0]),
        stored(&[40], [40.0, 40.0, 40.0, 40.0]),
    ];
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&shift(40, 10.0, 15.0)).unwrap();
    assert_rect(drawn(&doc, 61, &[40]), [20.0, 30.0, 40.0, 40.0]);
    assert_rect(drawn(&doc, 61, &[24]), [0.0, 0.0, 80.0, 80.0]);
    undoes(&mut doc, 1, &before);
}

#[test]
fn a_layer_that_the_copy_hides_takes_no_room_in_it() {
    let mut d = centered_row();
    d.at(10).derived_symbol_data = vec![stored(&[3], [75.0, 0.0, 50.0, 20.0])];
    let hidden = SymbolOverride { guid_path: path(&[2]), visible: Some(false), ..SymbolOverride::default() };
    d.at(10).symbol_overrides = vec![hidden];
    let mut doc = d.open();
    doc.edit(&resize(2, 50.0, 20.0)).unwrap();
    assert_rect(drawn(&doc, 10, &[3]), [75.0, 0.0, 50.0, 20.0]);
    doc.edit(&text(3, "Hi")).unwrap();
    assert_rect(drawn(&doc, 10, &[3]), [90.0, 0.0, 20.0, 20.0]);
}

#[test]
fn a_nested_row_does_not_make_room_for_what_the_copy_hides() {
    let mut d = Doc::default();
    d.add(1, None, "SYMBOL", [0.0, 0.0, 200.0, 40.0]);
    d.add(2, Some(1), "FRAME", [0.0, 0.0, 200.0, 40.0]).auto_layout = Some(row(10.0, 0.0));
    d.add(3, Some(2), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
    d.add(4, Some(2), "RECTANGLE", [30.0, 0.0, 20.0, 20.0]);
    copy(&mut d, 10, 1, [300.0, 40.0], vec![stored(&[4], [0.0, 0.0, 20.0, 20.0])]);
    let hidden = SymbolOverride { guid_path: path(&[3]), visible: Some(false), ..SymbolOverride::default() };
    d.at(10).symbol_overrides = vec![hidden];
    let mut doc = d.open();
    doc.edit(&resize(3, 50.0, 20.0)).unwrap();
    assert_rect(rect(&doc, 4), [60.0, 0.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 10, &[4]), [0.0, 0.0, 20.0, 20.0]);
}

#[test]
fn a_filling_layer_keeps_the_size_that_the_design_set_for_the_copy() {
    let mut d = centered_row();
    d.at(3).layout_child.grow = 1.0;
    let own = SymbolOverride { transform: None, ..stored(&[3], [0.0, 0.0, 50.0, 20.0]) };
    d.at(10).symbol_overrides = vec![own];
    let mut doc = d.open();
    doc.edit(&Edit::Spacing { guid: id(1), spacing: 30.0 }).unwrap();
    assert_rect([0.0, 0.0, drawn(&doc, 10, &[3])[2], drawn(&doc, 10, &[3])[3]], [0.0, 0.0, 50.0, 20.0]);
}

#[test]
fn an_outline_that_only_changes_in_the_copy_is_drawn_again() {
    let mut d = card();
    let bar = d.add(3, Some(1), "RECTANGLE", [0.0, 0.0, 5.0, 40.0]);
    (bar.layout_child.absolute, bar.layout_child.vertical) = (true, Stretch);
    bar.fill_geometry = vec![outline(1)];
    let own = SymbolOverride { fill_geometry: Some(vec![outline(0)]), ..stored(&[3], [0.0, 0.0, 5.0, 60.0]) };
    d.at(10).derived_symbol_data.push(own);
    let mut doc = d.open();
    doc.edit(&text(2, "one two three four")).unwrap();
    assert_eq!(doc.get_node(&id(3)).unwrap().fill_geometry, [outline(1)]);
    assert_rect(drawn(&doc, 10, &[3]), [0.0, 0.0, 5.0, 80.0]);
    assert_eq!(entry(&doc, 10, &[3]).fill_geometry, Some(Vec::new()));
}

#[test]
fn a_property_of_the_copy_stays_when_the_component_had_the_same_text() {
    let mut d = centered_row();
    let def_id = id(90);
    let text_ref = ComponentPropRef { def_id, field: ComponentPropField::TextData };
    d.at(3).component_prop_refs = vec![text_ref];
    let own = ComponentPropAssignment { def_id, value: ComponentPropVal::Text("Hello".into()) };
    d.at(10).component_prop_assignments = vec![own];
    let mut doc = d.open();
    doc.edit(&text(3, "Hi")).unwrap();
    assert_rect(drawn(&doc, 10, &[2]), [60.0, 0.0, 20.0, 20.0]);
    assert_rect(drawn(&doc, 10, &[3]), [90.0, 0.0, 50.0, 20.0]);
}

#[test]
fn a_new_text_replaces_the_glyphs_that_only_the_copy_has() {
    let mut d = Doc::default();
    d.add(1, None, "SYMBOL", [0.0, 0.0, 100.0, 100.0]);
    d.text(2, 1, "one", "NONE", [10.0, 10.0, 50.0, 20.0]);
    let label = SymbolOverride { derived_glyphs: Some(vec![glyph(0.0)]), ..stored(&[2], [10.0, 10.0, 50.0, 20.0]) };
    copy(&mut d, 10, 1, [200.0, 100.0], vec![label]);
    let mut doc = d.open();
    doc.edit(&text(2, "two")).unwrap();
    let copy = doc.get_node(&id(10)).unwrap();
    let glyphs = copy.derived_symbol_data.iter().filter_map(|o| o.derived_glyphs.as_ref());
    assert_eq!(glyphs.map(Vec::len).sum::<usize>(), 0);
}

/// `components`, with copies that change some of the layers.
fn changed_copies() -> Doc {
    let mut d = components();
    let own = |layer: &[u32]| SymbolOverride { guid_path: path(layer), ..SymbolOverride::default() };
    d.at(60).symbol_overrides = vec![SymbolOverride { text: Some("own".into()), ..own(&[53]) }];
    d.at(10).symbol_overrides = vec![SymbolOverride { visible: Some(false), ..own(&[8]) }];
    d.at(40).symbol_overrides = vec![
        SymbolOverride { text: Some("two words".into()), ..own(&[32, 52]) },
        SymbolOverride { width: Some(150.0), height: Some(90.0), ..own(&[31]) },
    ];
    copy(&mut d, 41, 30, [300.0, 250.0], Vec::new());
    d.at(41).symbol_overrides = vec![SymbolOverride { overridden_symbol_id: Some(id(50)), ..own(&[31]) }];
    d
}

/// A drag refreshes copies only once per step, and keeps layouts from one step to the next.
#[test]
fn a_drag_ends_like_a_single_edit() {
    const LAYERS: [u32; 12] = [1, 2, 3, 4, 5, 8, 9, 50, 51, 52, 53, 31];
    for seed in 0..60 {
        let mut rng = Rng(seed);
        let mut dragged = changed_copies().open();
        let mut direct = changed_copies().open();
        for _ in 0..5 {
            let first = rng.below(12);
            let guid = id(LAYERS[first as usize]);
            // Most of the time one layer, or up to three that move together.
            let kind = rng.below(5);
            let edit = |v: f32| match kind {
                0 | 1 => vec![Edit::Resize { guid, width: v, height: v + 5.0 }],
                2 | 3 => vec![Edit::Move { guid, x: v, y: 7.0 }],
                _ => (0..3)
                    .map(|i| Edit::Move { guid: id(LAYERS[(first + i * 5) as usize % 12]), x: v + i as f32, y: 7.0 })
                    .collect(),
            };
            let before = state(&dragged);
            for _ in 0..4 {
                let _ = dragged.edit_all_live(&edit(rng.below(150) as f32));
            }
            match rng.below(4) {
                0 => {
                    dragged.cancel_gesture();
                    assert_same(&state(&dragged), &before);
                }
                1 => {
                    assert!(dragged.edit_all_live(&edit(f32::NAN)).is_err());
                    assert_same(&state(&dragged), &before);
                }
                _ => {
                    let last = edit(rng.below(150) as f32);
                    let _ = dragged.edit_all_live(&last);
                    let _ = match &last[..] {
                        [edit] => direct.edit(edit),
                        _ => direct.edit_all_live(&last),
                    };
                    direct.end_gesture();
                }
            }
            dragged.end_gesture();
            if rng.below(3) == 0 && dragged.undo().is_some() {
                direct.undo().unwrap();
            }
            assert_same(&state(&dragged), &state(&direct));
        }
    }
}

struct Counting(Arc<AtomicUsize>);

impl TextMeasurer for Counting {
    fn measure(&mut self, text: &str, style: &TextStyle, max_width: Option<f32>) -> TextMetrics {
        self.0.fetch_add(1, Ordering::Relaxed);
        Mono.measure(text, style, max_width)
    }
}

#[test]
fn copies_of_the_same_size_are_laid_out_once() {
    let measured = |copies: u32| {
        let mut d = card();
        for n in 0..copies {
            copy(&mut d, 100 + n, 1, [120.0, 60.0], vec![stored(&[2], [10.0, 10.0, 100.0, 40.0])]);
        }
        let count = Arc::new(AtomicUsize::new(0));
        let mut doc = d.open_with(Box::new(Counting(count.clone())));
        doc.edit(&text(2, "seven longer words that need more lines")).unwrap();
        assert_rect(drawn(&doc, 100, &[2]), [10.0, 10.0, 100.0, 100.0]);
        count.load(Ordering::Relaxed)
    };
    // Each copy may still be asked about its own height, but not for the layers of all others.
    let (few, many) = (measured(10), measured(110));
    assert!(many - few <= 200, "{few} and {many}");
}

/// Copies with a text of their own cannot share a layout. The one before the edits is kept for the
/// next step of a drag, and each step lays them out once.
#[test]
fn a_drag_lays_each_copy_out_once_per_step() {
    let mut d = card();
    for n in 0..50 {
        let stored = vec![stored(&[2], [10.0, 10.0, 100.0, 40.0])];
        copy(&mut d, 100 + n, 1, [120.0, 60.0], stored);
        let own = SymbolOverride { guid_path: path(&[2]), text: Some(format!("own {n}")), ..SymbolOverride::default() };
        d.at(100 + n).symbol_overrides = vec![own];
    }
    let count = Arc::new(AtomicUsize::new(0));
    let mut doc = d.open_with(Box::new(Counting(count.clone())));
    // With an earlier edit, the copies differ from the file even between two steps.
    doc.edit(&text(2, "one two")).unwrap();
    let steps = [11.0, 12.0, 13.0].map(|v| {
        let before = count.load(Ordering::Relaxed);
        doc.edit_live(&Edit::Padding { guid: id(1), padding: [v; 4] }).unwrap();
        count.load(Ordering::Relaxed) - before
    });
    // Six for each copy. A second refresh takes eight, and a new layout from before the edits twelve.
    assert!(steps.iter().all(|measured| *measured <= 350), "{steps:?}");
}

/// Small deterministic generator, so that failures can be reproduced from the seed.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u32) -> u32 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % u64::from(n)) as u32
    }
}

/// Component 1 has a layer for each constraint and frame 8 with layer 9. Component 50 is a row of
/// box 51, filling text 52 and text 53. Component 30 holds copy 31 of 1 and copy 32 of 50. Copies
/// 10, 60 and 40 of them have the size of their component and store nothing.
fn components() -> Doc {
    let mut d = constrained();
    for n in [10, 11, 12] {
        d.nodes.remove(&id(n));
    }
    d.add(8, Some(1), "FRAME", [20.0, 20.0, 60.0, 60.0]).layout_child.horizontal = Stretch;
    d.add(9, Some(8), "RECTANGLE", [40.0, 10.0, 10.0, 10.0]).layout_child.horizontal = Max;
    let mut al = row(5.0, 5.0);
    al.primary_align = Some("MAX".into());
    al.counter_align = Some("CENTER".into());
    d.add(50, None, "SYMBOL", [0.0, 200.0, 200.0, 50.0]).auto_layout = Some(al);
    d.add(51, Some(50), "RECTANGLE", [5.0, 15.0, 20.0, 20.0]);
    let filling = d.text(52, 50, "one two", "HEIGHT", [30.0, 15.0, 130.0, 20.0]);
    filling.layout_child.grow = 1.0;
    d.text(53, 50, "end", "WIDTH_AND_HEIGHT", [165.0, 15.0, 30.0, 20.0]);
    d.add(30, None, "SYMBOL", [0.0, 400.0, 240.0, 200.0]);
    for (n, of, y, size, rule) in [(31, 1, 0.0, 100.0, Scale), (32, 50, 110.0, 200.0, Stretch)] {
        let inner = d.add(n, Some(30), "INSTANCE", [10.0, y, size, size]);
        inner.symbol_id = Some(id(of));
        inner.layout_child.horizontal = rule;
    }
    d.at(32).height = 50.0;
    for (n, of, size) in [(10, 1, [100.0, 100.0]), (60, 50, [200.0, 50.0]), (40, 30, [240.0, 200.0])] {
        copy(&mut d, n, of, size, Vec::new());
    }
    d
}

/// Whether or not the file stores the component's settings on the copy, too.
#[test]
fn copies_follow_every_auto_layout_setting() {
    let layout = |layout| Edit::AutoLayout { guid: id(50), layout };
    let edits = [
        // Leaves room to align them.
        resize(52, 60.0, 20.0),
        layout(LayoutSettings { primary_align: Some(PrimaryAlign::Min), ..Default::default() }),
        layout(LayoutSettings { counter_align: Some(CounterAlign::Min), ..Default::default() }),
        layout(LayoutSettings { primary_align: Some(PrimaryAlign::Center), ..Default::default() }),
        // The text at the end no longer fits.
        layout(LayoutSettings { wrap: Some(true), spacing: Some(45.0), ..Default::default() }),
        layout(LayoutSettings { counter_spacing: Some(3.0), ..Default::default() }),
        layout(LayoutSettings { direction: Some(LayoutDirection::Vertical), ..Default::default() }),
        layout(LayoutSettings { counter_align: Some(CounterAlign::Max), ..Default::default() }),
        layout(LayoutSettings { direction: Some(LayoutDirection::None), ..Default::default() }),
        shift(51, 90.0, 1.0),
    ];
    for stores in [false, true] {
        let mut d = components();
        d.at(60).auto_layout = d.at(50).auto_layout.clone().filter(|_| stores);
        let mut doc = d.open();
        for edit in &edits {
            let before = [51, 52, 53].map(|n| rect(&doc, n));
            assert!(doc.edit(edit).unwrap(), "{edit:?}");
            let after = [51, 52, 53].map(|n| rect(&doc, n));
            // Without auto-layout, the layers stay where they are.
            let is_off = matches!(edit, Edit::AutoLayout { layout, .. } if layout.direction == Some(LayoutDirection::None));
            assert_eq!(before == after, is_off, "{edit:?} says nothing about the copy: {after:?}");
            assert_eq!([51, 52, 53].map(|n| drawn(&doc, 60, &[n])), after, "{stores}, {edit:?}");
        }
    }
}

/// The settings that count for a copy are what the Edit panel and the checks go by.
#[test]
fn a_copy_tells_how_it_hugs_after_edits_of_its_component() {
    let sizing = |n, to| Edit::Sizing { guid: id(n), sizing: SizeSettings { width: Some(to), height: Some(to) } };
    let hugs = |doc: &Document, n: u32| {
        let own = doc.layout_of(doc.get_node(&id(n)).unwrap());
        own.map(|al| [al.hugs(0), al.hugs(1)])
    };
    for stores in [false, true] {
        let mut d = components();
        d.at(60).auto_layout = d.at(50).auto_layout.clone().filter(|_| stores);
        let mut doc = d.open();
        for (to, is_hug) in [(Sizing::Hug, true), (Sizing::Fixed, false), (Sizing::Hug, true)] {
            doc.edit(&sizing(50, to)).unwrap();
            assert_eq!((hugs(&doc, 50), hugs(&doc, 60)), (Some([is_hug; 2]), Some([is_hug; 2])), "{stores}");
        }
        doc.edit(&sizing(60, Sizing::Fixed)).unwrap();
        assert_eq!(hugs(&doc, 60), Some([false; 2]), "{stores}: its own decision");
        let off = LayoutSettings { direction: Some(LayoutDirection::None), ..Default::default() };
        doc.edit(&Edit::AutoLayout { guid: id(50), layout: off }).unwrap();
        assert_eq!(hugs(&doc, 60), None, "{stores}");
        assert!(doc.edit(&sizing(60, Sizing::Hug)).is_err(), "{stores}: there is nothing left to hug with");
    }
}

/// A copy that the file stores at some size must show the edits of its component exactly as one
/// that gets that size after the edits. Figma's order of the two makes no difference either.
#[test]
fn stored_copies_show_the_same_as_copies_resized_later() {
    const LAYERS: [u32; 15] = [1, 2, 3, 4, 5, 6, 8, 9, 50, 51, 52, 53, 30, 31, 32];
    let inside: Vec<Vec<u32>> = [2, 3, 4, 5, 6, 8, 9].iter().flat_map(|n| [vec![10, *n], vec![40, 31, *n]])
        .chain([51, 52, 53].iter().flat_map(|n| [vec![60, *n], vec![40, 32, *n]]))
        .chain([vec![40, 31], vec![40, 32]])
        .collect();
    for seed in 0..150 {
        let mut rng = Rng(seed);
        let sizes = [10, 60, 40].map(|n| resize(n, (150 + rng.below(200)) as f32, (60 + rng.below(200)) as f32));
        let mut later = components().open();
        let mut figma = components().open();
        for size in &sizes {
            figma.edit(size).unwrap();
        }
        let mut d = Doc::default();
        for node in figma.nodes.iter().filter(|n| n.node_type != "CANVAS") {
            let mut node = node.clone();
            node.parent = node.parent.filter(|p| *p != id(0));
            d.nodes.insert(node.guid, node);
        }
        let mut doc = d.open();
        let mut states = vec![state(&doc)];
        for _ in 0..6 {
            let guid = id(LAYERS[rng.below(15) as usize]);
            let v = (30 + rng.below(100)) as f32;
            let edit = match rng.below(9) {
                0 | 1 => Edit::Move { guid, x: v, y: 7.0 },
                2 | 3 => Edit::Resize { guid, width: v, height: v + 5.0 },
                4 => Edit::Text { guid, text: "word ".repeat(1 + rng.below(3) as usize).trim_end().into() },
                5 => Edit::Visible { guid, visible: rng.below(2) == 0 },
                6 => Edit::Spacing { guid, spacing: v / 10.0 },
                _ => random_setting(&mut |n| rng.below(n), guid),
            };
            // A copy that starts to hug with its component has another size than one resized later.
            if matches!(edit, Edit::Sizing { .. }) && [1, 50, 30].map(id).contains(&guid) {
                continue;
            }
            if doc.edit(&edit).unwrap_or(false) {
                states.push(state(&doc));
            }
            let _ = later.edit(&edit);
        }
        for size in &sizes {
            later.edit(size).unwrap();
        }
        for p in &inside {
            let (a, b) = (drawn(&doc, p[0], &p[1..]), drawn(&later, p[0], &p[1..]));
            let same = a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.05);
            assert!(same, "seed {seed}, {p:?}: {a:?}, not {b:?}\n{:#?}", doc.changed_layers(9));
        }
        for s in states.iter().rev().skip(1) {
            doc.undo().unwrap();
            assert!(state(&doc) == *s, "seed {seed}: undo");
        }
        for s in &states[1..] {
            doc.redo().unwrap();
            assert!(state(&doc) == *s, "seed {seed}: redo");
        }
    }
}

#[test]
fn a_new_child_gets_constraints_in_each_copy_without_inheriting_the_sources_key() {
    let mut d = constrained();
    d.nodes.get_mut(&id(4)).unwrap().override_key = Some(id(40));
    d.nodes.get_mut(&id(10)).unwrap().symbol_overrides.push(SymbolOverride {
        guid_path: path(&[40]), visible: Some(false), ..Default::default()
    });
    let mut doc = d.open();
    let before = state(&doc);
    let guid = doc.new_guid();
    doc.edit(&Edit::Duplicate { guid, of: id(4) }).unwrap();
    let check = |doc: &Document, n: u32, x, y| {
        let node = doc.get_node(&guid).unwrap();
        assert_eq!(ponte_fig::child_override_id(node), guid);
        let map = InstanceOverrideMap::from_instance(doc.get_node(&id(n)).unwrap());
        let shown = ponte_fig::apply_overrides(node, &[guid], &map);
        assert!(shown.visible);
        assert_rect([shown.transform.m02, shown.transform.m12, shown.width, shown.height], [x, y, 20.0, 20.0]);
    };
    check(&doc, 10, 170.0, 70.0);
    check(&doc, 11, 70.0, 170.0);
    doc.edit(&Edit::Move { guid, x: 50.0, y: 40.0 }).unwrap();
    check(&doc, 10, 150.0, 40.0);
    check(&doc, 11, 50.0, 140.0);
    doc.edit(&Edit::Delete { guid }).unwrap();
    assert_same(&state(&doc), &before);
    undoes(&mut doc, 3, &before);
}

#[test]
fn moving_an_overridden_layer_out_and_back_restores_it_even_inside_another_copy() {
    let mut d = Doc::default();
    d.add(1, None, "SYMBOL", [0.0, 0.0, 100.0, 50.0]);
    d.add(2, Some(1), "FRAME", [0.0, 0.0, 100.0, 50.0]);
    d.text(3, 1, "main", "WIDTH_AND_HEIGHT", [0.0, 0.0, 40.0, 20.0]).override_key = Some(id(99));
    d.add(4, None, "SYMBOL", [0.0, 0.0, 100.0, 50.0]);
    d.add(5, Some(4), "INSTANCE", [0.0, 0.0, 100.0, 50.0]).symbol_id = Some(id(1));
    copy(&mut d, 6, 4, [100.0, 50.0], vec![]);
    d.nodes.get_mut(&id(6)).unwrap().symbol_overrides.push(SymbolOverride {
        guid_path: path(&[5, 99]), text: Some("custom".into()), ..Default::default()
    });
    let mut doc = d.open();
    let before = state(&doc);
    let labels = |doc: &Document| ponte_fig::instance_contents(doc, doc.get_node(&id(6)).unwrap()).texts;
    let original = labels(&doc);
    assert_eq!(original[0].1, "custom");
    let to = |parent| Edit::Reparent { guid: id(3), parent: id(parent), index: None };
    doc.edit(&to(2)).unwrap();
    assert_eq!(labels(&doc), original);
    doc.edit(&to(0)).unwrap();
    assert!(labels(&doc).is_empty());
    doc.edit(&to(1)).unwrap();
    assert_eq!(labels(&doc), original);
    doc.edit(&Edit::Delete { guid: id(3) }).unwrap();
    assert!(labels(&doc).is_empty());
    doc.undo().unwrap();
    assert_eq!(labels(&doc), original);
    undoes(&mut doc, 3, &before);
}

#[test]
fn moving_between_variants_does_not_borrow_a_siblings_override_key() {
    let mut d = Doc::default();
    d.add(7, None, "FRAME", [0.0, 0.0, 200.0, 100.0]);
    d.add(8, Some(7), "FRAME", [0.0, 0.0, 200.0, 100.0]).is_state_group = true;
    d.add(9, None, "FRAME", [0.0, 0.0, 300.0, 200.0]);
    for (main, text, inst, own) in [(1, 2, 3, "first"), (4, 5, 6, "second")] {
        d.add(main, Some(8), "SYMBOL", [0.0, 0.0, 100.0, 50.0]);
        d.text(text, main, "main", "WIDTH_AND_HEIGHT", [0.0, 0.0, 40.0, 20.0]).override_key = Some(id(2));
        copy(&mut d, inst, main, [100.0, 50.0], vec![]);
        d.nodes.get_mut(&id(inst)).unwrap().symbol_overrides.push(SymbolOverride {
            guid_path: path(&[2]), text: Some(own.into()), ..Default::default()
        });
    }
    let mut doc = d.open();
    let before = state(&doc);
    let labels = |doc: &Document, n| ponte_fig::instance_contents(doc, doc.get_node(&id(n)).unwrap()).texts
        .into_iter().map(|(_, text)| text).collect::<Vec<_>>();
    let to = |parent| Edit::Reparent { guid: id(2), parent: id(parent), index: None };
    doc.edit(&to(4)).unwrap();
    assert_eq!(labels(&doc, 6), ["second", "main"]);
    assert!(labels(&doc, 3).is_empty());
    doc.edit(&Edit::Reparent { guid: id(7), parent: id(9), index: None }).unwrap();
    assert_eq!(labels(&doc, 6), ["second", "main"]);
    doc.undo().unwrap();
    assert_eq!(labels(&doc, 6), ["second", "main"]);
    doc.edit(&to(1)).unwrap();
    assert_eq!(labels(&doc, 3), ["first"]);
    undoes(&mut doc, 2, &before);
}
