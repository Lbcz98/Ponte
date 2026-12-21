use std::fs;
use std::path::PathBuf;

use ponte_core::PonteError;
use ponte_fig::kiwi::decode_kiwi_buffer;
use ponte_fig::FigDocument;

fn encode_varuint(mut v: u32, out: &mut Vec<u8>) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

fn encode_varint(v: i32, out: &mut Vec<u8>) {
    let zz = ((v as u32) << 1) ^ ((v >> 31) as u32);
    encode_varuint(zz, out);
}

fn cstr(s: &str, out: &mut Vec<u8>) {
    out.extend_from_slice(s.as_bytes());
    out.push(0);
}

/// Minimal raw DEFLATE stored-block wrapper (no new dependencies needed).
fn deflate_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 16);
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
        return out;
    }
    let chunks: Vec<&[u8]> = data.chunks(65_535).collect();
    for (i, chunk) in chunks.iter().enumerate() {
        let is_last = i + 1 == chunks.len();
        out.push(if is_last { 0x01 } else { 0x00 });
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Minimal stored-method ZIP writer for end-to-end `FigDocument::open` tests.
fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let size = data.len() as u32;
        let nlen = name.len() as u16;

        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&nlen.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // method: stored
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&nlen.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attr
        central.extend_from_slice(&0u32.to_le_bytes()); // external attr
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);

    // End of central directory
    let count = entries.len() as u16;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk
    out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

fn build_canvas_fig(schema: &[u8], msg: &[u8]) -> Vec<u8> {
    let c0 = deflate_stored(schema);
    let c1 = deflate_stored(msg);
    let mut out = Vec::new();
    out.extend_from_slice(b"fig-kiwi");
    out.extend_from_slice(&42u32.to_le_bytes());
    out.extend_from_slice(&(c0.len() as u32).to_le_bytes());
    out.extend_from_slice(&c0);
    out.extend_from_slice(&(c1.len() as u32).to_le_bytes());
    out.extend_from_slice(&c1);
    out
}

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

fn temp_fig_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("ponte-{tag}-{}.fig", std::process::id()))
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
