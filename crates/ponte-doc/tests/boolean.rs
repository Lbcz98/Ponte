//! Edits of boolean shapes and of the layers in them.

mod common;
#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;

use common::*;
use fig::design::{write_fig, Node};
use ponte_core::BooleanOperation::{self, Exclude, Subtract, Union};
use ponte_core::{GeometryRef, Matrix2D, LayoutConstraint, SymbolOverride};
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

/// Component 20 with the shape and copies of it: 30 has nothing of its own, 31 has its own outline
/// of the shape, and 32 is twice as large, with an outline to match.
fn component() -> Doc {
    let mut d = shape();
    d.at(1).parent = None;
    d.add(20, None, "SYMBOL", [0.0, 100.0, 40.0, 40.0]).children = vec![id(1)];
    d.at(1).parent = Some(id(20));
    d.at(1).layout_child.horizontal = LayoutConstraint::Scale;
    d.at(1).layout_child.vertical = LayoutConstraint::Scale;
    for (n, size) in [(30, 40.0), (31, 40.0), (32, 80.0)] {
        let copy = d.add(n, None, "INSTANCE", [0.0, 100.0 * n as f32, size, size]);
        copy.symbol_id = Some(id(20));
        if n > 30 {
            copy.derived_symbol_data = vec![SymbolOverride {
                guid_path: vec![id(1)],
                width: Some(size),
                height: Some(size),
                fill_geometry: Some(vec![outline(0)]),
                ..SymbolOverride::default()
            }];
        }
    }
    d
}

/// The outline from the file that copy `n` shows for the shape.
fn outline_in(doc: &Document, n: u32) -> Vec<GeometryRef> {
    let copy = doc.get_node(&id(n)).unwrap();
    let own = copy.derived_symbol_data.iter().chain(&copy.symbol_overrides);
    let own = own.filter(|o| o.guid_path == [id(1)]).filter_map(|o| o.fill_geometry.clone()).next_back();
    own.unwrap_or_else(|| doc.get_node(&id(1)).unwrap().fill_geometry.clone())
}

#[test]
fn copies_of_a_component_show_its_edited_shape() {
    let edits = [operation(Subtract), shift(2, 5.0), Edit::Visible { guid: id(4), visible: false }];
    // A shape without an outline in the component can still have one in its copies.
    for (edit, has_outline) in edits.iter().flat_map(|e| [(e, true), (e, false)]) {
        let mut d = component();
        if !has_outline {
            d.at(1).fill_geometry.clear();
        }
        let mut doc = d.open();
        let before = state(&doc);
        doc.edit(edit).unwrap();
        for n in [30, 31, 32] {
            assert_eq!(outline_in(&doc, n), [], "copy {n}, {edit:?}, {has_outline}");
        }
        doc.undo();
        assert_same(&state(&doc), &before);
    }
}

#[test]
fn copies_keep_the_outline_of_a_shape_that_only_moves() {
    let mut doc = component().open();
    let before = [30, 31, 32].map(|n| outline_in(&doc, n));
    doc.edit(&shift(1, 5.0)).unwrap();
    assert_eq!([30, 31, 32].map(|n| outline_in(&doc, n)), before);
}

/// Copies 31 and 32 have an outline and a size of their own, and 32 also hides an operand.
#[test]
fn copies_that_keep_their_size_keep_their_outline() {
    let mut d = component();
    // The component is resized, and neither copy follows it.
    d.at(31).width = 60.0;
    d.at(31).derived_symbol_data[0].width = Some(60.0);
    d.at(32).symbol_overrides =
        vec![SymbolOverride { guid_path: vec![id(4)], visible: Some(false), ..SymbolOverride::default() }];
    let grow = Edit::Resize { guid: id(20), width: 48.0, height: 48.0 };
    let mut doc = d.open();
    let before = state(&doc);
    let outlines = [31, 32].map(|n| outline_in(&doc, n));
    doc.edit(&grow).unwrap();
    assert_rect(rect(&doc, 1), [0.0, 0.0, 48.0, 48.0]);
    assert_eq!([31, 32].map(|n| outline_in(&doc, n)), outlines);
    // This one grows with the component.
    assert_eq!(outline_in(&doc, 30), []);

    // A real edit after that counts, and so does one before.
    doc.edit(&shift(2, 5.0)).unwrap();
    assert_eq!([30, 31, 32].map(|n| outline_in(&doc, n)), [[], [], []]);
    doc.undo();
    assert_eq!([31, 32].map(|n| outline_in(&doc, n)), outlines);
    doc.undo();
    assert_same(&state(&doc), &before);
    doc.edit(&operation(Subtract)).unwrap();
    doc.edit(&grow).unwrap();
    assert_eq!([30, 31, 32].map(|n| outline_in(&doc, n)), [[], [], []]);
}

/// Many small steps, as in a drag, round differently from one large one.
#[test]
fn copies_keep_their_outline_while_the_component_is_dragged_larger() {
    let mut doc = component().open();
    let outline = outline_in(&doc, 32);
    for i in 1..200 {
        let size = 40.0 + i as f32 * 0.37;
        doc.edit_live(&Edit::Resize { guid: id(20), width: size, height: size * 0.9 }).unwrap();
        assert_eq!(outline_in(&doc, 32), outline, "{size}");
    }
}

/// Component 21 holds copy 22 of component 20, and copy 33 shows 21.
#[test]
fn a_copy_in_a_copy_shows_the_edited_shape() {
    let mut d = component();
    d.add(21, None, "SYMBOL", [0.0, 5000.0, 40.0, 40.0]).children = vec![id(22)];
    let inner = d.add(22, None, "INSTANCE", [0.0, 0.0, 40.0, 40.0]);
    (inner.parent, inner.symbol_id) = (Some(id(21)), Some(id(20)));
    let outer = d.add(33, None, "INSTANCE", [0.0, 6000.0, 40.0, 40.0]);
    outer.symbol_id = Some(id(21));
    outer.derived_symbol_data = vec![SymbolOverride {
        guid_path: vec![id(22), id(1)],
        width: Some(40.0),
        height: Some(40.0),
        fill_geometry: Some(vec![outline(0)]),
        ..SymbolOverride::default()
    }];
    let mut doc = d.open();
    let before = state(&doc);
    let shown = |doc: &Document| {
        let copy = doc.get_node(&id(33)).unwrap();
        let own = copy.derived_symbol_data.iter().chain(&copy.symbol_overrides);
        own.filter(|o| o.guid_path == [id(22), id(1)]).filter_map(|o| o.fill_geometry.clone()).next_back()
    };
    assert!(shown(&doc).is_some_and(|o| !o.is_empty()));
    doc.edit(&operation(Subtract)).unwrap();
    // Either nothing of its own, or no outline: the shape of the component has none either.
    assert!(shown(&doc).is_none_or(|o| o.is_empty()));
    assert!(!has_outline(&doc));
    doc.undo();
    assert_same(&state(&doc), &before);
}

/// Turn layer `n` clockwise about its middle, which stays at `x`, `y`.
fn turn(d: &mut Doc, n: u32, degrees: f32, [x, y]: [f32; 2]) {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let node = d.at(n);
    let (w, h) = (node.width * 0.5, node.height * 0.5);
    node.transform = Matrix2D {
        m00: cos,
        m01: -sin,
        m02: x - cos * w + sin * h,
        m10: sin,
        m11: cos,
        m12: y - sin * w - cos * h,
    };
}

/// The middle of layer `n` in its parent, and its size.
fn middle_and_size(doc: &Document, n: u32) -> [f32; 4] {
    let n = doc.get_node(&id(n)).unwrap();
    let (t, w, h) = (n.transform, n.width * 0.5, n.height * 0.5);
    [t.m02 + t.m00 * w + t.m01 * h, t.m12 + t.m10 * w + t.m11 * h, n.width, n.height]
}

/// The shape with only two bars, both 30 x 4 and turned about the middle of the shape.
fn bars(mut d: Doc, degrees: [f32; 2]) -> Doc {
    for (n, degrees) in [2, 4].into_iter().zip(degrees) {
        (d.at(n).width, d.at(n).height) = (30.0, 4.0);
        d.at(n).parent = Some(id(1));
        turn(&mut d, n, degrees, [20.0, 20.0]);
    }
    d.at(1).children = vec![id(2), id(4)];
    d.at(3).children.clear();
    d
}

fn resize(n: u32, width: f32, height: f32) -> Edit {
    Edit::Resize { guid: id(n), width, height }
}

#[test]
fn turned_operands_grow_with_their_shape() {
    for (degrees, [w, h], sizes) in [
        ([45.0, -45.0], [80.0, 80.0], [[60.0, 8.0], [60.0, 8.0]]),
        ([30.0, 180.0], [80.0, 80.0], [[60.0, 8.0], [60.0, 8.0]]),
        // The own width of the second bar is up and down.
        ([0.0, 90.0], [80.0, 20.0], [[60.0, 2.0], [15.0, 8.0]]),
        ([180.0, -90.0], [40.0, 80.0], [[30.0, 8.0], [60.0, 4.0]]),
    ] {
        let mut doc = bars(shape(), degrees).open();
        let before = state(&doc);
        doc.edit(&resize(1, w, h)).unwrap();
        for (n, [width, height]) in [2, 4].into_iter().zip(sizes) {
            let is = middle_and_size(&doc, n);
            let near = is.iter().zip([w / 2.0, h / 2.0, width, height]).all(|(a, b)| (a - b).abs() < 0.01);
            assert!(near, "{degrees:?} {w}x{h}: {is:?}");
        }
        assert!(!has_outline(&doc));
        doc.undo();
        assert_same(&state(&doc), &before);
    }
}

/// A turned rectangle would become a skewed one, which no layer can be.
#[test]
fn a_shape_whose_operands_would_be_skewed_scales_its_outline() {
    let mut doc = bars(shape(), [45.0, -45.0]).open();
    for width in [50.0, 65.0, 80.0] {
        doc.edit_live(&resize(1, width, 40.0)).unwrap();
        assert!(has_outline(&doc), "{width}");
    }
    // Several resizes are the same as one.
    let sizes = [[30.0, 90.0], [120.0, 50.0], [45.0, 45.0], [80.0, 40.0]];
    for [w, h] in sizes {
        doc.edit(&resize(1, w, h)).unwrap();
        assert!(has_outline(&doc) || w / h == 1.0, "{w}x{h}");
    }
    let mut once = bars(shape(), [45.0, -45.0]).open();
    once.edit(&resize(1, 80.0, 40.0)).unwrap();
    for n in [2, 4] {
        let pairs = middle_and_size(&doc, n).into_iter().zip(middle_and_size(&once, n));
        assert!(pairs.into_iter().all(|(a, b)| (a - b).abs() < 0.01), "{n}");
    }
    // Once an operand itself is edited, only they can tell.
    doc.edit(&Edit::Visible { guid: id(2), visible: false }).unwrap();
    assert!(!has_outline(&doc));
}

#[test]
fn copies_keep_the_outline_of_turned_operands() {
    for (degrees, h) in [([45.0, -45.0], 48.0), ([0.0, 90.0], 60.0), ([45.0, -45.0], 60.0)] {
        let mut doc = bars(component(), degrees).open();
        let outline = outline_in(&doc, 32);
        doc.edit(&resize(20, 48.0, h)).unwrap();
        assert_eq!(outline_in(&doc, 32), outline, "{degrees:?} {h}");
    }
}
