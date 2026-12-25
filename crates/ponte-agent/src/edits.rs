use ponte_code::parse_color;
use ponte_core::{printable, Color, Edit, Paint, PonteError, Result, StrokeSettings, TextSettings};
use serde_json::{json, Value};

use crate::session::MAX_EDITS;

const MAX_TEXT_BYTES: usize = 64 * 1024;
const MAX_FILLS: usize = 64;
/// Of a layer or font.
const MAX_NAME_BYTES: usize = 1024;

/// Read a list of edits. Besides the fields of [`Edit`], `fills` accepts a `color` such as
/// `#1e1e1e` or a `shader` in WGSL in place of a list of paints, the `stroke` of a `stroke` a `color`,
/// and `corner_radius` one `radius` for all corners.
pub fn parse_edits(value: &Value) -> Result<Vec<Edit>> {
    let items = value.as_array().ok_or_else(|| {
        PonteError::InvalidArgument("'edits' must be a list of edits".into())
    })?;
    if items.is_empty() {
        return Err(PonteError::InvalidArgument("'edits' is empty".into()));
    }
    if items.len() > MAX_EDITS {
        return Err(PonteError::LimitExceeded(format!("at most {MAX_EDITS} edits in one proposal")));
    }
    items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            parse_edit(item).map_err(|e| {
                let why = match e {
                    PonteError::Json(e) => e.to_string(),
                    e => e.to_string(),
                };
                // It repeats names from the edit, which could look like lines of Ponte.
                PonteError::InvalidArgument(format!("edit {i}: {}", printable(&why)))
            })
        })
        .collect()
}

fn parse_edit(item: &Value) -> Result<Edit> {
    let mut item = item.clone();
    if let Some(fields) = item.as_object_mut() {
        match fields.get("op").and_then(Value::as_str) {
            Some("fills") if !fields.contains_key("fills") => {
                if let Some(color) = fields.remove("color") {
                    fields.insert("fills".into(), serde_json::to_value([solid(&color)?])?);
                } else if let Some(source) = fields.remove("shader") {
                    let shader = json!({ "kind": "shader", "source": source, "opacity": 1.0, "visible": true });
                    fields.insert("fills".into(), json!([shader]));
                }
            }
            Some("corner_radius") if !fields.contains_key("radii") => {
                if let Some(r) = fields.remove("radius") {
                    let radii = json!({ "top_left": r, "top_right": r, "bottom_right": r, "bottom_left": r });
                    fields.insert("radii".into(), radii);
                }
            }
            Some("stroke") => {
                if let Some(stroke) = fields.get_mut("stroke").and_then(Value::as_object_mut)
                    && !stroke.contains_key("paints")
                    && let Some(color) = stroke.remove("color")
                {
                    stroke.insert("paints".into(), serde_json::to_value([solid(&color)?])?);
                }
            }
            _ => {}
        }
    }
    let edit: Edit = serde_json::from_value(item)?;
    match &edit {
        edit if edit.is_structural() => Err(PonteError::Unsupported(
            "creating, duplicating, deleting and grouping layers, and moving them to another parent".into(),
        )),
        Edit::Text { text, .. } if text.len() > MAX_TEXT_BYTES => Err(PonteError::LimitExceeded(format!(
            "a text has at most {MAX_TEXT_BYTES} bytes"
        ))),
        Edit::Fills { fills: paints, .. } | Edit::Stroke { stroke: StrokeSettings { paints: Some(paints), .. }, .. } => {
            if paints.len() > MAX_FILLS {
                return Err(PonteError::LimitExceeded(format!("a layer has at most {MAX_FILLS} fills or strokes")));
            }
            for paint in paints {
                if let Paint::Shader { source, .. } = paint {
                    ponte_shader::check(source)?;
                }
            }
            Ok(edit)
        }
        Edit::Name { name, .. } | Edit::TextStyle { style: TextSettings { font_family: Some(name), .. }, .. }
            if name.len() > MAX_NAME_BYTES =>
        {
            Err(PonteError::LimitExceeded(format!("a name has at most {MAX_NAME_BYTES} bytes")))
        }
        _ => Ok(edit),
    }
}

/// Figma keeps transparency in the paint, not in its color.
fn solid(color: &Value) -> Result<Paint> {
    let text = color.as_str().unwrap_or_default();
    let c = parse_color(text).ok_or_else(|| PonteError::InvalidColor(color.to_string()))?;
    Ok(Paint::Solid {
        color: Color::new(c.r, c.g, c.b, 1.0),
        opacity: c.a,
        visible: true,
        blend_mode: None,
        variable_ref: None,
    })
}
