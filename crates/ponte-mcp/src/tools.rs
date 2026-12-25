use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use ponte_agent::{parse_edits, MAX_EDITS};
use ponte_code::{
    generate_node_snippets, match_color, match_dimension, parse_color, parse_dimension_px,
    resolve_component_for_file,
};
use ponte_core::{check_media_output, check_png_output, check_svg_output, Guid, Paint, PonteError, Result, TokenCategory};
use ponte_doc::{is_document, Document};
use ponte_fig::{diff_documents, diff_subtrees, FigDocument};
use ponte_render::{export_svg, text_fit, SkiaTextMeasurer};
use serde_json::{json, Value};

use crate::code;
use crate::state::McpState;

const OUTLINE_CHAR_BUDGET: usize = 2_400;
const NODE_SPEC_CHAR_BUDGET: usize = 10_000;
const MAX_TOOL_LIMIT: usize = 200;

fn clamp_limit(raw: Option<u64>, default: usize) -> usize {
    raw.map(|v| v as usize).unwrap_or(default).clamp(1, MAX_TOOL_LIMIT)
}

/// Creates `export_dir` readable by its owner only.
fn create_export_dir(export_dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(export_dir)?;
    Ok(())
}

/// Fails if an output would destroy something, see `ponte_core::check_png_output`.
type Check = for<'a> fn(&Path, [&'a Path; 1]) -> Result<()>;

fn resolve_safe_export_path(
    export_dir: &Path,
    design: &Path,
    check: Check,
    requested: Option<&str>,
    default_filename: &str,
) -> Result<PathBuf> {
    create_export_dir(export_dir)?;
    let root = export_dir.canonicalize()?;

    let candidate = match requested {
        None => root.join(default_filename),
        Some(raw) => {
            if raw.trim().is_empty() {
                return Err(PonteError::InvalidArgument(
                    "out_path must not be empty".into(),
                ));
            }
            let p = Path::new(raw);
            if p.components().any(|c| matches!(c, Component::ParentDir)) {
                return Err(PonteError::InvalidArgument(
                    "out_path must not contain '..' components".into(),
                ));
            }
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                root.join(p)
            }
        }
    };

    let parent = candidate.parent().ok_or_else(|| {
        PonteError::InvalidArgument("out_path has no parent directory".into())
    })?;
    if !parent.exists() {
        return Err(PonteError::InvalidArgument(
            "out_path parent directory does not exist inside export_dir".into(),
        ));
    }
    let canon_parent = parent.canonicalize()?;
    if !canon_parent.starts_with(&root) {
        return Err(PonteError::InvalidArgument(format!(
            "out_path must stay within export directory '{}'",
            root.display()
        )));
    }
    if let Ok(meta) = fs::symlink_metadata(&candidate)
        && meta.file_type().is_symlink()
    {
        return Err(PonteError::InvalidArgument(
            "out_path must not be a symlink".into(),
        ));
    }
    if candidate.exists() {
        let canon_target = candidate.canonicalize()?;
        if !canon_target.starts_with(&root) {
            return Err(PonteError::InvalidArgument(format!(
                "out_path symlink resolves outside export directory '{}'",
                root.display()
            )));
        }
    }
    let file_name = candidate.file_name().ok_or_else(|| {
        PonteError::InvalidArgument("out_path must specify a file name".into())
    })?;
    // Exports never replace a design, not the open one and not any other, or a file of another kind.
    check(&candidate, [design])?;
    Ok(canon_parent.join(file_name))
}

/// A `.fig`, or a `.ponte` document with its edits. The `.fig` that a document names has to be in the
/// allowed folders, too.
fn open_for_diff(allowed_dirs: &[PathBuf], raw: &str) -> Result<Document> {
    let path = resolve_safe_diff_path(allowed_dirs, Path::new(raw))?;
    let measurer = Box::new(SkiaTextMeasurer);
    let design = if is_document(&path) { Document::design_of(&path)? } else { None };
    let opened = match design {
        Some(fig) => Document::open_with_edits(&resolve_safe_diff_path(allowed_dirs, &fig)?, &path, false, measurer)?,
        None => Document::open(&path, None, measurer)?,
    };
    Ok(opened.document)
}

fn resolve_safe_diff_path(allowed_dirs: &[PathBuf], raw: &Path) -> Result<PathBuf> {
    if allowed_dirs.is_empty() {
        return Err(PonteError::InvalidArgument(
            "File diff is disabled: no allowed diff directories configured".into(),
        ));
    }
    let canon = raw.canonicalize().map_err(|_| {
        PonteError::InvalidArgument("Diff file path is invalid or not accessible".into())
    })?;
    let is_fig = canon
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("fig"));
    if !is_fig && !is_document(&canon) {
        return Err(PonteError::InvalidArgument(
            "Diff paths must reference .fig or .ponte files".into(),
        ));
    }
    if !allowed_dirs.iter().any(|dir| canon.starts_with(dir)) {
        return Err(PonteError::InvalidArgument(
            "Diff file path is outside allowed directories".into(),
        ));
    }
    Ok(canon)
}

fn is_in_subtree(doc: &FigDocument, mut guid: Guid, root: Guid) -> bool {
    for _ in 0..256 {
        if guid == root {
            return true;
        }
        let Some(node) = doc.get_node(&guid) else {
            return false;
        };
        let Some(parent) = node.parent else {
            return false;
        };
        if parent == guid {
            return false;
        }
        guid = parent;
    }
    false
}

fn fit_node_spec_json(payload: &mut Value, max_bytes: usize) -> Result<String> {
    let mut rendered = serde_json::to_string_pretty(payload)?;
    if rendered.len() <= max_bytes {
        return Ok(rendered);
    }
    payload["truncated"] = json!(true);
    for key in ["children", "fills", "effects"] {
        if let Some(arr) = payload.get_mut(key).and_then(Value::as_array_mut) {
            let orig = arr.len();
            if orig > 4 {
                arr.truncate(4);
                payload[format!("{key}_truncated_from")] = json!(orig);
            }
        }
        rendered = serde_json::to_string_pretty(payload)?;
        if rendered.len() <= max_bytes {
            return Ok(rendered);
        }
    }
    if let Some(bv) = payload
        .get_mut("bound_variables")
        .and_then(Value::as_object_mut)
        && bv.len() > 8
    {
        let keep: serde_json::Map<String, Value> = bv
            .iter()
            .take(8)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let orig = bv.len();
        *bv = keep;
        payload["bound_variables_truncated_from"] = json!(orig);
    }
    rendered = serde_json::to_string_pretty(payload)?;
    if rendered.len() <= max_bytes {
        return Ok(rendered);
    }
    if let Some(tm) = payload
        .pointer_mut("/snippets/token_matches")
        .and_then(Value::as_array_mut)
        && tm.len() > 4
    {
        tm.truncate(4);
    }
    rendered = serde_json::to_string_pretty(payload)?;
    if rendered.len() <= max_bytes {
        return Ok(rendered);
    }
    // Last resort: drop large arrays and truncate huge strings while remaining valid JSON.
    for key in ["children", "fills", "effects"] {
        if let Some(arr) = payload.get_mut(key).and_then(Value::as_array_mut) {
            arr.clear();
        }
    }
    rendered = serde_json::to_string_pretty(payload)?;
    if rendered.len() <= max_bytes {
        return Ok(rendered);
    }
    for key in ["text", "name"] {
        let truncated = payload.get(key).and_then(Value::as_str).and_then(|s| {
            if s.len() > 256 {
                let mut end = 256;
                while !s.is_char_boundary(end) {
                    end -= 1;
                }
                Some(format!("{}…", &s[..end]))
            } else {
                None
            }
        });
        if let Some(t) = truncated {
            payload[key] = json!(t);
            payload[format!("{key}_truncated")] = json!(true);
        }
    }
    rendered = serde_json::to_string_pretty(payload)?;
    if rendered.len() <= max_bytes {
        return Ok(rendered);
    }
    if let Some(obj) = payload.as_object_mut() {
        obj.remove("snippets");
        obj.remove("bound_variables");
    }
    Ok(serde_json::to_string_pretty(payload)?)
}

/// The tools of a server, with those that change something only if it may.
pub fn tool_definitions(state: &McpState) -> Vec<Value> {
    let mut tools = read_tools();
    if state.can_edit() {
        tools.extend(edit_tools());
    }
    if state.can_write_code() {
        tools.extend(code::definitions());
    }
    tools
}

fn edit_tools() -> [Value; 3] {
    [
        json!({
            "name": "ponte_propose_edits",
            "description": "Check up to 100 design edits together without making them. Returns problems per edit (off-token values, broken bindings, invalid edits), layout problems the edits would cause (overflow, overlap, clipping, low contrast), the layers that would change, and a proposal_id if there are no errors. Fix errors and look at warnings before applying. Edits run in order.",
            "inputSchema": {
                "type": "object",
                "required": ["edits", "reason"],
                "properties": {
                    "reason": { "type": "string", "description": "One line on what this is for. It names the checkpoint." },
                    "edits": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_EDITS,
                        "description": "Each edit has an 'op', the layer's 'guid', and the fields of that op. move: x, y (in the parent; not for auto-layout children). resize: width, height. reorder: index (among auto-layout siblings). text: text. visible: visible. opacity: opacity (0-1). corner_radius: radius. fills: color (such as '#1e1e1e') or shader (WGSL source with `fn fill(at: vec2f, size: vec2f) -> vec4f`, which returns the color of a point with straight alpha; both arguments are in points; no textures, no entry points); replaces all fills. spacing: spacing. padding: padding [top, right, bottom, left]. boolean: operation (how a boolean shape combines its children; subtract keeps the lowest without the others). name: name. auto_layout: layout {direction ('none' turns it off, 'horizontal', 'vertical'), primary_align (min, center, max, space_between), counter_align (min, center, max, baseline), wrap, spacing, counter_spacing (between wrapped lines), padding}; only frames and main components. sizing: sizing {width, height}, each 'fixed', 'hug' (as large as the content) or 'fill' (what the auto-layout around it has room for). stroke: stroke {color, weight, align (inside, center, outside)}; 'paints': [] removes it. clip: clips (whether a frame cuts off what is outside of it). text_style: style {font_family, font_size, font_weight (100-900), line_height ('auto', {\"pixels\": 24} or {\"percent\": 150}), align_horizontal (left, center, right, justified), align_vertical (top, center, bottom)}. What you leave out of layout, sizing, stroke or style stays as it is.",
                        "items": {
                            "type": "object",
                            "required": ["op", "guid"],
                            "properties": {
                                "op": { "type": "string", "enum": ["move", "resize", "reorder", "text", "visible", "opacity", "corner_radius", "fills", "spacing", "padding", "boolean", "name", "auto_layout", "sizing", "stroke", "clip", "text_style"] },
                                "guid": { "type": "string" },
                                "x": { "type": "number" },
                                "y": { "type": "number" },
                                "width": { "type": "number" },
                                "height": { "type": "number" },
                                "index": { "type": "integer", "minimum": 0 },
                                "text": { "type": "string" },
                                "visible": { "type": "boolean" },
                                "opacity": { "type": "number", "minimum": 0, "maximum": 1 },
                                "radius": { "type": "number", "minimum": 0 },
                                "color": { "type": "string" },
                                "shader": { "type": "string" },
                                "operation": { "type": "string", "enum": ["union", "subtract", "intersect", "exclude"] },
                                "spacing": { "type": "number" },
                                "padding": { "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4 },
                                "name": { "type": "string" },
                                "layout": { "type": "object" },
                                "sizing": { "type": "object" },
                                "stroke": { "type": "object" },
                                "clips": { "type": "boolean" },
                                "style": { "type": "object" }
                            }
                        }
                    }
                }
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false }
        }),
        json!({
            "name": "ponte_apply_edits",
            "description": "Make the edits of a checked proposal and save them in the .ponte file, after a checkpoint. The .fig is never changed. Refused if the design changed since the check.",
            "inputSchema": {
                "type": "object",
                "required": ["proposal_id"],
                "properties": { "proposal_id": { "type": "string" } }
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false }
        }),
        json!({
            "name": "ponte_undo_edits",
            "description": "Take back the latest applied proposal, after a checkpoint. Call it again for the one before. Refused if someone else changed the file since.",
            "inputSchema": { "type": "object", "properties": { "proposal_id": { "type": "string", "description": "Undo only if this is the latest applied proposal, such as when other agents edit too." } } },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false }
        }),
    ]
}

fn read_tools() -> Vec<Value> {
    let tools = json!([
        {
            "name": "ponte_get_design_system",
            "description": "The rules, tokens and components of the connected design system on one page. Read it once, before writing code or proposing edits.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "ponte_workspace_overview",
            "description": "Summary of the open .fig design file, attached libraries, media sizes, and connected design-system workspace rules.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "ponte_get_outline",
            "description": "Token-budgeted hierarchy outline of pages or a subtree GUID (<600 tokens default).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "page": { "type": "string" },
                    "node_id": { "type": "string" },
                    "depth": { "type": "integer", "default": 2 },
                    "limit": { "type": "integer", "default": 60, "minimum": 1, "maximum": 200 }
                }
            }
        },
        {
            "name": "ponte_find_nodes",
            "description": "Search visible nodes by name/text substring, node type, or page.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "node_type": { "type": "string" },
                    "component": { "type": "string" },
                    "page": { "type": "string" },
                    "limit": { "type": "integer", "default": 25, "minimum": 1, "maximum": 200 }
                }
            }
        },
        {
            "name": "ponte_get_node_spec",
            "description": "Inspect geometry, fills/strokes/effects, bound variables, resolved library component, DS token matches, drift warnings, and baseline-safe CSS/Tailwind/JSX snippets.",
            "inputSchema": {
                "type": "object",
                "required": ["node_id"],
                "properties": {
                    "node_id": { "type": "string" },
                    "include_children_depth": { "type": "integer", "default": 1 },
                    "mode": { "type": "string" }
                }
            }
        },
        {
            "name": "ponte_measure",
            "description": "Compute edge-to-edge redline gaps and center deltas between two node GUIDs.",
            "inputSchema": {
                "type": "object",
                "required": ["from_id", "to_id"],
                "properties": {
                    "from_id": { "type": "string" },
                    "to_id": { "type": "string" }
                }
            }
        },
        {
            "name": "ponte_get_tokens",
            "description": "List/filter Figma variables and DS tokens, or find the nearest semantic token for a raw color or dimension.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": { "type": "string", "enum": ["all", "figma", "ds"], "default": "all" },
                    "category": { "type": "string" },
                    "query": { "type": "string" },
                    "nearest_value": { "type": "string" },
                    "limit": { "type": "integer", "default": 40, "minimum": 1, "maximum": 200 }
                }
            }
        },
        {
            "name": "ponte_resolve_components",
            "description": "Summarize component instances on a page or subtree mapped to attached .fig libraries and codebase components/stories.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "page": { "type": "string" },
                    "node_id": { "type": "string" },
                    "limit": { "type": "integer", "default": 40, "minimum": 1, "maximum": 200 }
                }
            }
        },
        {
            "name": "ponte_export_asset",
            "description": "Export clean SVG geometry for a vector/icon node, or lazily extract an embedded image/video asset by hash (confined to export_dir).",
            "inputSchema": {
                "type": "object",
                "required": ["node_id"],
                "properties": {
                    "node_id": { "type": "string" },
                    "format": { "type": "string", "enum": ["svg", "image"], "default": "svg" },
                    "out_path": { "type": "string" }
                }
            }
        },
        {
            "name": "ponte_get_design_diff",
            "description": "Diff two designs (.fig files, or .ponte documents with their edits, inside allowed directories) or two node subtrees inside the open document.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "from_file": { "type": "string" },
                    "to_file": { "type": "string" },
                    "from_node_id": { "type": "string" },
                    "to_node_id": { "type": "string" }
                }
            }
        },
        {
            "name": "ponte_render_image",
            "description": "Render any node GUID to a PNG image via Skia (supporting gradients, blurs, shadows, masks, glyph outlines, and lazy embedded images). Scale is clamped to 0.25..=2.0. Can return base64 MCP image blocks or save inside export_dir.",
            "inputSchema": {
                "type": "object",
                "required": ["node_id"],
                "properties": {
                    "node_id": { "type": "string" },
                    "scale": { "type": "number", "default": 1.0, "minimum": 0.25, "maximum": 2.0 },
                    "background": { "type": "string", "default": "#141414" },
                    "out_path": { "type": "string" },
                    "return_base64": { "type": "boolean", "default": false }
                }
            }
        }
    ]);
    match tools {
        Value::Array(tools) => tools,
        _ => Vec::new(),
    }
}

fn truncate_to_budget(mut text: String, max_chars: usize) -> String {
    if text.len() <= max_chars {
        return text;
    }
    let mut cut = max_chars.saturating_sub(64);
    while !text.is_char_boundary(cut) {
        cut = cut.saturating_sub(1);
    }
    text.truncate(cut);
    text.push_str("\n... [truncated to token budget; narrow page/node/depth]");
    text
}

pub fn call_tool_content(state: &McpState, name: &str, args: &Value) -> Result<Value> {
    let edits = matches!(name, "ponte_propose_edits" | "ponte_apply_edits" | "ponte_undo_edits") || code::needs_design(name);
    // A file that cannot be read stops changes. Reading goes on with what was read before.
    let stale = match name {
        "ponte_get_design_system" => None,
        _ => match state.sync() {
            Ok(()) => None,
            Err(e) if edits => return Err(e),
            Err(e) => Some(e),
        },
    };
    let mut content = tool_content(state, name, args)?;
    if let (Some(e), Some(items)) = (stale, content.as_array_mut()) {
        let warning = format!("warning: the .ponte file cannot be read, so this may be out of date: {e}");
        items.push(json!({ "type": "text", "text": warning }));
    }
    Ok(content)
}

/// How long a render waits for videos before it shows stand-ins for them.
const VIDEO_WAIT: Duration = Duration::from_secs(10);

/// Draw a layer. The videos of the design are read in the background, and nothing is locked while
/// ffmpeg works on them, so the design can be read and edited meanwhile. Also whether ffmpeg is missing.
fn render_image(state: &McpState, guid: Guid, scale: f32, bg: ponte_core::Color) -> Result<(Vec<u8>, ponte_render::RenderStats, bool)> {
    let lock_images = || state.image_cache.lock().map_err(|_| PonteError::Internal("Image cache lock poisoned".into()));
    let lock_archive = || {
        let locked = state.archive.as_ref().map(|a| a.lock());
        locked.transpose().map_err(|_| PonteError::Internal("Archive lock poisoned".into()))
    };
    let has_videos = lock_archive()?.is_some_and(|archive| !archive.videos.is_empty());
    let deadline = Instant::now() + VIDEO_WAIT;
    let mut images_decoded = 0;
    loop {
        {
            let doc = state.doc()?;
            let mut cache = lock_images()?;
            let mut glyph_cache = state
                .glyph_cache
                .lock()
                .map_err(|_| PonteError::Internal("Glyph cache lock poisoned".into()))?;
            let mut archive = lock_archive()?;
            cache.set_videos_in_background(has_videos);
            cache.new_frames();
            let (png, mut stats) = ponte_render::render_node_to_png(
                &doc,
                archive.as_deref_mut(),
                &mut cache,
                &mut glyph_cache,
                guid,
                scale,
                bg,
            )?;
            images_decoded += stats.images_decoded;
            let is_waiting = cache.is_reading_videos() || cache.is_drawing_shaders() || cache.shaders_lack_a_place();
            if !has_videos || !is_waiting || Instant::now() >= deadline {
                stats.images_decoded = images_decoded;
                return Ok((png, stats, cache.needs_ffmpeg()));
            }
        }
        loop {
            std::thread::sleep(Duration::from_millis(20));
            let mut cache = lock_images()?;
            let has_new = cache.new_frames();
            let is_busy = cache.is_reading_videos() || cache.is_drawing_shaders();
            if has_new || !is_busy || Instant::now() >= deadline {
                break;
            }
        }
    }
}

fn tool_content(state: &McpState, name: &str, args: &Value) -> Result<Value> {
    if name == "ponte_render_image" {
        let guid: Guid = args
            .get("node_id")
            .and_then(Value::as_str)
            .ok_or_else(|| PonteError::InvalidArgument("Missing 'node_id'".into()))?
            .parse()?;
        let scale = match args.get("scale") {
            None | Some(Value::Null) => 1.0f32,
            Some(v) => {
                let s = v.as_f64().ok_or_else(|| {
                    PonteError::InvalidArgument("'scale' must be a number".into())
                })?;
                if !s.is_finite() || s <= 0.0 {
                    return Err(PonteError::InvalidArgument(
                        "'scale' must be a finite positive number".into(),
                    ));
                }
                s.clamp(0.25, 2.0) as f32
            }
        };
        let bg = match args.get("background") {
            None | Some(Value::Null) => ponte_core::Color::new(0.08, 0.08, 0.08, 1.0),
            Some(v) => {
                let bg_hex = v.as_str().ok_or_else(|| {
                    PonteError::InvalidArgument("'background' must be a color string".into())
                })?;
                parse_color(bg_hex).ok_or_else(|| PonteError::InvalidColor(bg_hex.to_string()))?
            }
        };
        let out_path = args.get("out_path").and_then(Value::as_str);
        let return_base64 = args
            .get("return_base64")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let target = if return_base64 {
            None
        } else {
            Some(resolve_safe_export_path(
                &state.export_dir,
                Path::new(&state.doc()?.path),
                |out, inputs| check_png_output(out, inputs),
                out_path,
                &format!("ponte-render-{}-{}.png", guid.session_id, guid.local_id),
            )?)
        };

        let (png, stats, needs_ffmpeg) = render_image(state, guid, scale, bg)?;
        let video_hint = match stats.video_stand_ins {
            0 => None,
            _ if needs_ffmpeg => Some("ffmpeg was not found: install it, or name it in PONTE_FFMPEG"),
            _ => Some("these videos could not be read in time, or at all"),
        };

        if return_base64 {
            let b64 = encode_base64(&png);
            let meta = json!({
                "width": stats.width,
                "height": stats.height,
                "bytes": png.len(),
                "draw_ms": stats.draw_ms,
                "nodes_drawn": stats.nodes_drawn,
                "images_decoded": stats.images_decoded,
                "nodes_skipped_depth": stats.nodes_skipped_depth,
                "missing_symbols": stats.missing_symbols,
                "paint_failures": stats.paint_failures,
                "glyph_failures": stats.glyph_failures,
                "dropped_vectors": stats.dropped_vectors,
                "video_stand_ins": stats.video_stand_ins,
                "not_drawn": stats.not_drawn,
                "shader_problem": stats.shader_problem,
                "video_hint": video_hint
            });
            return Ok(json!([
                { "type": "image", "data": b64, "mimeType": "image/png" },
                { "type": "text", "text": meta.to_string() }
            ]));
        }

        let target = target.expect("target resolved when !return_base64");
        fs::write(&target, &png)?;
        let meta = json!({
            "path": target.display().to_string(),
            "width": stats.width,
            "height": stats.height,
            "bytes": png.len(),
            "draw_ms": stats.draw_ms,
            "nodes_drawn": stats.nodes_drawn,
            "images_decoded": stats.images_decoded,
            "nodes_skipped_depth": stats.nodes_skipped_depth,
            "missing_symbols": stats.missing_symbols,
            "paint_failures": stats.paint_failures,
            "glyph_failures": stats.glyph_failures,
            "dropped_vectors": stats.dropped_vectors,
            "video_stand_ins": stats.video_stand_ins,
            "not_drawn": stats.not_drawn,
            "shader_problem": stats.shader_problem,
            "video_hint": video_hint
        });
        return Ok(json!([{ "type": "text", "text": meta.to_string() }]));
    }

    let text = call_tool(state, name, args)?;
    Ok(json!([{ "type": "text", "text": text }]))
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn call_tool(state: &McpState, name: &str, args: &Value) -> Result<String> {
    call_tool_inner(state, name, args, false)
}

/// Internal entry point for CLI commands that need full, untruncated JSON specs.
/// Never reachable from MCP JSON-RPC client arguments.
pub fn call_tool_unbounded(state: &McpState, name: &str, args: &Value) -> Result<String> {
    call_tool_inner(state, name, args, true)
}

/// The tools that need the design for themselves. `None` for the others.
fn call_edit_tool(state: &McpState, name: &str, args: &Value) -> Option<Result<String>> {
    let text = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| PonteError::InvalidArgument(format!("Missing '{key}'")))
    };
    if matches!(name, "ponte_propose_edits" | "ponte_apply_edits" | "ponte_undo_edits")
        && let Err(e) = state.check_design()
    {
        return Some(Err(e));
    }
    let result = match name {
        "ponte_propose_edits" => parse_edits(args.get("edits").unwrap_or(&Value::Null))
            .and_then(|edits| Ok((edits, text("reason")?)))
            .and_then(|(edits, reason)| {
                state.edit(|session, doc| session.propose(doc, &state.ds, edits, reason, &mut text_fit))
            })
            .and_then(|review| Ok(serde_json::to_string(&review)?)),
        "ponte_apply_edits" => text("proposal_id")
            .and_then(|id| state.edit(|session, doc| session.apply(doc, id)))
            .and_then(|applied| Ok(serde_json::to_string(&applied)?)),
        "ponte_undo_edits" => state
            .edit(|session, doc| session.undo(doc, args.get("proposal_id").and_then(Value::as_str)))
            .and_then(|undone| Ok(serde_json::to_string(&undone)?)),
        _ => return None,
    };
    Some(result)
}

fn call_tool_inner(
    state: &McpState,
    name: &str,
    args: &Value,
    allow_unbounded: bool,
) -> Result<String> {
    if let Some(result) = call_edit_tool(state, name, args) {
        return result;
    }
    if code::is_code_tool(name) {
        if code::needs_design(name) {
            state.check_design()?;
        }
        return Ok(serde_json::to_string_pretty(&state.code_tool(name, args)?)?);
    }
    let doc = state.doc()?;
    let doc: &FigDocument = &doc;
    match name {
        "ponte_get_design_system" => Ok(state.manifest().to_string()),
        "ponte_workspace_overview" => {
            let (by_key, by_pid, by_pg, other) = state.libs.summarize_matches(doc);
            let ds_stats = state.ds.stats();
            let pages: Vec<&str> = doc
                .visible_pages()
                .into_iter()
                .map(|p| p.name.as_str())
                .collect();
            let payload = json!({
                "file": doc.meta.file_name.as_deref().unwrap_or(&doc.path),
                "kiwi_version": doc.version,
                "nodes": doc.layer_count(),
                "pages": pages,
                "symbols": doc.symbols_count,
                "state_groups": doc.state_groups_count,
                "styles": doc.styles_count,
                "variable_sets": doc.variables.sets.len(),
                "variables": doc.variables.by_guid.len(),
                "instances": {
                    "total": doc.instances_count,
                    "resolved_locally": doc.instances_resolved_locally,
                    "via_internal_canvas": doc.instances_via_internal_canvas,
                    "matched_libraries": {
                        "libraries": state.libs.libraries,
                        "by_component_key": by_key,
                        "by_publish_id": by_pid + by_pg,
                        "other": other
                    }
                },
                "media": doc.media_stats,
                "load_timings_ms": doc.load_timings,
                "can_edit": state.can_edit(),
                "can_write_code": state.can_write_code(),
                "design_system": {
                    "sources": state.ds.sources,
                    "platform": state.ds.platform,
                    "stats": ds_stats
                }
            });
            Ok(serde_json::to_string_pretty(&payload)?)
        }
        "ponte_get_outline" => {
            let page = args.get("page").and_then(Value::as_str);
            let node_id = args
                .get("node_id")
                .and_then(Value::as_str)
                .map(|s| s.parse::<Guid>())
                .transpose()?;
            let depth = args.get("depth").and_then(Value::as_u64).unwrap_or(2) as usize;
            let limit = clamp_limit(args.get("limit").and_then(Value::as_u64), 60);
            let items = doc.outline(node_id, page, depth, limit)?;
            let mut out = String::new();
            for item in &items {
                format_outline_item(item, 0, &mut out);
            }
            Ok(truncate_to_budget(out, OUTLINE_CHAR_BUDGET))
        }
        "ponte_find_nodes" => {
            let query = args.get("query").and_then(Value::as_str);
            let node_type = args.get("node_type").and_then(Value::as_str);
            let comp_filter = args
                .get("component")
                .and_then(Value::as_str)
                .map(|s| s.to_ascii_lowercase());
            let page = args.get("page").and_then(Value::as_str);
            let limit = clamp_limit(args.get("limit").and_then(Value::as_u64), 25);

            let mut hits = Vec::new();
            let raw_hits = doc.find_nodes(
                query,
                node_type.or(comp_filter.as_ref().map(|_| "INSTANCE")),
                page,
                limit.saturating_mul(4),
            );
            for n in raw_hits {
                let comp = if n.node_type == "INSTANCE" {
                    state.libs.resolve_instance(doc, &n.guid)
                } else {
                    None
                };
                if let Some(ref cf) = comp_filter {
                    let cs = comp
                        .as_ref()
                        .and_then(|c| c.component_set_name.as_deref())
                        .unwrap_or("");
                    let sn = comp
                        .as_ref()
                        .and_then(|c| c.symbol_name.as_deref())
                        .unwrap_or("");
                    if !cs.to_ascii_lowercase().contains(cf)
                        && !sn.to_ascii_lowercase().contains(cf)
                        && !n.name.to_ascii_lowercase().contains(cf)
                    {
                        continue;
                    }
                }
                hits.push(json!({
                    "guid": n.guid.to_string(),
                    "type": n.node_type,
                    "name": n.name,
                    "page": doc.page_of(&n.guid),
                    "size": format!("{:.0}x{:.0}", n.width, n.height),
                    "component": comp.and_then(|c| c.component_set_name.or(c.symbol_name)),
                }));
                if hits.len() >= limit {
                    break;
                }
            }
            Ok(serde_json::to_string_pretty(&hits)?)
        }
        "ponte_get_node_spec" => {
            let gid_str = args
                .get("node_id")
                .and_then(Value::as_str)
                .ok_or_else(|| PonteError::InvalidArgument("Missing 'node_id'".into()))?;
            let guid: Guid = gid_str.parse()?;
            let child_depth = args
                .get("include_children_depth")
                .and_then(Value::as_u64)
                .unwrap_or(1) as usize;
            let mode = args.get("mode").and_then(Value::as_str);

            let node = doc
                .get_node(&guid)
                .ok_or_else(|| PonteError::NodeNotFound(guid.to_string()))?;

            let resolved_inst = if node.node_type == "INSTANCE" {
                state.libs.resolve_instance(doc, &guid)
            } else {
                None
            };

            let mut candidate_names: Vec<&str> = Vec::new();
            if let Some(ref ri) = resolved_inst {
                if let Some(ref cs) = ri.component_set_name {
                    candidate_names.push(cs.as_str());
                }
                if let Some(ref sn) = ri.symbol_name {
                    candidate_names.push(sn.as_str());
                }
            }
            if matches!(node.node_type.as_str(), "INSTANCE" | "SYMBOL") {
                candidate_names.push(node.name.as_str());
            }
            let vprops = resolved_inst
                .as_ref()
                .map(|r| r.variant_props.clone())
                .unwrap_or_default();
            let comp_match = resolve_component_for_file(
                guid,
                doc.origin_file_key.as_deref(),
                &candidate_names,
                &vprops,
                &state.ds,
            );
            let snippets = generate_node_snippets(
                node,
                &|g| doc.get_node(g),
                comp_match.as_ref(),
                &state.ds,
            );

            let mut bound_vars = BTreeMap::new();
            for (field, vg) in &node.bound_variables {
                let vname = doc
                    .variables
                    .name_of(vg)
                    .unwrap_or("unknown")
                    .to_string();
                let resolved_val = doc.variables.resolve(vg, mode);
                bound_vars.insert(
                    field.clone(),
                    json!({ "name": vname, "value": resolved_val }),
                );
            }

            let children = doc
                .outline(Some(guid), None, child_depth, 20)?
                .into_iter()
                .next()
                .map(|o| o.children)
                .unwrap_or_default();

            let mut payload = json!({
                "guid": node.guid.to_string(),
                "name": node.name,
                "type": node.node_type,
                "page": doc.page_of(&guid),
                "bounds": node.abs_bounds,
                "size": { "width": node.width, "height": node.height },
                "opacity": node.opacity,
                "clips_content": node.clips_content,
                "corner_radii": node.corner_radii,
                "boolean_operation": node.boolean_operation,
                "auto_layout": node.auto_layout,
                "layout_child": node.layout_child,
                "fills": node.fills,
                "effects": node.effects,
                "text": node.text,
                "text_style": node.text_style,
                "bound_variables": bound_vars,
                "library_instance": resolved_inst,
                "code_component": comp_match,
                "snippets": snippets,
                "children": children,
            });
            if allow_unbounded {
                Ok(serde_json::to_string_pretty(&payload)?)
            } else {
                fit_node_spec_json(&mut payload, NODE_SPEC_CHAR_BUDGET)
            }
        }
        "ponte_measure" => {
            let from: Guid = args
                .get("from_id")
                .and_then(Value::as_str)
                .ok_or_else(|| PonteError::InvalidArgument("Missing 'from_id'".into()))?
                .parse()?;
            let to: Guid = args
                .get("to_id")
                .and_then(Value::as_str)
                .ok_or_else(|| PonteError::InvalidArgument("Missing 'to_id'".into()))?
                .parse()?;
            Ok(serde_json::to_string_pretty(&doc.measure(from, to)?)?)
        }
        "ponte_get_tokens" => {
            let source = match args.get("source") {
                None | Some(Value::Null) => "all",
                Some(v) => {
                    let s = v.as_str().ok_or_else(|| {
                        PonteError::InvalidArgument("'source' must be a string".into())
                    })?;
                    if !matches!(s, "all" | "figma" | "ds") {
                        return Err(PonteError::InvalidArgument(format!(
                            "Invalid 'source' '{s}': expected 'all', 'figma', or 'ds'"
                        )));
                    }
                    s
                }
            };
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .map(|s| s.to_ascii_lowercase());
            let limit = clamp_limit(args.get("limit").and_then(Value::as_u64), 40);

            if let Some(nearest) = args.get("nearest_value").and_then(Value::as_str) {
                let res = if let Some(c) = parse_color(nearest) {
                    json!(match_color(&state.ds, c))
                } else if let Some(px) =
                    parse_dimension_px(nearest, state.ds.platform.root_font_size)
                {
                    let cat = match args.get("category") {
                        None | Some(Value::Null) => TokenCategory::Spacing,
                        Some(v) => match v.as_str() {
                            Some("spacing") => TokenCategory::Spacing,
                            Some("radius") => TokenCategory::Radius,
                            Some("fontSize") => TokenCategory::FontSize,
                            Some("borderWidth") => TokenCategory::BorderWidth,
                            Some("size") => TokenCategory::Size,
                            other => {
                                return Err(PonteError::InvalidArgument(format!(
                                    "Invalid 'category' {other:?}: expected spacing, radius, fontSize, borderWidth, or size"
                                )));
                            }
                        },
                    };
                    json!(match_dimension(&state.ds, cat, px))
                } else {
                    return Err(PonteError::InvalidColor(nearest.to_string()));
                };
                return Ok(serde_json::to_string_pretty(&res)?);
            }

            let mut out = json!({});
            let mut truncated = false;
            if source == "all" || source == "figma" {
                let mut matching: Vec<_> = doc
                    .variables
                    .by_guid
                    .values()
                    .filter(|v| {
                        query
                            .as_ref()
                            .is_none_or(|q| v.name.to_ascii_lowercase().contains(q))
                    })
                    .collect();
                matching.sort_by_key(|v| (&v.collection, &v.name, v.guid.session_id, v.guid.local_id));
                truncated |= matching.len() > limit;
                out["figma_variables_total"] = json!(matching.len());
                let fig_vars: Vec<Value> = matching
                    .into_iter()
                    .take(limit)
                    .map(|v| {
                        json!({
                            "name": v.name,
                            "collection": v.collection,
                            "type": v.resolved_type,
                            "modes": v.values_by_mode.keys().collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                out["figma_variables"] = Value::Array(fig_vars);
            }
            if source == "all" || source == "ds" {
                let matching: Vec<_> = state
                    .ds
                    .tokens
                    .iter()
                    .filter(|t| {
                        query.as_ref().is_none_or(|q| {
                            t.path.to_ascii_lowercase().contains(q)
                                || t.value.to_ascii_lowercase().contains(q)
                        })
                    })
                    .collect();
                truncated |= matching.len() > limit;
                out["ds_tokens_total"] = json!(matching.len());
                let ds_toks: Vec<Value> = matching
                    .into_iter()
                    .take(limit)
                    .map(|t| {
                        json!({
                            "path": t.path,
                            "css_var": t.css_var,
                            "tailwind": t.tailwind_class,
                            "value": t.value,
                            "tier": t.tier,
                        })
                    })
                    .collect();
                out["ds_tokens"] = Value::Array(ds_toks);
            }
            out["truncated"] = json!(truncated);
            Ok(serde_json::to_string_pretty(&out)?)
        }
        "ponte_resolve_components" => {
            let page = args.get("page").and_then(Value::as_str);
            let root = args
                .get("node_id")
                .and_then(Value::as_str)
                .map(|s| s.parse::<Guid>())
                .transpose()?;
            let limit = clamp_limit(args.get("limit").and_then(Value::as_u64), 40);

            let mut summary: BTreeMap<String, (usize, Option<String>, Option<String>)> =
                BTreeMap::new();
            for n in &doc.nodes {
                if n.node_type != "INSTANCE" {
                    continue;
                }
                if let Some(p) = page
                    && !doc
                        .page_of(&n.guid)
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .contains(&p.to_ascii_lowercase())
                {
                    continue;
                }
                if let Some(rg) = root
                    && !is_in_subtree(doc, n.guid, rg)
                {
                    continue;
                }
                if let Some(ri) = state.libs.resolve_instance(doc, &n.guid) {
                    let key = ri
                        .component_set_name
                        .clone()
                        .or(ri.symbol_name.clone())
                        .unwrap_or_else(|| ri.instance_name.clone());
                    let entry = summary.entry(key.clone()).or_insert_with(|| {
                        let cands = [key.as_str(), ri.instance_name.as_str()];
                        let m = resolve_component_for_file(
                            n.guid,
                            doc.origin_file_key.as_deref(),
                            &cands,
                            &ri.variant_props,
                            &state.ds,
                        );
                        (
                            0,
                            ri.library_name.clone(),
                            m.map(|cm| format!("{} ({:.2})", cm.component_name, cm.confidence)),
                        )
                    });
                    entry.0 += 1;
                }
            }
            let mut rows: Vec<_> = summary
                .into_iter()
                .map(|(name, (count, lib, code))| {
                    json!({ "figma_component": name, "count": count, "library": lib, "code_match": code })
                })
                .collect();
            rows.sort_by(|a, b| {
                b["count"]
                    .as_u64()
                    .unwrap_or(0)
                    .cmp(&a["count"].as_u64().unwrap_or(0))
            });
            rows.truncate(limit);
            Ok(serde_json::to_string_pretty(&rows)?)
        }
        "ponte_export_asset" => {
            let guid: Guid = args
                .get("node_id")
                .and_then(Value::as_str)
                .ok_or_else(|| PonteError::InvalidArgument("Missing 'node_id'".into()))?
                .parse()?;
            let fmt = args
                .get("format")
                .and_then(Value::as_str)
                .unwrap_or("svg");
            let out_path = args.get("out_path").and_then(Value::as_str);

            match fmt {
                "svg" => {
                    let svg = export_svg(doc, &guid)?;
                    if out_path.is_some() {
                        let target = resolve_safe_export_path(
                            &state.export_dir,
                            Path::new(&doc.path),
                            |out, inputs| check_svg_output(out, inputs),
                            out_path,
                            &format!("ponte-{}-{}.svg", guid.session_id, guid.local_id),
                        )?;
                        fs::write(&target, &svg)?;
                        Ok(json!({
                            "saved": target.display().to_string(),
                            "bytes": svg.len(),
                            "format": "svg"
                        })
                        .to_string())
                    } else {
                        Ok(svg)
                    }
                }
                "image" => {
                    let node = doc
                        .get_node(&guid)
                        .ok_or_else(|| PonteError::NodeNotFound(guid.to_string()))?;
                    let hash = node
                        .fills
                        .iter()
                        .find_map(|p| match p {
                            Paint::Image { hash: Some(h), .. } => Some(h.clone()),
                            _ => None,
                        })
                        .ok_or_else(|| {
                            PonteError::AssetNotFound(format!("Node {guid} has no image fill"))
                        })?;
                    let archive_mtx = state.archive.as_ref().ok_or_else(|| {
                        PonteError::AssetNotFound("No archive handle attached for media export".into())
                    })?;
                    let (entry_path, bytes) = archive_mtx
                        .lock()
                        .map_err(|_| PonteError::Internal("Archive lock poisoned".into()))?
                        .extract_media(&hash)?;
                    let target = resolve_safe_export_path(
                        &state.export_dir,
                        Path::new(&doc.path),
                        |out, inputs| check_media_output(out, inputs),
                        out_path,
                        &format!("ponte-{hash}.bin"),
                    )?;
                    fs::write(&target, &bytes)?;
                    Ok(json!({
                        "entry": entry_path,
                        "saved": target.display().to_string(),
                        "bytes": bytes.len()
                    })
                    .to_string())
                }
                other => Err(PonteError::InvalidArgument(format!(
                    "Unsupported format '{other}'; expected 'svg' or 'image'"
                ))),
            }
        }
        "ponte_get_design_diff" => {
            if let (Some(fa), Some(fb)) = (
                args.get("from_file").and_then(Value::as_str),
                args.get("to_file").and_then(Value::as_str),
            ) {
                let da = open_for_diff(&state.allowed_diff_dirs, fa)?;
                let db = open_for_diff(&state.allowed_diff_dirs, fb)?;
                Ok(serde_json::to_string_pretty(&diff_documents(&da, &db, 60))?)
            } else if let (Some(na), Some(nb)) = (
                args.get("from_node_id").and_then(Value::as_str),
                args.get("to_node_id").and_then(Value::as_str),
            ) {
                let ga: Guid = na.parse()?;
                let gb: Guid = nb.parse()?;
                Ok(serde_json::to_string_pretty(&diff_subtrees(
                    doc, ga, gb,
                )?)?)
            } else {
                Err(PonteError::InvalidArgument(
                    "Provide either (from_file, to_file) or (from_node_id, to_node_id)".into(),
                ))
            }
        }
        other => Err(PonteError::McpProtocol(format!("Unknown tool '{other}'"))),
    }
}

fn format_outline_item(item: &ponte_fig::OutlineItem, indent: usize, out: &mut String) {
    use std::fmt::Write;
    for _ in 0..indent {
        out.push_str("  ");
    }
    let comp = item
        .component_label
        .as_deref()
        .map(|c| format!(" <{c}>"))
        .unwrap_or_default();
    let txt = item
        .text_preview
        .as_deref()
        .map(|t| format!(" \"{t}\""))
        .unwrap_or_default();
    let _ = writeln!(
        out,
        "{} [{}] {} ({:.0}x{:.0}, {} children){comp}{txt}",
        item.guid, item.node_type, item.name, item.width, item.height, item.child_count
    );
    for child in &item.children {
        format_outline_item(child, indent + 1, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_path_is_confined_to_export_dir() {
        let dir = std::env::temp_dir().join(format!(
            "ponte-mcp-export-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let ok = resolve_safe_export_path(&dir, Path::new("open.fig"), |out, inputs| check_png_output(out, inputs), Some("out.png"), "default.png").unwrap();
        assert!(ok.ends_with("out.png"));
        assert!(ok.starts_with(dir.canonicalize().unwrap()));

        assert!(resolve_safe_export_path(&dir, Path::new("open.fig"), |out, inputs| check_png_output(out, inputs), Some("../escape.png"), "default.png").is_err());
        assert!(resolve_safe_export_path(&dir, Path::new("open.fig"), |out, inputs| check_png_output(out, inputs), Some("/etc/passwd"), "default.png").is_err());

        fs::write(dir.join("App.tsx"), "export {}").unwrap();
        let checks: [Check; 3] = [|a, b| check_png_output(a, b), |a, b| check_svg_output(a, b), |a, b| check_media_output(a, b)];
        for check in checks {
            assert!(resolve_safe_export_path(&dir, Path::new("open.fig"), check, Some("App.tsx"), "x.png").is_err());
        }
        for name in ["other.fig", "work.PONTE"] {
            let path = Path::new("open.fig");
            assert!(resolve_safe_export_path(&dir, path, |out, inputs| check_png_output(out, inputs), Some(name), "default.png").is_err());
        }
        // The open design is protected whatever its name is.
        let design = dir.join("design.bin");
        fs::write(&design, b"design").unwrap();
        fs::hard_link(&design, dir.join("other.png")).unwrap();
        for name in ["design.bin", "other.png"] {
            assert!(resolve_safe_export_path(&dir, &design, |out, inputs| check_png_output(out, inputs), Some(name), "x.png").is_err());
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn diff_path_is_confined_and_requires_fig_extension() {
        assert!(resolve_safe_diff_path(&[], Path::new("/etc/passwd")).is_err());
        let root = std::env::temp_dir().canonicalize().unwrap();
        assert!(resolve_safe_diff_path(&[root], Path::new("/etc/passwd")).is_err());
    }

    #[test]
    fn fit_node_spec_json_remains_valid_json_when_truncated() {
        let children: Vec<Value> = (0..50)
            .map(|i| json!({ "guid": format!("1:{i}"), "name": format!("Child number {i}") }))
            .collect();
        let fills: Vec<Value> = (0..50)
            .map(|i| json!({ "type": "SOLID", "color": format!("#{:06x}", i) }))
            .collect();
        let mut bound = serde_json::Map::new();
        for i in 0..50 {
            bound.insert(format!("prop_{i}"), json!(format!("var_{i}")));
        }
        let mut payload = json!({
            "guid": "1:2",
            "name": "Big Node",
            "children": children,
            "fills": fills,
            "bound_variables": bound,
        });

        let out = fit_node_spec_json(&mut payload, 400).unwrap();
        let parsed: Value = serde_json::from_str(&out).expect("truncated output must be valid JSON");
        assert_eq!(parsed["truncated"], true);
    }

    #[test]
    fn fit_node_spec_json_truncates_huge_name_and_text_fields() {
        let mut payload = json!({
            "guid": "1:2",
            "name": "A".repeat(30_000),
            "text": "B".repeat(30_000),
            "children": [],
            "fills": [],
            "effects": [],
        });
        let out = fit_node_spec_json(&mut payload, NODE_SPEC_CHAR_BUDGET).unwrap();
        assert!(
            out.len() <= NODE_SPEC_CHAR_BUDGET,
            "expected <= {NODE_SPEC_CHAR_BUDGET}, got {}",
            out.len()
        );
        let parsed: Value = serde_json::from_str(&out).expect("valid JSON");
        assert_eq!(parsed["truncated"], true);
        assert_eq!(parsed["name_truncated"], true);
    }
}
