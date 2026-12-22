//! Small files that used to hang, exhaust memory or decode into wrong geometry.

mod common;

use std::fs;

use common::design::{write_fig, Node};
use common::*;
use ponte_core::{Color, CornerRadii, GeometryRef, Guid, Matrix2D, Paint, PonteError};
use ponte_fig::kiwi::{decode_kiwi_buffer, ByteReader, KiwiSchema};
use ponte_fig::{export_node_svg, FigDocument};

fn open(label: &str, nodes: Vec<Node>) -> FigDocument {
    let path = temp_fig_path(label);
    write_fig(&path, nodes);
    let doc = FigDocument::open(&path).expect("fixture opens");
    let _ = fs::remove_file(&path);
    doc
}

fn page() -> Vec<Node> {
    vec![
        Node::new(0, None, "DOCUMENT"),
        Node::new(1, Some(0), "CANVAS"),
    ]
}

#[test]
fn duplicate_guids_keep_one_layer_each() {
    let mut nodes = page();
    // Every layer listed once under each of the others: factorial if all survive.
    for child in 10..22 {
        for parent in 10..22 {
            nodes.push(Node::new(child, Some(parent), "FRAME"));
        }
    }
    let doc = open("duplicates", nodes);
    assert_eq!(doc.nodes.len(), 2 + 12);
    export_node_svg(&doc, &Guid::new(1, 1)).unwrap();
}

#[test]
fn deep_layers_keep_their_bounds() {
    let mut nodes = page();
    for guid in 10..1_010 {
        let parent = if guid == 10 { 1 } else { guid - 1 };
        nodes.push(Node::new(guid, Some(parent), "FRAME").pair("size", 5.0, 5.0));
    }
    let doc = open("deep", nodes);
    let leaf = doc.get_node(&Guid::new(1, 1_009)).unwrap();
    assert_eq!(leaf.abs_bounds.width, 5.0);
    assert_eq!(doc.page_of(&leaf.guid), Some(""));
}

#[test]
fn zero_byte_struct_chains_skip_at_once() {
    // S0 is empty and each S(i) holds two S(i-1): 2^60 fields to walk.
    let mut s = Vec::new();
    encode_varuint(61, &mut s);
    cstr("S0", &mut s);
    s.push(1);
    encode_varuint(0, &mut s);
    for i in 1..61 {
        cstr(&format!("S{i}"), &mut s);
        s.push(1);
        encode_varuint(2, &mut s);
        for field in ["a", "b"] {
            cstr(field, &mut s);
            encode_varint(i - 1, &mut s);
            s.push(0);
            encode_varuint(1, &mut s);
        }
    }
    let schema = KiwiSchema::parse(&s).unwrap();
    ByteReader::new(&[]).skip_type(&schema, 60).unwrap();
}

#[test]
fn oversized_schemas_are_rejected() {
    let mut many_defs = Vec::new();
    encode_varuint(1_000_000, &mut many_defs);
    assert!(matches!(
        KiwiSchema::parse(&many_defs),
        Err(PonteError::LimitExceeded(_))
    ));

    let huge = vec![0u8; 8 * 1024 * 1024];
    let canvas = build_canvas_fig(&huge, &[0]);
    assert!(matches!(
        decode_kiwi_buffer(&canvas),
        Err(PonteError::LimitExceeded(_))
    ));
}

fn shape_doc(label: &str) -> FigDocument {
    let mut nodes = page();
    nodes.push(Node::new(2, Some(1), "FRAME").pair("size", 100.0, 40.0));
    let mut doc = open(label, nodes);
    let shape = doc.guid_to_idx[&Guid::new(1, 2)];
    doc.nodes[shape].fills = vec![Paint::Solid {
        color: Color::new(1.0, 0.0, 0.0, 1.0),
        opacity: 1.0,
        visible: true,
        blend_mode: None,
        variable_ref: None,
    }];
    doc
}

#[test]
fn svg_keeps_opacity_rotation_and_each_corner_radius() {
    let mut doc = shape_doc("svg-shape");
    let idx = doc.guid_to_idx[&Guid::new(1, 2)];
    let node = &mut doc.nodes[idx];
    node.opacity = 0.5;
    node.transform = Matrix2D {
        m00: 0.0,
        m01: -1.0,
        m02: 40.0,
        m10: 1.0,
        m11: 0.0,
        m12: 0.0,
    };
    node.corner_radii = CornerRadii {
        top_left: 8.0,
        ..CornerRadii::default()
    };
    let svg = export_node_svg(&doc, &Guid::new(1, 2)).unwrap();
    assert!(svg.contains("viewBox=\"0 0 40.00 100.00\""), "{svg}");
    assert!(svg.contains("<g opacity=\"0.500\">"), "{svg}");
    assert!(svg.contains("matrix(0.000000 1.000000 -1.000000 0.000000"), "{svg}");
    assert!(svg.contains("A 8.00 8.00"), "{svg}");
}

#[test]
fn svg_output_is_bounded() {
    let mut doc = shape_doc("svg-budget");
    // One line-to per 9 bytes, referenced thousands of times.
    let mut blob = Vec::new();
    for _ in 0..2_000 {
        blob.push(2);
        blob.extend_from_slice(&1.0f32.to_le_bytes());
        blob.extend_from_slice(&1.0f32.to_le_bytes());
    }
    doc.blobs = vec![blob];
    let idx = doc.guid_to_idx[&Guid::new(1, 2)];
    doc.nodes[idx].fill_geometry = vec![
        GeometryRef {
            blob_index: 0,
            winding_nonzero: true
        };
        16_000
    ];
    assert!(matches!(
        export_node_svg(&doc, &Guid::new(1, 2)),
        Err(PonteError::LimitExceeded(_))
    ));
}
