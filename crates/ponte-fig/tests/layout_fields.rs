//! Auto-layout child fields decode from a synthetic `.fig` file.

mod common;

use std::fs;

use common::*;
use ponte_core::{Guid, LayoutConstraint};
use ponte_fig::FigDocument;

const BOOL: i32 = -1;
const UINT: i32 = -3;
const FLOAT: i32 = -5;
const STRING: i32 = -6;

const GUID: i32 = 0;
const VECTOR: i32 = 1;
const OPTIONAL_VECTOR: i32 = 2;
const PARENT_INDEX: i32 = 3;
const FIRST_ENUM: i32 = 4;

const ENUMS: [(&str, &[&str]); 8] = [
    ("NodeType", &["NONE", "DOCUMENT", "CANVAS", "FRAME", "TEXT"]),
    ("StackMode", &["NONE", "HORIZONTAL", "VERTICAL"]),
    ("StackSize", &["FIXED", "RESIZE_TO_FIT", "RESIZE_TO_FIT_WITH_IMPLICIT_SIZE"]),
    ("StackCounterAlign", &["MIN", "CENTER", "MAX", "STRETCH", "AUTO", "BASELINE"]),
    ("StackPositioning", &["AUTO", "ABSOLUTE"]),
    ("ConstraintType", &["MIN", "CENTER", "MAX", "STRETCH", "SCALE", "FIXED_MIN", "FIXED_MAX"]),
    ("TextAutoResize", &["NONE", "WIDTH_AND_HEIGHT", "HEIGHT"]),
    ("StackCounterAlignContent", &["AUTO", "SPACE_BETWEEN"]),
];

/// `NodeChange` fields; the field id is the position plus one.
const FIELDS: [(&str, i32); 20] = [
    ("guid", GUID),
    ("parentIndex", PARENT_INDEX),
    ("type", FIRST_ENUM),
    ("size", VECTOR),
    ("stackMode", FIRST_ENUM + 1),
    ("stackPrimarySizing", FIRST_ENUM + 2),
    ("stackChildPrimaryGrow", FLOAT),
    ("stackChildAlignSelf", FIRST_ENUM + 3),
    ("stackPositioning", FIRST_ENUM + 4),
    ("horizontalConstraint", FIRST_ENUM + 5),
    ("verticalConstraint", FIRST_ENUM + 5),
    ("minSize", OPTIONAL_VECTOR),
    ("maxSize", OPTIONAL_VECTOR),
    ("bordersTakeSpace", BOOL),
    ("resizeToFit", BOOL),
    ("textAutoResize", FIRST_ENUM + 6),
    ("stackSpacing", FLOAT),
    ("stackCounterAlignContent", FIRST_ENUM + 7),
    ("name", STRING),
    ("stackCounterSizing", FIRST_ENUM + 2),
];

fn def(out: &mut Vec<u8>, name: &str, kind: u8, fields: &[(&str, i32, bool, u32)]) {
    cstr(name, out);
    out.push(kind);
    encode_varuint(fields.len() as u32, out);
    for (name, type_id, is_array, value) in fields {
        cstr(name, out);
        encode_varint(*type_id, out);
        out.push(u8::from(*is_array));
        encode_varuint(*value, out);
    }
}

fn schema() -> Vec<u8> {
    let node_change = FIRST_ENUM + ENUMS.len() as i32;
    let mut s = Vec::new();
    encode_varuint(node_change as u32 + 2, &mut s);
    def(&mut s, "GUID", 1, &[("sessionID", UINT, false, 1), ("localID", UINT, false, 2)]);
    def(&mut s, "Vector", 1, &[("x", FLOAT, false, 1), ("y", FLOAT, false, 2)]);
    def(&mut s, "OptionalVector", 2, &[("value", VECTOR, false, 1)]);
    def(&mut s, "ParentIndex", 1, &[("guid", GUID, false, 1), ("position", STRING, false, 2)]);
    for (name, values) in ENUMS {
        let fields: Vec<_> = (0u32..).zip(values).map(|(v, n)| (*n, 0, false, v)).collect();
        def(&mut s, name, 0, &fields);
    }
    let fields: Vec<_> = (1u32..).zip(FIELDS).map(|(v, (n, t))| (n, t, false, v)).collect();
    def(&mut s, "NodeChange", 2, &fields);
    def(&mut s, "Message", 2, &[("nodeChanges", node_change, true, 1)]);
    s
}

fn float(v: f32, out: &mut Vec<u8>) {
    let bits = v.to_bits();
    if bits == 0 {
        out.push(0);
    } else {
        out.extend_from_slice(&bits.rotate_left(9).to_le_bytes());
    }
}

struct Node(Vec<u8>);

impl Node {
    fn new(guid: u32, parent: Option<u32>, kind: &str) -> Self {
        let mut node = Self(Vec::new()).raw("guid", |o| {
            encode_varuint(1, o);
            encode_varuint(guid, o);
        });
        if let Some(p) = parent {
            node = node.raw("parentIndex", |o| {
                encode_varuint(1, o);
                encode_varuint(p, o);
                cstr(&format!("{guid:04}"), o);
            });
        }
        node.name("type", kind)
    }

    fn raw(mut self, field: &str, write: impl FnOnce(&mut Vec<u8>)) -> Self {
        let id = FIELDS.iter().position(|f| f.0 == field).unwrap() + 1;
        encode_varuint(id as u32, &mut self.0);
        write(&mut self.0);
        self
    }

    /// Write an enum field by value name.
    fn name(self, field: &str, value: &str) -> Self {
        let type_id = FIELDS.iter().find(|f| f.0 == field).unwrap().1;
        let values = ENUMS[(type_id - FIRST_ENUM) as usize].1;
        let v = values.iter().position(|n| *n == value).unwrap();
        self.raw(field, |o| encode_varuint(v as u32, o))
    }

    fn float(self, field: &str, v: f32) -> Self {
        self.raw(field, |o| float(v, o))
    }

    fn pair(self, field: &str, x: f32, y: f32) -> Self {
        let optional = FIELDS.contains(&(field, OPTIONAL_VECTOR));
        self.raw(field, |o| {
            if optional {
                o.push(1);
            }
            float(x, o);
            float(y, o);
            if optional {
                o.push(0);
            }
        })
    }
}

fn open(tag: &str, nodes: Vec<Node>) -> FigDocument {
    let mut m = Vec::new();
    encode_varuint(1, &mut m);
    encode_varuint(nodes.len() as u32, &mut m);
    for node in nodes {
        m.extend_from_slice(&node.0);
        m.push(0);
    }
    m.push(0);
    let canvas = build_canvas_fig(&schema(), &m);
    let path = temp_fig_path(tag);
    fs::write(&path, build_zip(&[("canvas.fig", &canvas), ("meta.json", b"{}")])).unwrap();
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
                .name("textAutoResize", "HEIGHT"),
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
}
