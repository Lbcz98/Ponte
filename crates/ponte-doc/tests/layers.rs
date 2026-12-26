//! Creating, duplicating, deleting and moving layers to another parent.

mod common;
#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use common::{assert_same, glyph, hug, id, outline, random_setting, rect, row, stack, state, Doc, Mono};
use fig::design::{write_fig, Node};
use ponte_core::AutoLayoutDirection::{Grid, Horizontal, Vertical};
use ponte_core::{BooleanOperation, DesignNode, Effect, Guid, Matrix2D, Paint};
use ponte_doc::{Copied, Document, Dragged, Edit, LayerKind, NewLayer, Opened};

/// Page 0 with stack 1 of 2 and 3, frame 4 with group 5 of 6 and 7, and frame 8 with 9.
fn layers() -> Doc {
    let mut d = Doc::default();
    d.add(1, None, "FRAME", [0.0, 0.0, 80.0, 30.0]).auto_layout = Some(hug(row(10.0, 5.0)));
    d.add(2, Some(1), "FRAME", [5.0, 5.0, 30.0, 20.0]);
    d.add(3, Some(1), "FRAME", [45.0, 5.0, 30.0, 20.0]);
    d.add(4, None, "FRAME", [100.0, 100.0, 200.0, 200.0]);
    d.add(5, Some(4), "GROUP", [10.0, 10.0, 50.0, 20.0]);
    d.add(6, Some(5), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
    d.add(7, Some(5), "RECTANGLE", [30.0, 0.0, 20.0, 20.0]);
    d.add(8, None, "FRAME", [400.0, 50.0, 100.0, 100.0]);
    d.add(9, Some(8), "RECTANGLE", [5.0, 5.0, 10.0, 10.0]);
    d
}

/// Component 10, a row of 11 and 12 that hugs them, and copy 20 of it.
fn component() -> Doc {
    let mut d = Doc::default();
    d.add(10, None, "SYMBOL", [0.0, 0.0, 80.0, 20.0]).auto_layout = Some(hug(row(10.0, 0.0)));
    d.add(11, Some(10), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
    d.text(12, 10, "Hello", "WIDTH_AND_HEIGHT", [30.0, 0.0, 50.0, 20.0]).derived_glyphs = vec![glyph(0.0)];
    d.add(20, None, "INSTANCE", [500.0, 0.0, 80.0, 20.0]).symbol_id = Some(id(10));
    d
}

fn create(doc: &mut Document, parent: Guid, index: Option<usize>, layer: NewLayer) -> Guid {
    let guid = doc.new_guid();
    assert!(doc.edit(&Edit::Create { guid, parent, index, layer }).unwrap());
    guid
}

fn duplicate(doc: &mut Document, of: Guid) -> Guid {
    let guid = doc.new_guid();
    assert!(doc.edit(&Edit::Duplicate { guid, of }).unwrap());
    guid
}

fn reparent(n: u32, parent: u32) -> Edit {
    Edit::Reparent { guid: id(n), parent: id(parent), index: None }
}

fn delete(n: u32) -> Edit {
    Edit::Delete { guid: id(n) }
}

fn children(doc: &Document, of: Guid) -> Vec<Guid> {
    doc.get_node(&of).unwrap().children.clone()
}

/// The edit is refused for a reason that has `why` in it, and changes nothing.
#[track_caller]
fn refused(doc: &mut Document, edit: &Edit, why: &str) {
    let before = state(doc);
    let error = doc.edit(edit).unwrap_err().to_string();
    assert!(error.contains(why), "{error}");
    assert_same(&state(doc), &before);
}

#[test]
fn a_new_layer_is_placed_by_its_parent() {
    let mut doc = layers().open();
    let before = state(&doc);
    let layer = NewLayer { width: Some(40.0), height: Some(30.0), ..NewLayer::new(LayerKind::Rectangle) };
    let guid = create(&mut doc, id(1), Some(1), layer);
    assert_eq!(children(&doc, id(1)), [id(2), guid, id(3)]);
    let node = doc.get_node(&guid).unwrap();
    assert_eq!((node.transform.m02, node.width), (45.0, 40.0));
    assert_eq!((node.name.as_str(), node.fills.len()), ("Rectangle", 1));
    assert_eq!((rect(&doc, 1)[2], rect(&doc, 1)[3]), (130.0, 40.0), "the parent hugs it");
    assert!(doc.is_created(&guid) && doc.has_unsaved_changes());

    let after = state(&doc);
    doc.undo().unwrap();
    assert_same(&state(&doc), &before);
    assert!(doc.get_node(&guid).is_none() && !doc.has_unsaved_changes());
    doc.redo().unwrap();
    assert_same(&state(&doc), &after);
}

#[test]
fn a_new_text_is_as_large_as_its_content() {
    let mut doc = layers().open();
    let text = |width| NewLayer { text: Some("hello you".into()), width, ..NewLayer::new(LayerKind::Text) };
    let size = |doc: &Document, guid| doc.get_node(&guid).map(|n| (n.width, n.height)).unwrap();
    let free = create(&mut doc, id(8), None, text(None));
    assert_eq!(size(&doc, free), (90.0, 20.0));
    let narrow = create(&mut doc, id(8), None, text(Some(60.0)));
    assert_eq!(size(&doc, narrow), (60.0, 40.0));
    let guid = doc.new_guid();
    let layer = NewLayer { text: Some("no".into()), ..NewLayer::new(LayerKind::Ellipse) };
    refused(&mut doc, &Edit::Create { guid, parent: id(8), index: None, layer }, "only a text");
}

#[test]
fn guids_are_used_once() {
    let mut doc = layers().open();
    let guid = create(&mut doc, id(8), None, NewLayer::new(LayerKind::Frame));
    let create = |guid| Edit::Create { guid, parent: id(8), index: None, layer: NewLayer::new(LayerKind::Frame) };
    refused(&mut doc, &create(guid), "already used");
    refused(&mut doc, &create(id(77)), "not a GUID for a new layer");
    refused(&mut doc, &create(Guid::new(u32::MAX, 1)), "not a GUID for a new layer");
    let next = doc.new_guid();
    assert!(next != guid && next.session_id == guid.session_id);
    // The layers inside a duplicate take the GUIDs after its own.
    let copy = duplicate(&mut doc, id(5));
    assert!(doc.new_guid().local_id >= copy.local_id + 3);
}

#[test]
fn a_duplicate_is_above_the_original_with_everything_inside() {
    let mut doc = layers().open();
    doc.edit(&Edit::Opacity { guid: id(6), opacity: 0.5 }).unwrap();
    let before = state(&doc);
    let copy = duplicate(&mut doc, id(5));
    assert_eq!(children(&doc, id(4)), [id(5), copy]);
    let inside = children(&doc, copy);
    assert_eq!(inside.len(), 2);
    let first = doc.get_node(&inside[0]).unwrap();
    assert_eq!((first.opacity, first.parent), (0.5, Some(copy)));
    // It is a layer of its own.
    doc.edit(&Edit::Opacity { guid: inside[0], opacity: 0.2 }).unwrap();
    assert_eq!(doc.get_node(&id(6)).unwrap().opacity, 0.5);
    doc.undo();
    doc.undo();
    assert_same(&state(&doc), &before);
}

#[test]
fn a_duplicate_keeps_outlines_and_glyphs() {
    let mut d = layers();
    d.add(20, Some(8), "STAR", [0.0, 0.0, 10.0, 20.0]).fill_geometry = vec![outline(1)];
    d.text(21, 8, "hi", "NONE", [0.0, 0.0, 20.0, 20.0]).derived_glyphs = vec![glyph(0.0)];
    let mut doc = d.open();
    let star = duplicate(&mut doc, id(20));
    let text = duplicate(&mut doc, id(21));
    assert_eq!(doc.get_node(&star).unwrap().fill_geometry, [outline(1)]);
    assert_eq!(doc.get_node(&text).unwrap().derived_glyphs.len(), 1);
    // Each is scaled for itself.
    doc.edit(&Edit::Resize { guid: star, width: 20.0, height: 20.0 }).unwrap();
    doc.edit(&Edit::Resize { guid: id(20), width: 30.0, height: 20.0 }).unwrap();
    let blob = |guid| doc.get_node(&guid).unwrap().fill_geometry[0].blob_index as usize;
    assert_eq!(doc.blobs[blob(star)], common::line_blob(20.0, 20.0));
    assert_eq!(doc.blobs[blob(id(20))], common::line_blob(30.0, 20.0));
}

#[test]
fn deleting_closes_the_gap() {
    let mut doc = layers().open();
    let before = state(&doc);
    assert!(doc.edit(&delete(2)).unwrap());
    assert_eq!(rect(&doc, 1)[2], 40.0);
    assert_eq!(rect(&doc, 3)[0], 5.0);
    assert!(doc.get_node(&id(2)).is_none());
    assert!(doc.edit(&delete(2)).is_err());
    assert_eq!(doc.layer_count(), 9);
    assert!(doc.find_nodes(None, None, None, 100).iter().all(|n| n.guid != Guid::new(u32::MAX, u32::MAX)));
    assert!(doc.edited_layers().iter().all(|(old, _)| old.guid != id(2)));
    doc.undo();
    assert_same(&state(&doc), &before);
}

#[test]
fn an_empty_group_goes_with_its_last_layer() {
    let mut doc = layers().open();
    let before = state(&doc);
    doc.edit(&delete(6)).unwrap();
    assert_eq!(rect(&doc, 5), [40.0, 10.0, 20.0, 20.0], "a group fits its layers");
    doc.edit(&reparent(7, 8)).unwrap();
    assert!(doc.get_node(&id(5)).is_none());
    assert!(children(&doc, id(4)).is_empty());
    doc.undo();
    doc.undo();
    assert_same(&state(&doc), &before);
    // Frames stay.
    doc.edit(&delete(9)).unwrap();
    assert!(doc.get_node(&id(8)).is_some());
}

#[test]
fn moving_out_of_an_inner_group_keeps_the_outer_one() {
    let mut d = layers();
    d.add(20, Some(8), "GROUP", [0.0, 0.0, 10.0, 10.0]);
    d.add(21, Some(20), "GROUP", [0.0, 0.0, 10.0, 10.0]);
    d.add(22, Some(21), "RECTANGLE", [0.0, 0.0, 10.0, 10.0]);
    let mut doc = d.open();
    let before = state(&doc);
    doc.edit(&reparent(22, 20)).unwrap();
    assert_eq!(children(&doc, id(20)), [id(22)]);
    assert!(doc.get_node(&id(21)).is_none());
    doc.undo();
    assert_same(&state(&doc), &before);
}

#[test]
fn a_moved_layer_stays_at_its_place_on_the_page() {
    let mut d = layers();
    // Turned by a quarter.
    d.at(8).transform = Matrix2D { m00: 0.0, m01: -1.0, m02: 400.0, m10: 1.0, m11: 0.0, m12: 50.0 };
    let mut doc = d.open();
    let before = state(&doc);
    let corner = |doc: &Document, n: u32| {
        let t = doc.parent_world_transform(&id(n)).multiply(doc.get_node(&id(n)).unwrap().transform);
        [t.m02, t.m12]
    };
    let was = corner(&doc, 7);
    for parent in [8, 0, 4] {
        doc.edit(&reparent(7, parent)).unwrap();
        let is = corner(&doc, 7);
        assert!((0..2).all(|a| (is[a] - was[a]).abs() < 1e-3), "{is:?} {was:?}");
        assert_eq!(doc.get_node(&id(7)).unwrap().parent, Some(id(parent)));
    }
    for _ in 0..3 {
        doc.undo();
    }
    assert_same(&state(&doc), &before);
    // Auto-layout decides where it goes instead.
    doc.edit(&Edit::Reparent { guid: id(7), parent: id(1), index: Some(0) }).unwrap();
    assert_eq!(rect(&doc, 7), [5.0, 5.0, 20.0, 20.0]);
}

#[test]
fn layers_can_be_stacked_in_another_order() {
    let mut doc = layers().open();
    let to = |index| Edit::Reparent { guid: id(6), parent: id(5), index };
    assert!(!doc.edit(&to(Some(0))).unwrap());
    assert!(doc.edit(&to(None)).unwrap());
    assert_eq!(children(&doc, id(5)), [id(7), id(6)]);
    assert_eq!(rect(&doc, 6), [0.0, 0.0, 20.0, 20.0]);
}

#[test]
fn some_layers_have_to_stay() {
    let mut d = component();
    d.add(50, None, "FRAME", [0.0, 0.0, 10.0, 10.0]).auto_layout = Some(stack(Grid, 0.0, 0.0));
    d.add(51, None, "RECTANGLE", [0.0, 0.0, 10.0, 10.0]);
    d.add(52, None, "FRAME", [0.0, 0.0, 10.0, 10.0]);
    d.add(53, Some(52), "FRAME", [0.0, 0.0, 10.0, 10.0]);
    let mut doc = d.open();
    refused(&mut doc, &delete(0), "page");
    refused(&mut doc, &reparent(20, 10), "itself");
    refused(&mut doc, &reparent(51, 20), "copy of a component");
    refused(&mut doc, &reparent(51, 50), "grid");
    refused(&mut doc, &reparent(52, 51), "cannot hold");
    refused(&mut doc, &reparent(52, 53), "into itself");
    refused(&mut doc, &reparent(52, 52), "into itself");
    let guid = doc.new_guid();
    refused(&mut doc, &Edit::Duplicate { guid, of: id(10) }, "main component");
    refused(&mut doc, &Edit::Duplicate { guid, of: id(0) }, "page");
}

#[test]
fn copies_keep_showing_a_deleted_component() {
    let mut doc = component().open();
    let before = state(&doc);
    let shown = |doc: &Document| format!("{:?}", doc.get_node(&id(20)).unwrap());
    let copy = shown(&doc);
    let changes = doc.component_changes();
    doc.edit(&delete(10)).unwrap();
    assert_ne!(doc.component_changes(), changes);
    assert_eq!(children(&doc, id(0)), [id(20)], "it left the page");
    assert_eq!(shown(&doc), copy);
    assert!(doc.is_deleted(&id(10)) && doc.is_deleted(&id(11)) && !doc.is_deleted(&id(20)));
    assert!(doc.edited_layers().iter().all(|(old, _)| old.guid != id(10)));
    refused(&mut doc, &delete(10), "deleted");
    refused(&mut doc, &Edit::Opacity { guid: id(11), opacity: 0.5 }, "deleted");
    refused(&mut doc, &reparent(10, 0), "deleted");
    refused(&mut doc, &reparent(20, 10), "not on a page");
    assert!(doc.find_nodes(None, Some("SYMBOL"), None, 10).is_empty(), "it is on no page");
    // It goes with its last copy.
    let second = duplicate(&mut doc, id(20));
    doc.edit(&delete(20)).unwrap();
    assert!(doc.get_node(&id(12)).is_some());
    doc.edit(&Edit::Delete { guid: second }).unwrap();
    assert!(doc.get_node(&id(10)).is_none() && doc.get_node(&id(12)).is_none());
    assert_eq!(doc.layer_count(), 1);
    while doc.undo().is_some() {}
    assert_same(&state(&doc), &before);
}

#[test]
fn a_deleted_component_keeps_those_inside_it_and_its_variants() {
    let mut d = component();
    // Set 30 of components 31, with a copy of 10, and 32. Only 31 has a copy, 40.
    d.add(30, None, "FRAME", [0.0, 100.0, 100.0, 100.0]).is_state_group = true;
    d.add(31, Some(30), "SYMBOL", [0.0, 0.0, 80.0, 20.0]);
    d.add(33, Some(31), "INSTANCE", [0.0, 0.0, 80.0, 20.0]).symbol_id = Some(id(10));
    d.add(32, Some(30), "SYMBOL", [0.0, 50.0, 80.0, 20.0]);
    d.add(40, None, "INSTANCE", [500.0, 0.0, 80.0, 20.0]).symbol_id = Some(id(31));
    let mut doc = d.open();
    let before = state(&doc);
    for n in [20, 10, 30] {
        doc.edit(&delete(n)).unwrap();
    }
    assert_eq!(children(&doc, id(0)), [id(40)]);
    assert!([10, 12, 30, 31, 32, 33].iter().all(|n| doc.get_node(&id(*n)).is_some()));
    doc.edit(&delete(40)).unwrap();
    assert_eq!(doc.layer_count(), 1, "nothing shows any of them");
    while doc.undo().is_some() {}
    assert_same(&state(&doc), &before);
}

/// What was pasted, without the GUIDs, and where it is on the page.
fn look(doc: &Document, guid: Guid) -> String {
    let node = doc.get_node(&guid).unwrap();
    let inside: Vec<String> = node.children.iter().map(|c| look(doc, *c)).collect();
    let b = node.abs_bounds;
    format!("{} {:?} {:?} {:?} {:?} {inside:?}", node.node_type, b, node.fills, node.text, node.fill_geometry)
}

#[test]
fn copied_layers_stay_as_they_were() {
    let mut doc = layers().open();
    let fill = |n: u32, v: f32| {
        let color = ponte_core::Color::new(v, v, v, 1.0);
        Edit::Fills { guid: id(n), fills: vec![Paint::Solid { color, opacity: 1.0, visible: true, blend_mode: None, variable_ref: None }] }
    };
    doc.edit(&fill(6, 0.25)).unwrap();
    // The order in which they were selected does not matter.
    let copied = doc.copy(&[id(9), id(5)]).unwrap();
    assert_eq!(copied.count(), 2);
    assert!(copied.has(&id(9)) && copied.has(&id(6)) && !copied.has(&id(4)));
    let b = copied.bounds();
    assert_eq!([b.x, b.y, b.width, b.height], [110.0, 55.0, 305.0, 75.0]);
    let old = [id(5), id(9)].map(|g| look(&doc, g));

    // Changed, then deleted: it makes no difference.
    doc.edit(&fill(6, 0.75)).unwrap();
    doc.edit(&Edit::Move { guid: id(9), x: 50.0, y: 50.0 }).unwrap();
    doc.edit_all(&[delete(5), delete(9)]).unwrap();
    let before = state(&doc);
    let new = doc.paste(&copied, id(0), Some(1), (0.0, 0.0)).unwrap();
    assert_eq!(children(&doc, id(0)), [id(1), new[0], new[1], id(4), id(8)]);
    assert_eq!([look(&doc, new[0]), look(&doc, new[1])], old.clone().map(|o| o));
    assert_eq!(doc.done_layers(), new);
    let after = state(&doc);
    doc.undo().unwrap();
    assert_same(&state(&doc), &before);
    doc.redo().unwrap();
    assert_same(&state(&doc), &after);

    // Again, into a frame, and further on. They are other layers.
    let more = doc.paste(&copied, id(4), None, (7.0, -3.0)).unwrap();
    assert!(new.iter().all(|g| !more.contains(g)));
    assert_eq!(children(&doc, id(4)), more);
    let corner = |g: Guid| doc.get_node(&g).map(|n| [n.abs_bounds.x, n.abs_bounds.y]).unwrap();
    assert_eq!([corner(more[0]), corner(more[1])], [[117.0, 107.0], [412.0, 52.0]]);
    check_tree(&doc);
}

#[test]
fn layers_pasted_into_a_row_are_laid_out() {
    let mut doc = layers().open();
    let copied = doc.copy(&[id(6), id(9)]).unwrap();
    let new = doc.paste(&copied, id(1), Some(1), (0.0, 0.0)).unwrap();
    assert_eq!(children(&doc, id(1)), [id(2), new[0], new[1], id(3)]);
    let x = |g: Guid| doc.get_node(&g).unwrap().transform.m02;
    assert_eq!([id(2), new[0], new[1], id(3)].map(x), [5.0, 45.0, 75.0, 95.0]);
    assert_eq!(rect(&doc, 1)[2], 130.0);
}

#[test]
fn a_layer_of_a_component_can_be_pasted_elsewhere() {
    let mut doc = component().open();
    let copied = doc.copy(&[id(12)]).unwrap();
    let inside = doc.paste(&copied, id(10), None, (0.0, 0.0)).unwrap()[0];
    assert_ne!(inside, id(12));
    assert_eq!(rect(&doc, 20)[2], 140.0);
    let new = doc.paste(&copied, id(0), None, (0.0, 0.0)).unwrap()[0];
    assert_eq!(doc.get_node(&new).unwrap().derived_glyphs.len(), 1);
    // It is no part of the component.
    doc.edit(&Edit::Text { guid: new, text: "Hi".into() }).unwrap();
    assert_eq!(doc.get_node(&id(12)).unwrap().text.as_deref(), Some("Hello"));
}

#[test]
fn some_layers_cannot_be_copied_or_pasted() {
    let mut doc = component().open();
    for (n, why) in [(0, "is a page"), (10, "main component"), (99, "not found")] {
        let error = doc.copy(&[id(n)]).unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
    }
    let fails = |doc: &mut Document, copied, why: &str| {
        let before = state(doc);
        let error = doc.paste(copied, id(0), None, (0.0, 0.0)).unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
        assert_same(&state(doc), &before);
    };
    let copied = doc.copy(&[id(20)]).unwrap();
    fails(&mut component().open(), &copied, "loaded again");

    // The last copy of a deleted component takes it along.
    doc.edit(&delete(10)).unwrap();
    let new = doc.paste(&copied, id(0), None, (0.0, 0.0)).unwrap();
    doc.edit_all(&[delete(20), Edit::Delete { guid: new[0] }]).unwrap();
    fails(&mut doc, &copied, "which was deleted since");
    doc.undo().unwrap();
    doc.paste(&copied, id(0), None, (0.0, 0.0)).unwrap();
}

#[test]
fn a_pasted_copy_shows_its_component_as_it_is_now() {
    let mut doc = component().open();
    let copied = doc.copy(&[id(20)]).unwrap();
    doc.edit(&Edit::Text { guid: id(12), text: "Hello you".into() }).unwrap();
    let new = doc.paste(&copied, id(0), None, (0.0, 0.0)).unwrap()[0];
    let shown = |doc: &Document, g: Guid| format!("{:?}", doc.get_node(&g).unwrap().derived_symbol_data);
    assert_eq!(shown(&doc, new), shown(&doc, id(20)));
}

#[test]
fn several_layers_are_duplicated_in_one_step() {
    let mut doc = layers().open();
    let before = state(&doc);
    let new = doc.duplicate(&[id(5), id(9)]).unwrap();
    assert_eq!((children(&doc, id(4)), children(&doc, id(8))), (vec![id(5), new[0]], vec![id(9), new[1]]));
    check_tree(&doc);
    assert_eq!(doc.done_layers(), new);
    doc.undo().unwrap();
    assert_same(&state(&doc), &before);
    assert!(!doc.can_undo());
    // All or none.
    assert!(doc.duplicate(&[id(5), id(0)]).is_err());
    assert_same(&state(&doc), &before);
}

#[test]
fn a_duplicated_copy_follows_its_component() {
    let mut doc = component().open();
    let copy = duplicate(&mut doc, id(20));
    doc.edit(&Edit::Resize { guid: id(10), width: 150.0, height: 40.0 }).unwrap();
    assert_eq!(doc.get_node(&copy).unwrap().width, 150.0);
    let content = |guid: Guid| format!("{:?}", doc.get_node(&guid).unwrap().derived_symbol_data);
    assert_eq!(content(copy), content(id(20)));
}

#[test]
fn duplicated_and_pasted_copies_keep_a_size_of_their_own() {
    let mut d = component();
    d.at(10).auto_layout = None;
    let mut doc = d.open();
    let resize = |n, width| Edit::Resize { guid: id(n), width, height: 20.0 };
    let paste = |doc: &mut Document, copied| doc.paste(copied, id(0), None, (0.0, 0.0)).unwrap()[0];
    let follows = doc.copy(&[id(20)]).unwrap();
    doc.edit(&resize(20, 150.0)).unwrap();
    // It was copied before its component came to have its size.
    let copied = doc.copy(&[id(20)]).unwrap();
    doc.edit(&resize(10, 150.0)).unwrap();
    let own = [id(20), duplicate(&mut doc, id(20)), paste(&mut doc, &copied)];
    doc.edit(&resize(10, 120.0)).unwrap();
    let widths = |doc: &Document, layers: &[Guid]| -> Vec<f32> {
        layers.iter().map(|g| doc.get_node(g).unwrap().width).collect()
    };
    assert_eq!(widths(&doc, &own), [150.0; 3]);
    // One that followed still does.
    doc.edit(&resize(10, 80.0)).unwrap();
    let copy = paste(&mut doc, &follows);
    doc.edit(&resize(10, 90.0)).unwrap();
    assert_eq!(widths(&doc, &[copy]), [90.0]);
}

#[test]
fn a_duplicate_is_not_the_layer_that_copies_of_a_component_change() {
    let mut d = layers();
    d.at(9).override_key = Some(id(77));
    let mut doc = d.open();
    let copy = duplicate(&mut doc, id(9));
    assert_eq!(doc.get_node(&copy).unwrap().override_key, None);
}

#[test]
fn a_moved_copy_follows_its_component_as_its_new_parent_allows() {
    let mut d = component();
    d.add(30, None, "FRAME", [0.0, 100.0, 80.0, 20.0]).auto_layout = Some(row(0.0, 0.0));
    let filling = d.add(31, Some(30), "INSTANCE", [0.0, 0.0, 80.0, 20.0]);
    filling.symbol_id = Some(id(10));
    filling.layout_child.grow = 1.0;
    d.at(20).layout_child.grow = 1.0;
    let wider = Edit::Resize { guid: id(10), width: 150.0, height: 20.0 };
    let mut doc = d.open();
    doc.edit(&wider).unwrap();
    assert_eq!(doc.get_node(&id(31)).unwrap().width, 80.0, "it fills the frame");
    doc.undo();
    doc.edit(&reparent(31, 0)).unwrap();
    doc.edit(&wider).unwrap();
    assert_eq!(doc.get_node(&id(31)).unwrap().width, 150.0);
    doc.undo();
    // Its content is that of a copy which was always on the page.
    doc.edit(&Edit::Text { guid: id(12), text: "Hello again".into() }).unwrap();
    let shown = |n: u32| {
        let copy = doc.get_node(&id(n)).unwrap();
        format!("{} {:?}", copy.width, copy.derived_symbol_data)
    };
    assert_eq!(shown(31), shown(20));
}

#[test]
fn a_boolean_shape_follows_its_operands() {
    let mut d = layers();
    d.add(20, None, "BOOLEAN_OPERATION", [0.0, 0.0, 40.0, 40.0]).boolean_operation =
        Some(BooleanOperation::Union);
    d.add(21, Some(20), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
    d.add(22, Some(20), "RECTANGLE", [20.0, 20.0, 20.0, 20.0]);
    d.at(20).fill_geometry = vec![outline(1)];
    d.text(23, 8, "hi", "NONE", [0.0, 0.0, 20.0, 20.0]);
    let mut doc = d.open();
    let before = state(&doc);
    let has_outline = |doc: &Document, guid| !doc.get_node(&guid).unwrap().fill_geometry.is_empty();

    let copy = duplicate(&mut doc, id(20));
    assert!(has_outline(&doc, copy), "nothing in it changed");
    let operand = children(&doc, copy)[0];
    doc.edit(&Edit::Move { guid: operand, x: 3.0, y: 0.0 }).unwrap();
    assert!(!has_outline(&doc, copy) && has_outline(&doc, id(20)));

    doc.edit(&reparent(9, 20)).unwrap();
    assert!(!has_outline(&doc, id(20)));
    refused(&mut doc, &reparent(23, 20), "it contains text");
    for n in [9, 21, 22] {
        doc.edit(&delete(n)).unwrap();
    }
    assert!(doc.get_node(&id(20)).is_none(), "nothing is left to combine");
    while doc.undo().is_some() {}
    assert_same(&state(&doc), &before);
}

#[test]
fn layers_cannot_be_nested_without_end() {
    let mut doc = layers().open();
    let mut parent = id(8);
    let mut depth = 1;
    loop {
        let guid = doc.new_guid();
        let layer = NewLayer::new(LayerKind::Frame);
        if doc.edit(&Edit::Create { guid, parent, index: None, layer }).is_err() {
            break;
        }
        parent = guid;
        depth += 1;
    }
    assert_eq!(depth, 60);
    refused(&mut doc, &reparent(8, 4), "nested");
}

#[test]
fn several_edits_are_one_step_or_none() {
    let mut doc = layers().open();
    let before = state(&doc);
    let guid = doc.new_guid();
    let layer = NewLayer { fills: Some(Vec::<Paint>::new()), ..NewLayer::new(LayerKind::Frame) };
    // Wrap two layers in a new frame.
    let wrap = [
        Edit::Create { guid, parent: id(4), index: None, layer },
        Edit::Reparent { guid: id(6), parent: guid, index: None },
        Edit::Reparent { guid: id(7), parent: guid, index: None },
    ];
    let mut wrong = wrap.to_vec();
    wrong.push(delete(99));
    assert!(doc.edit_all(&wrong).is_err());
    assert_same(&state(&doc), &before);
    assert!(!doc.can_undo());

    assert!(doc.edit_all(&wrap).unwrap());
    assert_eq!(children(&doc, id(4)), [guid]);
    let after = state(&doc);
    doc.undo().unwrap();
    assert_same(&state(&doc), &before);
    assert!(!doc.can_undo());
    doc.redo().unwrap();
    assert_same(&state(&doc), &after);
    assert!(!doc.edit_all(&[]).unwrap());
}

#[test]
fn a_step_names_every_layer_that_was_edited() {
    let mut doc = layers().open();
    doc.edit_all(&[delete(6), delete(9), Edit::Opacity { guid: id(2), opacity: 0.5 }]).unwrap();
    assert_eq!(doc.done_layers(), [id(6), id(9), id(2)]);
    assert_eq!(doc.undo(), Some(id(6)));
    assert_eq!(doc.undone_layers(), [id(6), id(9), id(2)]);
    assert!(doc.done_layers().is_empty());
    assert_eq!(doc.redo(), Some(id(6)));
    assert_eq!(doc.done_layers(), [id(6), id(9), id(2)]);
    assert!(doc.undone_layers().is_empty());

    // Each is named once, however often it is edited.
    let twice = [0.2, 0.4].map(|opacity| Edit::Opacity { guid: id(3), opacity });
    doc.edit_all(&twice).unwrap();
    assert_eq!(doc.done_layers(), [id(3)]);
}

#[test]
fn a_moved_copy_follows_its_component_as_its_new_parent_lets_it() {
    // Row 1 decides how wide copy 20 is. Frame 8 does not, so there it grows with its content.
    let mut d = component();
    d.nodes.extend(layers().nodes);
    d.add(1, None, "FRAME", [0.0, 0.0, 200.0, 30.0]).auto_layout = Some(row(10.0, 5.0));
    let copy = d.nodes.get_mut(&id(20)).unwrap();
    (copy.parent, copy.width, copy.layout_child.grow) = (Some(id(1)), 190.0, 1.0);
    d.nodes.get_mut(&id(1)).unwrap().children = vec![id(20)];
    let mut doc = d.open();
    doc.edit(&reparent(20, 8)).unwrap();
    doc.edit(&Edit::Text { guid: id(12), text: "Hello you".into() }).unwrap();
    assert_eq!((rect(&doc, 10)[2], rect(&doc, 20)[2]), (120.0, 230.0));
}

#[test]
fn an_attempt_leaves_no_layer_behind() {
    let mut doc = component().open();
    let copy = duplicate(&mut doc, id(20));
    doc.undo();
    let before = state(&doc);
    doc.attempt(|doc| {
        let new = create(doc, id(0), None, NewLayer::new(LayerKind::Frame));
        doc.edit(&Edit::Duplicate { guid: copy, of: id(20) }).unwrap();
        doc.edit(&Edit::Reparent { guid: id(20), parent: new, index: None }).unwrap();
        doc.edit(&delete(10)).unwrap();
        assert!(doc.is_deleted(&id(10)));
        doc.edit(&Edit::Delete { guid: new }).unwrap();
    });
    assert_same(&state(&doc), &before);
    assert!(!doc.is_deleted(&id(10)) && !doc.is_created(&copy) && !doc.can_undo());
    assert!(doc.redo().is_some() && doc.is_created(&copy));
}

/// Small deterministic generator, so that failures can be reproduced from the seed.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % n as u64) as usize
    }

    fn layer(&mut self, doc: &Document) -> Guid {
        let mut all: Vec<Guid> = doc.guid_to_idx.keys().copied().collect();
        all.sort();
        all[self.below(all.len())]
    }

    fn edit(&mut self, doc: &mut Document) -> Edit {
        let guid = self.layer(doc);
        let index = [None, Some(self.below(3))][self.below(2)];
        let v = self.below(150) as f32;
        match self.below(19) {
            18 => {
                let mut mains: Vec<_> = doc.guid_to_idx.keys().copied()
                    .filter(|g| doc.get_node(g).is_some_and(|n| n.node_type == "SYMBOL"))
                    .collect();
                mains.sort();
                let component = if mains.is_empty() { guid } else { mains[self.below(mains.len())] };
                Edit::Place { guid: doc.new_guid(), component, parent: guid, index, x: v, y: 3.0 }
            }
            14.. => random_setting(&mut |n| self.below(n as usize) as u32, guid),
            0 | 1 => {
                let kinds = [LayerKind::Frame, LayerKind::Rectangle, LayerKind::Ellipse, LayerKind::Text];
                let kind = kinds[self.below(4)];
                let layer = NewLayer {
                    x: v,
                    width: (self.below(2) == 0).then_some(v),
                    text: (kind == LayerKind::Text).then(|| "some words".into()),
                    name: (self.below(3) == 0).then(|| "Mine".into()),
                    ..NewLayer::new(kind)
                };
                Edit::Create { guid: doc.new_guid(), parent: guid, index, layer }
            }
            2 | 3 => Edit::Duplicate { guid: doc.new_guid(), of: guid },
            4 | 5 => Edit::Delete { guid },
            6..=8 => Edit::Reparent { guid, parent: self.layer(doc), index },
            9 => Edit::Move { guid, x: v, y: 3.0 },
            10 => Edit::Resize { guid, width: v, height: 30.0 },
            11 => Edit::Reorder { guid, index: self.below(3) },
            12 => Edit::Text { guid, text: "word ".repeat(self.below(5)) },
            _ => Edit::Visible { guid, visible: self.below(2) == 0 },
        }
    }
}

/// Edits, copies and pastes at random.
struct Hand {
    rng: Rng,
    copied: Option<Copied>,
    pasted: usize,
    dragged: usize,
    grouped: usize,
    combined: usize,
    ungrouped: usize,
}

impl Hand {
    fn new(seed: u64) -> Self {
        Self { rng: Rng(seed), copied: None, pasted: 0, dragged: 0, grouped: 0, combined: 0, ungrouped: 0 }
    }

    /// Up to three layers that are not inside each other.
    fn outermost(&mut self, doc: &Document) -> Vec<Guid> {
        let rng = &mut self.rng;
        let some: BTreeSet<Guid> = (0..=rng.below(3)).map(|_| rng.layer(doc)).collect();
        let parent = |g: &Guid| doc.get_node(g).and_then(|n| n.parent);
        let is_inside = |g: &Guid| std::iter::successors(parent(g), parent).any(|p| some.contains(&p));
        some.iter().copied().filter(|g| !is_inside(g)).collect()
    }

    /// Returns whether the document changed, whether layers came, went or moved, and what was done.
    fn act(&mut self, doc: &mut Document) -> (bool, bool, String) {
        let rng = &mut self.rng;
        match rng.below(12) {
            10 => {
                let operation = [None, None].into_iter().chain(BooleanOperation::ALL.map(Some)).nth(rng.below(6)).flatten();
                let some = self.outermost(doc);
                let is_done = doc.group(&some, operation).is_ok();
                self.grouped += usize::from(is_done);
                self.combined += usize::from(is_done && operation.is_some());
                (is_done, is_done, format!("group {some:?} as {operation:?}"))
            }
            11 => {
                let mut groups: Vec<Guid> = doc.guid_to_idx.keys().copied().collect();
                groups.retain(|g| doc.get_node(g).is_some_and(|n| n.is_group() || n.is_boolean()));
                groups.sort();
                if groups.is_empty() {
                    return (false, false, "nothing to ungroup".into());
                }
                let group = groups[rng.below(groups.len())];
                let is_done = doc.ungroup(&[group]).is_ok();
                self.ungrouped += usize::from(is_done);
                (is_done, is_done, format!("ungroup {group}"))
            }
            0 => {
                let tops = self.outermost(doc);
                self.copied = doc.copy(&tops).ok().or(self.copied.take());
                (false, false, format!("copy {tops:?}"))
            }
            1 | 2 if self.copied.is_some() => {
                let (parent, index) = (rng.layer(doc), [None, Some(rng.below(3))][rng.below(2)]);
                let by = (rng.below(50) as f32, 0.0);
                let is_done = doc.paste(self.copied.as_ref().unwrap(), parent, index, by).is_ok();
                self.pasted += usize::from(is_done);
                (is_done, is_done, format!("paste into {parent} at {index:?}"))
            }
            3 => {
                let parent = rng.layer(doc);
                let some = self.outermost(doc);
                let rng = &mut self.rng;
                let mut last = false;
                // The way there does not count.
                for _ in 0..=rng.below(2) {
                    let corner = (rng.below(90) as f32, rng.below(90) as f32);
                    let layers: Vec<Dragged> =
                        some.iter().map(|g| Dragged { guid: *g, corner, stays: false }).collect();
                    let before = [rng.layer(doc), rng.layer(doc)];
                    last = doc.drag_into_live(parent, &before, &layers).unwrap_or(false);
                }
                doc.end_gesture();
                self.dragged += usize::from(last);
                (last, last, format!("drag {some:?} into {parent}"))
            }
            _ => {
                let edit = rng.edit(doc);
                let changed = doc.edit(&edit).unwrap_or(false);
                (changed, changed && edit.is_structural(), format!("{edit:?}"))
            }
        }
    }
}

/// Every layer refers to its parent, which has it once, and nothing refers to a missing one.
#[track_caller]
fn check_tree(doc: &Document) {
    for (guid, &idx) in &doc.guid_to_idx {
        let node = &doc.nodes[idx];
        assert_eq!(node.guid, *guid);
        if let Some(parent) = node.parent {
            let siblings = &doc.get_node(&parent).unwrap().children;
            assert_eq!(siblings.iter().filter(|c| *c == guid).count(), 1);
        }
        assert!(node.children.iter().all(|c| doc.get_node(c).is_some_and(|c| c.parent == Some(*guid))));
    }
}

/// Everything that layers can be in: rows, columns, groups, components and shapes.
fn everything(seed: u64) -> Document {
    let mut d = component();
    d.nodes.extend(layers().nodes);
    d.add(30, None, "BOOLEAN_OPERATION", [0.0, 0.0, 40.0, 40.0]).boolean_operation = Some(BooleanOperation::Subtract);
    d.add(31, Some(30), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
    d.add(32, Some(30), "ELLIPSE", [20.0, 20.0, 20.0, 20.0]);
    d.at(30).fill_geometry = vec![outline(1)];
    turn(d.at(5));
    d.at(1).auto_layout.as_mut().unwrap().direction = [Horizontal, Vertical][seed as usize % 2];
    d.open()
}

/// They are planned together, which has to give the same as one after the other.
#[test]
fn layers_that_are_dragged_together_end_like_those_dragged_one_by_one() {
    let (mut into, mut refused, mut ordered) = (0, 0, 0);
    for seed in 0..600 {
        let (mut hand, mut doc, mut other) = (Hand::new(seed), everything(seed), everything(seed));
        let some = hand.outermost(&doc);
        let parent = hand.rng.layer(&doc);
        let before = [hand.rng.layer(&doc), hand.rng.layer(&doc)];
        let mut corner = || (hand.rng.below(90) as f32, hand.rng.below(90) as f32);
        let layers: Vec<Dragged> = some.iter().map(|g| Dragged { guid: *g, corner: corner(), stays: false }).collect();
        let one_by_one = some.iter().try_for_each(|guid| {
            let siblings: Vec<Guid> = children(&other, parent).into_iter().filter(|c| c != guid).collect();
            let index = before.iter().find_map(|next| siblings.iter().position(|c| c == next));
            other.edit(&Edit::Reparent { guid: *guid, parent, index }).map(|_| ())
        });
        let together = doc.drag_into_live(parent, &before, &layers);
        assert_eq!(together.is_ok(), one_by_one.is_ok(), "seed {seed}: {some:?} into {parent}: {together:?}");
        if one_by_one.is_err() {
            refused += 1;
            continue;
        }
        into += 1;
        let there: Vec<Dragged> = layers.iter().map(|layer| Dragged { stays: true, ..*layer }).collect();
        other.drag_into_live(parent, &[], &there).unwrap();
        assert_same(&state(&doc), &state(&other));
    }
    let row_of_many = || {
        let mut d = Doc::default();
        d.add(1, None, "FRAME", [0.0, 0.0, 80.0, 30.0]).auto_layout = Some(hug(row(10.0, 5.0)));
        for n in 2..10 {
            d.add(n, Some(1), "FRAME", [0.0, 5.0, 10.0 * n as f32, 20.0]).visible = n % 4 != 0;
        }
        d.open()
    };
    for seed in 0..60 {
        let mut rng = Rng(seed);
        let (mut doc, mut other) = (row_of_many(), row_of_many());
        let edits: Vec<Edit> =
            (0..3).map(|_| Edit::Reorder { guid: id([2, 3, 5, 6, 7, 9][rng.below(6)]), index: rng.below(7) }).collect();
        ordered += usize::from(doc.drag_live(&edits).unwrap());
        other.edit_all(&edits).unwrap();
        assert_same(&state(&doc), &state(&other));
    }
    assert!(into > 100 && refused > 100 && ordered > 40, "{into} drags, {refused} refused, {ordered} in a row");
}

#[test]
fn any_sequence_can_be_undone_and_redone() {
    let (mut structural, mut pasted, mut dragged, mut grouped) = (0, 0, 0, [0; 3]);
    for seed in 0..250 {
        let mut hand = Hand::new(seed);
        let mut doc = everything(seed);
        let mut states = vec![state(&doc)];
        for _ in 0..25 {
            let (changed, is_structural, what) = hand.act(&mut doc);
            if changed {
                structural += usize::from(is_structural);
                states.push(state(&doc));
            }
            assert!(state(&doc) == *states.last().unwrap(), "seed {seed}: {what}");
            check_tree(&doc);
        }
        pasted += hand.pasted;
        dragged += hand.dragged;
        for (all, new) in grouped.iter_mut().zip([hand.grouped, hand.combined, hand.ungrouped]) {
            *all += new;
        }
        for s in states.iter().rev().skip(1) {
            doc.undo().unwrap();
            assert!(state(&doc) == *s, "seed {seed}: undo");
        }
        assert!(!doc.can_undo() && !doc.has_unsaved_changes());
        for s in &states[1..] {
            doc.redo().unwrap();
            assert!(state(&doc) == *s, "seed {seed}: redo");
        }
    }
    assert!(structural > 1_000, "only {structural} edits were not refused");
    assert!(pasted > 200, "only {pasted} pastes were not refused");
    assert!(dragged > 80, "only {dragged} drags were not refused");
    assert!(grouped.iter().all(|n| *n > 50), "only {grouped:?} groups, shapes and ungrouped ones");
}

#[test]
fn a_layer_can_be_dragged_into_another_parent() {
    let mut doc = layers().open();
    let before = state(&doc);
    doc.edit_live(&reparent(2, 8)).unwrap();
    doc.edit_live(&reparent(2, 4)).unwrap();
    doc.edit_live(&Edit::Reparent { guid: id(2), parent: id(1), index: None }).unwrap();
    assert_eq!(children(&doc, id(1)), [id(3), id(2)]);
    doc.cancel_gesture();
    assert_same(&state(&doc), &before);
    doc.edit_live(&reparent(2, 8)).unwrap();
    doc.edit_live(&reparent(2, 4)).unwrap();
    doc.end_gesture();
    assert_eq!(children(&doc, id(4)), [id(5), id(2)]);
    doc.undo().unwrap();
    assert_same(&state(&doc), &before);
    assert!(!doc.can_undo());
}

/// A quarter turn to the right around the corner.
fn turn(node: &mut DesignNode) {
    (node.transform.m00, node.transform.m01, node.transform.m10, node.transform.m11) = (0.0, -1.0, 1.0, 0.0);
}

/// Where every layer without layers in it is on the page, and how it is turned there.
fn picture(doc: &Document) -> BTreeMap<Guid, Matrix2D> {
    let leaves = doc.nodes.iter().filter(|n| n.children.is_empty() && doc.guid_to_idx.contains_key(&n.guid));
    leaves.map(|n| (n.guid, doc.parent_world_transform(&n.guid).multiply(n.transform))).collect()
}

#[test]
fn layers_of_a_row_are_grouped_where_they_are() {
    let mut doc = layers().open();
    let (before, seen) = (state(&doc), picture(&doc));
    let group = doc.group(&[id(3), id(2)], None).unwrap();
    // The first finding of the plan: one by one, they end at -75 and -35.
    assert_eq!((corner(&doc, 2), corner(&doc, 3)), ([5.0, 5.0], [45.0, 5.0]));
    assert_eq!((children(&doc, id(1)), children(&doc, group)), (vec![group], vec![id(2), id(3)]));
    assert_eq!((rect(&doc, 1), picture(&doc)), ([0.0, 0.0, 80.0, 30.0], seen));
    let node = doc.get_node(&group).unwrap();
    assert_eq!((node.name.as_str(), node.is_group(), node.width, node.height), ("Group", true, 70.0, 20.0));
    assert_eq!(doc.done_layers(), [group, id(3), id(2)]);
    // It is a layer of the row like any other, and fits what is in it.
    doc.edit(&Edit::Resize { guid: id(3), width: 50.0, height: 20.0 }).unwrap();
    assert_eq!(rect(&doc, 1)[2], 100.0);
    doc.undo().unwrap();
    assert_eq!(doc.ungroup(&[group]).unwrap(), [id(2), id(3)]);
    assert_same(&state(&doc), &before);
    doc.undo().unwrap();
    doc.undo().unwrap();
    assert_same(&state(&doc), &before);
    assert!(!doc.can_undo());
}

/// A group that can be seen takes room in a row, and makes a group around it larger.
#[test]
fn hidden_layers_stay_out_of_the_way_in_a_group() {
    let open = || {
        let mut d = layers();
        for (n, parent) in [(30, 1), (31, 1), (32, 5), (33, 5)] {
            d.add(n, Some(parent), "RECTANGLE", [200.0, 200.0, 40.0, 40.0]).visible = false;
        }
        d.open()
    };
    for operation in [None, Some(BooleanOperation::Union)] {
        for hidden in [[30, 31], [32, 33]] {
            let mut doc = open();
            let before = state(&doc);
            let places = |doc: &Document| [1, 2, 3, 4, 5, 6, 7].map(|n| rect(doc, n));
            let seen = places(&doc);
            let group = doc.group(&hidden.map(id), operation).unwrap();
            assert_eq!(places(&doc), seen, "{hidden:?} {operation:?}");
            assert!(!doc.get_node(&group).unwrap().visible);
            // It has their size, for when it is shown.
            assert_eq!(doc.get_node(&group).unwrap().width, 40.0);
            doc.ungroup(&[group]).unwrap();
            assert_same(&state(&doc), &before);
        }
        // One that can be seen is enough.
        let mut doc = open();
        let group = doc.group(&[id(7), id(32)], operation).unwrap();
        assert!(doc.get_node(&group).unwrap().visible);
        assert_eq!([4, 5, 6].map(|n| rect(&doc, n)), [4, 5, 6].map(|n| rect(&open(), n)));
    }
}

#[test]
fn layers_of_several_parents_are_grouped_in_that_of_the_topmost() {
    let mut d = layers();
    turn(d.at(4));
    d.at(2).transform.m01 = 0.5;
    let mut doc = d.open();
    let (before, seen) = (state(&doc), picture(&doc));
    // Group 5 is left empty and goes away. What was in it was turned with frame 4.
    let group = doc.group(&[id(9), id(6), id(7)], None).unwrap();
    assert!(doc.get_node(&id(5)).is_none());
    assert_eq!((children(&doc, id(8)), children(&doc, group)), (vec![group], [6, 7, 9].map(id).to_vec()));
    assert_eq!(picture(&doc), BTreeMap::from_iter(seen.clone().into_iter().chain([(id(4), picture(&doc)[&id(4)])])));
    doc.ungroup(&[group]).unwrap();
    assert_eq!(picture(&doc)[&id(6)], seen[&id(6)]);
    // Into the turned frame, from a page that is not.
    doc.undo().unwrap();
    doc.undo().unwrap();
    assert_same(&state(&doc), &before);
    let mut d = layers();
    turn(d.at(8));
    let mut doc = d.open();
    let seen = picture(&doc);
    let group = doc.group(&[id(2), id(9)], None).unwrap();
    assert_eq!(children(&doc, id(8)), [group]);
    assert_eq!((picture(&doc)[&id(2)], picture(&doc)[&id(9)]), (seen[&id(2)], seen[&id(9)]));
}

#[test]
fn a_group_is_taken_apart_without_changing_the_picture() {
    let mut d = layers();
    turn(d.at(5));
    d.at(5).opacity = 0.5;
    d.at(6).opacity = 0.5;
    let mut doc = d.open();
    let (before, seen) = (state(&doc), picture(&doc));
    let above = duplicate(&mut doc, id(5));
    doc.ungroup(&[id(5)]).unwrap();
    assert_eq!(children(&doc, id(4)), [id(6), id(7), above]);
    assert_eq!([id(6), id(7)].map(|g| picture(&doc)[&g]), [id(6), id(7)].map(|g| seen[&g]));
    assert_eq!([6, 7].map(|n| doc.get_node(&id(n)).unwrap().opacity), [0.25, 0.5]);
    doc.undo().unwrap();
    doc.undo().unwrap();
    assert_same(&state(&doc), &before);

    // What a hidden group hides stays hidden.
    doc.edit(&Edit::Visible { guid: id(5), visible: false }).unwrap();
    doc.ungroup(&[id(5)]).unwrap();
    assert!([6, 7].iter().all(|n| !doc.get_node(&id(*n)).unwrap().visible));
}

#[test]
fn layers_are_combined_into_a_shape_that_looks_like_one_of_them() {
    let red = common::solid();
    let shadow = Effect::DropShadow { color: None, offset_x: 1.0, offset_y: 2.0, radius: 3.0, spread: 0.0, visible: true };
    for operation in BooleanOperation::ALL {
        let mut d = layers();
        d.add(12, Some(4), "ELLIPSE", [100.0, 50.0, 40.0, 40.0]);
        // Figma uses the topmost layer, or the one that the others are cut out of.
        let model = d.at(if operation == BooleanOperation::Subtract { 6 } else { 12 });
        (model.fills, model.stroke_weight, model.effects) = (vec![red.clone()], 3.0, vec![shadow.clone()]);
        let mut doc = d.open();
        let before = state(&doc);
        let shape = doc.group(&[id(12), id(5)], Some(operation)).unwrap();
        let node = doc.get_node(&shape).unwrap();
        assert_eq!((node.boolean_operation, node.name.as_str()), (Some(operation), operation.label()));
        assert_eq!((&node.fills, node.stroke_weight, &node.effects), (&vec![red.clone()], 3.0, &vec![shadow.clone()]));
        let place = [node.transform.m02, node.transform.m12, node.width, node.height];
        assert_eq!((place, &node.children), ([10.0, 10.0, 130.0, 80.0], &vec![id(5), id(12)]));
        // Its operands can be edited as those of a shape of the design, and it can be taken apart.
        doc.edit(&Edit::Move { guid: id(12), x: 50.0, y: 40.0 }).unwrap();
        doc.undo().unwrap();
        doc.ungroup(&[shape]).unwrap();
        assert_same(&state(&doc), &before);
    }
}

#[test]
fn some_layers_cannot_be_grouped_or_combined() {
    let mut d = component();
    d.nodes.extend(layers().nodes);
    d.text(13, 4, "Hi", "NONE", [0.0, 0.0, 20.0, 20.0]);
    d.add(14, None, "FRAME", [0.0, 300.0, 50.0, 50.0]).auto_layout = Some(row(0.0, 0.0));
    d.at(14).auto_layout.as_mut().unwrap().direction = Grid;
    d.add(15, Some(14), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
    let mut doc = d.open();
    let new = doc.new_guid();
    let union = Some(BooleanOperation::Union);
    let mut group = |layers: &[u32], operation, why: &str| {
        let layers = layers.iter().map(|n| id(*n)).collect();
        refused(&mut doc, &Edit::Group { guid: new, layers, operation }, why);
    };
    group(&[], None, "at least one");
    group(&[6, 6], None, "once");
    group(&[4, 6], None, "inside another one");
    group(&[0], None, "is a page");
    group(&[15], None, "grid");
    group(&[99], None, "99");
    group(&[6, 13], union, "it contains text");
    group(&[6, 20], union, "it contains a component");
    group(&[6, 8], union, "");
    refused(&mut doc, &Edit::Group { guid: id(6), layers: vec![id(7)], operation: None }, "not a GUID for a new layer");
    refused(&mut doc, &Edit::Ungroup { guid: id(4) }, "not a group");
    refused(&mut doc, &Edit::Ungroup { guid: id(6) }, "not a group");
    refused(&mut doc, &Edit::Ungroup { guid: id(0) }, "page");
}

#[test]
fn groups_in_a_shape_keep_it_drawn() {
    let mut d = layers();
    d.add(30, None, "BOOLEAN_OPERATION", [0.0, 0.0, 40.0, 40.0]).boolean_operation = Some(BooleanOperation::Union);
    d.add(31, Some(30), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
    d.add(32, Some(30), "ELLIPSE", [20.0, 20.0, 20.0, 20.0]);
    d.at(30).fill_geometry = vec![outline(1)];
    d.text(33, 4, "Hi", "NONE", [0.0, 0.0, 20.0, 20.0]);
    let mut doc = d.open();
    let before = state(&doc);
    let inner = doc.group(&[id(31), id(32)], Some(BooleanOperation::Exclude)).unwrap();
    // It is another picture now, so the outline of the file is gone.
    assert_eq!((children(&doc, id(30)), doc.get_node(&id(30)).unwrap().fill_geometry.len()), (vec![inner], 0));
    let new = doc.new_guid();
    refused(&mut doc, &Edit::Group { guid: new, layers: vec![id(33), inner], operation: None }, "text");
    doc.ungroup(&[inner]).unwrap();
    assert_same(&state(&doc), &before);
}

fn dragged(n: u32, x: f32, y: f32) -> Dragged {
    Dragged { guid: id(n), corner: (x, y), stays: false }
}

/// Where the corner of a layer is on the page.
fn corner(doc: &Document, n: u32) -> [f32; 2] {
    let node = doc.get_node(&id(n)).unwrap();
    let (x, y) = doc.parent_world_transform(&id(n)).transform_point(node.transform.m02, node.transform.m12);
    [x, y]
}

#[test]
fn layers_dragged_out_of_a_row_keep_their_distance() {
    let mut doc = layers().open();
    let before = state(&doc);
    for d in 1..=20 {
        let d = d as f32;
        assert!(doc.drag_into_live(id(0), &[], &[dragged(2, 5.0 + d, 5.0), dragged(3, 45.0 + d, 5.0)]).unwrap());
        assert_eq!((corner(&doc, 2), corner(&doc, 3)), ([5.0 + d, 5.0], [45.0 + d, 5.0]));
    }
    assert_eq!(children(&doc, id(0)), [1, 4, 8, 2, 3].map(id));
    // On into a free frame, where 9 is already, and home again.
    let nine = Dragged { stays: true, ..dragged(9, 420.0, 80.0) };
    doc.drag_into_live(id(8), &[], &[nine, dragged(2, 430.0, 70.0), dragged(3, 470.0, 70.0)]).unwrap();
    assert_eq!([2, 3, 9].map(|n| corner(&doc, n)), [[430.0, 70.0], [470.0, 70.0], [420.0, 80.0]]);
    assert_eq!(children(&doc, id(8)), [9, 2, 3].map(id));
    assert_eq!(doc.done_layers(), [2, 3, 9].map(id));
    doc.drag_live(&[Edit::Reorder { guid: id(2), index: 1 }]).unwrap();
    assert_eq!((children(&doc, id(1)), children(&doc, id(8))), (vec![id(3), id(2)], vec![id(9)]));
    doc.end_gesture();
    doc.undo().unwrap();
    assert_same(&state(&doc), &before);
    assert!(!doc.can_undo());
}

#[test]
fn layers_dragged_into_a_row_go_where_the_pointer_is() {
    let mut doc = layers().open();
    let before = state(&doc);
    let row = doc.flow_in(id(1), &[id(6), id(9)].into()).unwrap();
    // 2 has its middle at 20, and 3 at 60.
    assert_eq!([10.0, 30.0, 70.0].map(|x| row.after(x, 10.0)), [vec![id(2), id(3)], vec![id(3)], vec![]]);
    doc.drag_into_live(id(1), &row.after(30.0, 10.0), &[dragged(6, 0.0, 0.0), dragged(9, 0.0, 0.0)]).unwrap();
    assert_eq!(children(&doc, id(1)), [2, 6, 9, 3].map(id));
    assert_eq!([2, 6, 9, 3].map(|n| corner(&doc, n)[0]), [5.0, 45.0, 75.0, 95.0]);
    // Leaving it moves the rest back.
    doc.drag_into_live(id(4), &[], &[dragged(6, 120.0, 130.0), dragged(9, 200.0, 130.0)]).unwrap();
    assert_eq!([3, 6, 9].map(|n| corner(&doc, n)), [[45.0, 5.0], [120.0, 130.0], [200.0, 130.0]]);
    doc.cancel_gesture();
    assert_same(&state(&doc), &before);

    // The group that 7 is alone in comes before it goes away.
    doc.edit(&Edit::Reparent { guid: id(5), parent: id(1), index: Some(1) }).unwrap();
    doc.edit(&delete(6)).unwrap();
    let before = state(&doc);
    doc.drag_into_live(id(1), &[id(5), id(3)], &[dragged(7, 0.0, 0.0)]).unwrap();
    assert_eq!(children(&doc, id(1)), [2, 7, 3].map(id));
    // Nothing is left of a drag that fails on the way.
    assert!(doc.drag_into_live(id(8), &[], &[dragged(7, 0.0, 0.0), dragged(8, 0.0, 0.0)]).is_err());
    assert_same(&state(&doc), &before);
    // Neither a free frame nor a missing one has a row.
    assert!(doc.flow_in(id(8), &Default::default()).is_none() && doc.flow_in(id(99), &Default::default()).is_none());
}

#[test]
fn several_layers_are_dragged_as_one_step() {
    let on_page = |doc: &Document| {
        [6, 7, 9].map(|n| doc.get_node(&id(n)).unwrap().abs_bounds).map(|r| [r.x, r.y])
    };
    // 6 and 7 are all that group 5 has, so it goes along and their places in it change.
    let by = |d: f32| {
        [(6, 0.0, 0.0), (9, 5.0, 5.0), (7, 30.0, 0.0)].map(|(n, x, y)| Edit::Move { guid: id(n), x: x + d, y: y - d })
    };
    let mut doc = layers().open();
    let (before, places) = (state(&doc), on_page(&doc));
    for d in 1..=30 {
        assert!(doc.edit_all_live(&by(d as f32)).unwrap());
        assert_eq!(on_page(&doc), places.map(|[x, y]| [x + d as f32, y - d as f32]));
    }
    assert_eq!(doc.done_layers(), [id(6), id(9), id(7)]);
    doc.end_gesture();
    let after = state(&doc);
    doc.undo().unwrap();
    assert_same(&state(&doc), &before);
    assert!(!doc.can_undo());
    doc.redo().unwrap();
    assert_same(&state(&doc), &after);
    doc.undo().unwrap();

    // The way back to the start, a cancelled drag and one that fails leave nothing.
    doc.edit_all_live(&by(9.0)).unwrap();
    assert!(!doc.edit_all_live(&by(0.0)).unwrap());
    doc.edit_all_live(&by(9.0)).unwrap();
    doc.cancel_gesture();
    assert_same(&state(&doc), &before);
    doc.edit_all_live(&by(9.0)).unwrap();
    assert!(doc.edit_all_live(&by(f32::NAN)).is_err());
    assert_same(&state(&doc), &before);
    assert!(!doc.can_undo() && !doc.has_unsaved_changes());
}

#[test]
fn layers_dragged_in_a_row_stay_together() {
    let mut seed = 1_u64;
    let mut below = |n: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % n
    };
    for _ in 0..300 {
        let mut d = Doc::default();
        d.add(1, None, "FRAME", [0.0, 0.0, 80.0, 20.0]).auto_layout = Some(row(0.0, 0.0));
        let all: Vec<u32> = (2..4 + below(6) as u32).collect();
        for (i, n) in all.iter().enumerate() {
            d.add(*n, Some(1), "FRAME", [i as f32 * 10.0, 0.0, 10.0, 20.0]).visible = below(5) > 0;
        }
        let mut doc = d.open();
        let before = state(&doc);
        // Hidden layers have no place in the row.
        let shown = all.iter().copied().filter(|n| doc.get_node(&id(*n)).unwrap().visible);
        let (dragged, others): (Vec<u32>, Vec<u32>) = shown.partition(|_| below(2) == 0);
        if dragged.is_empty() {
            continue;
        }
        // The order in which they were selected does not matter.
        let selected: Vec<Guid> = dragged.iter().rev().map(|n| id(*n)).collect();
        let siblings = doc.flow_siblings(&selected).unwrap();
        let x = below(100) as f32 + 0.5;
        let is_before = |n: &&u32| (*n - 2) as f32 * 10.0 + 5.0 < x;
        let at = others.iter().filter(is_before).count();
        let wanted = [&others[..at], &dragged, &others[at..]].concat();

        // Another place first: the way does not count.
        doc.edit_all_live(&siblings.edits_at(below(100) as f32, 10.0)).unwrap();
        let changed = doc.edit_all_live(&siblings.edits_at(x, 10.0)).unwrap();
        doc.end_gesture();
        let order: Vec<Guid> = children(&doc, id(1)).into_iter().filter(|g| doc.get_node(g).unwrap().visible).collect();
        assert_eq!(order, wanted.iter().map(|n| id(*n)).collect::<Vec<_>>(), "{dragged:?} of {all:?} to {x}");
        assert_eq!(doc.can_undo(), changed);
        if changed {
            doc.undo().unwrap();
            let named = doc.undone_layers().iter().copied().collect::<BTreeSet<_>>();
            assert_eq!(named, selected.into_iter().collect());
        }
        assert_same(&state(&doc), &before);
    }
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ponte-layers-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let folder = Self(dir);
        write_fig(&folder.path("design.fig"), design());
        folder
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn open(&self, name: &str) -> Opened {
        Document::open(&self.path(name), None, Box::new(Mono)).unwrap()
    }

    /// Write a `.ponte` file with these fields for the design.
    fn write(&self, version: u32, fields: &str) {
        let mut doc = self.open("design.fig").document;
        let _ = fs::remove_file(self.path("a.ponte"));
        doc.save(&self.path("a.ponte")).unwrap();
        let text = fs::read_to_string(self.path("a.ponte")).unwrap();
        let text = text.replace("\"version\": 1", &format!("\"version\": {version}"));
        fs::write(self.path("a.ponte"), text.replace("\"layers\": []", fields)).unwrap();
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn design() -> Vec<Node> {
    let size = |n: u32, parent, kind: &str, w, h| Node::new(n, Some(parent), kind).pair("size", w, h);
    vec![
        Node::new(1, None, "CANVAS"),
        size(2, 1, "FRAME", 100.0, 40.0)
            .name("stackMode", "HORIZONTAL")
            .name("stackPrimarySizing", "RESIZE_TO_FIT"),
        size(3, 2, "FRAME", 60.0, 40.0),
        size(4, 2, "TEXT", 40.0, 40.0).text("four"),
        size(5, 1, "FRAME", 60.0, 40.0),
        size(6, 5, "FRAME", 20.0, 20.0).raw("resizeToFit", |o| o.push(1)),
        size(7, 6, "RECTANGLE", 20.0, 20.0),
        size(8, 6, "ELLIPSE", 10.0, 10.0),
        size(9, 1, "BOOLEAN_OPERATION", 20.0, 20.0).name("booleanOperation", "SUBTRACT"),
        size(10, 9, "RECTANGLE", 20.0, 20.0),
        size(11, 9, "RECTANGLE", 10.0, 10.0),
        size(12, 1, "SYMBOL", 60.0, 20.0),
        size(13, 12, "TEXT", 60.0, 20.0).text("label"),
        size(14, 1, "INSTANCE", 60.0, 20.0).copy_of(12, &[(13, "other")]),
        Node::new(15, None, "CANVAS"),
        size(16, 15, "FRAME", 60.0, 40.0),
        // A component in a group, and a copy of it elsewhere.
        size(17, 1, "FRAME", 20.0, 20.0).raw("resizeToFit", |o| o.push(1)).turned(90.0, 7.0),
        size(18, 17, "SYMBOL", 20.0, 20.0),
        size(19, 17, "RECTANGLE", 10.0, 10.0),
        size(20, 1, "INSTANCE", 20.0, 20.0).copy_of(18, &[]),
    ]
}

/// The design without some of its layers, like an older or newer export.
fn design_without(layers: &[u32]) -> Vec<Node> {
    // Layer n is at n - 1.
    design().into_iter().zip(1..).filter(|(_, n)| !layers.contains(n)).map(|(node, _)| node).collect()
}

/// The layers by GUID, whatever order they are stored in.
fn by_guid(doc: &Document) -> String {
    let mut nodes: Vec<_> = doc.guid_to_idx.values().map(|i| &doc.nodes[*i]).collect();
    nodes.sort_by_key(|n| n.guid);
    nodes.iter().map(|n| format!("{n:?}\n")).collect()
}

#[test]
fn what_was_cut_and_pasted_opens_the_same() {
    let dir = Folder::new("cut");
    let mut doc = dir.open("design.fig").document;
    let guid = |n| Guid::new(1, n);
    let fig_text = doc.guid_to_idx.keys().copied().find(|g| doc.get_node(g).unwrap().text.as_deref() == Some("four"));
    let (text, shape) = (fig_text.unwrap(), guid(9));
    assert_eq!(doc.get_node(&shape).unwrap().node_type, "BOOLEAN_OPERATION");
    // An edit before the cut goes along, and a copy of a copy is still one of the design.
    doc.edit(&Edit::Name { guid: text, name: "Mine".into() }).unwrap();
    let page = doc.get_node(&shape).unwrap().parent.unwrap();
    let copied = doc.copy(&[text, shape]).unwrap();
    doc.edit_all(&[Edit::Delete { guid: text }, Edit::Delete { guid: shape }]).unwrap();
    let new = doc.paste(&copied, page, None, (5.0, 5.0)).unwrap();
    let again = doc.copy(&new).unwrap();
    doc.edit_all(&new.iter().map(|g| Edit::Delete { guid: *g }).collect::<Vec<_>>()).unwrap();
    let new = doc.paste(&again, page, None, (0.0, 0.0)).unwrap();
    doc.save(&dir.path("a.ponte")).unwrap();
    let opened = dir.open("a.ponte");
    assert_eq!(opened.missing, []);
    assert_same(&by_guid(&opened.document), &by_guid(&doc));
    assert!(new.iter().any(|g| opened.document.get_node(g).unwrap().name == "Mine"));
}

#[test]
fn a_design_that_was_loaded_again_takes_no_old_copies() {
    let dir = Folder::new("reloaded");
    let mut doc = dir.open("design.fig").document;
    doc.save(&dir.path("a.ponte")).unwrap();
    let copied = doc.copy(&[Guid::new(1, 5)]).unwrap();
    doc.reload().unwrap();
    let page = doc.get_node(&Guid::new(1, 5)).unwrap().parent.unwrap();
    let error = doc.paste(&copied, page, None, (0.0, 0.0)).unwrap_err().to_string();
    assert!(error.contains("loaded again"), "{error}");
}

fn sequence_seeds() -> u64 {
    std::env::var("PONTE_TEST_SEEDS").map_or(150, |n| n.parse().unwrap())
}

#[test]
fn any_sequence_opens_the_same_after_saving() {
    let dir = Folder::new("random");
    for seed in 0..sequence_seeds() {
        let mut hand = Hand::new(seed);
        let mut doc = dir.open("design.fig").document;
        for _ in 0..20 {
            hand.act(&mut doc);
        }
        let path = dir.path(&format!("{seed}.ponte"));
        doc.save(&path).unwrap();
        let mut again = dir.open(&format!("{seed}.ponte"));
        assert_eq!(again.missing, [], "seed {seed}");
        let saved = fs::read_to_string(&path).unwrap();
        assert!(by_guid(&again.document) == by_guid(&doc), "seed {seed}: {saved}");
        again.document.save(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        // Both can go on, and back to the design.
        let guid = again.document.new_guid();
        assert_ne!(guid.session_id, doc.new_guid().session_id);
        fs::remove_file(&path).unwrap();
        fs::write(&path, saved.replace(&saved[saved.find("\"layers\"").unwrap()..], "\"layers\": []}").replace("\"version\": 2", "\"version\": 1").replace("\"version\": 4", "\"version\": 1").replace("\"version\": 5", "\"version\": 1")).unwrap();
        again.document.reload().unwrap();
        assert_same(&by_guid(&again.document), &by_guid(&dir.open("design.fig").document));
        fs::remove_file(&path).unwrap();
    }
}

#[test]
fn files_without_new_layers_stay_readable_for_older_versions() {
    let dir = Folder::new("versions");
    let path = dir.path("a.ponte");
    let mut doc = dir.open("design.fig").document;
    doc.edit(&Edit::Opacity { guid: id(3), opacity: 0.5 }).unwrap();
    doc.save(&path).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"version\": 1") && !text.contains("placed") && !text.contains("deleted"));
    let copy = duplicate(&mut doc, id(6));
    doc.edit(&delete(3)).unwrap();
    doc.save(&path).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"version\": 2") && text.contains(&format!("\"guid\": \"{copy}\"")));
    assert!(text.contains("\"copy_of\": \"1:6\"") && text.contains("\"deleted\": [\n    \"1:3\"\n  ]"));
    assert!(!text.contains("children"), "the places already say it: {text}");
    doc.undo();
    doc.undo();
    // A new layer that is deleted again leaves nothing behind.
    let new = create(&mut doc, id(5), None, NewLayer::new(LayerKind::Frame));
    doc.edit(&Edit::Delete { guid: new }).unwrap();
    doc.save(&path).unwrap();
    assert!(fs::read_to_string(&path).unwrap().contains("\"version\": 1"));

    dir.write(1, "\"layers\": [], \"deleted\": [\"1:3\"]");
    assert!(Document::open(&path, None, Box::new(Mono)).is_err());
    dir.write(7, "\"layers\": []");
    assert!(Document::open(&path, None, Box::new(Mono)).is_err());
}

#[test]
fn only_files_with_a_new_group_or_shape_need_the_latest_version() {
    let dir = Folder::new("groups");
    let path = dir.path("a.ponte");
    let version = |doc: &mut Document| {
        doc.save(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert_same(&by_guid(&dir.open("a.ponte").document), &by_guid(doc));
        (1..=5).find(|v| text.contains(&format!("\"version\": {v},"))).unwrap()
    };
    let guid = |n| Guid::new(1, n);
    let mut doc = dir.open("design.fig").document;
    // An older Ponte can move the layers of a group and delete it too.
    doc.ungroup(&[guid(6)]).unwrap();
    assert_eq!(version(&mut doc), 2);
    doc.undo().unwrap();
    // Unless they have to be turned for it, which is saved with them wherever they go from there.
    doc.ungroup(&[guid(17)]).unwrap();
    assert_eq!(version(&mut doc), 5);
    let place = Edit::Reparent { guid: guid(19), parent: guid(5), index: None };
    doc.edit(&place).unwrap();
    assert_eq!(version(&mut doc), 5);
    doc.undo().unwrap();
    doc.undo().unwrap();
    for operation in [None, Some(BooleanOperation::Intersect)] {
        let group = doc.group(&[guid(7), guid(8)], operation).unwrap();
        assert_eq!(version(&mut doc), 5);
        let copy = duplicate(&mut doc, group);
        doc.edit(&Edit::Delete { guid: group }).unwrap();
        assert_eq!(version(&mut doc), 5);
        assert_eq!(doc.get_node(&copy).unwrap().boolean_operation, operation);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(dir.path("old.ponte"), text.replace("\"version\": 5", "\"version\": 4")).unwrap();
        let error = Document::open(&dir.path("old.ponte"), None, Box::new(Mono)).err().unwrap().to_string();
        assert!(error.contains("need version 5"), "{error}");
        (0..3).for_each(|_| assert!(doc.undo().is_some()));
    }
    // One of hidden layers only is hidden, and is so in the file.
    doc.edit_all(&[7, 8].map(|n| Edit::Visible { guid: guid(n), visible: false })).unwrap();
    let group = doc.group(&[guid(7), guid(8)], None).unwrap();
    assert!(!doc.get_node(&group).unwrap().visible);
    assert_eq!(version(&mut doc), 5);
    (0..2).for_each(|_| assert!(doc.undo().is_some()));
    assert_eq!(version(&mut doc), 1);
}

#[test]
fn layers_that_no_longer_fit_the_design_stay_in_the_file() {
    let dir = Folder::new("export");
    let mut doc = dir.open("design.fig").document;
    let own = create(&mut doc, id(5), None, NewLayer::new(LayerKind::Frame));
    let inside = create(&mut doc, own, None, NewLayer::new(LayerKind::Ellipse));
    let copy = duplicate(&mut doc, id(16));
    let kept = create(&mut doc, id(2), Some(1), NewLayer::new(LayerKind::Rectangle));
    doc.edit(&delete(3)).unwrap();
    doc.edit(&Edit::Text { guid: id(4), text: "my words".into() }).unwrap();
    doc.edit(&Edit::Reparent { guid: id(4), parent: id(5), index: None }).unwrap();
    doc.edit(&Edit::Move { guid: id(4), x: 7.0, y: 9.0 }).unwrap();
    doc.save(&dir.path("a.ponte")).unwrap();

    // Without the frames 3, 5 and 16, and with another layer in frame 2.
    let mut nodes = design_without(&[3, 5, 6, 7, 8, 16]);
    nodes.push(Node::new(30, Some(2), "FRAME").pair("size", 10.0, 10.0));
    write_fig(&dir.path("new.fig"), nodes);
    let new = dir.path("new.fig");
    let mut opened = Document::open(&dir.path("a.ponte"), Some(&new), Box::new(Mono)).unwrap();
    let mut missing = vec![id(4), own, inside, copy];
    missing.sort();
    assert_eq!(opened.missing, missing);
    let doc = &mut opened.document;
    check_tree(doc);
    assert!(children(doc, id(2)).contains(&kept) && children(doc, id(2)).contains(&id(4)));
    assert_eq!(rect(doc, 4)[1], 0.0, "its position was one in the missing frame");
    assert_eq!(doc.get_node(&id(4)).unwrap().text.as_deref(), Some("my words"));
    // What changes now takes nothing away from that.
    doc.edit(&Edit::Opacity { guid: id(4), opacity: 0.5 }).unwrap();
    doc.edit(&Edit::Reorder { guid: id(4), index: 2 }).unwrap();
    assert!(rect(doc, 4)[0] > 7.0);

    // Everything is there again with the old design.
    doc.keep_new_export();
    doc.save(&dir.path("a.ponte")).unwrap();
    let old = Document::open(&dir.path("a.ponte"), Some(&dir.path("design.fig")), Box::new(Mono)).unwrap();
    assert_eq!(old.missing, [id(30)], "it moved, and only the new export has it");
    assert_eq!(old.document.get_node(&inside).unwrap().parent, Some(own));
    let moved = old.document.get_node(&id(4)).unwrap();
    assert_eq!((moved.parent, moved.text.as_deref(), moved.opacity), (Some(id(5)), Some("my words"), 0.5));
    assert_eq!(rect(&old.document, 4)[..2], [7.0, 9.0]);
    assert!(old.document.get_node(&copy).is_some() && old.document.get_node(&id(3)).is_none());
}

/// The layers without the order of their children, which a round trip through another export loses.
fn unordered(doc: &Document) -> BTreeMap<Guid, String> {
    let sorted = |node: &ponte_core::DesignNode| {
        let mut node = node.clone();
        node.children.sort();
        (node.guid, format!("{node:?}"))
    };
    doc.guid_to_idx.values().map(|i| sorted(&doc.nodes[*i])).collect()
}

/// Save `doc`, open and save it with an export that lacks the layers `without`, and open it with the
/// design again.
fn through_another_export(dir: &Folder, doc: &mut Document, without: &[u32]) -> Opened {
    let path = dir.path("a.ponte");
    let _ = fs::remove_file(&path);
    doc.save(&path).unwrap();
    write_fig(&dir.path("new.fig"), design_without(without));
    let mut new = Document::open(&path, Some(&dir.path("new.fig")), Box::new(Mono)).unwrap();
    check_tree(&new.document);
    new.document.keep_new_export();
    new.document.save(&path).unwrap();
    Document::open(&path, Some(&dir.path("design.fig")), Box::new(Mono)).unwrap()
}

#[test]
fn a_layer_that_goes_with_its_old_group_comes_back() {
    let dir = Folder::new("group");
    let mut doc = dir.open("design.fig").document;
    // Group 6 goes, because all that was in it moved to frame 16, which the new export lacks.
    for n in [7, 8] {
        doc.edit(&reparent(n, 16)).unwrap();
    }
    assert!(doc.get_node(&id(6)).is_none());
    let old = through_another_export(&dir, &mut doc, &[16]);
    assert_eq!(old.missing, []);
    assert_eq!(unordered(&old.document), unordered(&doc));

    // The same for what was put into such a layer.
    let mut doc = dir.open("design.fig").document;
    doc.edit(&reparent(3, 16)).unwrap();
    let new = create(&mut doc, id(3), None, NewLayer::new(LayerKind::Frame));
    doc.edit(&Edit::Opacity { guid: new, opacity: 0.5 }).unwrap();
    doc.edit(&delete(8)).unwrap();
    doc.edit(&reparent(5, 3)).unwrap();
    // A component that a copy shows stays in the document, but not on the page.
    doc.edit(&reparent(18, 3)).unwrap();
    doc.edit(&delete(2)).unwrap();
    let old = through_another_export(&dir, &mut doc, &[16]);
    assert_eq!(old.missing, []);
    assert_eq!(unordered(&old.document), unordered(&doc));
}

#[test]
fn what_is_deleted_in_another_export_stays_deleted() {
    let dir = Folder::new("later");
    write_fig(&dir.path("new.fig"), design_without(&[16]));
    // One layer moves to frame 16, which the new export lacks. There it is where it was again. Then
    // come the layers that are deleted there, and those that must not come back with the design.
    let cases: [(u32, &[u32], &[u32]); 12] = [
        (7, &[7], &[7]),
        (7, &[7, 6], &[7, 6, 8]),
        (7, &[7, 5], &[7, 5, 6, 8]),
        // Then the group is empty, and goes too.
        (8, &[7, 8], &[7, 8, 6]),
        // Nobody deleted the layer itself, and the group did not have it any more.
        (7, &[6], &[6, 8]),
        // A layer in the one that moves.
        (6, &[7, 5], &[7, 5]),
        (6, &[7, 8, 5], &[7, 8, 6, 5]),
        // Component 18 stays in the document for its copy, but not on the page.
        (18, &[18], &[18]),
        (18, &[18, 17], &[18, 17, 19]),
        (18, &[18, 19], &[18, 19, 17]),
        (18, &[17], &[17, 19]),
        // Without its last copy, it goes.
        (18, &[18, 20, 17], &[18, 20, 17, 19]),
    ];
    for ((moved, deleted, gone), with_undo) in cases.into_iter().flat_map(|c| [(c, true), (c, false)]) {
        let path = dir.path("a.ponte");
        let _ = fs::remove_file(&path);
        let open = |fig| Document::open(&path, Some(&dir.path(fig)), Box::new(Mono)).unwrap().document;
        let mut doc = dir.open("design.fig").document;
        doc.edit(&reparent(moved, 16)).unwrap();
        doc.save(&path).unwrap();
        let mut new = open("new.fig");
        new.keep_new_export();
        new.save(&path).unwrap();

        // Deletions that are taken back do not count.
        let before = state(&new);
        for n in deleted {
            new.edit(&delete(*n)).unwrap();
        }
        if with_undo {
            while new.undo().is_some() {}
        } else {
            fs::write(&path, fs::read_to_string(&path).unwrap() + "\n").unwrap();
            new.reload().unwrap();
        }
        assert_same(&state(&new), &before);
        new.save(&path).unwrap();
        assert_eq!(unordered(&open("design.fig")), unordered(&doc));

        for n in deleted {
            new.edit(&delete(*n)).unwrap();
        }
        // The second time, the file already has them.
        for _ in 0..2 {
            new.save(&path).unwrap();
            let old = open("design.fig");
            let is_here = |n: &u32| old.get_node(&id(*n)).is_some() && !old.is_deleted(&id(*n));
            let now_gone: Vec<u32> = (1..=20).filter(|n| !is_here(n)).collect();
            let mut gone = gone.to_vec();
            gone.sort();
            assert_eq!(now_gone, gone, "{moved} moved, then {deleted:?} deleted");
            if !gone.contains(&moved) {
                assert_eq!(old.get_node(&id(moved)).unwrap().parent, Some(id(16)));
            }
            new = open("new.fig");
        }
    }
}

#[test]
fn a_group_that_is_left_empty_in_another_export_stays_deleted() {
    let dir = Folder::new("empty");
    let path = dir.path("a.ponte");
    let open = |fig| Document::open(&path, Some(&dir.path(fig)), Box::new(Mono)).unwrap().document;
    write_fig(&dir.path("new.fig"), design_without(&[16]));
    let mut doc = dir.open("design.fig").document;
    doc.edit(&reparent(6, 16)).unwrap();
    doc.save(&path).unwrap();
    let mut new = open("new.fig");
    new.keep_new_export();
    for n in [7, 8] {
        new.edit(&reparent(n, 3)).unwrap();
    }
    new.edit(&delete(5)).unwrap();
    new.save(&path).unwrap();
    let old = open("design.fig");
    assert!(old.get_node(&id(6)).is_none() && children(&old, id(16)).is_empty());
    assert_eq!(children(&old, id(3)), [id(7), id(8)]);
}

#[test]
fn any_deletion_in_another_export_stays() {
    let dir = Folder::new("deletions");
    for seed in 0..150 {
        let mut rng = Rng(seed);
        let path = dir.path("a.ponte");
        let _ = fs::remove_file(&path);
        let open = |fig| Document::open(&path, Some(&dir.path(fig)), Box::new(Mono)).unwrap().document;
        let mut doc = dir.open("design.fig").document;
        for _ in 0..8 {
            let edit = rng.edit(&mut doc);
            let _ = doc.edit(&edit);
        }
        doc.save(&path).unwrap();
        let without: &[u32] = [&[16][..], &[5, 6, 7, 8], &[2, 3, 4], &[3, 16]][seed as usize % 4];
        write_fig(&dir.path("new.fig"), design_without(without));
        let mut new = open("new.fig");
        new.keep_new_export();
        let mut deleted = Vec::new();
        for _ in 0..4 {
            let guid = rng.layer(&new);
            if new.edit(&Edit::Delete { guid }).is_ok() {
                deleted.push(guid);
            }
            if rng.below(4) == 0 && new.undo().is_some() {
                deleted.pop();
            }
        }
        new.save(&path).unwrap();
        let old = open("design.fig");
        check_tree(&old);
        let back: Vec<_> = deleted.iter().filter(|g| old.get_node(g).is_some() && !old.is_deleted(g)).collect();
        assert_eq!(back, Vec::<&Guid>::new(), "seed {seed}");
    }
}

#[test]
fn any_sequence_survives_another_export() {
    let dir = Folder::new("exports");
    for seed in 0..sequence_seeds() {
        let mut hand = Hand::new(seed);
        let mut doc = dir.open("design.fig").document;
        for _ in 0..12 {
            hand.act(&mut doc);
        }
        let without: &[u32] = [&[16][..], &[5, 6, 7, 8], &[2, 3, 4], &[3, 16]][seed as usize % 4];
        let old = through_another_export(&dir, &mut doc, without);
        assert_eq!(old.missing, [], "seed {seed}");
        assert_eq!(unordered(&old.document), unordered(&doc), "seed {seed}");
    }
}

#[test]
fn the_order_of_places_in_a_file_does_not_matter() {
    let dir = Folder::new("order");
    let new = r#"{"guid":"2147483649:1","parent":"1:6","kind":"frame"}"#;
    let moved = r#"{"guid":"1:5","parent":"1:16"}"#;
    for places in [format!("{new}, {moved}"), format!("{moved}, {new}")] {
        dir.write(2, &format!(r#""layers": [], "placed": [{places}]"#));
        let opened = dir.open("a.ponte");
        assert_eq!(opened.missing, []);
        assert!(children(&opened.document, id(6)).contains(&Guid::new(2147483649, 1)));
        assert_eq!(children(&opened.document, id(16)), [id(5)]);
    }
}

#[test]
fn files_cannot_nest_layers_without_end() {
    let dir = Folder::new("deep");
    // Two towers of frames in the design, 40 high.
    let mut nodes = design();
    for n in 0..80 {
        let parent = if n % 40 == 0 { 1 } else { 100 + n - 1 };
        nodes.push(Node::new(100 + n, Some(parent), "FRAME").pair("size", 10.0, 10.0));
    }
    write_fig(&dir.path("design.fig"), nodes);
    let own = |n: usize| format!("2147483649:{}", n + 1);
    let new = |n: usize, parent: &str| format!(r#"{{"guid":"{}","parent":"{parent}","kind":"frame"}}"#, own(n));
    let moved = |guid: &str, parent: &str| format!(r#"{{"guid":"{guid}","parent":"{parent}"}}"#);
    let deepest = |doc: &Document| {
        let up = |g: &Guid| doc.get_node(g).and_then(|n| n.parent);
        let depth = |g: Guid| std::iter::successors(Some(g), up).count() - 1;
        doc.guid_to_idx.keys().map(|g| depth(*g)).max().unwrap()
    };
    let mut created: Vec<String> = (0..50).map(|n| new(n, &if n % 25 == 0 { "1:1".into() } else { own(n - 1) })).collect();
    created.push(moved(&own(0), &own(49)));
    for placed in [created.join(","), moved("1:100", "1:179"), moved("1:101", "1:178")] {
        dir.write(2, &format!("\"layers\": [], \"placed\": [{placed}]"));
        let opened = dir.open("a.ponte");
        assert_eq!(opened.missing.len(), 1);
        check_tree(&opened.document);
        assert_eq!(deepest(&opened.document), 40);
    }

    // What leaves a layer before it moves does not count, whatever the order in the file.
    for before in [delete(110), reparent(110, 5)] {
        let mut doc = dir.open("design.fig").document;
        doc.edit(&before).unwrap();
        doc.edit(&reparent(100, 179)).unwrap();
        assert_eq!(deepest(&doc), 50);
        let _ = fs::remove_file(dir.path("a.ponte"));
        doc.save(&dir.path("a.ponte")).unwrap();
        let again = dir.open("a.ponte");
        assert_eq!(again.missing, []);
        assert!(by_guid(&again.document) == by_guid(&doc));
    }
}

#[test]
fn a_layer_that_cannot_move_keeps_what_was_put_into_it() {
    let dir = Folder::new("back");
    // Frame 5 cannot move, because the frame it goes to is gone. A new layer is inside it.
    let new = r#"{"guid":"2147483649:1","parent":"1:5","kind":"frame"}"#;
    for (parent, missing) in [("1:99", vec![id(5)]), ("1:16", vec![])] {
        dir.write(2, &format!(r#""layers": [], "placed": [{new}, {{"guid":"1:5","parent":"{parent}"}}]"#));
        let mut opened = dir.open("a.ponte");
        assert_eq!(opened.missing, missing);
        check_tree(&opened.document);
        let own = Guid::new(2147483649, 1);
        assert!(children(&opened.document, id(5)).contains(&own));
        if !missing.is_empty() {
            assert_eq!(children(&opened.document, id(1)), children(&dir.open("design.fig").document, id(1)));
        }
        opened.document.save(&dir.path("a.ponte")).unwrap();
        assert_eq!(dir.open("a.ponte").missing, missing);
    }
}

#[test]
fn odd_files_do_no_harm() {
    let dir = Folder::new("odd");
    let own = "2147483649:1";
    let place = |rest: &str| format!("\"layers\": [], \"placed\": [{rest}]");
    let new = |guid: &str, parent: &str| format!(r#"{{"guid":"{guid}","parent":"{parent}","kind":"frame"}}"#);
    let moved = |guid: &str, parent: &str| format!(r#"{{"guid":"{guid}","parent":"{parent}"}}"#);
    // What does not fit is left out, and named.
    for (fields, missing) in [
        (place(&new("1:99", "1:1")), 1),
        (place(&new("4294967295:4294967295", "1:1")), 1),
        (place(&new(own, own)), 1),
        (place(&new(own, "1:12")), 1),
        (place(&new(own, "1:14")), 1),
        (place(&new(own, "1:7")), 1),
        (place(&format!("{},{}", new(own, "1:1"), new(own, "1:5"))), 1),
        (place(&format!(r#"{{"guid":"{own}","parent":"1:1","copy_of":"1:12"}}"#)), 1),
        (place(&format!(r#"{{"guid":"{own}","parent":"1:1","copy_of":"1:77"}}"#)), 1),
        (place(&moved("1:5", "1:6")), 1),
        (place(&moved("1:5", "1:5")), 1),
        (place(&moved("1:1", "1:15")), 1),
        (place(&moved("1:13", "1:1")), 1),
        (place(&moved("1:14", "1:1")), 0),
        (r#""layers": [], "deleted": ["1:1", "1:12", "1:13", "1:88"]"#.into(), 2),
        (r#""layers": [], "deleted": ["1:12"]"#.into(), 0),
        (r#""layers": [], "deleted": ["1:12", "1:14", "1:14", "1:5", "1:6"]"#.into(), 0),
        (format!(r#"{}, "deleted": ["1:5"]"#, place(&new(own, "1:5"))), 1),
    ] {
        dir.write(2, &fields);
        let mut opened = dir.open("a.ponte");
        assert_eq!(opened.missing.len(), missing, "{fields}: {:?}", opened.missing);
        check_tree(&opened.document);
        opened.document.edit(&Edit::Opacity { guid: id(2), opacity: 0.5 }).unwrap();
        opened.document.save(&dir.path("a.ponte")).unwrap();
        check_tree(&dir.open("a.ponte").document);
    }
    // What is no document at all is refused.
    for fields in [
        place(&new("x", "1:1")),
        place(r#"{"guid":"2147483649:1","parent":"1:1","kind":"star"}"#),
        place(r#"{"guid":"2147483649:1","parent":"1:1","kind":"frame","copy_of":"1:3"}"#),
        place(r#"{"guid":"2147483649:1","parent":"1:1","color":"red"}"#),
        r#""layers": [], "deleted": ["all"]"#.into(),
    ] {
        dir.write(2, &fields);
        assert!(Document::open(&dir.path("a.ponte"), None, Box::new(Mono)).is_err(), "{fields}");
    }
}

fn place(doc: &mut Document, component: Guid, parent: Guid) -> Guid {
    let guid = doc.new_guid();
    let edit = Edit::Place { guid, component, parent, index: Some(0), x: 15.0, y: 20.0 };
    doc.edit(&edit).unwrap();
    guid
}

#[test]
fn placed_instances_follow_the_main_and_keep_their_own_box() {
    let mut doc = component().open();
    let before = state(&doc);
    doc.edit(&Edit::Text { guid: id(12), text: "a".into() }).unwrap();
    doc.edit(&Edit::Clip { guid: id(10), clips: true }).unwrap();
    let guid = place(&mut doc, id(10), id(0));
    assert_eq!(children(&doc, id(0))[0], guid);
    let node = doc.get_node(&guid).unwrap();
    assert_eq!((node.node_type.as_str(), node.symbol_id, node.width), ("INSTANCE", Some(id(10)), 40.0));
    assert_eq!((node.transform.m02, node.transform.m12), (15.0, 20.0));
    assert!(node.children.is_empty() && doc.is_created(&guid));
    doc.edit(&Edit::Clip { guid: id(10), clips: false }).unwrap();
    doc.edit(&Edit::Text { guid: id(12), text: "Hello".into() }).unwrap();
    let node = doc.get_node(&guid).unwrap();
    assert!(node.clips_content);
    assert_eq!(node.width, 80.0);
    for _ in 0..5 {
        doc.undo().unwrap();
    }
    assert_same(&state(&doc), &before);
}

#[test]
fn placed_instances_survive_duplication_save_and_a_missing_main() {
    let dir = Folder::new("place");
    let mut doc = dir.open("design.fig").document;
    let guid = place(&mut doc, id(12), id(5));
    let copy = duplicate(&mut doc, guid);
    doc.edit(&Edit::Resize { guid: copy, width: 140.0, height: 42.0 }).unwrap();
    doc.save(&dir.path("a.ponte")).unwrap();
    let text = fs::read_to_string(dir.path("a.ponte")).unwrap();
    assert!(text.contains("\"version\": 6"));
    let opened = dir.open("a.ponte");
    assert!(opened.missing.is_empty());
    assert_same(&by_guid(&opened.document), &by_guid(&doc));
    for bad in [text.replace("\"version\": 6", "\"version\": 5"),
        text.replace("\"component\":", "\"kind\": \"frame\", \"component\":")] {
        fs::write(dir.path("bad.ponte"), bad).unwrap();
        assert!(Document::open(&dir.path("bad.ponte"), None, Box::new(Mono)).is_err());
    }
    let opened = through_another_export(&dir, &mut doc, &[12, 13]);
    assert_same(&by_guid(&opened.document), &by_guid(&doc));
    doc.edit(&delete(12)).unwrap();
    doc.edit(&delete(14)).unwrap();
    assert!(doc.is_deleted(&id(12)));
    let fresh = doc.new_guid();
    let edit = |component| Edit::Place { guid: fresh, component, parent: id(1), index: None, x: 0.0, y: 0.0 };
    refused(&mut doc, &edit(id(12)), "not on a page");
    refused(&mut doc, &edit(id(5)), "not a main component");
    doc.save(&dir.path("deleted.ponte")).unwrap();
    assert_same(&by_guid(&dir.open("deleted.ponte").document), &by_guid(&doc));
}

#[test]
fn a_deleted_main_keeps_its_new_children_on_reopen() {
    let dir = Folder::new("main-edits");
    let mut doc = dir.open("design.fig").document;
    let added = create(&mut doc, id(12), None, NewLayer::new(LayerKind::Rectangle));
    doc.edit(&delete(13)).unwrap();
    doc.edit(&reparent(8, 12)).unwrap();
    doc.edit(&delete(12)).unwrap();
    let path = dir.path("edited.ponte");
    doc.save(&path).unwrap();
    assert!(fs::read_to_string(&path).unwrap().contains("\"version\": 6"));
    let opened = dir.open("edited.ponte");
    assert!(opened.missing.is_empty());
    assert_eq!(children(&opened.document, id(12)), [added, id(8)]);
    assert_same(&by_guid(&doc), &by_guid(&opened.document));
}

#[test]
fn variants_accept_children_but_not_cycles_or_edits_to_the_set() {
    let mut d = component();
    d.add(30, None, "FRAME", [0.0; 4]).is_state_group = true;
    d.add(31, Some(30), "SYMBOL", [0.0, 0.0, 80.0, 20.0]);
    let mut doc = d.open();
    let nested = place(&mut doc, id(10), id(31));
    let guid = doc.new_guid();
    let into = |component, parent| Edit::Place { guid, component, parent, index: None, x: 0.0, y: 0.0 };
    refused(&mut doc, &into(id(31), id(10)), "itself");
    refused(&mut doc, &into(id(10), id(30)), "component set");
    refused(&mut doc, &delete(31), "component set");
    refused(&mut doc, &reparent(10, 31), "another main");
    let copied = doc.copy(&[nested]).unwrap();
    assert!(doc.paste(&copied, id(10), None, (0.0, 0.0)).is_err());
    doc.edit(&Edit::Delete { guid: nested }).unwrap();
    doc.edit(&into(id(31), id(10))).unwrap();
}

#[test]
fn component_moves_use_version_six_and_clear_it_on_undo() {
    let dir = Folder::new("version-six");
    let mut doc = dir.open("design.fig").document;
    let path = dir.path("a.ponte");
    for edit in [reparent(13, 5), reparent(8, 12), delete(13)] {
        doc.edit(&edit).unwrap();
        doc.save(&path).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("\"version\": 6"));
        assert_same(&by_guid(&doc), &by_guid(&dir.open("a.ponte").document));
        doc.undo().unwrap();
        doc.save(&path).unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("\"version\": 1"));
    }
}

#[test]
fn saved_placements_cannot_make_a_component_recursive() {
    let dir = Folder::new("recursive");
    let guid = Guid::new(1 << 31, 1);
    for source in [r#""component":"1:12","x":0,"y":0"#, r#""copy_of":"1:14""#] {
        dir.write(6, &format!(r#""layers": [], "placed": [{{"guid":"{guid}","parent":"1:12",{source}}}]"#));
        let opened = dir.open("a.ponte");
        assert_eq!(opened.missing, [guid]);
        assert!(opened.document.get_node(&guid).is_none());
    }
}

#[test]
fn reopening_a_main_ignores_deleted_children_of_an_incoming_group() {
    let dir = Folder::new("incoming");
    let mut doc = dir.open("design.fig").document;
    doc.edit(&delete(18)).unwrap();
    doc.edit(&reparent(17, 12)).unwrap();
    doc.save(&dir.path("a.ponte")).unwrap();
    let opened = dir.open("a.ponte");
    assert_eq!(opened.missing, []);
    assert_same(&by_guid(&doc), &by_guid(&opened.document));
}

#[test]
fn reopening_a_main_checks_the_current_children_of_nested_components() {
    let dir = Folder::new("nested");
    let mut nodes = design();
    nodes.push(Node::new(21, Some(18), "INSTANCE").pair("size", 60.0, 20.0).copy_of(12, &[]));
    write_fig(&dir.path("design.fig"), nodes);
    for new in [false, true] {
        let mut doc = dir.open("design.fig").document;
        doc.edit(&reparent(21, 1)).unwrap();
        if new {
            place(&mut doc, id(18), id(12));
        } else {
            doc.edit(&reparent(20, 12)).unwrap();
        }
        let name = if new { "placed.ponte" } else { "moved.ponte" };
        doc.save(&dir.path(name)).unwrap();
        let opened = dir.open(name);
        assert_eq!(opened.missing, []);
        assert_same(&by_guid(&doc), &by_guid(&opened.document));
    }
}

#[test]
fn reopening_a_main_kept_for_copies_does_not_revive_a_removed_child() {
    let dir = Folder::new("revived");
    let mut doc = dir.open("design.fig").document;
    for edit in [reparent(13, 5), delete(5), delete(12)] {
        doc.edit(&edit).unwrap();
    }
    doc.save(&dir.path("a.ponte")).unwrap();
    let opened = dir.open("a.ponte");
    assert_eq!(opened.missing, []);
    assert_same(&by_guid(&doc), &by_guid(&opened.document));
}

#[test]
fn attached_symbols_keep_their_own_media_and_nested_overrides() {
    use ponte_fig::LibraryIndex;
    let dir = Folder::new("attached");
    let library = |name: &str, label: &str, bytes: &[u8]| {
        let nodes = vec![
            Node::new(1, None, "CANVAS"),
            Node::new(2, Some(1), "SYMBOL").pair("size", 80.0, 20.0).image(&[0xab]),
            Node::new(3, Some(2), "TEXT").text("original"),
            Node::new(4, Some(1), "SYMBOL").pair("size", 80.0, 20.0),
            Node::new(5, Some(4), "INSTANCE").pair("size", 80.0, 20.0).copy_of(2, &[(3, label)]),
        ];
        fig::design::write_fig_with(&dir.path(name), nodes, &[("images/ab", bytes)]);
    };
    let Opened { mut document, mut archive, .. } = dir.open("design.fig");
    let mut index = LibraryIndex::new();
    let file = dir.path("a.ponte");
    let check = |doc: &Document, archive: &mut ponte_fig::FigArchive, copy, label: &str| {
        let node = doc.get_node(&copy).unwrap();
        assert_eq!(ponte_fig::instance_contents(doc, node).texts[0].1, label);
        let main = doc.get_node(&node.symbol_id.unwrap()).unwrap();
        let inner = doc.get_node(&main.children[0]).unwrap();
        let image = doc.get_node(&inner.symbol_id.unwrap()).unwrap();
        let Paint::Image { hash: Some(key), .. } = &image.fills[0] else { panic!() };
        assert_eq!(archive.extract_media(key).unwrap().1, label.as_bytes());
    };
    let mut copies = vec![];
    for label in ["First", "Second"] {
        let name = format!("{label}.fig");
        library(&name, label, label.as_bytes());
        let n = document.attach_library(&mut archive, &mut index, &dir.path(&name)).unwrap();
        assert_eq!(n, 2);
        let main = document.nodes.iter().find(|n| n.node_type == "SYMBOL" && n.fills.is_empty()
            && document.library_name(n.guid) == Some(label)).unwrap().guid;
        assert!(document.edit(&Edit::Name { guid: main, name: "bad".into() }).is_err());
        assert_eq!(document.library_original(main), Some(id(4)));
        let copy = place(&mut document, main, id(1));
        let resolved = index.resolve_instance(&document, &copy).unwrap();
        assert_eq!(resolved.library_name.as_deref(), Some(label));
        check(&document, &mut archive, copy, label);
        copies.push((copy, label));
    }
    document.save(&file).unwrap();
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("\"version\": 6") && !text.contains(&dir.0.display().to_string()));
    let mut opened = dir.open("a.ponte");
    assert!(opened.missing.is_empty());
    for &(copy, label) in &copies {
        check(&opened.document, &mut opened.archive, copy, label);
    }
    assert!(opened.document.reload().unwrap().is_empty());
    let mut rebuilt = LibraryIndex::new();
    opened.document.index_attachments(&mut rebuilt);
    let last = copies[1].0;
    assert_eq!(rebuilt.resolve_instance(&opened.document, &last).unwrap().library_name.as_deref(), Some("Second"));
    opened.document.edit(&Edit::Delete { guid: copies[0].0 }).unwrap();
    opened.document.save(&dir.path("second.ponte")).unwrap();
    assert!(!fs::read_to_string(dir.path("second.ponte")).unwrap().contains("First.fig"));
    let mut second = dir.open("second.ponte");
    check(&second.document, &mut second.archive, last, "Second");
    for _ in 0..2 {
        document.undo().unwrap();
    }
    document.save(&file).unwrap();
    assert!(!fs::read_to_string(&file).unwrap().contains("libraries"));
    fs::write(&file, text.replace("\"version\": 6", "\"version\": 5")).unwrap();
    assert!(Document::open(&file, None, Box::new(Mono)).is_err());
    fs::write(&file, text).unwrap();
    library("First.fig", "changed", b"changed");
    assert!(Document::open(&file, None, Box::new(Mono)).is_err());
    fs::remove_file(dir.path("First.fig")).unwrap();
    assert!(Document::open(&file, None, Box::new(Mono)).is_err());
}
