use std::collections::{BTreeMap, HashMap};
use std::io::Read;

use flate2::read::{DeflateDecoder, ZlibDecoder};
use ponte_core::{
    AutoLayout, AutoLayoutDirection, BooleanOperation, Color, ColorStop, ComponentPropAssignment, ComponentPropField,
    ComponentPropRef, ComponentPropVal, CornerRadii, DesignNode, Effect, GeometryRef, GlyphRun,
    Guid, LayoutConstraint, MaskType, Matrix2D, Paint, PonteError, Result, SymbolOverride, TextStyle, VectorNetworkRef,
};

const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KiwiDefKind {
    Enum,
    Struct,
    Message,
}

#[derive(Debug, Clone)]
pub struct KiwiField {
    pub name: String,
    pub type_id: i32,
    pub is_array: bool,
    pub value: u32,
}

#[derive(Debug, Clone)]
pub struct KiwiDef {
    pub name: String,
    pub kind: KiwiDefKind,
    pub fields: Vec<KiwiField>,
}

/// Runtime Kiwi schema parsed from chunk 0 of `canvas.fig`.
#[derive(Debug, Clone)]
pub struct KiwiSchema {
    pub defs: Vec<KiwiDef>,
    pub def_by_name: HashMap<String, usize>,
    pub enum_maps: Vec<HashMap<u32, String>>,
    pub field_maps: Vec<HashMap<u32, usize>>,
    pub zero_sized: Vec<bool>,
}

const MAX_PREALLOC: usize = 65_536;
const MAX_KIWI_DEPTH: usize = 128;
const MAX_DECOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_NODES: usize = 500_000;
const MAX_BLOBS: usize = 500_000;
const MAX_GLYPHS: usize = 200_000;
const MAX_PER_NODE_ITEMS: usize = 16_384;
// Figma's own schema has several hundred definitions in well under 1 MiB.
const MAX_SCHEMA_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SCHEMA_DEFS: usize = 10_000;
const MAX_DEF_FIELDS: usize = 4_096;
const MAX_SCHEMA_FIELDS: usize = 100_000;

#[inline]
fn bounded_cap(count: usize, remaining: usize) -> usize {
    count.min(remaining).min(MAX_PREALLOC)
}

#[inline]
fn check_array_limit(
    r: &ByteReader<'_>,
    count: usize,
    max: usize,
    label: &str,
) -> Result<()> {
    if count > max {
        return Err(PonteError::LimitExceeded(format!(
            "{label} count {count} exceeds limit {max}"
        )));
    }
    // Every decoded element must take input: zero-byte elements would let a few
    // bytes allocate hundreds of thousands of values.
    if count > r.remaining() {
        return Err(PonteError::KiwiDecode(format!(
            "{label} count {count} exceeds remaining {} bytes",
            r.remaining()
        )));
    }
    Ok(())
}

#[inline]
fn require_non_enum<'a>(
    schema: &'a KiwiSchema,
    def_idx: usize,
    label: &str,
) -> Result<&'a KiwiDef> {
    let def = schema.defs.get(def_idx).ok_or_else(|| {
        PonteError::KiwiDecode(format!("Invalid def_idx {def_idx} for {label}"))
    })?;
    if def.kind == KiwiDefKind::Enum {
        return Err(PonteError::KiwiDecode(format!(
            "Expected struct/message for {label}, got enum '{}'",
            def.name
        )));
    }
    Ok(def)
}

fn check_struct_cycle_iterative(defs: &[KiwiDef], start: usize, state: &mut [u8]) -> Result<()> {
    let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
    state[start] = 1;
    while let Some((idx, fidx)) = stack.last_mut() {
        let cur = *idx;
        if *fidx >= defs[cur].fields.len() {
            state[cur] = 2;
            stack.pop();
            continue;
        }
        let f = &defs[cur].fields[*fidx];
        *fidx += 1;
        if !f.is_array && f.type_id >= 0 {
            let tid = f.type_id as usize;
            if defs[tid].kind == KiwiDefKind::Struct {
                match state[tid] {
                    1 => {
                        return Err(PonteError::KiwiDecode(format!(
                            "Cyclic non-array struct definition '{}'",
                            defs[tid].name
                        )));
                    }
                    0 => {
                        state[tid] = 1;
                        stack.push((tid, 0));
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

/// Compute `zero_sized[i]` for every definition iteratively (requires struct DAG).
fn compute_zero_sized(defs: &[KiwiDef]) -> Vec<bool> {
    let mut memo: Vec<Option<bool>> = vec![None; defs.len()];
    for start in 0..defs.len() {
        if defs[start].kind != KiwiDefKind::Struct {
            memo[start] = Some(false);
            continue;
        }
        if memo[start].is_some() {
            continue;
        }
        let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
        while let Some(&(cur, fidx)) = stack.last() {
            if memo[cur].is_some() {
                stack.pop();
                continue;
            }
            let fields = &defs[cur].fields;
            let mut pushed_child = false;
            let mut all_zero = true;
            let mut next = fidx;
            while next < fields.len() {
                let f = &fields[next];
                if f.is_array || f.type_id < 0 {
                    all_zero = false;
                    break;
                }
                let tid = f.type_id as usize;
                if defs[tid].kind != KiwiDefKind::Struct {
                    all_zero = false;
                    break;
                }
                match memo[tid] {
                    Some(true) => {
                        next += 1;
                    }
                    Some(false) => {
                        all_zero = false;
                        break;
                    }
                    None => {
                        if let Some(top) = stack.last_mut() {
                            top.1 = next;
                        }
                        stack.push((tid, 0));
                        pushed_child = true;
                        break;
                    }
                }
            }
            if !pushed_child {
                memo[cur] = Some(all_zero);
                stack.pop();
            }
        }
    }
    memo.into_iter().map(|v| v.unwrap_or(false)).collect()
}

impl KiwiSchema {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut r = ByteReader::new(data);
        let num_defs = r.read_varuint()? as usize;
        if num_defs > MAX_SCHEMA_DEFS {
            return Err(PonteError::LimitExceeded(format!(
                "Kiwi schema definition count {num_defs} exceeds limit {MAX_SCHEMA_DEFS}"
            )));
        }
        let mut total_fields = 0usize;
        let def_cap = bounded_cap(num_defs, r.remaining());
        let mut defs = Vec::with_capacity(def_cap);
        let mut def_by_name = HashMap::with_capacity(def_cap);
        let mut enum_maps = Vec::with_capacity(def_cap);
        let mut field_maps = Vec::with_capacity(def_cap);

        for idx in 0..num_defs {
            let name = r.read_string()?.to_string();
            let kind = match r.read_byte()? {
                0 => KiwiDefKind::Enum,
                1 => KiwiDefKind::Struct,
                2 => KiwiDefKind::Message,
                other => {
                    return Err(PonteError::KiwiDecode(format!(
                        "Unknown Kiwi def kind {other} for '{name}'"
                    )));
                }
            };
            let num_fields = r.read_varuint()? as usize;
            total_fields = total_fields.saturating_add(num_fields);
            if num_fields > MAX_DEF_FIELDS || total_fields > MAX_SCHEMA_FIELDS {
                return Err(PonteError::LimitExceeded(format!(
                    "Kiwi definition '{name}' exceeds the schema field limit"
                )));
            }
            let field_cap = bounded_cap(num_fields, r.remaining());
            let mut fields = Vec::with_capacity(field_cap);
            let mut emap = HashMap::new();
            let mut fmap = HashMap::new();
            for fidx in 0..num_fields {
                let fname = r.read_string()?.to_string();
                let type_id = r.read_varint()?;
                let is_array = r.read_byte()? != 0;
                let value = r.read_varuint()?;
                if kind == KiwiDefKind::Enum {
                    emap.insert(value, fname.clone());
                } else if kind == KiwiDefKind::Message {
                    fmap.insert(value, fidx);
                }
                fields.push(KiwiField {
                    name: fname,
                    type_id,
                    is_array,
                    value,
                });
            }
            def_by_name.insert(name.clone(), idx);
            defs.push(KiwiDef { name, kind, fields });
            enum_maps.push(emap);
            field_maps.push(fmap);
        }

        if r.pos != data.len() {
            return Err(PonteError::KiwiDecode(format!(
                "Trailing bytes in Kiwi schema: consumed {} / {}",
                r.pos,
                data.len()
            )));
        }

        // Validate ALL field type_ids (including Enum defs) so downstream decoders can index safely.
        let n_defs = defs.len() as i32;
        for def in &defs {
            for f in &def.fields {
                let valid = if def.kind == KiwiDefKind::Enum {
                    f.type_id == 0 || (-8..=-1).contains(&f.type_id) || (0..n_defs).contains(&f.type_id)
                } else {
                    (-8..=-1).contains(&f.type_id) || (0..n_defs).contains(&f.type_id)
                };
                if !valid {
                    return Err(PonteError::KiwiDecode(format!(
                        "Invalid type_id {} for field '{}.{}' (defs len {})",
                        f.type_id, def.name, f.name, n_defs
                    )));
                }
            }
        }

        // Reject cyclic non-array Struct definitions (0-byte infinite recursion) iteratively.
        let mut cycle_state = vec![0u8; defs.len()];
        for idx in 0..defs.len() {
            if defs[idx].kind == KiwiDefKind::Struct && cycle_state[idx] == 0 {
                check_struct_cycle_iterative(&defs, idx, &mut cycle_state)?;
            }
        }

        let zero_sized = compute_zero_sized(&defs);

        Ok(Self {
            defs,
            def_by_name,
            enum_maps,
            field_maps,
            zero_sized,
        })
    }

    pub fn def_id(&self, name: &str) -> Option<usize> {
        self.def_by_name.get(name).copied()
    }

    pub fn enum_name(&self, def_idx: usize, value: u32) -> String {
        self.enum_maps
            .get(def_idx)
            .and_then(|m| m.get(&value).cloned())
            .unwrap_or_else(|| format!("UNKNOWN_{value}"))
    }
}

/// Low-level Kiwi binary reader with exact 9-byte 64-bit varint and varfloat support.
pub struct ByteReader<'a> {
    data: &'a [u8],
    pub pos: usize,
}

impl<'a> ByteReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    #[inline]
    pub fn read_byte(&mut self) -> Result<u8> {
        let b = *self
            .data
            .get(self.pos)
            .ok_or_else(|| PonteError::KiwiDecode("Unexpected EOF reading byte".into()))?;
        self.pos += 1;
        Ok(b)
    }

    #[inline]
    pub fn read_bool(&mut self) -> Result<bool> {
        Ok(self.read_byte()? != 0)
    }

    #[inline]
    pub fn read_bytes(&mut self, len: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| PonteError::KiwiDecode("Byte slice overflow".into()))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| PonteError::KiwiDecode("Unexpected EOF reading byte slice".into()))?;
        self.pos = end;
        Ok(slice)
    }

    #[inline]
    pub fn read_varuint(&mut self) -> Result<u32> {
        let mut shift = 0u32;
        let mut value = 0u32;
        loop {
            let b = self.read_byte()?;
            if shift == 28 && (b & 0xf0) != 0 {
                return Err(PonteError::KiwiDecode("varuint 5th byte overflow".into()));
            }
            value |= u32::from(b & 0x7f) << shift;
            if (b & 0x80) == 0 {
                return Ok(value);
            }
            shift += 7;
            if shift >= 35 {
                return Err(PonteError::KiwiDecode("varuint overflow".into()));
            }
        }
    }

    #[inline]
    pub fn read_varint(&mut self) -> Result<i32> {
        let v = self.read_varuint()?;
        Ok(((v >> 1) as i32) ^ -((v & 1) as i32))
    }

    /// Kiwi 64-bit unsigned varint uses 9-byte encoding:
    /// bytes 0..7 contribute 7 bits + continuation bit; byte 8 (shift == 56) carries 8 full bits.
    #[inline]
    pub fn read_varuint64(&mut self) -> Result<u64> {
        let mut shift = 0u32;
        let mut value = 0u64;
        loop {
            let b = self.read_byte()?;
            if shift == 56 {
                value |= u64::from(b) << 56;
                return Ok(value);
            }
            value |= u64::from(b & 0x7f) << shift;
            if (b & 0x80) == 0 {
                return Ok(value);
            }
            shift += 7;
        }
    }

    #[inline]
    pub fn read_varint64(&mut self) -> Result<i64> {
        let v = self.read_varuint64()?;
        Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
    }

    /// Kiwi varfloat: `0x00` encodes `0.0` in 1 byte; otherwise 4 bytes rotated left by 23 bits.
    #[inline]
    pub fn read_varfloat(&mut self) -> Result<f32> {
        let first = self.read_byte()?;
        if first == 0 {
            return Ok(0.0);
        }
        let rest = self.read_bytes(3)?;
        let raw = u32::from_le_bytes([first, rest[0], rest[1], rest[2]]);
        Ok(f32::from_bits(raw.rotate_left(23)))
    }

    #[inline]
    pub fn read_string(&mut self) -> Result<std::borrow::Cow<'a, str>> {
        let start = self.pos;
        let rel_end = self.data[start..]
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| PonteError::KiwiDecode("Unterminated Kiwi string".into()))?;
        let end = start + rel_end;
        self.pos = end + 1;
        Ok(String::from_utf8_lossy(&self.data[start..end]))
    }

    /// Zero-allocation skipper for any Kiwi type (used to breeze past heavy layout caches).
    pub fn skip_type(&mut self, schema: &KiwiSchema, type_id: i32) -> Result<()> {
        self.skip_type_depth(schema, type_id, 0)
    }

    fn skip_type_depth(&mut self, schema: &KiwiSchema, type_id: i32, depth: usize) -> Result<()> {
        if depth > MAX_KIWI_DEPTH {
            return Err(PonteError::LimitExceeded(
                "Kiwi nesting depth exceeded".into(),
            ));
        }
        if type_id < 0 {
            match type_id {
                -1 | -2 => {
                    self.read_byte()?;
                }
                -3 | -4 => {
                    self.read_varuint()?;
                }
                -5 => {
                    let first = self.read_byte()?;
                    if first != 0 {
                        self.read_bytes(3)?;
                    }
                }
                -6 => {
                    let start = self.pos;
                    let rel = self.data[start..]
                        .iter()
                        .position(|&b| b == 0)
                        .ok_or_else(|| PonteError::KiwiDecode("Unterminated skipped string".into()))?;
                    self.pos = start + rel + 1;
                }
                -7 | -8 => {
                    self.read_varuint64()?;
                }
                other => {
                    return Err(PonteError::KiwiDecode(format!(
                        "Unknown primitive type {other}"
                    )));
                }
            }
            return Ok(());
        }

        let def_idx = type_id as usize;
        let def = schema.defs.get(def_idx).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown Kiwi type index {def_idx}"))
        })?;
        match def.kind {
            KiwiDefKind::Enum => {
                self.read_varuint()?;
            }
            KiwiDefKind::Struct => {
                // Nothing to read, and walking it can take 2^depth steps.
                if is_zero_sized_struct(schema, type_id) {
                    return Ok(());
                }
                for field in &def.fields {
                    self.skip_field_depth(schema, field, depth + 1)?;
                }
            }
            KiwiDefKind::Message => {
                let fmap = &schema.field_maps[def_idx];
                loop {
                    let fid = self.read_varuint()?;
                    if fid == 0 {
                        break;
                    }
                    let &fidx = fmap.get(&fid).ok_or_else(|| {
                        PonteError::KiwiDecode(format!(
                            "Unknown field id {fid} in message '{}'",
                            def.name
                        ))
                    })?;
                    self.skip_field_depth(schema, &def.fields[fidx], depth + 1)?;
                }
            }
        }
        Ok(())
    }

    #[inline]
    fn skip_field(&mut self, schema: &KiwiSchema, field: &KiwiField) -> Result<()> {
        self.skip_field_depth(schema, field, 0)
    }

    #[inline]
    fn skip_field_depth(
        &mut self,
        schema: &KiwiSchema,
        field: &KiwiField,
        depth: usize,
    ) -> Result<()> {
        if depth > MAX_KIWI_DEPTH {
            return Err(PonteError::LimitExceeded(
                "Kiwi nesting depth exceeded".into(),
            ));
        }
        if field.is_array {
            let count = self.read_varuint()? as usize;
            if field.type_id == -2 {
                self.read_bytes(count)?;
            } else if is_zero_sized_struct(schema, field.type_id) {
                return Ok(());
            } else {
                if count > self.remaining() {
                    return Err(PonteError::KiwiDecode(
                        "Array count exceeds remaining bytes".into(),
                    ));
                }
                for _ in 0..count {
                    self.skip_type_depth(schema, field.type_id, depth + 1)?;
                }
            }
            Ok(())
        } else {
            self.skip_type_depth(schema, field.type_id, depth + 1)
        }
    }
}

#[inline]
fn is_zero_sized_struct(schema: &KiwiSchema, type_id: i32) -> bool {
    if type_id < 0 {
        return false;
    }
    schema
        .zero_sized
        .get(type_id as usize)
        .copied()
        .unwrap_or(false)
}

fn read_limited(reader: impl Read, limit: u64, label: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|e| PonteError::KiwiDecode(format!("{label} decompress failed: {e}")))?;
    if out.len() as u64 > limit {
        return Err(PonteError::LimitExceeded(format!(
            "{label} decompressed payload exceeds {limit} byte limit"
        )));
    }
    Ok(out)
}

/// Auto-detect Zstd (`28 b5 2f fd`), raw DEFLATE, or zlib compression.
pub fn decompress_chunk(bytes: &[u8]) -> Result<Vec<u8>> {
    decompress_limited(bytes, MAX_DECOMPRESSED_BYTES)
}

fn decompress_limited(bytes: &[u8], limit: u64) -> Result<Vec<u8>> {
    if bytes.starts_with(&ZSTD_MAGIC) {
        let dec = zstd::stream::Decoder::new(bytes)
            .map_err(|e| PonteError::KiwiDecode(format!("Zstd init failed: {e}")))?;
        return read_limited(dec, limit, "Zstd");
    }
    match read_limited(DeflateDecoder::new(bytes), limit, "DEFLATE") {
        Ok(out) if !out.is_empty() => return Ok(out),
        Err(e @ PonteError::LimitExceeded(_)) => return Err(e),
        _ => {}
    }
    read_limited(ZlibDecoder::new(bytes), limit, "zlib")
}

#[derive(Debug, Clone)]
pub struct RawVariableMode {
    pub id: Guid,
    pub name: String,
}

#[derive(Debug, Clone)]
pub enum RawVarValue {
    Bool(bool),
    Float(f32),
    Text(String),
    Color(Color),
    Alias(Guid),
    Other(String),
}

#[derive(Debug, Clone)]
pub struct RawVariableDef {
    pub guid: Guid,
    pub name: String,
    pub set_id: Option<Guid>,
    pub resolved_type: Option<String>,
    pub values_by_mode: BTreeMap<Guid, RawVarValue>,
}

#[derive(Debug, Clone)]
pub struct RawVariableSetDef {
    pub guid: Guid,
    pub name: String,
    pub modes: Vec<RawVariableMode>,
}

pub struct RawFigMessage {
    pub version: u32,
    pub origin_file_key: Option<String>,
    pub nodes: Vec<DesignNode>,
    pub blobs: Vec<Vec<u8>>,
    pub variable_sets: Vec<RawVariableSetDef>,
    pub variables: Vec<RawVariableDef>,
    pub bytes_consumed: usize,
    pub total_bytes: usize,
}

#[derive(Default)]
pub struct DecodeTimings {
    pub decompress_ms: u64,
    pub decode_ms: u64,
}

/// Decode a `canvas.fig` byte buffer (`fig-kiwi` or `fig-jam.` header + chunk 0 + chunk 1).
pub fn decode_kiwi_buffer(data: &[u8]) -> Result<(RawFigMessage, DecodeTimings)> {
    if data.len() < 12 {
        return Err(PonteError::KiwiDecode("canvas.fig header truncated".into()));
    }
    let magic = &data[0..8];
    if magic != b"fig-kiwi" && magic != b"fig-jam." {
        return Err(PonteError::KiwiDecode(format!(
            "Unsupported magic header: {:?}",
            String::from_utf8_lossy(magic)
        )));
    }
    let version = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);

    let mut offset = 12usize;
    let mut chunks = Vec::new();
    while offset < data.len() {
        if offset + 4 > data.len() {
            return Err(PonteError::KiwiDecode("Truncated chunk length".into()));
        }
        let len = u32::from_le_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]) as usize;
        offset += 4;
        if offset + len > data.len() {
            return Err(PonteError::KiwiDecode("Truncated chunk payload".into()));
        }
        chunks.push(&data[offset..offset + len]);
        offset += len;
    }

    if chunks.len() < 2 {
        return Err(PonteError::KiwiDecode(format!(
            "Expected at least 2 Kiwi chunks, found {}",
            chunks.len()
        )));
    }

    let t_dec = std::time::Instant::now();
    let schema_bytes = decompress_limited(chunks[0], MAX_SCHEMA_BYTES)?;
    let msg_bytes = decompress_chunk(chunks[1])?;
    let decompress_ms = t_dec.elapsed().as_millis() as u64;

    let t_parse = std::time::Instant::now();
    let schema = KiwiSchema::parse(&schema_bytes)?;
    let msg_def = schema
        .def_id("Message")
        .ok_or_else(|| PonteError::KiwiDecode("Kiwi schema missing 'Message' definition".into()))?;

    let mut r = ByteReader::new(&msg_bytes);
    let mut out = decode_message(&mut r, &schema, msg_def, version)?;
    let decode_ms = t_parse.elapsed().as_millis() as u64;

    if r.pos != msg_bytes.len() {
        return Err(PonteError::KiwiDecode(format!(
            "Message decode did not consume all bytes: {} / {}",
            r.pos,
            msg_bytes.len()
        )));
    }
    out.bytes_consumed = r.pos;
    out.total_bytes = msg_bytes.len();

    Ok((
        out,
        DecodeTimings {
            decompress_ms,
            decode_ms,
        },
    ))
}

fn decode_message(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
    version: u32,
) -> Result<RawFigMessage> {
    let mut origin_file_key = None;
    let mut nodes = Vec::new();
    let mut blobs = Vec::new();
    let mut variable_sets = Vec::new();
    let mut variables = Vec::new();

    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown Message field id {fid}"))
        })?;
        let field = &def.fields[fidx];
        match field.name.as_str() {
            "originFileKey" => {
                origin_file_key = Some(r.read_string()?.into_owned());
            }
            "nodeChanges" if field.is_array && field.type_id >= 0 => {
                let count = r.read_varuint()? as usize;
                check_array_limit(r, count, MAX_NODES, "nodeChanges")?;
                nodes.reserve(bounded_cap(count, r.remaining()));
                for _ in 0..count {
                    let (node, var_set, var_def) =
                        decode_node_change(r, schema, field.type_id as usize)?;
                    if let Some(vs) = var_set {
                        variable_sets.push(vs);
                    }
                    if let Some(vd) = var_def {
                        variables.push(vd);
                    }
                    nodes.push(node);
                }
            }
            "blobs" if field.is_array && field.type_id >= 0 => {
                let count = r.read_varuint()? as usize;
                check_array_limit(r, count, MAX_BLOBS, "blobs")?;
                blobs.reserve(bounded_cap(count, r.remaining()));
                for _ in 0..count {
                    blobs.push(decode_blob(r, schema, field.type_id as usize)?);
                }
            }
            _ => r.skip_field(schema, field)?,
        }
    }

    Ok(RawFigMessage {
        version,
        origin_file_key,
        nodes,
        blobs,
        variable_sets,
        variables,
        bytes_consumed: 0,
        total_bytes: 0,
    })
}

fn decode_blob(r: &mut ByteReader<'_>, schema: &KiwiSchema, def_idx: usize) -> Result<Vec<u8>> {
    let def = require_non_enum(schema, def_idx, "Blob")?;
    let mut bytes = Vec::new();
    for field in &def.fields {
        if field.name == "bytes" && field.is_array && field.type_id == -2 {
            let n = r.read_varuint()? as usize;
            bytes = r.read_bytes(n)?.to_vec();
        } else {
            r.skip_field(schema, field)?;
        }
    }
    Ok(bytes)
}

fn decode_guid_struct(r: &mut ByteReader<'_>, schema: &KiwiSchema, def_idx: usize) -> Result<Guid> {
    let def = require_non_enum(schema, def_idx, "GUID")?;
    let mut session_id = 0u32;
    let mut local_id = 0u32;
    for field in &def.fields {
        match field.name.as_str() {
            "sessionID" => session_id = r.read_varuint()?,
            "localID" => local_id = r.read_varuint()?,
            _ => r.skip_field(schema, field)?,
        }
    }
    Ok(Guid::new(session_id, local_id))
}

fn decode_color_struct(r: &mut ByteReader<'_>, schema: &KiwiSchema, def_idx: usize) -> Result<Color> {
    let def = &schema.defs[def_idx];
    let (mut cr, mut cg, mut cb, mut ca) = (0.0, 0.0, 0.0, 1.0);
    for field in &def.fields {
        match field.name.as_str() {
            "r" => cr = r.read_varfloat()?,
            "g" => cg = r.read_varfloat()?,
            "b" => cb = r.read_varfloat()?,
            "a" => ca = r.read_varfloat()?,
            _ => r.skip_field(schema, field)?,
        }
    }
    Ok(Color::new(cr, cg, cb, ca))
}

fn decode_vector_struct(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<(f32, f32)> {
    let def = &schema.defs[def_idx];
    let (mut x, mut y) = (0.0, 0.0);
    for field in &def.fields {
        match field.name.as_str() {
            "x" => x = r.read_varfloat()?,
            "y" => y = r.read_varfloat()?,
            _ => r.skip_field(schema, field)?,
        }
    }
    Ok((x, y))
}

/// Decode an `OptionalVector { value: Vector }` message (or a bare `Vector` struct).
fn decode_optional_vector(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<(f32, f32)>> {
    if schema.defs[def_idx].kind != KiwiDefKind::Message {
        return decode_vector_struct(r, schema, def_idx).map(Some);
    }
    let mut out = None;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            return Ok(out);
        }
        let &fidx = schema.field_maps[def_idx].get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown OptionalVector field id {fid}"))
        })?;
        let field = &schema.defs[def_idx].fields[fidx];
        if field.name == "value" && field.type_id >= 0 && !field.is_array {
            out = Some(decode_vector_struct(r, schema, field.type_id as usize)?);
        } else {
            r.skip_field(schema, field)?;
        }
    }
}

fn decode_constraint(name: &str) -> LayoutConstraint {
    match name {
        "CENTER" => LayoutConstraint::Center,
        "MAX" | "FIXED_MAX" => LayoutConstraint::Max,
        "STRETCH" => LayoutConstraint::Stretch,
        "SCALE" => LayoutConstraint::Scale,
        _ => LayoutConstraint::Min,
    }
}

fn decode_matrix_struct(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Matrix2D> {
    let def = &schema.defs[def_idx];
    let mut m = Matrix2D::identity();
    for field in &def.fields {
        match field.name.as_str() {
            "m00" => m.m00 = r.read_varfloat()?,
            "m01" => m.m01 = r.read_varfloat()?,
            "m02" => m.m02 = r.read_varfloat()?,
            "m10" => m.m10 = r.read_varfloat()?,
            "m11" => m.m11 = r.read_varfloat()?,
            "m12" => m.m12 = r.read_varfloat()?,
            _ => r.skip_field(schema, field)?,
        }
    }
    Ok(m)
}

fn decode_number_struct(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<(f32, Option<String>)> {
    let def = &schema.defs[def_idx];
    let mut value = 0.0;
    let mut units = None;
    for field in &def.fields {
        match field.name.as_str() {
            "value" => value = r.read_varfloat()?,
            "units" if field.type_id >= 0 => {
                units = Some(schema.enum_name(field.type_id as usize, r.read_varuint()?));
            }
            _ => r.skip_field(schema, field)?,
        }
    }
    Ok((value, units))
}

fn decode_color_stop(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<ColorStop> {
    let def = &schema.defs[def_idx];
    let mut color = Color::new(0.0, 0.0, 0.0, 1.0);
    let mut position = 0.0;
    for field in &def.fields {
        match field.name.as_str() {
            "color" if field.type_id >= 0 => {
                color = decode_color_struct(r, schema, field.type_id as usize)?;
            }
            "position" => position = r.read_varfloat()?,
            _ => r.skip_field(schema, field)?,
        }
    }
    Ok(ColorStop { color, position })
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn decode_hash_message(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<String>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut hash = None;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown field id {fid} in '{}'", def.name))
        })?;
        let field = &def.fields[fidx];
        if field.name == "hash" && field.is_array && field.type_id == -2 {
            let n = r.read_varuint()? as usize;
            let bytes = r.read_bytes(n)?;
            if !bytes.is_empty() {
                hash = Some(bytes_to_hex(bytes));
            }
        } else {
            r.skip_field(schema, field)?;
        }
    }
    Ok(hash)
}

fn decode_style_id_message(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<Guid>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut guid = None;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown StyleId field id {fid}"))
        })?;
        let field = &def.fields[fidx];
        if field.name == "guid" && field.type_id >= 0 {
            guid = Some(decode_guid_struct(r, schema, field.type_id as usize)?);
        } else {
            r.skip_field(schema, field)?;
        }
    }
    Ok(guid)
}

fn decode_variable_data(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<RawVarValue>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut value = None;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown VariableData field id {fid}"))
        })?;
        let field = &def.fields[fidx];
        if field.name == "value" && field.type_id >= 0 {
            value = decode_variable_any_value(r, schema, field.type_id as usize)?;
        } else {
            r.skip_field(schema, field)?;
        }
    }
    Ok(value)
}

fn decode_variable_id_msg(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<Guid>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut guid = None;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown VariableID field id {fid}"))
        })?;
        let field = &def.fields[fidx];
        if field.name == "guid" && field.type_id >= 0 {
            guid = Some(decode_guid_struct(r, schema, field.type_id as usize)?);
        } else {
            r.skip_field(schema, field)?;
        }
    }
    Ok(guid)
}

fn decode_variable_any_value(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<RawVarValue>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut out = None;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown VariableAnyValue field id {fid}"))
        })?;
        let field = &def.fields[fidx];
        match field.name.as_str() {
            "boolValue" => out = Some(RawVarValue::Bool(r.read_bool()?)),
            "floatValue" => out = Some(RawVarValue::Float(r.read_varfloat()?)),
            "textValue" => out = Some(RawVarValue::Text(r.read_string()?.into_owned())),
            "colorValue" if field.type_id >= 0 => {
                out = Some(RawVarValue::Color(decode_color_struct(
                    r,
                    schema,
                    field.type_id as usize,
                )?));
            }
            "alias" if field.type_id >= 0 => {
                if let Some(g) = decode_variable_id_msg(r, schema, field.type_id as usize)? {
                    out = Some(RawVarValue::Alias(g));
                }
            }
            other => {
                out = Some(RawVarValue::Other(other.to_string()));
                r.skip_field(schema, field)?;
            }
        }
    }
    Ok(out)
}

fn decode_paint(r: &mut ByteReader<'_>, schema: &KiwiSchema, def_idx: usize) -> Result<Paint> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut paint_type = "SOLID".to_string();
    let mut color = Color::new(0.0, 0.0, 0.0, 1.0);
    let mut opacity = 1.0f32;
    let mut visible = true;
    let mut blend_mode = None;
    let mut stops = Vec::new();
    let mut transform = None;
    let mut image_hash = None;
    let mut video_hash = None;
    let mut scale_mode = None;
    let mut variable_ref = None;

    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown Paint field id {fid}"))
        })?;
        let field = &def.fields[fidx];
        match field.name.as_str() {
            "type" if field.type_id >= 0 => {
                paint_type = schema.enum_name(field.type_id as usize, r.read_varuint()?);
            }
            "color" if field.type_id >= 0 => {
                color = decode_color_struct(r, schema, field.type_id as usize)?;
            }
            "opacity" => opacity = r.read_varfloat()?,
            "visible" => visible = r.read_bool()?,
            "blendMode" if field.type_id >= 0 => {
                blend_mode = Some(schema.enum_name(field.type_id as usize, r.read_varuint()?));
            }
            "stops" if field.is_array && field.type_id >= 0 => {
                let n = r.read_varuint()? as usize;
                check_array_limit(r, n, MAX_PER_NODE_ITEMS, "stops")?;
                stops.reserve(bounded_cap(n, r.remaining()));
                for _ in 0..n {
                    stops.push(decode_color_stop(r, schema, field.type_id as usize)?);
                }
            }
            "transform" if field.type_id >= 0 => {
                transform = Some(decode_matrix_struct(r, schema, field.type_id as usize)?);
            }
            "image" if field.type_id >= 0 => {
                image_hash = decode_hash_message(r, schema, field.type_id as usize)?;
            }
            "video" if field.type_id >= 0 => {
                video_hash = decode_hash_message(r, schema, field.type_id as usize)?;
            }
            "imageScaleMode" if field.type_id >= 0 => {
                scale_mode = Some(schema.enum_name(field.type_id as usize, r.read_varuint()?));
            }
            "colorVar" if field.type_id >= 0 => {
                if let Some(RawVarValue::Alias(g)) =
                    decode_variable_data(r, schema, field.type_id as usize)?
                {
                    variable_ref = Some(g);
                }
            }
            _ => r.skip_field(schema, field)?,
        }
    }

    Ok(match paint_type.as_str() {
        "SOLID" => Paint::Solid {
            color,
            opacity,
            visible,
            blend_mode,
            variable_ref,
        },
        "GRADIENT_LINEAR" => Paint::GradientLinear {
            stops,
            opacity,
            visible,
            transform,
        },
        "GRADIENT_RADIAL" => Paint::GradientRadial {
            stops,
            opacity,
            visible,
            transform,
        },
        "GRADIENT_ANGULAR" => Paint::GradientAngular {
            stops,
            opacity,
            visible,
            transform,
        },
        "IMAGE" => Paint::Image {
            hash: image_hash,
            opacity,
            visible,
            scale_mode,
            transform,
        },
        "VIDEO" => Paint::Video {
            hash: video_hash,
            opacity,
            visible,
            scale_mode,
            transform,
        },
        _ => Paint::Other {
            paint_type,
            visible,
        },
    })
}

fn decode_effect(r: &mut ByteReader<'_>, schema: &KiwiSchema, def_idx: usize) -> Result<Effect> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut effect_type = String::new();
    let mut color = None;
    let mut offset = (0.0, 0.0);
    let mut radius = 0.0;
    let mut spread = 0.0;
    let mut visible = true;

    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown Effect field id {fid}"))
        })?;
        let field = &def.fields[fidx];
        match field.name.as_str() {
            "type" if field.type_id >= 0 => {
                effect_type = schema.enum_name(field.type_id as usize, r.read_varuint()?);
            }
            "color" if field.type_id >= 0 => {
                color = Some(decode_color_struct(r, schema, field.type_id as usize)?);
            }
            "offset" if field.type_id >= 0 => {
                offset = decode_vector_struct(r, schema, field.type_id as usize)?;
            }
            "radius" => radius = r.read_varfloat()?,
            "spread" => spread = r.read_varfloat()?,
            "visible" => visible = r.read_bool()?,
            _ => r.skip_field(schema, field)?,
        }
    }

    Ok(match effect_type.as_str() {
        "DROP_SHADOW" => Effect::DropShadow {
            color,
            offset_x: offset.0,
            offset_y: offset.1,
            radius,
            spread,
            visible,
        },
        "INNER_SHADOW" => Effect::InnerShadow {
            color,
            offset_x: offset.0,
            offset_y: offset.1,
            radius,
            spread,
            visible,
        },
        "FOREGROUND_BLUR" => Effect::LayerBlur { radius, visible },
        "BACKGROUND_BLUR" => Effect::BackgroundBlur { radius, visible },
        _ => Effect::Other {
            effect_type,
            visible,
        },
    })
}

fn decode_path_ref(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<GeometryRef>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut blob_index = None;
    let mut winding_nonzero = true;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown Path field id {fid}"))
        })?;
        let field = &def.fields[fidx];
        match field.name.as_str() {
            "commandsBlob" => blob_index = Some(r.read_varuint()?),
            "windingRule" if field.type_id >= 0 => {
                let rule = schema.enum_name(field.type_id as usize, r.read_varuint()?);
                winding_nonzero = rule != "ODD";
            }
            _ => r.skip_field(schema, field)?,
        }
    }
    Ok(blob_index.map(|blob_index| GeometryRef {
        blob_index,
        winding_nonzero,
    }))
}

fn decode_guid_path(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Vec<Guid>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut guids = Vec::new();
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown GUIDPath field id {fid}"))
        })?;
        let field = &def.fields[fidx];
        if field.name == "guids" && field.is_array && field.type_id >= 0 {
            let n = r.read_varuint()? as usize;
            check_array_limit(r, n, MAX_PER_NODE_ITEMS, "guids")?;
            guids.reserve(bounded_cap(n, r.remaining()));
            for _ in 0..n {
                guids.push(decode_guid_struct(r, schema, field.type_id as usize)?);
            }
        } else {
            r.skip_field(schema, field)?;
        }
    }
    Ok(guids)
}

fn decode_glyph(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<GlyphRun>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut blob_index = None;
    let mut x = 0.0f32;
    let mut y = 0.0f32;
    let mut font_size = 0.0f32;
    let mut rotation = 0.0f32;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown Glyph field id {fid}"))
        })?;
        let field = &def.fields[fidx];
        match field.name.as_str() {
            "commandsBlob" => blob_index = Some(r.read_varuint()?),
            "position" if field.type_id >= 0 => {
                let (px, py) = decode_vector_struct(r, schema, field.type_id as usize)?;
                x = px;
                y = py;
            }
            "fontSize" => font_size = r.read_varfloat()?,
            "rotation" => rotation = r.read_varfloat()?,
            _ => r.skip_field(schema, field)?,
        }
    }
    Ok(blob_index.map(|blob_index| GlyphRun {
        blob_index,
        x,
        y,
        font_size,
        rotation,
    }))
}

fn decode_derived_text_glyphs(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Vec<GlyphRun>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut glyphs = Vec::new();
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown DerivedTextData field id {fid}"))
        })?;
        let field = &def.fields[fidx];
        if field.name == "glyphs" && field.is_array && field.type_id >= 0 {
            let n = r.read_varuint()? as usize;
            check_array_limit(r, n, MAX_GLYPHS, "glyphs")?;
            glyphs.reserve(bounded_cap(n, r.remaining()));
            for _ in 0..n {
                if let Some(g) = decode_glyph(r, schema, field.type_id as usize)? {
                    glyphs.push(g);
                }
            }
        } else {
            r.skip_field(schema, field)?;
        }
    }
    Ok(glyphs)
}

fn decode_vector_data(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<VectorNetworkRef>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut blob_index = None;
    let mut normalized_width = 0.0f32;
    let mut normalized_height = 0.0f32;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown VectorData field id {fid}"))
        })?;
        let field = &def.fields[fidx];
        match field.name.as_str() {
            "vectorNetworkBlob" => blob_index = Some(r.read_varuint()?),
            "normalizedSize" if field.type_id >= 0 => {
                let (w, h) = decode_vector_struct(r, schema, field.type_id as usize)?;
                normalized_width = w;
                normalized_height = h;
            }
            _ => r.skip_field(schema, field)?,
        }
    }
    Ok(blob_index.map(|blob_index| VectorNetworkRef {
        blob_index,
        normalized_width,
        normalized_height,
    }))
}

fn decode_symbol_override(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<SymbolOverride>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut ov = SymbolOverride::default();
    let mut has_any = false;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown override NodeChange fid {fid}"))
        })?;
        let field = &def.fields[fidx];
        match field.name.as_str() {
            "guidPath" if field.type_id >= 0 => {
                ov.guid_path = decode_guid_path(r, schema, field.type_id as usize)?;
            }
            "visible" => {
                ov.visible = Some(r.read_bool()?);
                has_any = true;
            }
            "opacity" => {
                ov.opacity = Some(r.read_varfloat()?);
                has_any = true;
            }
            "size" if field.type_id >= 0 => {
                let (w, h) = decode_vector_struct(r, schema, field.type_id as usize)?;
                ov.width = Some(w);
                ov.height = Some(h);
                has_any = true;
            }
            "transform" if field.type_id >= 0 => {
                ov.transform = Some(decode_matrix_struct(r, schema, field.type_id as usize)?);
                has_any = true;
            }
            "fillPaints" if field.is_array && field.type_id >= 0 => {
                let n = r.read_varuint()? as usize;
                check_array_limit(r, n, MAX_PER_NODE_ITEMS, "fillPaints")?;
                let mut paints = Vec::with_capacity(bounded_cap(n, r.remaining()));
                for _ in 0..n {
                    paints.push(decode_paint(r, schema, field.type_id as usize)?);
                }
                ov.fills = Some(paints);
                has_any = true;
            }
            "strokePaints" if field.is_array && field.type_id >= 0 => {
                let n = r.read_varuint()? as usize;
                check_array_limit(
                    r,
                    n,
                    MAX_PER_NODE_ITEMS,
                    "strokePaints",
                )?;
                let mut paints = Vec::with_capacity(bounded_cap(n, r.remaining()));
                for _ in 0..n {
                    paints.push(decode_paint(r, schema, field.type_id as usize)?);
                }
                ov.strokes = Some(paints);
                has_any = true;
            }
            "textData" if field.type_id >= 0 => {
                let tdef = require_non_enum(schema, field.type_id as usize, "override TextData")?;
                let tfmap = &schema.field_maps[field.type_id as usize];
                loop {
                    let tfid = r.read_varuint()?;
                    if tfid == 0 {
                        break;
                    }
                    let &tfidx = tfmap.get(&tfid).ok_or_else(|| {
                        PonteError::KiwiDecode(format!("Unknown override TextData fid {tfid}"))
                    })?;
                    let tf = &tdef.fields[tfidx];
                    if tf.name == "characters" {
                        ov.text = Some(r.read_string()?.into_owned());
                        has_any = true;
                    } else {
                        r.skip_field(schema, tf)?;
                    }
                }
            }
            "overriddenSymbolID" if field.type_id >= 0 => {
                ov.overridden_symbol_id =
                    Some(decode_guid_struct(r, schema, field.type_id as usize)?);
                has_any = true;
            }
            "fillGeometry" if field.is_array && field.type_id >= 0 => {
                let n = r.read_varuint()? as usize;
                check_array_limit(r, n, MAX_PER_NODE_ITEMS, "fillGeometry")?;
                let mut geos = Vec::with_capacity(bounded_cap(n, r.remaining()));
                for _ in 0..n {
                    if let Some(g) = decode_path_ref(r, schema, field.type_id as usize)? {
                        geos.push(g);
                    }
                }
                ov.fill_geometry = Some(geos);
                has_any = true;
            }
            "strokeGeometry" if field.is_array && field.type_id >= 0 => {
                let n = r.read_varuint()? as usize;
                check_array_limit(
                    r,
                    n,
                    MAX_PER_NODE_ITEMS,
                    "strokeGeometry",
                )?;
                let mut geos = Vec::with_capacity(bounded_cap(n, r.remaining()));
                for _ in 0..n {
                    if let Some(g) = decode_path_ref(r, schema, field.type_id as usize)? {
                        geos.push(g);
                    }
                }
                ov.stroke_geometry = Some(geos);
                has_any = true;
            }
            "derivedTextData" if field.type_id >= 0 => {
                let glyphs = decode_derived_text_glyphs(r, schema, field.type_id as usize)?;
                if !glyphs.is_empty() {
                    ov.derived_glyphs = Some(glyphs);
                    has_any = true;
                }
            }
            "componentPropAssignments" if field.is_array && field.type_id >= 0 => {
                let n = r.read_varuint()? as usize;
                check_array_limit(
                    r,
                    n,
                    MAX_PER_NODE_ITEMS,
                    "componentPropAssignments",
                )?;
                for _ in 0..n {
                    if let Some(a) =
                        decode_component_prop_assignment(r, schema, field.type_id as usize)?
                    {
                        ov.component_prop_assignments.push(a);
                        has_any = true;
                    }
                }
            }
            _ => r.skip_field(schema, field)?,
        }
    }
    Ok(if has_any && !ov.guid_path.is_empty() {
        Some(ov)
    } else {
        None
    })
}

fn decode_component_prop_ref(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<ComponentPropRef>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut def_id: Option<Guid> = None;
    let mut field_kind: Option<ComponentPropField> = None;
    let mut legacy_node_field: Option<u32> = None;
    let mut is_deleted = false;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown ComponentPropRef fid {fid}"))
        })?;
        let field = &def.fields[fidx];
        match field.name.as_str() {
            "defID" if field.type_id >= 0 => {
                def_id = Some(decode_guid_struct(r, schema, field.type_id as usize)?);
            }
            "componentPropNodeField" if field.type_id >= 0 => {
                let name = schema.enum_name(field.type_id as usize, r.read_varuint()?);
                field_kind = match name.as_str() {
                    "VISIBLE" => Some(ComponentPropField::Visible),
                    "TEXT_DATA" => Some(ComponentPropField::TextData),
                    "OVERRIDDEN_SYMBOL_ID" => Some(ComponentPropField::OverriddenSymbolId),
                    _ => None,
                };
            }
            "nodeField" => {
                legacy_node_field = Some(r.read_varuint()?);
            }
            "isDeleted" => {
                is_deleted = r.read_bool()?;
            }
            _ => r.skip_field(schema, field)?,
        }
    }
    if is_deleted {
        return Ok(None);
    }
    let resolved_field = field_kind.or(match legacy_node_field {
        Some(0) => Some(ComponentPropField::Visible),
        Some(1) => Some(ComponentPropField::TextData),
        Some(2) => Some(ComponentPropField::OverriddenSymbolId),
        _ => None,
    });
    match (def_id, resolved_field) {
        (Some(id), Some(f)) => Ok(Some(ComponentPropRef {
            def_id: id,
            field: f,
        })),
        _ => Ok(None),
    }
}

fn decode_component_prop_value(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<ComponentPropVal>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut out: Option<ComponentPropVal> = None;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown ComponentPropValue fid {fid}"))
        })?;
        let field = &def.fields[fidx];
        match field.name.as_str() {
            "boolValue" => {
                out = Some(ComponentPropVal::Bool(r.read_bool()?));
            }
            "textValue" if field.type_id >= 0 => {
                let tdef = &schema.defs[field.type_id as usize];
                let tfmap = &schema.field_maps[field.type_id as usize];
                let mut chars: Option<String> = None;
                loop {
                    let tfid = r.read_varuint()?;
                    if tfid == 0 {
                        break;
                    }
                    let &tfidx = tfmap.get(&tfid).ok_or_else(|| {
                        PonteError::KiwiDecode(format!(
                            "Unknown ComponentPropValue TextData fid {tfid}"
                        ))
                    })?;
                    let tf = &tdef.fields[tfidx];
                    if tf.name == "characters" {
                        chars = Some(r.read_string()?.into_owned());
                    } else {
                        r.skip_field(schema, tf)?;
                    }
                }
                if let Some(s) = chars {
                    out = Some(ComponentPropVal::Text(s));
                }
            }
            "guidValue" if field.type_id >= 0 => {
                let g = decode_guid_struct(r, schema, field.type_id as usize)?;
                out = Some(ComponentPropVal::Guid(g));
            }
            _ => r.skip_field(schema, field)?,
        }
    }
    Ok(out)
}

fn decode_text_data_characters(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<String>> {
    let tdef = &schema.defs[def_idx];
    let tfmap = &schema.field_maps[def_idx];
    let mut chars: Option<String> = None;
    loop {
        let tfid = r.read_varuint()?;
        if tfid == 0 {
            break;
        }
        let &tfidx = tfmap.get(&tfid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown ComponentProp TextData fid {tfid}"))
        })?;
        let tf = &tdef.fields[tfidx];
        if tf.name == "characters" {
            chars = Some(r.read_string()?.into_owned());
        } else {
            r.skip_field(schema, tf)?;
        }
    }
    Ok(chars)
}

fn decode_component_prop_var_value(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<ComponentPropVal>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut out: Option<ComponentPropVal> = None;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown ComponentProp VariableData fid {fid}"))
        })?;
        let field = &def.fields[fidx];
        if field.name == "value" && field.type_id >= 0 {
            let vdef = &schema.defs[field.type_id as usize];
            let vfmap = &schema.field_maps[field.type_id as usize];
            loop {
                let vfid = r.read_varuint()?;
                if vfid == 0 {
                    break;
                }
                let &vfidx = vfmap.get(&vfid).ok_or_else(|| {
                    PonteError::KiwiDecode(format!(
                        "Unknown ComponentProp VariableAnyValue fid {vfid}"
                    ))
                })?;
                let vf = &vdef.fields[vfidx];
                match vf.name.as_str() {
                    "boolValue" => out = Some(ComponentPropVal::Bool(r.read_bool()?)),
                    "textValue" => {
                        out = Some(ComponentPropVal::Text(r.read_string()?.into_owned()));
                    }
                    "textDataValue" if vf.type_id >= 0 => {
                        if let Some(s) =
                            decode_text_data_characters(r, schema, vf.type_id as usize)?
                        {
                            out = Some(ComponentPropVal::Text(s));
                        }
                    }
                    "symbolIdValue" if vf.type_id >= 0 => {
                        if let Some(g) = decode_variable_id_msg(r, schema, vf.type_id as usize)? {
                            out = Some(ComponentPropVal::Guid(g));
                        }
                    }
                    _ => r.skip_field(schema, vf)?,
                }
            }
        } else {
            r.skip_field(schema, field)?;
        }
    }
    Ok(out)
}

fn decode_component_prop_assignment(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<ComponentPropAssignment>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut def_id: Option<Guid> = None;
    let mut value: Option<ComponentPropVal> = None;
    let mut var_value: Option<ComponentPropVal> = None;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown ComponentPropAssignment fid {fid}"))
        })?;
        let field = &def.fields[fidx];
        match field.name.as_str() {
            "defID" if field.type_id >= 0 => {
                def_id = Some(decode_guid_struct(r, schema, field.type_id as usize)?);
            }
            "value" if field.type_id >= 0 => {
                value = decode_component_prop_value(r, schema, field.type_id as usize)?;
            }
            "varValue" if field.type_id >= 0 => {
                var_value = decode_component_prop_var_value(r, schema, field.type_id as usize)?;
            }
            _ => r.skip_field(schema, field)?,
        }
    }
    match (def_id, value.or(var_value)) {
        (Some(id), Some(v)) => Ok(Some(ComponentPropAssignment {
            def_id: id,
            value: v,
        })),
        _ => Ok(None),
    }
}

fn decode_component_prop_def(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<ComponentPropAssignment>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut def_id: Option<Guid> = None;
    let mut initial_value: Option<ComponentPropVal> = None;
    let mut var_value: Option<ComponentPropVal> = None;
    let mut is_deleted = false;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown ComponentPropDef fid {fid}"))
        })?;
        let field = &def.fields[fidx];
        match field.name.as_str() {
            "id" if field.type_id >= 0 => {
                def_id = Some(decode_guid_struct(r, schema, field.type_id as usize)?);
            }
            "initialValue" if field.type_id >= 0 => {
                initial_value = decode_component_prop_value(r, schema, field.type_id as usize)?;
            }
            "varValue" if field.type_id >= 0 => {
                var_value = decode_component_prop_var_value(r, schema, field.type_id as usize)?;
            }
            "isDeleted" => {
                is_deleted = r.read_bool()?;
            }
            _ => r.skip_field(schema, field)?,
        }
    }
    if is_deleted {
        return Ok(None);
    }
    match (def_id, initial_value.or(var_value)) {
        (Some(id), Some(v)) => Ok(Some(ComponentPropAssignment {
            def_id: id,
            value: v,
        })),
        _ => Ok(None),
    }
}

fn decode_variable_data_map(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Vec<(String, Guid)>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut out = Vec::new();
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown VariableDataMap field id {fid}"))
        })?;
        let field = &def.fields[fidx];
        if field.name == "entries" && field.is_array && field.type_id >= 0 {
            let n = r.read_varuint()? as usize;
            let edef = &schema.defs[field.type_id as usize];
            let efmap = &schema.field_maps[field.type_id as usize];
            for _ in 0..n {
                let mut key = None;
                let mut alias = None;
                loop {
                    let efid = r.read_varuint()?;
                    if efid == 0 {
                        break;
                    }
                    let &efidx = efmap.get(&efid).ok_or_else(|| {
                        PonteError::KiwiDecode(format!("Unknown VariableDataMapEntry fid {efid}"))
                    })?;
                    let ef = &edef.fields[efidx];
                    match ef.name.as_str() {
                        "variableField" if ef.type_id >= 0 => {
                            key = Some(schema.enum_name(ef.type_id as usize, r.read_varuint()?));
                        }
                        "nodeField" => {
                            let nf = r.read_varuint()?;
                            if key.is_none() {
                                key = Some(format!("field_{nf}"));
                            }
                        }
                        "variableData" if ef.type_id >= 0 => {
                            if let Some(RawVarValue::Alias(g)) =
                                decode_variable_data(r, schema, ef.type_id as usize)?
                            {
                                alias = Some(g);
                            }
                        }
                        _ => r.skip_field(schema, ef)?,
                    }
                }
                if let (Some(k), Some(g)) = (key, alias) {
                    out.push((k, g));
                }
            }
        } else {
            r.skip_field(schema, field)?;
        }
    }
    Ok(out)
}

fn decode_variable_set_modes(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<Option<RawVariableMode>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut id = None;
    let mut name = None;
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown VariableSetMode fid {fid}"))
        })?;
        let field = &def.fields[fidx];
        match field.name.as_str() {
            "id" if field.type_id >= 0 => {
                id = Some(decode_guid_struct(r, schema, field.type_id as usize)?);
            }
            "name" => name = Some(r.read_string()?.into_owned()),
            _ => r.skip_field(schema, field)?,
        }
    }
    Ok(match (id, name) {
        (Some(id), Some(name)) => Some(RawVariableMode { id, name }),
        _ => None,
    })
}

fn decode_variable_values(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<BTreeMap<Guid, RawVarValue>> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];
    let mut map = BTreeMap::new();
    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown VariableDataValues fid {fid}"))
        })?;
        let field = &def.fields[fidx];
        if field.name == "entries" && field.is_array && field.type_id >= 0 {
            let n = r.read_varuint()? as usize;
            let edef = &schema.defs[field.type_id as usize];
            let efmap = &schema.field_maps[field.type_id as usize];
            for _ in 0..n {
                let mut mode_id = None;
                let mut val = None;
                loop {
                    let efid = r.read_varuint()?;
                    if efid == 0 {
                        break;
                    }
                    let &efidx = efmap.get(&efid).ok_or_else(|| {
                        PonteError::KiwiDecode(format!("Unknown VariableDataValuesEntry fid {efid}"))
                    })?;
                    let ef = &edef.fields[efidx];
                    match ef.name.as_str() {
                        "modeID" if ef.type_id >= 0 => {
                            mode_id = Some(decode_guid_struct(r, schema, ef.type_id as usize)?);
                        }
                        "variableData" if ef.type_id >= 0 => {
                            val = decode_variable_data(r, schema, ef.type_id as usize)?;
                        }
                        _ => r.skip_field(schema, ef)?,
                    }
                }
                if let (Some(m), Some(v)) = (mode_id, val) {
                    map.insert(m, v);
                }
            }
        } else {
            r.skip_field(schema, field)?;
        }
    }
    Ok(map)
}

fn infer_font_weight(style: &str) -> Option<u16> {
    let s = style.to_ascii_lowercase();
    if s.contains("thin") {
        Some(100)
    } else if s.contains("extralight") || s.contains("extra light") {
        Some(200)
    } else if s.contains("light") {
        Some(300)
    } else if s.contains("medium") {
        Some(500)
    } else if s.contains("semibold") || s.contains("semi bold") {
        Some(600)
    } else if s.contains("extrabold") || s.contains("extra bold") {
        Some(800)
    } else if s.contains("black") || s.contains("heavy") {
        Some(900)
    } else if s.contains("bold") {
        Some(700)
    } else if s.contains("regular") || s.contains("normal") {
        Some(400)
    } else {
        None
    }
}

fn decode_node_change(
    r: &mut ByteReader<'_>,
    schema: &KiwiSchema,
    def_idx: usize,
) -> Result<(DesignNode, Option<RawVariableSetDef>, Option<RawVariableDef>)> {
    let def = &schema.defs[def_idx];
    let fmap = &schema.field_maps[def_idx];

    let mut node = DesignNode::empty(Guid::new(0, 0), "UNKNOWN");
    let mut frame_mask_disabled: Option<bool> = None;
    let mut independent_radii = false;
    let mut uniform_radius = 0.0f32;
    let mut corner_tl = 0.0f32;
    let mut corner_tr = 0.0f32;
    let mut corner_bl = 0.0f32;
    let mut corner_br = 0.0f32;

    let mut stack_mode: Option<String> = None;
    let mut stack_spacing = 0.0f32;
    let mut stack_counter_spacing = 0.0f32;
    let mut pad_h = 0.0f32;
    let mut pad_v = 0.0f32;
    let mut pad_r: Option<f32> = None;
    let mut pad_b: Option<f32> = None;
    let mut stack_primary_align = None;
    let mut stack_counter_align = None;
    let mut stack_primary_sizing = None;
    let mut stack_counter_sizing = None;
    let mut stack_wrap = false;
    let mut stack_counter_align_content = None;
    let mut strokes_take_space = false;

    let mut text_style = TextStyle::default();
    let mut has_text_style = false;
    let mut fill_paints: Vec<Paint> = Vec::new();
    let mut background_paints: Vec<Paint> = Vec::new();

    let mut var_set_modes = Vec::new();
    let mut var_set_id: Option<Guid> = None;
    let mut var_resolved_type: Option<String> = None;
    let mut var_values = BTreeMap::new();

    loop {
        let fid = r.read_varuint()?;
        if fid == 0 {
            break;
        }
        let &fidx = fmap.get(&fid).ok_or_else(|| {
            PonteError::KiwiDecode(format!("Unknown NodeChange field id {fid}"))
        })?;
        let field = &def.fields[fidx];
        match field.name.as_str() {
            "guid" if field.type_id >= 0 => {
                node.guid = decode_guid_struct(r, schema, field.type_id as usize)?;
            }
            "parentIndex" if field.type_id >= 0 => {
                let pdef = require_non_enum(schema, field.type_id as usize, "ParentIndex")?;
                for pf in &pdef.fields {
                    match pf.name.as_str() {
                        "guid" if pf.type_id >= 0 => {
                            node.parent = Some(decode_guid_struct(r, schema, pf.type_id as usize)?);
                        }
                        "position" => {
                            node.sort_position = Some(r.read_string()?.into_owned());
                        }
                        _ => r.skip_field(schema, pf)?,
                    }
                }
            }
            "type" if field.type_id >= 0 => {
                node.node_type = schema.enum_name(field.type_id as usize, r.read_varuint()?);
            }
            "name" => node.name = r.read_string()?.into_owned(),
            "visible" => node.visible = r.read_bool()?,
            "opacity" => node.opacity = r.read_varfloat()?,
            "blendMode" if field.type_id >= 0 => {
                let bm = schema.enum_name(field.type_id as usize, r.read_varuint()?);
                if bm != "PASS_THROUGH" && bm != "NORMAL" {
                    node.blend_mode = Some(bm);
                }
            }
            "size" if field.type_id >= 0 => {
                let (w, h) = decode_vector_struct(r, schema, field.type_id as usize)?;
                node.width = w;
                node.height = h;
            }
            "transform" if field.type_id >= 0 => {
                node.transform = decode_matrix_struct(r, schema, field.type_id as usize)?;
            }
            "frameMaskDisabled" => {
                frame_mask_disabled = Some(r.read_bool()?);
            }
            "mask" => {
                node.is_mask = r.read_bool()?;
            }
            // Older files only have this switch.
            "maskIsOutline" => {
                if r.read_bool()? {
                    node.mask_type = MaskType::Outline;
                }
            }
            "maskType" if field.type_id >= 0 => {
                let value = r.read_varuint()?;
                node.mask_type = match schema.enum_name(field.type_id as usize, value).as_str() {
                    "OUTLINE" => MaskType::Outline,
                    "LUMINANCE" => MaskType::Luminance,
                    _ => MaskType::Alpha,
                };
            }
            "booleanOperation" if field.type_id >= 0 => {
                let value = r.read_varuint()?;
                node.boolean_operation =
                    match schema.enum_name(field.type_id as usize, value).as_str() {
                        "UNION" => Some(BooleanOperation::Union),
                        "SUBTRACT" => Some(BooleanOperation::Subtract),
                        "INTERSECT" => Some(BooleanOperation::Intersect),
                        "XOR" => Some(BooleanOperation::Exclude),
                        _ => None,
                    };
            }
            "fillPaints" if field.is_array && field.type_id >= 0 => {
                let n = r.read_varuint()? as usize;
                check_array_limit(r, n, MAX_PER_NODE_ITEMS, "fillPaints")?;
                fill_paints.reserve(bounded_cap(n, r.remaining()));
                for _ in 0..n {
                    fill_paints.push(decode_paint(r, schema, field.type_id as usize)?);
                }
            }
            "backgroundPaints" if field.is_array && field.type_id >= 0 => {
                let n = r.read_varuint()? as usize;
                check_array_limit(
                    r,
                    n,
                    MAX_PER_NODE_ITEMS,
                    "backgroundPaints",
                )?;
                background_paints.reserve(bounded_cap(n, r.remaining()));
                for _ in 0..n {
                    background_paints.push(decode_paint(r, schema, field.type_id as usize)?);
                }
            }
            "strokePaints" if field.is_array && field.type_id >= 0 => {
                let n = r.read_varuint()? as usize;
                check_array_limit(
                    r,
                    n,
                    MAX_PER_NODE_ITEMS,
                    "strokePaints",
                )?;
                node.strokes.reserve(bounded_cap(n, r.remaining()));
                for _ in 0..n {
                    node.strokes
                        .push(decode_paint(r, schema, field.type_id as usize)?);
                }
            }
            "strokeWeight" => node.stroke_weight = r.read_varfloat()?,
            "strokeAlign" if field.type_id >= 0 => {
                node.stroke_align = Some(schema.enum_name(field.type_id as usize, r.read_varuint()?));
            }
            "cornerRadius" => uniform_radius = r.read_varfloat()?,
            "rectangleCornerRadiiIndependent" => independent_radii = r.read_bool()?,
            "rectangleTopLeftCornerRadius" => corner_tl = r.read_varfloat()?,
            "rectangleTopRightCornerRadius" => corner_tr = r.read_varfloat()?,
            "rectangleBottomLeftCornerRadius" => corner_bl = r.read_varfloat()?,
            "rectangleBottomRightCornerRadius" => corner_br = r.read_varfloat()?,
            "effects" if field.is_array && field.type_id >= 0 => {
                let n = r.read_varuint()? as usize;
                check_array_limit(r, n, MAX_PER_NODE_ITEMS, "effects")?;
                node.effects.reserve(bounded_cap(n, r.remaining()));
                for _ in 0..n {
                    node.effects
                        .push(decode_effect(r, schema, field.type_id as usize)?);
                }
            }
            "stackMode" if field.type_id >= 0 => {
                let m = schema.enum_name(field.type_id as usize, r.read_varuint()?);
                if m != "NONE" {
                    stack_mode = Some(m);
                }
            }
            "stackSpacing" => stack_spacing = r.read_varfloat()?,
            "stackCounterSpacing" => stack_counter_spacing = r.read_varfloat()?,
            "stackHorizontalPadding" => pad_h = r.read_varfloat()?,
            "stackVerticalPadding" => pad_v = r.read_varfloat()?,
            "stackPaddingRight" => pad_r = Some(r.read_varfloat()?),
            "stackPaddingBottom" => pad_b = Some(r.read_varfloat()?),
            "stackPrimaryAlignItems" if field.type_id >= 0 => {
                stack_primary_align = Some(schema.enum_name(field.type_id as usize, r.read_varuint()?));
            }
            "stackCounterAlignItems" if field.type_id >= 0 => {
                stack_counter_align = Some(schema.enum_name(field.type_id as usize, r.read_varuint()?));
            }
            "stackPrimarySizing" if field.type_id >= 0 => {
                stack_primary_sizing = Some(schema.enum_name(field.type_id as usize, r.read_varuint()?));
            }
            "stackCounterSizing" if field.type_id >= 0 => {
                stack_counter_sizing = Some(schema.enum_name(field.type_id as usize, r.read_varuint()?));
            }
            "stackWrap" if field.type_id >= 0 => {
                let w = schema.enum_name(field.type_id as usize, r.read_varuint()?);
                stack_wrap = w == "WRAP";
            }
            "stackCounterAlignContent" if field.type_id >= 0 => {
                stack_counter_align_content =
                    Some(schema.enum_name(field.type_id as usize, r.read_varuint()?));
            }
            "bordersTakeSpace" => strokes_take_space = r.read_bool()?,
            "stackChildPrimaryGrow" => node.layout_child.grow = r.read_varfloat()?,
            "stackChildAlignSelf" if field.type_id >= 0 => {
                node.layout_child.align_self =
                    Some(schema.enum_name(field.type_id as usize, r.read_varuint()?));
            }
            "stackPositioning" if field.type_id >= 0 => {
                let p = schema.enum_name(field.type_id as usize, r.read_varuint()?);
                node.layout_child.absolute = p == "ABSOLUTE";
            }
            "horizontalConstraint" if field.type_id >= 0 => {
                node.layout_child.horizontal =
                    decode_constraint(&schema.enum_name(field.type_id as usize, r.read_varuint()?));
            }
            "verticalConstraint" if field.type_id >= 0 => {
                node.layout_child.vertical =
                    decode_constraint(&schema.enum_name(field.type_id as usize, r.read_varuint()?));
            }
            "minSize" if field.type_id >= 0 && !field.is_array => {
                if let Some((w, h)) = decode_optional_vector(r, schema, field.type_id as usize)? {
                    node.layout_child.min_width = Some(w);
                    node.layout_child.min_height = Some(h);
                }
            }
            "maxSize" if field.type_id >= 0 && !field.is_array => {
                if let Some((w, h)) = decode_optional_vector(r, schema, field.type_id as usize)? {
                    node.layout_child.max_width = Some(w);
                    node.layout_child.max_height = Some(h);
                }
            }
            "resizeToFit" => node.resize_to_fit = r.read_bool()?,
            "textAutoResize" if field.type_id >= 0 => {
                text_style.auto_resize =
                    Some(schema.enum_name(field.type_id as usize, r.read_varuint()?));
                has_text_style = true;
            }
            "textTruncation" if field.type_id >= 0 => {
                text_style.truncate =
                    schema.enum_name(field.type_id as usize, r.read_varuint()?) == "ENDING";
                has_text_style = true;
            }
            "maxLines" if field.type_id == -3 && !field.is_array => {
                text_style.max_lines = u32::try_from(r.read_varint()?).ok().filter(|n| *n > 0);
                has_text_style = true;
            }
            "textData" if field.type_id >= 0 => {
                let tdef = &schema.defs[field.type_id as usize];
                let tfmap = &schema.field_maps[field.type_id as usize];
                loop {
                    let tfid = r.read_varuint()?;
                    if tfid == 0 {
                        break;
                    }
                    let &tfidx = tfmap.get(&tfid).ok_or_else(|| {
                        PonteError::KiwiDecode(format!("Unknown TextData field id {tfid}"))
                    })?;
                    let tf = &tdef.fields[tfidx];
                    if tf.name == "characters" {
                        node.text = Some(r.read_string()?.into_owned());
                    } else {
                        r.skip_field(schema, tf)?;
                    }
                }
            }
            "fontSize" => {
                text_style.font_size = Some(r.read_varfloat()?);
                has_text_style = true;
            }
            "fontName" if field.type_id >= 0 => {
                let fdef = &schema.defs[field.type_id as usize];
                let mut family = None;
                let mut style = None;
                for ff in &fdef.fields {
                    match ff.name.as_str() {
                        "family" => family = Some(r.read_string()?.into_owned()),
                        "style" => style = Some(r.read_string()?.into_owned()),
                        _ => r.skip_field(schema, ff)?,
                    }
                }
                if let Some(ref st) = style {
                    text_style.font_weight = infer_font_weight(st);
                }
                text_style.font_family = family;
                text_style.font_style = style;
                has_text_style = true;
            }
            "textAlignHorizontal" if field.type_id >= 0 => {
                text_style.align_horizontal =
                    Some(schema.enum_name(field.type_id as usize, r.read_varuint()?));
                has_text_style = true;
            }
            "textAlignVertical" if field.type_id >= 0 => {
                text_style.align_vertical =
                    Some(schema.enum_name(field.type_id as usize, r.read_varuint()?));
                has_text_style = true;
            }
            "lineHeight" if field.type_id >= 0 => {
                let (v, u) = decode_number_struct(r, schema, field.type_id as usize)?;
                text_style.line_height_px = Some(v);
                text_style.line_height_unit = u;
                has_text_style = true;
            }
            "letterSpacing" if field.type_id >= 0 => {
                let (v, u) = decode_number_struct(r, schema, field.type_id as usize)?;
                text_style.letter_spacing = Some(v);
                text_style.letter_spacing_unit = u;
                has_text_style = true;
            }
            "symbolData" if field.type_id >= 0 => {
                let sdef = &schema.defs[field.type_id as usize];
                let sfmap = &schema.field_maps[field.type_id as usize];
                loop {
                    let sfid = r.read_varuint()?;
                    if sfid == 0 {
                        break;
                    }
                    let &sfidx = sfmap.get(&sfid).ok_or_else(|| {
                        PonteError::KiwiDecode(format!("Unknown SymbolData fid {sfid}"))
                    })?;
                    let sf = &sdef.fields[sfidx];
                    match sf.name.as_str() {
                        "symbolID" if sf.type_id >= 0 => {
                            node.symbol_id =
                                Some(decode_guid_struct(r, schema, sf.type_id as usize)?);
                        }
                        "uniformScaleFactor" => node.instance_scale = Some(r.read_varfloat()?),
                        "symbolOverrides" if sf.is_array && sf.type_id >= 0 => {
                            let count = r.read_varuint()? as usize;
                            node.raw_overrides_count = count;
                            for _ in 0..count {
                                if let Some(ov) =
                                    decode_symbol_override(r, schema, sf.type_id as usize)?
                                {
                                    node.symbol_overrides.push(ov);
                                }
                            }
                        }
                        _ => r.skip_field(schema, sf)?,
                    }
                }
            }
            "derivedSymbolData" if field.is_array && field.type_id >= 0 => {
                let count = r.read_varuint()? as usize;
                for _ in 0..count {
                    if let Some(ov) = decode_symbol_override(r, schema, field.type_id as usize)? {
                        node.derived_symbol_data.push(ov);
                    }
                }
            }
            "derivedTextData" if field.type_id >= 0 => {
                node.derived_glyphs = decode_derived_text_glyphs(r, schema, field.type_id as usize)?;
            }
            "vectorData" if field.type_id >= 0 => {
                node.vector_network = decode_vector_data(r, schema, field.type_id as usize)?;
            }
            "overrideKey" if field.type_id >= 0 => {
                node.override_key = Some(decode_guid_struct(r, schema, field.type_id as usize)?);
            }
            "overriddenSymbolID" if field.type_id >= 0 => {
                node.overridden_symbol_id =
                    Some(decode_guid_struct(r, schema, field.type_id as usize)?);
            }
            "componentPropRefs" if field.is_array && field.type_id >= 0 => {
                let count = r.read_varuint()? as usize;
                for _ in 0..count {
                    if let Some(pref) =
                        decode_component_prop_ref(r, schema, field.type_id as usize)?
                    {
                        node.component_prop_refs.push(pref);
                    }
                }
            }
            "componentPropAssignments" if field.is_array && field.type_id >= 0 => {
                let count = r.read_varuint()? as usize;
                for _ in 0..count {
                    if let Some(a) =
                        decode_component_prop_assignment(r, schema, field.type_id as usize)?
                    {
                        node.component_prop_assignments.push(a);
                    }
                }
            }
            "componentPropDefs" if field.is_array && field.type_id >= 0 => {
                let count = r.read_varuint()? as usize;
                for _ in 0..count {
                    if let Some(d) = decode_component_prop_def(r, schema, field.type_id as usize)? {
                        node.component_prop_defs.push(d);
                    }
                }
            }
            "componentKey" => node.component_key = Some(r.read_string()?.into_owned()),
            "sourceLibraryKey" => node.source_library_key = Some(r.read_string()?.into_owned()),
            "publishID" if field.type_id >= 0 => {
                node.publish_id = Some(decode_guid_struct(r, schema, field.type_id as usize)?);
            }
            "isStateGroup" => node.is_state_group = r.read_bool()?,
            "styleType" if field.type_id >= 0 => {
                let st = schema.enum_name(field.type_id as usize, r.read_varuint()?);
                if st != "NONE" {
                    node.style_type = Some(st);
                }
            }
            "styleIdForFill" | "styleIdForStrokeFill" | "styleIdForText" | "styleIdForEffect"
                if field.type_id >= 0 =>
            {
                if let Some(g) = decode_style_id_message(r, schema, field.type_id as usize)? {
                    node.style_refs.insert(field.name.clone(), g);
                }
            }
            "inheritFillStyleID" | "inheritStrokeStyleID" | "inheritTextStyleID"
            | "inheritEffectStyleID"
                if field.type_id >= 0 =>
            {
                let g = decode_guid_struct(r, schema, field.type_id as usize)?;
                if g.session_id != 0 || g.local_id != 0 {
                    node.style_refs.insert(field.name.clone(), g);
                }
            }
            "variableSetID" if field.type_id >= 0 => {
                var_set_id = decode_style_id_message(r, schema, field.type_id as usize)?;
            }
            "variableSetModes" if field.is_array && field.type_id >= 0 => {
                let n = r.read_varuint()? as usize;
                for _ in 0..n {
                    if let Some(m) = decode_variable_set_modes(r, schema, field.type_id as usize)? {
                        var_set_modes.push(m);
                    }
                }
            }
            "variableResolvedType" if field.type_id >= 0 => {
                var_resolved_type =
                    Some(schema.enum_name(field.type_id as usize, r.read_varuint()?));
            }
            "variableDataValues" if field.type_id >= 0 => {
                var_values = decode_variable_values(r, schema, field.type_id as usize)?;
            }
            "variableConsumptionMap" | "parameterConsumptionMap" if field.type_id >= 0 => {
                for (k, g) in decode_variable_data_map(r, schema, field.type_id as usize)? {
                    node.bound_variables.insert(k, g);
                }
            }
            "fillGeometry" if field.is_array && field.type_id >= 0 => {
                let n = r.read_varuint()? as usize;
                check_array_limit(r, n, MAX_PER_NODE_ITEMS, "fillGeometry")?;
                node.fill_geometry.reserve(bounded_cap(n, r.remaining()));
                for _ in 0..n {
                    if let Some(g) = decode_path_ref(r, schema, field.type_id as usize)? {
                        node.fill_geometry.push(g);
                    }
                }
            }
            "strokeGeometry" if field.is_array && field.type_id >= 0 => {
                let n = r.read_varuint()? as usize;
                check_array_limit(
                    r,
                    n,
                    MAX_PER_NODE_ITEMS,
                    "strokeGeometry",
                )?;
                node.stroke_geometry.reserve(bounded_cap(n, r.remaining()));
                for _ in 0..n {
                    if let Some(g) = decode_path_ref(r, schema, field.type_id as usize)? {
                        node.stroke_geometry.push(g);
                    }
                }
            }
            _ => r.skip_field(schema, field)?,
        }
    }

    node.fills = if !fill_paints.is_empty() {
        fill_paints
    } else {
        background_paints
    };

    node.corner_radii = if independent_radii {
        CornerRadii {
            top_left: corner_tl,
            top_right: corner_tr,
            bottom_right: corner_br,
            bottom_left: corner_bl,
        }
    } else {
        CornerRadii::uniform(uniform_radius)
    };

    if matches!(node.node_type.as_str(), "FRAME" | "SYMBOL" | "INSTANCE") {
        node.clips_content = !frame_mask_disabled.unwrap_or(false);
    }

    if let Some(mode) = stack_mode {
        let direction = match mode.as_str() {
            "HORIZONTAL" => AutoLayoutDirection::Horizontal,
            "GRID" => AutoLayoutDirection::Grid,
            _ => AutoLayoutDirection::Vertical,
        };
        node.auto_layout = Some(AutoLayout {
            direction,
            spacing: stack_spacing,
            counter_spacing: stack_counter_spacing,
            padding: [
                pad_v,
                pad_r.unwrap_or(pad_h),
                pad_b.unwrap_or(pad_v),
                pad_h,
            ],
            primary_align: stack_primary_align,
            counter_align: stack_counter_align,
            primary_sizing: stack_primary_sizing,
            counter_sizing: stack_counter_sizing,
            wrap: stack_wrap,
            counter_align_content: stack_counter_align_content,
            strokes_take_space,
        });
    }

    if has_text_style {
        node.text_style = Some(text_style);
    }

    let var_set = if node.node_type == "VARIABLE_SET" {
        Some(RawVariableSetDef {
            guid: node.guid,
            name: node.name.clone(),
            modes: var_set_modes,
        })
    } else {
        None
    };

    let var_def = if node.node_type == "VARIABLE" {
        Some(RawVariableDef {
            guid: node.guid,
            name: node.name.clone(),
            set_id: var_set_id,
            resolved_type: var_resolved_type,
            values_by_mode: var_values,
        })
    } else {
        None
    };

    Ok((node, var_set, var_def))
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn encode_varuint64(mut v: u64, out: &mut Vec<u8>) {
        for i in 0..9 {
            if i == 8 {
                out.push(v as u8);
                return;
            }
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                return;
            }
        }
    }

    fn encode_varint(v: i32, out: &mut Vec<u8>) {
        let zz = ((v << 1) ^ (v >> 31)) as u32;
        encode_varuint(zz, out);
    }

    fn encode_varint64(v: i64, out: &mut Vec<u8>) {
        let zz = ((v << 1) ^ (v >> 63)) as u64;
        encode_varuint64(zz, out);
    }

    fn encode_varfloat(f: f32, out: &mut Vec<u8>) {
        if f == 0.0 {
            out.push(0);
            return;
        }
        let bits = f.to_bits().rotate_right(23);
        let b = bits.to_le_bytes();
        assert_ne!(b[0], 0);
        out.extend_from_slice(&b);
    }

    #[test]
    fn kiwi_primitives_roundtrip_including_9byte_varint64_and_varfloat() {
        let mut buf = Vec::new();
        encode_varuint(300, &mut buf);
        encode_varint(-42, &mut buf);
        encode_varuint64(u64::MAX, &mut buf);
        encode_varint64(-9_876_543_210_123_456, &mut buf);
        encode_varfloat(0.0, &mut buf);
        encode_varfloat(42.5, &mut buf);
        buf.extend_from_slice(b"hello\0");

        let mut r = ByteReader::new(&buf);
        assert_eq!(r.read_varuint().unwrap(), 300);
        assert_eq!(r.read_varint().unwrap(), -42);
        assert_eq!(r.read_varuint64().unwrap(), u64::MAX);
        assert_eq!(r.read_varint64().unwrap(), -9_876_543_210_123_456);
        assert_eq!(r.read_varfloat().unwrap(), 0.0);
        assert!((r.read_varfloat().unwrap() - 42.5).abs() < 1e-5);
        assert_eq!(r.read_string().unwrap(), "hello");
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn decompress_chunk_handles_zstd_and_deflate() {
        use std::io::Write;
        let sample = b"ponte kiwi test payload repeating repeating repeating";
        let zst = zstd::stream::encode_all(&sample[..], 3).unwrap();
        assert_eq!(decompress_chunk(&zst).unwrap(), sample);

        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(sample).unwrap();
        let def = enc.finish().unwrap();
        assert_eq!(decompress_chunk(&def).unwrap(), sample);
    }

    #[test]
    fn unknown_enum_tag_is_forward_tolerant() {
        let mut s = Vec::new();
        encode_varuint(1, &mut s);
        s.extend_from_slice(b"NodeType\0");
        s.push(0); // ENUM
        encode_varuint(1, &mut s);
        s.extend_from_slice(b"FRAME\0");
        encode_varint(-1, &mut s);
        s.push(0);
        encode_varuint(1, &mut s);

        let schema = KiwiSchema::parse(&s).unwrap();
        assert_eq!(schema.enum_name(0, 1), "FRAME");
        assert_eq!(schema.enum_name(0, 1774975412), "UNKNOWN_1774975412");
    }

    #[test]
    fn rejects_oom_schema_and_5th_byte_varuint_overflow() {
        // 5-byte varuint claiming u32::MAX definitions must error cleanly, not abort on OOM.
        let oom_schema = [0xffu8, 0xff, 0xff, 0xff, 0x0f];
        assert!(KiwiSchema::parse(&oom_schema).is_err());

        // 5th byte with upper bits set (0x1f > 0x0f) must error instead of truncating.
        let overflow = [0xffu8, 0xff, 0xff, 0xff, 0x1f];
        let mut r = ByteReader::new(&overflow);
        assert!(r.read_varuint().is_err());
    }

    #[test]
    fn rejects_out_of_range_type_id_and_cyclic_struct() {
        // Message with field type_id = 99 (out of bounds).
        let mut s = Vec::new();
        encode_varuint(1, &mut s); // 1 def
        s.extend_from_slice(b"Msg\0");
        s.push(2); // MESSAGE
        encode_varuint(1, &mut s); // 1 field
        s.extend_from_slice(b"bad\0");
        encode_varint(99, &mut s);
        s.push(0); // not array
        encode_varuint(1, &mut s);
        assert!(KiwiSchema::parse(&s).is_err());

        // Struct S { self_ref: S } must be rejected.
        let mut cyc = Vec::new();
        encode_varuint(1, &mut cyc);
        cyc.extend_from_slice(b"S\0");
        cyc.push(1); // STRUCT
        encode_varuint(1, &mut cyc);
        cyc.extend_from_slice(b"x\0");
        encode_varint(0, &mut cyc);
        cyc.push(0); // non-array
        encode_varuint(1, &mut cyc);
        assert!(KiwiSchema::parse(&cyc).is_err());
    }

    #[test]
    fn empty_struct_array_skip_completes_in_constant_time() {
        let mut s = Vec::new();
        encode_varuint(2, &mut s);
        // Def 0: Empty {}
        s.extend_from_slice(b"E\0");
        s.push(1); // STRUCT
        encode_varuint(0, &mut s);
        // Def 1: Wrap { a: E[] }
        s.extend_from_slice(b"W\0");
        s.push(1); // STRUCT
        encode_varuint(1, &mut s);
        s.extend_from_slice(b"a\0");
        encode_varint(0, &mut s);
        s.push(1); // is_array
        encode_varuint(1, &mut s);
        let schema = KiwiSchema::parse(&s).unwrap();

        let mut payload = Vec::new();
        encode_varuint(u32::MAX, &mut payload);
        let mut r = ByteReader::new(&payload);
        assert!(r.skip_type(&schema, 1).is_ok());
    }

    #[test]
    fn rejects_enum_with_out_of_range_type_id() {
        let mut s = Vec::new();
        encode_varuint(1, &mut s);
        s.extend_from_slice(b"ParentIndex\0");
        s.push(0); // ENUM
        encode_varuint(1, &mut s);
        s.extend_from_slice(b"guid\0");
        encode_varint(99999, &mut s);
        s.push(0);
        encode_varuint(1, &mut s);
        assert!(KiwiSchema::parse(&s).is_err());
    }

    #[test]
    fn handles_deep_chained_structs_without_stack_overflow() {
        let n = 10_000usize;
        let mut s = Vec::new();
        encode_varuint(n as u32, &mut s);
        for i in 0..n {
            s.extend_from_slice(format!("S{i}\0").as_bytes());
            s.push(1); // STRUCT
            if i + 1 < n {
                encode_varuint(1, &mut s);
                s.extend_from_slice(b"next\0");
                encode_varint((i + 1) as i32, &mut s);
                s.push(0);
                encode_varuint(1, &mut s);
            } else {
                encode_varuint(0, &mut s);
            }
        }
        let schema = KiwiSchema::parse(&s).expect("deep DAG must parse iteratively");
        assert!(schema.zero_sized[0]);
    }

    #[test]
    fn diamond_zero_sized_struct_precomputes_in_linear_time() {
        let levels = 60usize;
        let mut s = Vec::new();
        encode_varuint(levels as u32, &mut s);
        for i in 0..levels {
            s.extend_from_slice(format!("D{i}\0").as_bytes());
            s.push(1); // STRUCT
            if i + 1 < levels {
                encode_varuint(2, &mut s);
                for fname in ["a", "b"] {
                    s.extend_from_slice(fname.as_bytes());
                    s.push(0);
                    encode_varint((i + 1) as i32, &mut s);
                    s.push(0);
                    encode_varuint(1, &mut s);
                }
            } else {
                encode_varuint(0, &mut s);
            }
        }
        let schema = KiwiSchema::parse(&s).expect("60-level diamond must parse fast");
        assert!(schema.zero_sized[0]);
    }

    #[test]
    fn rejects_excessive_zero_size_blobs_and_node_changes_counts() {
        let mut s = Vec::new();
        encode_varuint(2, &mut s);
        // Def 0: EmptyBlob {}
        s.extend_from_slice(b"Blob\0");
        s.push(1); // STRUCT
        encode_varuint(0, &mut s);
        // Def 1: Message { blobs: Blob[] = 1, nodeChanges: Blob[] = 2 }
        s.extend_from_slice(b"Message\0");
        s.push(2); // MESSAGE
        encode_varuint(2, &mut s);
        s.extend_from_slice(b"blobs\0");
        encode_varint(0, &mut s);
        s.push(1);
        encode_varuint(1, &mut s);
        s.extend_from_slice(b"nodeChanges\0");
        encode_varint(0, &mut s);
        s.push(1);
        encode_varuint(2, &mut s);
        let schema = KiwiSchema::parse(&s).unwrap();

        let mut msg_blobs = Vec::new();
        encode_varuint(1, &mut msg_blobs);
        encode_varuint(u32::MAX, &mut msg_blobs);
        msg_blobs.push(0);
        let mut rb = ByteReader::new(&msg_blobs);
        assert!(matches!(
            decode_message(&mut rb, &schema, 1, 1),
            Err(PonteError::LimitExceeded(_))
        ));

        let mut msg_nodes = Vec::new();
        encode_varuint(2, &mut msg_nodes);
        encode_varuint(40_000_000, &mut msg_nodes);
        msg_nodes.push(0);
        let mut rn = ByteReader::new(&msg_nodes);
        assert!(matches!(
            decode_message(&mut rn, &schema, 1, 1),
            Err(PonteError::LimitExceeded(_))
        ));
    }
}
