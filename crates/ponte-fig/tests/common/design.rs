//! Synthetic designs with the fields that layout uses.
#![allow(dead_code)]

use std::fs;
use std::path::Path;

use super::*;

const BOOL: i32 = -1;
const BYTE: i32 = -2;
const UINT: i32 = -3;
const FLOAT: i32 = -5;
const STRING: i32 = -6;

const GUID: i32 = 0;
const VECTOR: i32 = 1;
const OPTIONAL_VECTOR: i32 = 2;
const PARENT_INDEX: i32 = 3;
const FIRST_ENUM: i32 = 4;

const IMAGE: i32 = FIRST_ENUM + ENUMS.len() as i32;
const PAINT: i32 = IMAGE + 1;
const TEXT_DATA: i32 = PAINT + 1;
const GUID_PATH: i32 = PAINT + 2;
const OVERRIDE: i32 = PAINT + 3;
const SYMBOL_DATA: i32 = PAINT + 4;
const COLOR: i32 = PAINT + 5;
const MATRIX: i32 = PAINT + 6;
const NODE_CHANGE: i32 = PAINT + 7;

const ENUMS: [(&str, &[&str]); 13] = [
    ("NodeType", &["NONE", "DOCUMENT", "CANVAS", "FRAME", "TEXT", "SYMBOL", "INSTANCE", "BOOLEAN_OPERATION", "RECTANGLE", "ELLIPSE"]),
    ("StackMode", &["NONE", "HORIZONTAL", "VERTICAL", "GRID"]),
    ("StackSize", &["FIXED", "RESIZE_TO_FIT", "RESIZE_TO_FIT_WITH_IMPLICIT_SIZE", ODD_NAME]),
    ("StackCounterAlign", &["MIN", "CENTER", "MAX", "STRETCH", "AUTO", "BASELINE"]),
    ("StackPositioning", &["AUTO", "ABSOLUTE"]),
    ("ConstraintType", &["MIN", "CENTER", "MAX", "STRETCH", "SCALE", "FIXED_MIN", "FIXED_MAX"]),
    ("TextAutoResize", &["NONE", "WIDTH_AND_HEIGHT", "HEIGHT"]),
    ("StackCounterAlignContent", &["AUTO", "SPACE_BETWEEN"]),
    ("TextTruncation", &["DISABLED", "ENDING"]),
    ("PaintType", &["SOLID", "VIDEO", "IMAGE"]),
    ("ImageScaleMode", &SCALE_MODES),
    ("MaskType", &["ALPHA", "OUTLINE", "LUMINANCE"]),
    ("BooleanOperation", &["UNION", "INTERSECT", "SUBTRACT", "XOR", "LATER"]),
];

/// A file brings the names of its values, so they may hold commands for a terminal too.
pub const ODD_NAME: &str = "ODD\u{9b}31m";

const SCALE_MODES: [&str; 4] = ["STRETCH", "FIT", "FILL", "TILE"];

/// `NodeChange` fields; the field id is the position plus one.
const FIELDS: [(&str, i32); 38] = [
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
    ("textTruncation", FIRST_ENUM + 8),
    ("maxLines", UINT),
    ("fillPaints", PAINT),
    ("isStateGroup", BOOL),
    ("textData", TEXT_DATA),
    ("symbolData", SYMBOL_DATA),
    ("visible", BOOL),
    ("mask", BOOL),
    ("maskIsOutline", BOOL),
    ("maskType", FIRST_ENUM + 11),
    ("cornerRadius", FLOAT),
    ("stackHorizontalPadding", FLOAT),
    ("stackVerticalPadding", FLOAT),
    ("booleanOperation", FIRST_ENUM + 12),
    ("derivedSymbolData", OVERRIDE),
    ("stackPaddingRight", FLOAT),
    ("stackPaddingBottom", FLOAT),
    ("transform", MATRIX),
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
    let mut s = Vec::new();
    encode_varuint(NODE_CHANGE as u32 + 2, &mut s);
    def(&mut s, "GUID", 1, &[("sessionID", UINT, false, 1), ("localID", UINT, false, 2)]);
    def(&mut s, "Vector", 1, &[("x", FLOAT, false, 1), ("y", FLOAT, false, 2)]);
    def(&mut s, "OptionalVector", 2, &[("value", VECTOR, false, 1)]);
    def(&mut s, "ParentIndex", 1, &[("guid", GUID, false, 1), ("position", STRING, false, 2)]);
    for (name, values) in ENUMS {
        let fields: Vec<_> = (0u32..).zip(values).map(|(v, n)| (*n, 0, false, v)).collect();
        def(&mut s, name, 0, &fields);
    }
    def(&mut s, "Image", 2, &[("hash", BYTE, true, 1)]);
    let paint = [
        ("type", FIRST_ENUM + 9, false, 1),
        ("video", IMAGE, false, 2),
        ("imageScaleMode", FIRST_ENUM + 10, false, 3),
        ("color", COLOR, false, 4),
        ("image", IMAGE, false, 5),
    ];
    def(&mut s, "Paint", 2, &paint);
    def(&mut s, "TextData", 2, &[("characters", STRING, false, 1)]);
    def(&mut s, "GUIDPath", 2, &[("guids", GUID, true, 1)]);
    let symbol_override = [
        ("guidPath", GUID_PATH, false, 1),
        ("textData", TEXT_DATA, false, 2),
        ("size", VECTOR, false, 3),
        ("transform", MATRIX, false, 4),
        ("overriddenSymbolID", GUID, false, 5),
    ];
    def(&mut s, "SymbolOverride", 2, &symbol_override);
    let symbol_data = [
        ("symbolID", GUID, false, 1),
        ("symbolOverrides", OVERRIDE, true, 2),
        ("uniformScaleFactor", FLOAT, false, 3),
    ];
    def(&mut s, "SymbolData", 2, &symbol_data);
    def(&mut s, "Color", 1, &[("r", FLOAT, false, 1), ("g", FLOAT, false, 2), ("b", FLOAT, false, 3), ("a", FLOAT, false, 4)]);
    let matrix = ["m00", "m01", "m02", "m10", "m11", "m12"];
    let matrix: Vec<_> = (1u32..).zip(matrix).map(|(v, n)| (n, FLOAT, false, v)).collect();
    def(&mut s, "Matrix", 1, &matrix);
    let fields: Vec<_> =
        (1u32..).zip(FIELDS).map(|(v, (n, t))| (n, t, t == PAINT || t == OVERRIDE, v)).collect();
    def(&mut s, "NodeChange", 2, &fields);
    def(&mut s, "Message", 2, &[("nodeChanges", NODE_CHANGE, true, 1)]);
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

fn guid(id: u32, out: &mut Vec<u8>) {
    encode_varuint(1, out);
    encode_varuint(id, out);
}

/// What a copy changes about one layer inside it, or what Figma worked out about that layer.
#[derive(Clone, Default)]
pub struct Change {
    /// The copies around the layer, and the layer itself.
    pub path: Vec<u32>,
    pub text: Option<String>,
    pub size: Option<[f32; 2]>,
    pub place: Option<[f32; 2]>,
    /// The component that a copy inside shows instead.
    pub swap: Option<u32>,
}

impl Change {
    fn write(&self, o: &mut Vec<u8>) {
        o.extend([1, 1]);
        encode_varuint(self.path.len() as u32, o);
        self.path.iter().for_each(|p| guid(*p, o));
        o.push(0);
        if let Some(text) = &self.text {
            o.extend([2, 1]);
            cstr(text, o);
            o.push(0);
        }
        if let Some(size) = self.size {
            o.push(3);
            size.into_iter().for_each(|v| float(v, o));
        }
        if let Some([x, y]) = self.place {
            o.push(4);
            [1.0, 0.0, x, 0.0, 1.0, y].into_iter().for_each(|v| float(v, o));
        }
        if let Some(symbol) = self.swap {
            o.push(5);
            guid(symbol, o);
        }
        o.push(0);
    }
}

fn write_changes(changes: &[Change], o: &mut Vec<u8>) {
    encode_varuint(changes.len() as u32, o);
    changes.iter().for_each(|c| c.write(o));
}

/// One `NodeChange`.
pub struct Node(Vec<u8>);

impl Node {
    pub fn new(guid: u32, parent: Option<u32>, kind: &str) -> Self {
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

    pub fn raw(mut self, field: &str, write: impl FnOnce(&mut Vec<u8>)) -> Self {
        let id = FIELDS.iter().position(|f| f.0 == field).unwrap() + 1;
        encode_varuint(id as u32, &mut self.0);
        write(&mut self.0);
        self
    }

    /// Write an enum field by value name.
    pub fn name(self, field: &str, value: &str) -> Self {
        let type_id = FIELDS.iter().find(|f| f.0 == field).unwrap().1;
        let values = ENUMS[(type_id - FIRST_ENUM) as usize].1;
        let v = values.iter().position(|n| *n == value).unwrap();
        self.raw(field, |o| encode_varuint(v as u32, o))
    }

    pub fn image(self, hash: &[u8]) -> Self {
        self.raw("fillPaints", |o| {
            o.extend([1, 1, 2, 5, 1]);
            encode_varuint(hash.len() as u32, o);
            o.extend(hash);
            o.extend([0, 0]);
        })
    }

    /// Fill the layer with the video `videos/<hash in hex>`.
    pub fn video(self, hash: &[u8], scale_mode: &str) -> Self {
        let mode = SCALE_MODES.iter().position(|m| *m == scale_mode).unwrap() as u32;
        self.raw("fillPaints", |o| {
            o.extend([1, 1, 1, 2, 1]);
            encode_varuint(hash.len() as u32, o);
            o.extend(hash);
            o.extend([0, 3]);
            encode_varuint(mode, o);
            o.push(0);
        })
    }

    /// Fill the layer with one grey, from black to white.
    pub fn grey(self, value: f32) -> Self {
        self.raw("fillPaints", |o| {
            o.extend([1, 1, 0, 4]);
            [value, value, value, 1.0].into_iter().for_each(|v| float(v, o));
            o.push(0);
        })
    }

    pub fn text(self, text: &str) -> Self {
        self.raw("textData", |o| {
            o.push(1);
            cstr(text, o);
            o.push(0);
        })
    }

    /// Make this a set of variants.
    pub fn state_group(self) -> Self {
        self.raw("isStateGroup", |o| o.push(1))
    }

    /// Make this a copy of the component `symbol`, with other texts for some of its layers.
    pub fn copy_of(self, symbol: u32, texts: &[(u32, &str)]) -> Self {
        let changes: Vec<Change> = texts
            .iter()
            .map(|(layer, text)| Change { path: vec![*layer], text: Some((*text).into()), ..Change::default() })
            .collect();
        self.changed_copy_of(symbol, &changes, &[])
    }

    /// Make this a copy of the component `symbol`, with what it changes about the layers inside
    /// and what Figma worked out about them.
    pub fn changed_copy_of(self, symbol: u32, changes: &[Change], derived: &[Change]) -> Self {
        let node = self.raw("symbolData", |o| {
            o.push(1);
            guid(symbol, o);
            o.push(2);
            write_changes(changes, o);
            o.push(0);
        });
        if derived.is_empty() { node } else { node.raw("derivedSymbolData", |o| write_changes(derived, o)) }
    }

    /// Make this a copy of the component `symbol` that was resized with the scale tool.
    pub fn scaled_copy_of(self, symbol: u32, scale: f32) -> Self {
        self.raw("symbolData", |o| {
            o.extend([1, 1]);
            encode_varuint(symbol, o);
            o.push(3);
            float(scale, o);
            o.push(0);
        })
    }

    /// The padding of an auto-layout. Like Figma, leave out the sides without any.
    pub fn padding(self, top: f32, right: f32, bottom: f32, left: f32) -> Self {
        let sides = [
            ("stackVerticalPadding", top),
            ("stackPaddingRight", right),
            ("stackPaddingBottom", bottom),
            ("stackHorizontalPadding", left),
        ];
        sides.into_iter().filter(|side| side.1 != 0.0).fold(self, |node, (field, v)| node.float(field, v))
    }

    pub fn float(self, field: &str, v: f32) -> Self {
        self.raw(field, |o| float(v, o))
    }

    /// With its corner there, and a quarter turn to the right around that.
    pub fn turned(self, x: f32, y: f32) -> Self {
        self.raw("transform", |o| [0.0, -1.0, x, 1.0, 0.0, y].iter().for_each(|v| float(*v, o)))
    }

    pub fn pair(self, field: &str, x: f32, y: f32) -> Self {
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

/// Write a `.fig` file with these layers.
pub fn write_fig(path: &Path, nodes: Vec<Node>) {
    write_fig_with(path, nodes, &[]);
}

/// Like [`write_fig`], with more files in the archive.
pub fn write_fig_with(path: &Path, nodes: Vec<Node>, files: &[(&str, &[u8])]) {
    let mut m = Vec::new();
    encode_varuint(1, &mut m);
    encode_varuint(nodes.len() as u32, &mut m);
    for node in nodes {
        m.extend_from_slice(&node.0);
        m.push(0);
    }
    m.push(0);
    let canvas = build_canvas_fig(&schema(), &m);
    let mut entries: Vec<(&str, &[u8])> = vec![("canvas.fig", &canvas), ("meta.json", b"{}")];
    entries.extend(files);
    fs::write(path, build_zip(&entries)).unwrap();
}
