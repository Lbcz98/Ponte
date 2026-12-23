//! Edits of boolean shapes and of the layers in them.

mod common;
#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;

use common::*;
use fig::design::{write_fig, Node};
use ponte_core::BooleanOperation::{self, Exclude, Subtract, Union};
use ponte_doc::{Document, Edit};

/// Shape 1 of rectangle 2 and group 3 with ellipse 4, each with an outline from the file, in
/// front of rectangle 5.
fn shape() -> Doc {
    let mut d = Doc::default();
    d.add(5, None, "RECTANGLE", [0.0, 0.0, 10.0, 10.0]);
    d.add(1, None, "BOOLEAN_OPERATION", [0.0, 0.0, 40.0, 40.0]).boolean_operation = Some(Union);
    d.add(2, Some(1), "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
    d.add(3, Some(1), "GROUP", [10.0, 10.0, 30.0, 30.0]);
    d.add(4, Some(3), "ELLIPSE", [0.0, 0.0, 30.0, 30.0]);
    for n in [1, 2, 4] {
        d.at(n).fill_geometry = vec![outline(1)];
    }
    d
}

fn operation(operation: BooleanOperation) -> Edit {
    Edit::Boolean { guid: id(1), operation }
}

fn shift(n: u32, x: f32) -> Edit {
    Edit::Move { guid: id(n), x, y: 0.0 }
}

/// Whether the shape still has an outline from the file, scaled or not.
fn has_outline(doc: &Document) -> bool {
    !doc.get_node(&id(1)).unwrap().fill_geometry.is_empty()
}

#[test]
fn another_operation_drops_the_outline_and_undo_brings_it_back() {
    let mut doc = shape().open();
    let before = state(&doc);
    assert!(!doc.edit(&operation(Union)).unwrap());
    assert!(doc.edit(&operation(Subtract)).unwrap());
    assert!(!has_outline(&doc));
    // Setting the old operation is as good as undoing.
    doc.edit(&operation(Union)).unwrap();
    assert_same(&state(&doc), &before);
    doc.undo();
    assert!(!has_outline(&doc));
    doc.undo();
    assert_same(&state(&doc), &before);
    doc.redo();
    assert_eq!(doc.get_node(&id(1)).unwrap().boolean_operation, Some(Subtract));
    assert!(doc.edit(&Edit::Boolean { guid: id(2), operation: Union }).is_err());
}

#[test]
fn edits_of_operands_drop_the_outline() {
    let hide = |n| Edit::Visible { guid: id(n), visible: false };
    let resize = Edit::Resize { guid: id(4), width: 20.0, height: 30.0 };
    let radii = ponte_core::CornerRadii::uniform(4.0);
    for edit in [shift(2, 5.0), hide(2), hide(4), shift(4, 3.0), resize, Edit::CornerRadius { guid: id(2), radii }] {
        let mut doc = shape().open();
        let before = state(&doc);
        assert!(doc.edit(&edit).unwrap());
        assert!(!has_outline(&doc), "{edit:?}");
        doc.undo();
        assert_same(&state(&doc), &before);
    }
}

#[test]
fn other_edits_keep_the_outline() {
    for edit in [shift(1, 5.0), shift(5, 5.0), Edit::Opacity { guid: id(2), opacity: 0.5 }] {
        let mut doc = shape().open();
        assert!(doc.edit(&edit).unwrap());
        assert!(has_outline(&doc), "{edit:?}");
    }
}

#[test]
fn a_drag_of_an_operand_and_back_restores_the_outline() {
    let mut doc = shape().open();
    let before = state(&doc);
    for x in [1.0, 2.0, 3.0] {
        doc.edit_live(&shift(2, x)).unwrap();
        assert!(!has_outline(&doc));
    }
    doc.edit_live(&shift(2, 0.0)).unwrap();
    assert_same(&state(&doc), &before);
}

#[test]
fn operands_grow_with_their_shape() {
    let mut doc = shape().open();
    doc.edit(&Edit::Resize { guid: id(1), width: 80.0, height: 20.0 }).unwrap();
    assert_rect(rect(&doc, 2), [0.0, 0.0, 40.0, 10.0]);
    assert_rect(rect(&doc, 3), [20.0, 5.0, 60.0, 15.0]);
    assert_rect(rect(&doc, 4), [0.0, 0.0, 60.0, 15.0]);
}

#[test]
fn a_shape_with_text_keeps_its_outline_and_refuses_what_would_change_it() {
    let mut d = shape();
    d.text(6, 1, "Hi", "NONE", [0.0, 0.0, 20.0, 20.0]);
    let mut doc = d.open();
    let before = state(&doc);
    assert!(doc.edit(&operation(Exclude)).is_err());
    assert!(doc.edit(&shift(2, 5.0)).is_err());
    assert_same(&state(&doc), &before);
    // Its size can still change: the outline is scaled.
    doc.edit(&Edit::Resize { guid: id(1), width: 80.0, height: 40.0 }).unwrap();
    assert!(has_outline(&doc));
}

#[test]
fn a_shape_in_a_shape_reaches_the_outer_one() {
    let mut d = shape();
    d.add(7, None, "BOOLEAN_OPERATION", [0.0, 0.0, 40.0, 40.0]).boolean_operation = Some(Exclude);
    d.at(7).fill_geometry = vec![outline(1)];
    d.at(7).children = vec![id(1)];
    d.at(1).parent = Some(id(7));
    let mut doc = d.open();
    doc.edit(&shift(4, 3.0)).unwrap();
    assert!(!has_outline(&doc));
    assert!(doc.get_node(&id(7)).unwrap().fill_geometry.is_empty());
}

#[test]
fn the_operation_is_saved_and_opened() {
    let dir = std::env::temp_dir().join(format!("ponte-doc-boolean-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (fig, ponte) = (dir.join("design.fig"), dir.join("design.ponte"));
    let layer = |n, parent, kind| Node::new(n, Some(parent), kind).pair("size", 40.0, 40.0);
    write_fig(
        &fig,
        vec![
            Node::new(0, None, "CANVAS"),
            layer(1, 0, "BOOLEAN_OPERATION").name("booleanOperation", "UNION"),
            layer(2, 1, "RECTANGLE"),
        ],
    );
    let open = |path| Document::open(path, None, Box::new(Mono)).unwrap().document;
    let mut doc = open(&fig);
    doc.edit(&operation(Subtract)).unwrap();
    doc.save(&ponte).unwrap();
    let text = std::fs::read_to_string(&ponte).unwrap();
    let again = open(&ponte);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(text.contains(r#""boolean_operation": "subtract""#), "{text}");
    assert_eq!(again.get_node(&id(1)).unwrap().boolean_operation, Some(Subtract));
}
