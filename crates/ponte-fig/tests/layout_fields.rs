//! Fields for layout, masks and scaled copies decode from a synthetic `.fig` file.

mod common;

use std::fs;

use common::design::{write_fig, Node};
use common::temp_fig_path;
use ponte_core::{BooleanOperation, Guid, LayoutConstraint, MaskType};
use ponte_fig::FigDocument;

fn open(tag: &str, nodes: Vec<Node>) -> FigDocument {
    let path = temp_fig_path(tag);
    write_fig(&path, nodes);
    let doc = FigDocument::open(&path);
    let _ = fs::remove_file(&path);
    doc.expect("synthetic .fig must open")
}

#[test]
fn auto_layout_child_fields_decode() {
    let doc = open(
        "layout-fields",
        vec![
            Node::new(1, None, "CANVAS"),
            Node::new(2, Some(1), "FRAME")
                .pair("size", 300.0, 40.0)
                .name("stackMode", "HORIZONTAL")
                .name("stackPrimarySizing", "RESIZE_TO_FIT")
                .name("stackCounterAlignContent", "SPACE_BETWEEN")
                .float("stackSpacing", -4.0)
                .raw("bordersTakeSpace", |o| o.push(1)),
            Node::new(3, Some(2), "FRAME")
                .float("stackChildPrimaryGrow", 1.0)
                .name("stackChildAlignSelf", "STRETCH")
                .pair("minSize", 24.0, 0.0)
                .pair("maxSize", f32::INFINITY, 90.0)
                .raw("resizeToFit", |o| o.push(1)),
            Node::new(4, Some(2), "TEXT")
                .name("stackPositioning", "ABSOLUTE")
                .name("horizontalConstraint", "FIXED_MAX")
                .name("verticalConstraint", "SCALE")
                .name("textAutoResize", "HEIGHT")
                .name("textTruncation", "ENDING")
                // Signed, so 3 is stored as 6.
                .raw("maxLines", |o| o.push(6)),
        ],
    );
    assert_eq!(doc.bytes_consumed, doc.total_msg_bytes);

    let row = doc.get_node(&Guid::new(1, 2)).unwrap();
    let al = row.auto_layout.as_ref().unwrap();
    assert_eq!(al.spacing, -4.0);
    assert_eq!(al.primary_sizing.as_deref(), Some("RESIZE_TO_FIT"));
    assert_eq!(al.counter_sizing, None);
    assert_eq!(al.counter_align_content.as_deref(), Some("SPACE_BETWEEN"));
    assert!(al.strokes_take_space);
    assert!(row.layout_child.is_default() && !row.resize_to_fit);

    let filling = doc.get_node(&Guid::new(1, 3)).unwrap();
    assert!(filling.resize_to_fit);
    let lc = &filling.layout_child;
    assert_eq!((lc.grow, lc.align_self.as_deref()), (1.0, Some("STRETCH")));
    // Zero and infinity both mean that the axis has no limit.
    assert_eq!((lc.min_width, lc.min_height), (Some(24.0), None));
    assert_eq!((lc.max_width, lc.max_height), (None, Some(90.0)));

    let text = doc.get_node(&Guid::new(1, 4)).unwrap();
    assert!(text.layout_child.absolute);
    assert_eq!(text.layout_child.horizontal, LayoutConstraint::Max);
    assert_eq!(text.layout_child.vertical, LayoutConstraint::Scale);
    let style = text.text_style.as_ref().unwrap();
    assert_eq!(style.auto_resize.as_deref(), Some("HEIGHT"));
    assert_eq!((style.truncate, style.max_lines), (true, Some(3)));
}

#[test]
fn a_side_without_a_stored_padding_has_none() {
    let all = [[96.0, 80.0, 0.0, 80.0], [8.0, 0.0, 4.0, 16.0], [0.0, 12.0, 6.0, 0.0], [5.0; 4], [0.0; 4]];
    let frames = (2..).zip(all).map(|(id, [top, right, bottom, left])| {
        Node::new(id, Some(1), "FRAME").name("stackMode", "VERTICAL").padding(top, right, bottom, left)
    });
    let doc = open("padding", std::iter::once(Node::new(1, None, "CANVAS")).chain(frames).collect());
    let read = (2..).zip(all).map(|(id, _)| doc.get_node(&Guid::new(1, id)).unwrap().auto_layout.as_ref().unwrap().padding);
    assert_eq!(read.collect::<Vec<_>>(), all);
}

#[test]
fn mask_kinds_decode() {
    let mask = |id: u32| Node::new(id, Some(1), "FRAME").raw("mask", |o| o.push(1));
    let doc = open(
        "mask-kinds",
        vec![
            Node::new(1, None, "CANVAS"),
            mask(2),
            mask(3).name("maskType", "LUMINANCE"),
            mask(4).name("maskType", "OUTLINE"),
            mask(5).raw("maskIsOutline", |o| o.push(1)),
        ],
    );
    let kinds = [2, 3, 4, 5].map(|id| {
        let node = doc.get_node(&Guid::new(1, id)).unwrap();
        assert!(node.is_mask);
        node.mask_type
    });
    use MaskType::{Alpha, Luminance, Outline};
    assert_eq!(kinds, [Alpha, Luminance, Outline, Outline]);
}

#[test]
fn boolean_operations_are_read() {
    let shape = |id| Node::new(id, Some(1), "BOOLEAN_OPERATION").pair("size", 10.0, 10.0);
    let doc = open(
        "booleans",
        vec![
            Node::new(1, None, "CANVAS"),
            shape(2).name("booleanOperation", "UNION"),
            shape(3).name("booleanOperation", "SUBTRACT"),
            shape(4).name("booleanOperation", "INTERSECT"),
            shape(5).name("booleanOperation", "XOR"),
            shape(6).name("booleanOperation", "LATER"),
            shape(7),
        ],
    );
    let read = [2, 3, 4, 5, 6, 7].map(|id| doc.get_node(&Guid::new(1, id)).unwrap().boolean_operation);
    use BooleanOperation::{Exclude, Intersect, Subtract, Union};
    assert_eq!(read, [Some(Union), Some(Subtract), Some(Intersect), Some(Exclude), None, None]);
}

#[test]
fn layers_in_a_scaled_copy_are_scaled_when_a_design_is_opened() {
    let doc = open(
        "scaled-copy",
        vec![
            Node::new(1, None, "CANVAS"),
            Node::new(2, Some(1), "SYMBOL").pair("size", 100.0, 100.0),
            Node::new(3, Some(2), "FRAME").pair("size", 40.0, 40.0),
            Node::new(4, Some(1), "INSTANCE").pair("size", 25.0, 25.0).scaled_copy_of(2, 0.25),
        ],
    );
    let copy = doc.get_node(&Guid::new(1, 4)).unwrap();
    assert_eq!(copy.instance_scale, Some(0.25));
    let layer = &copy.derived_symbol_data[0];
    assert_eq!(layer.guid_path, [Guid::new(1, 3)]);
    assert_eq!((layer.width, layer.height), (Some(10.0), Some(10.0)));
}
