//! Boolean shapes: which of their pixels are painted, and what an SVG of them holds.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;

use fig::design::{write_fig, Node};
use ponte_core::{BooleanOperation, Color, GeometryRef, Guid, Paint};
use ponte_fig::FigDocument;
use ponte_render::{export_svg, render_viewport_rgba, Camera2D, GlyphPathCache, ImageCache, RenderStats};
use BooleanOperation::{Exclude, Intersect, Subtract, Union};

const SIZE: usize = 60;

fn id(n: u32) -> Guid {
    Guid::new(1, n)
}

fn solid(r: f32, b: f32) -> Vec<Paint> {
    vec![Paint::Solid {
        color: Color::new(r, 0.0, b, 1.0),
        opacity: 1.0,
        visible: true,
        blend_mode: None,
        variable_ref: None,
    }]
}

fn square(guid: u32, parent: u32, kind: &str, at: f32, size: f32) -> (Node, f32) {
    (Node::new(guid, Some(parent), kind).pair("size", size, size), at)
}

/// Red shape 2 at 10,10, and layers that are blue: each with the place of its left and top edge.
fn design(name: &str, operation: &str, layers: Vec<(Node, f32)>) -> FigDocument {
    let path = fig::temp_fig_path(name);
    let shape = Node::new(2, Some(1), "BOOLEAN_OPERATION")
        .pair("size", 40.0, 40.0)
        .name("booleanOperation", operation);
    let (nodes, places): (Vec<_>, Vec<_>) = layers.into_iter().unzip();
    let mut all = vec![Node::new(1, None, "CANVAS"), shape];
    all.extend(nodes);
    write_fig(&path, all);
    let doc = FigDocument::open(&path);
    let _ = std::fs::remove_file(&path);
    let mut doc = doc.unwrap();
    let places = [0.0, 10.0].into_iter().chain(places);
    for (node, at) in doc.nodes.iter_mut().zip(places) {
        (node.transform.m02, node.transform.m12) = (at, at);
        node.fills = if node.guid == id(2) { solid(1.0, 0.0) } else { solid(0.0, 1.0) };
    }
    doc.nodes[0].fills.clear();
    doc.refresh_abs_bounds(&id(1));
    doc
}

/// Squares from 0 to 20 and from 10 to 30 in the shape.
fn two_squares(name: &str, operation: &str) -> FigDocument {
    let layers = vec![square(3, 2, "RECTANGLE", 0.0, 20.0), square(4, 2, "RECTANGLE", 10.0, 20.0)];
    design(name, operation, layers)
}

fn draw(doc: &FigDocument) -> (Vec<u8>, RenderStats) {
    render_viewport_rgba(
        doc,
        None,
        &mut ImageCache::new(),
        &mut GlyphPathCache::default(),
        id(1),
        Camera2D::default(),
        SIZE as u32,
        SIZE as u32,
        1.0,
        Color::new(0.0, 0.0, 0.0, 1.0),
    )
    .unwrap()
}

/// The colour at the same distance from the left and the top: `r`ed, `b`lue or nothing.
fn along_the_diagonal(doc: &FigDocument, places: &[usize]) -> String {
    let (pixels, _) = draw(doc);
    let colour = |at: &usize| match pixels[(at * SIZE + at) * 4..][..3] {
        [255, 0, 0] => 'r',
        [0, 0, 255] => 'b',
        [0, 0, 0] => '-',
        _ => '?',
    };
    places.iter().map(colour).collect()
}

/// In the lower square only, in both, in the upper one only, and outside.
const PLACES: [usize; 4] = [15, 25, 35, 45];

#[test]
fn each_operation_paints_its_own_part() {
    for (stored, operation, expected) in [
        ("UNION", Union, "rrr-"),
        ("SUBTRACT", Subtract, "r---"),
        ("INTERSECT", Intersect, "-r--"),
        ("XOR", Exclude, "r-r-"),
    ] {
        let doc = two_squares(&format!("boolean-{stored}"), stored);
        assert_eq!(doc.get_node(&id(2)).unwrap().boolean_operation, Some(operation));
        assert_eq!(along_the_diagonal(&doc, &PLACES), expected, "{stored}");
        assert_eq!(draw(&doc).1.dropped_vectors, 0);
    }
}

fn square_blob(from: f32, to: f32) -> Vec<u8> {
    let mut blob = Vec::new();
    for (op, x, y) in [(1u8, from, from), (2, to, from), (2, to, to), (2, from, to)] {
        blob.push(op);
        blob.extend(x.to_le_bytes());
        blob.extend(y.to_le_bytes());
    }
    blob.push(0);
    blob
}

#[test]
fn the_outline_of_the_file_wins_and_hides_the_operands() {
    let mut doc = two_squares("boolean-stored", "UNION");
    doc.blobs = vec![square_blob(0.0, 10.0)];
    doc.nodes[1].fill_geometry = vec![GeometryRef { blob_index: 0, winding_nonzero: true }];
    assert_eq!(along_the_diagonal(&doc, &PLACES), "r---");
    let svg = export_svg(&doc, &id(2)).unwrap();
    assert_eq!((svg.matches("<path").count(), svg.matches("<rect").count()), (1, 0), "{svg}");
}

#[test]
fn hidden_operands_do_not_count() {
    let mut doc = two_squares("boolean-hidden", "SUBTRACT");
    doc.nodes[3].visible = false;
    assert_eq!(along_the_diagonal(&doc, &PLACES), "rr--");
    doc.nodes[2].visible = false;
    assert_eq!(along_the_diagonal(&doc, &PLACES), "----");
    assert_eq!(draw(&doc).1.dropped_vectors, 0);
}

#[test]
fn groups_and_shapes_inside_count_as_one_operand() {
    // The square from 0 to 30, without a group at 5 that holds the squares from 0 to 5 and 10 to 15.
    let layers = |kind: Node| {
        vec![
            square(3, 2, "RECTANGLE", 0.0, 30.0),
            (kind, 5.0),
            square(5, 4, "RECTANGLE", 0.0, 5.0),
            square(6, 4, "RECTANGLE", 10.0, 5.0),
        ]
    };
    let places = [12, 17, 22, 27, 35];
    let group = Node::new(4, Some(2), "FRAME").pair("size", 15.0, 15.0).raw("resizeToFit", |o| o.push(1));
    let doc = design("boolean-group", "SUBTRACT", layers(group));
    assert_eq!(along_the_diagonal(&doc, &places), "r-r-r");

    let inner = Node::new(4, Some(2), "BOOLEAN_OPERATION").pair("size", 15.0, 15.0).name("booleanOperation", "INTERSECT");
    let doc = design("boolean-nested", "SUBTRACT", layers(inner));
    assert_eq!(along_the_diagonal(&doc, &places), "rrrrr");
}

#[test]
fn a_shape_that_cannot_be_worked_out_is_counted_and_shows_its_layers() {
    let layers = vec![square(3, 2, "RECTANGLE", 0.0, 20.0), square(4, 2, "TEXT", 10.0, 20.0)];
    let doc = design("boolean-text", "SUBTRACT", layers);
    assert_eq!(along_the_diagonal(&doc, &PLACES), "bb--");
    assert!(draw(&doc).1.dropped_vectors > 0);

    let doc = two_squares("boolean-later", "LATER");
    assert_eq!(along_the_diagonal(&doc, &PLACES), "bbb-");
    assert!(draw(&doc).1.dropped_vectors > 0);
}

#[test]
fn svg_holds_the_combined_outline() {
    let doc = two_squares("boolean-svg", "INTERSECT");
    let svg = export_svg(&doc, &id(2)).unwrap();
    assert_eq!((svg.matches("<path").count(), svg.matches("<rect").count()), (1, 0), "{svg}");
    let d = svg.split(" d=\"").nth(1).unwrap().split('"').next().unwrap();
    let mut numbers: Vec<f32> = d
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .filter_map(|n| n.parse().ok())
        .collect();
    numbers.sort_by(f32::total_cmp);
    numbers.dedup();
    assert_eq!(numbers, [10.0, 20.0], "{svg}");
}

/// Red pixels, and how long drawing took.
fn timed(doc: &FigDocument) -> (usize, std::time::Duration) {
    let start = std::time::Instant::now();
    let (pixels, _) = draw(doc);
    let took = start.elapsed();
    (pixels.chunks(4).filter(|p| p[..3] == [255, 0, 0]).count(), took)
}

#[test]
fn many_operands_are_combined() {
    let layers = (0..300).map(|i| square(3 + i, 2, "ELLIPSE", i as f32 * 0.1, 10.0)).collect();
    let (red, took) = timed(&design("boolean-many", "UNION", layers));
    println!("many {took:?}");
    assert!(red > 400, "{red}");
    assert!(took.as_secs() < 5, "{took:?}");
}

/// A line that goes back and forth `turns` times, across or down.
fn zigzag(turns: usize, down: bool) -> Vec<u8> {
    let mut blob = Vec::new();
    for i in 0..turns {
        let along = i as f32 * 40.0 / turns as f32;
        let side = if i % 2 == 0 { 0.0f32 } else { 40.0 };
        let (x, y) = if down { (side, along) } else { (along, side) };
        blob.push(if i == 0 { 1 } else { 2 });
        blob.extend(x.to_le_bytes());
        blob.extend(y.to_le_bytes());
    }
    blob.push(0);
    blob
}

/// 5,000 lines that each cross 5,000 others take minutes to combine.
#[test]
fn outlines_that_cross_too_often_are_left_out() {
    let mut doc = two_squares("boolean-costly", "XOR");
    doc.blobs = vec![zigzag(5_000, false), zigzag(5_000, true)];
    for i in 0..2 {
        doc.nodes[2 + i].fill_geometry = vec![GeometryRef { blob_index: i as u32, winding_nonzero: true }];
    }
    let (red, took) = timed(&doc);
    println!("costly {took:?}");
    assert_eq!(red, 0);
    assert!(took.as_secs() < 5, "{took:?}");
    assert!(draw(&doc).1.dropped_vectors > 0);
}

/// As large as the limits let through.
#[test]
fn the_largest_shapes_still_end_soon() {
    for turns in [150, 300, 400, 800, 1_600] {
        let mut doc = two_squares(&format!("boolean-large-{turns}"), "XOR");
        doc.blobs = vec![zigzag(turns, false), zigzag(turns, true)];
        for i in 0..2 {
            doc.nodes[2 + i].fill_geometry = vec![GeometryRef { blob_index: i as u32, winding_nonzero: true }];
        }
        let (red, took) = timed(&doc);
        println!("{turns}: {red} {took:?}");
        assert!(took.as_secs() < 10, "{turns}: {took:?}");
    }
}
