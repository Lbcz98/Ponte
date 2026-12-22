mod common;

use std::fs;

use common::*;
use ponte_core::PonteError;
use ponte_fig::kiwi::decode_kiwi_buffer;
use ponte_fig::FigDocument;

fn build_minimal_valid_schema_and_msg() -> (Vec<u8>, Vec<u8>) {
    // Def 0: GUID { sessionID: uint, localID: uint }
    // Def 1: Blob { bytes: byte[] }
    // Def 2: NodeChange { guid: GUID = 1 }
    // Def 3: Message { nodeChanges: NodeChange[] = 1, blobs: Blob[] = 2 }
    let mut s = Vec::new();
    encode_varuint(4, &mut s);

    cstr("GUID", &mut s);
    s.push(1); // STRUCT
    encode_varuint(2, &mut s);
    cstr("sessionID", &mut s);
    encode_varint(-3, &mut s); // uint
    s.push(0);
    encode_varuint(1, &mut s);
    cstr("localID", &mut s);
    encode_varint(-3, &mut s); // uint
    s.push(0);
    encode_varuint(2, &mut s);

    cstr("Blob", &mut s);
    s.push(1); // STRUCT
    encode_varuint(1, &mut s);
    cstr("bytes", &mut s);
    encode_varint(-2, &mut s); // byte
    s.push(1); // array
    encode_varuint(1, &mut s);

    cstr("NodeChange", &mut s);
    s.push(2); // MESSAGE
    encode_varuint(1, &mut s);
    cstr("guid", &mut s);
    encode_varint(0, &mut s); // GUID
    s.push(0);
    encode_varuint(1, &mut s);

    cstr("Message", &mut s);
    s.push(2); // MESSAGE
    encode_varuint(2, &mut s);
    cstr("nodeChanges", &mut s);
    encode_varint(2, &mut s); // NodeChange
    s.push(1); // array
    encode_varuint(1, &mut s);
    cstr("blobs", &mut s);
    encode_varint(1, &mut s); // Blob
    s.push(1); // array
    encode_varuint(2, &mut s);

    let mut m = Vec::new();
    // 1 node: guid = 0:1
    encode_varuint(1, &mut m);
    encode_varuint(1, &mut m);
    encode_varuint(1, &mut m);
    encode_varuint(0, &mut m); // sessionID
    encode_varuint(1, &mut m); // localID
    encode_varuint(0, &mut m); // end NodeChange
    // 1 blob: [0xde, 0xad, 0xbe, 0xef]
    encode_varuint(2, &mut m);
    encode_varuint(1, &mut m);
    encode_varuint(4, &mut m);
    m.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
    encode_varuint(0, &mut m); // end Message

    (s, m)
}

#[test]
fn valid_fixture_opens_end_to_end() {
    let (schema, msg) = build_minimal_valid_schema_and_msg();
    let canvas = build_canvas_fig(&schema, &msg);
    let zip_bytes = build_zip(&[("canvas.fig", &canvas), ("meta.json", br#"{"file_name":"ok"}"#)]);
    let path = temp_fig_path("valid");
    fs::write(&path, &zip_bytes).unwrap();

    let doc = FigDocument::open(&path).expect("valid synthetic .fig must open");
    let _ = fs::remove_file(&path);
    assert_eq!(doc.nodes.len(), 1);
    assert_eq!(doc.blobs.len(), 1);
    assert_eq!(doc.blobs[0], vec![0xde, 0xad, 0xbe, 0xef]);
}

#[test]
fn every_truncation_of_canvas_fig_returns_err() {
    let (schema, msg) = build_minimal_valid_schema_and_msg();
    let canvas = build_canvas_fig(&schema, &msg);
    for i in 0..canvas.len() {
        assert!(
            decode_kiwi_buffer(&canvas[..i]).is_err(),
            "truncation at byte {i}/{} unexpectedly succeeded",
            canvas.len()
        );
    }
}

#[test]
fn zero_sized_blob_array_in_canvas_fig_is_rejected() {
    let mut s = Vec::new();
    encode_varuint(2, &mut s);
    cstr("Blob", &mut s);
    s.push(1); // empty STRUCT
    encode_varuint(0, &mut s);
    cstr("Message", &mut s);
    s.push(2); // MESSAGE
    encode_varuint(1, &mut s);
    cstr("blobs", &mut s);
    encode_varint(0, &mut s);
    s.push(1);
    encode_varuint(1, &mut s);

    let mut m = Vec::new();
    encode_varuint(1, &mut m);
    encode_varuint(u32::MAX, &mut m);
    encode_varuint(0, &mut m);

    let canvas = build_canvas_fig(&s, &m);
    assert!(matches!(
        decode_kiwi_buffer(&canvas),
        Err(PonteError::LimitExceeded(_))
    ));
}
