use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{BooleanOperation, PonteError, Result};

/// Figma node identifier (`sessionID:localID`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "GuidJson")]
pub struct Guid {
    pub session_id: u32,
    pub local_id: u32,
}

/// JSON input may name a node by its parts or as `"1:2"`, the way every command prints it.
#[derive(Deserialize)]
#[serde(untagged)]
enum GuidJson {
    Text(String),
    Parts { session_id: u32, local_id: u32 },
}

impl TryFrom<GuidJson> for Guid {
    type Error = PonteError;

    fn try_from(v: GuidJson) -> Result<Self> {
        match v {
            GuidJson::Text(s) => s.parse(),
            GuidJson::Parts { session_id, local_id } => Ok(Self { session_id, local_id }),
        }
    }
}

/// For `#[serde(serialize_with)]`: writes a GUID as `"1:2"`.
pub fn guid_as_text<S: serde::Serializer>(
    guid: &Guid,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.collect_str(guid)
}

impl Guid {
    pub const fn new(session_id: u32, local_id: u32) -> Self {
        Self { session_id, local_id }
    }
}

impl fmt::Display for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.session_id, self.local_id)
    }
}

impl FromStr for Guid {
    type Err = PonteError;

    fn from_str(s: &str) -> Result<Self> {
        let trimmed = s.trim();
        let (a, b) = trimmed
            .split_once(':')
            .or_else(|| trimmed.split_once('-'))
            .ok_or_else(|| PonteError::InvalidGuid(trimmed.to_string()))?;
        if a.is_empty()
            || b.is_empty()
            || !a.bytes().all(|c| c.is_ascii_digit())
            || !b.bytes().all(|c| c.is_ascii_digit())
        {
            return Err(PonteError::InvalidGuid(trimmed.to_string()));
        }
        let session_id = a
            .parse::<u32>()
            .map_err(|_| PonteError::InvalidGuid(trimmed.to_string()))?;
        let local_id = b
            .parse::<u32>()
            .map_err(|_| PonteError::InvalidGuid(trimmed.to_string()))?;
        Ok(Self { session_id, local_id })
    }
}

/// Normalized RGBA color with channels in `[0.0, 1.0]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_hex(hex: &str) -> Result<Self> {
        let s = hex.trim().trim_start_matches('#');
        if !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(PonteError::InvalidColor(hex.to_string()));
        }
        let parse_u8 = |slice: &str| -> Result<f32> {
            let v = u8::from_str_radix(slice, 16)
                .map_err(|_| PonteError::InvalidColor(hex.to_string()))?;
            Ok(f32::from(v) / 255.0)
        };
        match s.len() {
            3 => {
                let r = u8::from_str_radix(&s[0..1], 16)
                    .map_err(|_| PonteError::InvalidColor(hex.to_string()))?;
                let g = u8::from_str_radix(&s[1..2], 16)
                    .map_err(|_| PonteError::InvalidColor(hex.to_string()))?;
                let b = u8::from_str_radix(&s[2..3], 16)
                    .map_err(|_| PonteError::InvalidColor(hex.to_string()))?;
                Ok(Self::new(
                    f32::from(r * 17) / 255.0,
                    f32::from(g * 17) / 255.0,
                    f32::from(b * 17) / 255.0,
                    1.0,
                ))
            }
            6 => Ok(Self::new(
                parse_u8(&s[0..2])?,
                parse_u8(&s[2..4])?,
                parse_u8(&s[4..6])?,
                1.0,
            )),
            8 => Ok(Self::new(
                parse_u8(&s[0..2])?,
                parse_u8(&s[2..4])?,
                parse_u8(&s[4..6])?,
                parse_u8(&s[6..8])?,
            )),
            _ => Err(PonteError::InvalidColor(hex.to_string())),
        }
    }

    pub fn to_hex_rgba(self) -> String {
        let finite = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        let clamp = |v: f32| -> u8 { (finite(v) * 255.0).round() as u8 };
        let r = clamp(self.r);
        let g = clamp(self.g);
        let b = clamp(self.b);
        let a = clamp(self.a);
        if a == 255 {
            format!("#{r:02x}{g:02x}{b:02x}")
        } else {
            format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
        }
    }

    pub fn to_css_rgba(self) -> String {
        let finite = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        let clamp = |v: f32| -> u8 { (finite(v) * 255.0).round() as u8 };
        let r = clamp(self.r);
        let g = clamp(self.g);
        let b = clamp(self.b);
        let a = finite(self.a);
        if (a - 1.0).abs() < 0.002 {
            format!("#{r:02x}{g:02x}{b:02x}")
        } else {
            format!("rgba({r}, {g}, {b}, {a:.3})")
        }
    }

    pub fn with_opacity(self, opacity: f32) -> Self {
        Self::new(self.r, self.g, self.b, (self.a * opacity).clamp(0.0, 1.0))
    }
}

/// 2D axis-aligned rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { x, y, width, height }
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn center_x(self) -> f32 {
        self.x + self.width * 0.5
    }

    pub fn center_y(self) -> f32 {
        self.y + self.height * 0.5
    }

    /// The smallest rectangle around both.
    pub fn union(self, other: Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self::new(x, y, self.right().max(other.right()) - x, self.bottom().max(other.bottom()) - y)
    }
}

/// 2D affine matrix `[m00 m01 m02; m10 m11 m12]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Matrix2D {
    pub m00: f32,
    pub m01: f32,
    pub m02: f32,
    pub m10: f32,
    pub m11: f32,
    pub m12: f32,
}

impl Default for Matrix2D {
    fn default() -> Self {
        Self::identity()
    }
}

impl Matrix2D {
    pub const fn identity() -> Self {
        Self {
            m00: 1.0,
            m01: 0.0,
            m02: 0.0,
            m10: 0.0,
            m11: 1.0,
            m12: 0.0,
        }
    }

    pub fn multiply(self, other: Self) -> Self {
        Self {
            m00: self.m00 * other.m00 + self.m01 * other.m10,
            m01: self.m00 * other.m01 + self.m01 * other.m11,
            m02: self.m00 * other.m02 + self.m01 * other.m12 + self.m02,
            m10: self.m10 * other.m00 + self.m11 * other.m10,
            m11: self.m10 * other.m01 + self.m11 * other.m11,
            m12: self.m10 * other.m02 + self.m11 * other.m12 + self.m12,
        }
    }

    pub fn transform_point(self, x: f32, y: f32) -> (f32, f32) {
        (
            self.m00 * x + self.m01 * y + self.m02,
            self.m10 * x + self.m11 * y + self.m12,
        )
    }

    pub fn transform_rect(self, width: f32, height: f32) -> Rect {
        if !self.m00.is_finite()
            || !self.m01.is_finite()
            || !self.m02.is_finite()
            || !self.m10.is_finite()
            || !self.m11.is_finite()
            || !self.m12.is_finite()
            || !width.is_finite()
            || !height.is_finite()
        {
            return Rect::default();
        }
        let p0 = self.transform_point(0.0, 0.0);
        let p1 = self.transform_point(width, 0.0);
        let p2 = self.transform_point(0.0, height);
        let p3 = self.transform_point(width, height);
        let min_x = p0.0.min(p1.0).min(p2.0).min(p3.0);
        let max_x = p0.0.max(p1.0).max(p2.0).max(p3.0);
        let min_y = p0.1.min(p1.1).min(p2.1).min(p3.1);
        let max_y = p0.1.max(p1.1).max(p2.1).max(p3.1);
        let rw = max_x - min_x;
        let rh = max_y - min_y;
        if !min_x.is_finite() || !min_y.is_finite() || !rw.is_finite() || !rh.is_finite() {
            return Rect::default();
        }
        Rect::new(min_x, min_y, rw, rh)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorStop {
    pub color: Color,
    pub position: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Paint {
    Solid {
        color: Color,
        opacity: f32,
        visible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blend_mode: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        variable_ref: Option<Guid>,
    },
    GradientLinear {
        stops: Vec<ColorStop>,
        opacity: f32,
        visible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transform: Option<Matrix2D>,
    },
    GradientRadial {
        stops: Vec<ColorStop>,
        opacity: f32,
        visible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transform: Option<Matrix2D>,
    },
    GradientAngular {
        stops: Vec<ColorStop>,
        opacity: f32,
        visible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transform: Option<Matrix2D>,
    },
    Image {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hash: Option<String>,
        opacity: f32,
        visible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scale_mode: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transform: Option<Matrix2D>,
    },
    Video {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hash: Option<String>,
        opacity: f32,
        visible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scale_mode: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transform: Option<Matrix2D>,
    },
    /// Drawn by a function in WGSL: `fn fill(at: vec2f, size: vec2f) -> vec4f`. Both are in
    /// points, and the color has straight alpha. Figma has no such paint: only edits add it.
    Shader {
        source: String,
        opacity: f32,
        visible: bool,
    },
    Other {
        paint_type: String,
        visible: bool,
    },
}

/// The longest source of a [`Paint::Shader`].
pub const MAX_SHADER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Effect {
    DropShadow {
        color: Option<Color>,
        offset_x: f32,
        offset_y: f32,
        radius: f32,
        spread: f32,
        visible: bool,
    },
    InnerShadow {
        color: Option<Color>,
        offset_x: f32,
        offset_y: f32,
        radius: f32,
        spread: f32,
        visible: bool,
    },
    LayerBlur {
        radius: f32,
        visible: bool,
    },
    BackgroundBlur {
        radius: f32,
        visible: bool,
    },
    Other {
        effect_type: String,
        visible: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TextStyle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_height_px: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_height_unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letter_spacing: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letter_spacing_unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align_horizontal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align_vertical: Option<String>,
    /// `WIDTH_AND_HEIGHT`, `HEIGHT`, or `NONE` (`None` when the file does not say).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_resize: Option<String>,
    /// Text that does not fit ends in an ellipsis.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncate: bool,
    /// Most lines to show. Figma ignores it unless `truncate` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_lines: Option<u32>,
}

impl TextStyle {
    /// Lines that truncated text may have in a box of the given height.
    pub fn line_limit(&self, box_height: f32, line_height: f32) -> Option<usize> {
        if !self.truncate {
            return None;
        }
        if let Some(n) = self.max_lines.filter(|n| *n > 0) {
            return Some(n as usize);
        }
        // Without a number, a fixed box shows as many lines as fit. Others grow with their text.
        let fixed = !matches!(self.auto_resize.as_deref(), Some("WIDTH_AND_HEIGHT" | "HEIGHT"));
        (fixed && line_height > 0.0).then(|| ((box_height + 0.5) / line_height).max(1.0) as usize)
    }

    /// Resolve `line_height_px` into pixel units taking `line_height_unit` into account. `None`
    /// is Figma's "Auto": the height that the font itself asks for.
    pub fn resolved_line_height_px(&self) -> Option<f32> {
        let v = self.line_height_px?;
        if !v.is_finite() || v <= 0.0 {
            return None;
        }
        match self.line_height_unit.as_deref().map(|s| s.to_ascii_uppercase()).as_deref() {
            None | Some("PIXELS" | "PX") => Some(v),
            // How `.fig` files store "Auto". A line height typed in as 100% is `RAW` 1.
            Some("PERCENT") if v == 100.0 => None,
            Some("PERCENT" | "FONT_SIZE_%") => self
                .font_size
                .filter(|fs| fs.is_finite() && *fs > 0.0)
                .map(|fs| fs * v / 100.0),
            Some("RAW") => self
                .font_size
                .filter(|fs| fs.is_finite() && *fs > 0.0)
                .map(|fs| fs * v),
            Some("AUTO" | "INTRINSIC_%") => None,
            Some(_) => Some(v),
        }
    }

    /// Resolve `letter_spacing` into pixel units taking `letter_spacing_unit` into account.
    pub fn resolved_letter_spacing_px(&self) -> Option<f32> {
        let v = self.letter_spacing?;
        if !v.is_finite() {
            return None;
        }
        match self.letter_spacing_unit.as_deref().map(|s| s.to_ascii_uppercase()).as_deref() {
            Some("PERCENT") => self
                .font_size
                .filter(|fs| fs.is_finite() && *fs > 0.0)
                .map(|fs| fs * v / 100.0),
            _ => Some(v),
        }
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoLayoutDirection {
    #[default]
    Horizontal,
    Vertical,
    Grid,
}

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoLayout {
    pub direction: AutoLayoutDirection,
    pub spacing: f32,
    pub counter_spacing: f32,
    /// Padding order: `[top, right, bottom, left]`.
    pub padding: [f32; 4],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_align: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counter_align: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_sizing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counter_sizing: Option<String>,
    pub wrap: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counter_align_content: Option<String>,
    /// The container's own strokes take up space, like CSS `border-box` borders.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strokes_take_space: bool,
}

/// How a layer edge follows its parent when the parent is resized (outside auto-layout flow).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutConstraint {
    #[default]
    Min,
    Center,
    Max,
    Stretch,
    Scale,
}

/// Layout properties a node carries as a child of its parent.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutChild {
    /// Greater than zero when the node fills the parent's primary axis.
    #[serde(skip_serializing_if = "is_zero_f32")]
    pub grow: f32,
    /// `STRETCH` fills the parent's counter axis; `None` and `AUTO` follow the parent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align_self: Option<String>,
    /// Positioned by constraints instead of the auto-layout flow.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub absolute: bool,
    pub horizontal: LayoutConstraint,
    pub vertical: LayoutConstraint,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_height: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_height: Option<f32>,
}

impl LayoutChild {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}

/// `[top_left, top_right, bottom_right, bottom_left]`.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct CornerRadii {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

impl CornerRadii {
    pub const fn uniform(r: f32) -> Self {
        Self {
            top_left: r,
            top_right: r,
            bottom_right: r,
            bottom_left: r,
        }
    }

    pub fn is_zero(self) -> bool {
        self.top_left == 0.0
            && self.top_right == 0.0
            && self.bottom_right == 0.0
            && self.bottom_left == 0.0
    }

    pub fn uniform_value(self) -> Option<f32> {
        if (self.top_left - self.top_right).abs() < 0.01
            && (self.top_left - self.bottom_right).abs() < 0.01
            && (self.top_left - self.bottom_left).abs() < 0.01
        {
            Some(self.top_left)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LayoutMode {
    FigmaExact,
    CssNative,
}

/// Normalized geometry blob reference for vector export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeometryRef {
    pub blob_index: u32,
    pub winding_nonzero: bool,
}

/// Pre-shaped glyph outline reference decoded from Figma `derivedTextData.glyphs`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GlyphRun {
    pub blob_index: u32,
    pub x: f32,
    pub y: f32,
    pub font_size: f32,
    pub rotation: f32,
}

/// Binary vector network blob reference decoded from Figma `vectorData`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VectorNetworkRef {
    pub blob_index: u32,
    pub normalized_width: f32,
    pub normalized_height: f32,
}

/// Override or derived layout record inside an `INSTANCE` node keyed by `guid_path`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SymbolOverride {
    pub guid_path: Vec<Guid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform: Option<Matrix2D>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fills: Option<Vec<Paint>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strokes: Option<Vec<Paint>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overridden_symbol_id: Option<Guid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill_geometry: Option<Vec<GeometryRef>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke_geometry: Option<Vec<GeometryRef>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_glyphs: Option<Vec<GlyphRun>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub component_prop_assignments: Vec<ComponentPropAssignment>,
}

/// Layer field that a Figma Component Property controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentPropField {
    Visible,
    TextData,
    OverriddenSymbolId,
}

/// Binding from a layer field to a component property definition (`componentPropRefs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentPropRef {
    pub def_id: Guid,
    pub field: ComponentPropField,
}

/// Value assigned to a component property.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentPropVal {
    Bool(bool),
    Text(String),
    Guid(Guid),
}

/// Component property value set on an instance (`componentPropAssignments`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentPropAssignment {
    pub def_id: Guid,
    pub value: ComponentPropVal,
}

/// Compact normalized design node extracted from `.fig` or native documents.
/// What a mask layer lets through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskType {
    /// As much as the mask itself is opaque.
    #[default]
    Alpha,
    /// Everything inside the mask's outline.
    Outline,
    /// As much as the mask is bright.
    Luminance,
}

impl MaskType {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesignNode {
    pub guid: Guid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Guid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_position: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Guid>,
    pub node_type: String,
    pub name: String,
    pub visible: bool,
    pub opacity: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_mode: Option<String>,
    pub width: f32,
    pub height: f32,
    pub transform: Matrix2D,
    pub abs_bounds: Rect,
    pub clips_content: bool,
    pub is_mask: bool,
    #[serde(default, skip_serializing_if = "MaskType::is_default")]
    pub mask_type: MaskType,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fills: Vec<Paint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub strokes: Vec<Paint>,
    pub stroke_weight: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke_align: Option<String>,
    pub corner_radii: CornerRadii,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_layout: Option<AutoLayout>,
    #[serde(default, skip_serializing_if = "LayoutChild::is_default")]
    pub layout_child: LayoutChild,
    /// Figma stores groups as frames that always fit their children.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resize_to_fit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_style: Option<TextStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol_id: Option<Guid>,
    /// How much Figma's scale tool changed everything inside an instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overridden_symbol_id: Option<Guid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub override_key: Option<Guid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_library_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_id: Option<Guid>,
    pub is_state_group: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style_type: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub style_refs: BTreeMap<String, Guid>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bound_variables: BTreeMap<String, Guid>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub component_props: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fill_geometry: Vec<GeometryRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stroke_geometry: Vec<GeometryRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector_network: Option<VectorNetworkRef>,
    /// Only on a `BOOLEAN_OPERATION`, and only if it is a known one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boolean_operation: Option<BooleanOperation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derived_glyphs: Vec<GlyphRun>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbol_overrides: Vec<SymbolOverride>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derived_symbol_data: Vec<SymbolOverride>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub component_prop_refs: Vec<ComponentPropRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub component_prop_assignments: Vec<ComponentPropAssignment>,
    /// Default property values defined on a `SYMBOL` or `is_state_group` component set (`componentPropDefs`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub component_prop_defs: Vec<ComponentPropAssignment>,
    pub raw_overrides_count: usize,
    pub layout_mode: LayoutMode,
}

impl DesignNode {
    pub fn empty(guid: Guid, node_type: impl Into<String>) -> Self {
        Self {
            guid,
            parent: None,
            sort_position: None,
            children: Vec::new(),
            node_type: node_type.into(),
            name: String::new(),
            visible: true,
            opacity: 1.0,
            blend_mode: None,
            width: 0.0,
            height: 0.0,
            transform: Matrix2D::identity(),
            abs_bounds: Rect::default(),
            clips_content: false,
            is_mask: false,
            mask_type: MaskType::Alpha,
            fills: Vec::new(),
            strokes: Vec::new(),
            stroke_weight: 0.0,
            stroke_align: None,
            corner_radii: CornerRadii::default(),
            effects: Vec::new(),
            auto_layout: None,
            layout_child: LayoutChild::default(),
            resize_to_fit: false,
            text: None,
            text_style: None,
            symbol_id: None,
            instance_scale: None,
            overridden_symbol_id: None,
            override_key: None,
            component_key: None,
            source_library_key: None,
            publish_id: None,
            is_state_group: false,
            style_type: None,
            style_refs: BTreeMap::new(),
            bound_variables: BTreeMap::new(),
            component_props: BTreeMap::new(),
            fill_geometry: Vec::new(),
            stroke_geometry: Vec::new(),
            vector_network: None,
            boolean_operation: None,
            derived_glyphs: Vec::new(),
            symbol_overrides: Vec::new(),
            derived_symbol_data: Vec::new(),
            component_prop_refs: Vec::new(),
            component_prop_assignments: Vec::new(),
            component_prop_defs: Vec::new(),
            raw_overrides_count: 0,
            layout_mode: LayoutMode::FigmaExact,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenTier {
    Core,
    Semantic,
    Component,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TokenCategory {
    Color,
    Spacing,
    Size,
    Radius,
    BorderWidth,
    FontSize,
    FontWeight,
    FontFamily,
    LineHeight,
    LetterSpacing,
    Duration,
    Opacity,
    ZIndex,
    Gradient,
    Shadow,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesignToken {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub css_var: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailwind_class: Option<String>,
    pub tier: TokenTier,
    pub category: TokenCategory,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CssBaseline {
    Legacy,
    #[default]
    Modern,
}

/// What the project's Tailwind generates.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailwindRules {
    /// Whether classes such as `w-[13px]` work: Tailwind 3 and later, or 2 in JIT mode.
    pub arbitrary_values: bool,
    /// Sections of the theme that the project replaces, so Tailwind's own steps do not exist.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub replaced: BTreeSet<String>,
    /// The lowest major version in use. `None` if it cannot be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub configs: Vec<TailwindConfig>,
    /// The packages that ask for Tailwind.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<TailwindPackage>,
    /// Stylesheets with `@config`, without which Tailwind 4 reads no configuration, and the path that
    /// they name, without its ending. It is empty if it cannot be read, or if the stylesheet gives the
    /// classes another prefix.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub css_configs: Vec<(String, String)>,
    /// What stylesheets import of Tailwind and of other files in the repository, with the path of the
    /// stylesheet. A path starts with `./` and is seen from the root, others are names of packages or
    /// of something that the build puts in their place.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub css_imports: Vec<(String, String)>,
    /// The variables in `@theme`, such as `--color-ink` or `--color-*`.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub theme_names: BTreeSet<String>,
    /// Dark mode is on in an element with the class `dark`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_dark_class: bool,
}

/// A `package.json` that asks for Tailwind.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailwindPackage {
    /// Relative to the repository, with `/`.
    pub folder: String,
    pub version: Option<u32>,
}

/// One `tailwind.config.js` of a repository.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailwindConfig {
    /// Relative to the repository, with `/`.
    pub path: String,
    pub version: Option<u32>,
    pub is_jit: bool,
    /// Other configurations that it takes everything from, as paths without an extension.
    pub based_on: Vec<String>,
    /// Sections and steps such as `colors` or `colors.gray` that Tailwind's own theme no longer
    /// decides.
    pub replaced: BTreeSet<String>,
    /// It is built on something that cannot be read, such as a preset of a package.
    pub is_unclear: bool,
    /// Its classes have other names, such as with a prefix, or other effects.
    pub is_unusual: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlatformRules {
    pub css_baseline: CssBaseline,
    pub root_font_size: f32,
    /// The project sets the size of a rem in a way that cannot be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub root_is_unclear: bool,
    pub dimension_unit: String,
    /// Breakpoint scaling pairs `(min_width_px, root_font_size_px)`.
    pub root_scale: Vec<(u32, f32)>,
    pub modes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture_backdrop: Option<String>,
    /// `None` when no Tailwind configuration was found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailwind: Option<TailwindRules>,
}

impl Default for PlatformRules {
    fn default() -> Self {
        Self {
            css_baseline: CssBaseline::Modern,
            root_font_size: 16.0,
            root_is_unclear: false,
            dimension_unit: "px".to_string(),
            root_scale: Vec::new(),
            modes: vec!["default".to_string()],
            picture_backdrop: None,
            tailwind: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentProp {
    pub name: String,
    pub prop_type: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_values: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryRef {
    pub name: String,
    pub title: String,
    pub file: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub figma_node_ids: Vec<Guid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub figma_file_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AntiPattern {
    pub wrong: String,
    pub right: String,
    pub why: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeComponent {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub styles: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub when_to_use: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub when_not_to_use: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub props: Vec<ComponentProp>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stories: Vec<StoryRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anti_patterns: Vec<AntiPattern>,
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TokenMatchVerdict {
    ExactSemantic,
    NearDrift,
    CoreOnly,
    Untracked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenMatch {
    pub observed: String,
    pub verdict: TokenMatchVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub css_var: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailwind_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentMatch {
    pub component_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub confidence: f32,
    pub match_reason: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suggested_props: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stories: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anti_patterns: Vec<AntiPattern>,
}

// ---------- Chroma Evidence v1 compatible schema ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceLocation {
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceSource {
    pub id: String,
    pub kind: String,
    #[serde(rename = "ref")]
    pub source_ref: String,
    pub fed_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceStats {
    pub files_scanned: usize,
    pub files_skipped: usize,
    pub observations: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidencePlatform {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_font_size: Option<f32>,
    pub frameworks: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_mode_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceObservation {
    pub category: String,
    pub value: String,
    pub raw: String,
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    pub via: String,
    pub count: usize,
    pub files: usize,
    pub locations: Vec<EvidenceLocation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedTextStyle {
    pub font_size: String,
    pub count: usize,
    pub files: usize,
    pub locations: Vec<EvidenceLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_height: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letter_spacing: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedFont {
    pub family: String,
    pub source: String,
    pub weights: Vec<String>,
    pub count: usize,
    pub files: usize,
    pub locations: Vec<EvidenceLocation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChromaEvidence {
    pub schema_version: u32,
    pub source: EvidenceSource,
    pub stats: EvidenceStats,
    pub platform: EvidencePlatform,
    pub observations: Vec<EvidenceObservation>,
    pub text_styles: Vec<ObservedTextStyle>,
    pub fonts: Vec<ObservedFont>,
    pub warnings: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_parses_colon_and_dash() {
        assert_eq!("123:456".parse::<Guid>().unwrap(), Guid::new(123, 456));
        assert_eq!("56-72867".parse::<Guid>().unwrap(), Guid::new(56, 72867));
        assert_eq!(Guid::new(12, 34).to_string(), "12:34");
        assert!("bad".parse::<Guid>().is_err());
    }

    #[test]
    fn color_hex_roundtrip() {
        let c = Color::from_hex("#35C7F3").unwrap();
        assert_eq!(c.to_hex_rgba(), "#35c7f3");
        let c8 = Color::from_hex("#191f274d").unwrap();
        assert_eq!(c8.to_hex_rgba(), "#191f274d");
        let c3 = Color::from_hex("#0f8").unwrap();
        assert_eq!(c3.to_hex_rgba(), "#00ff88");
    }

    #[test]
    fn matrix_transform_rect_handles_translation_and_scale() {
        let m = Matrix2D {
            m00: 2.0,
            m01: 0.0,
            m02: 10.0,
            m10: 0.0,
            m11: 3.0,
            m12: 20.0,
        };
        let r = m.transform_rect(50.0, 40.0);
        assert_eq!(r, Rect::new(10.0, 20.0, 100.0, 120.0));
    }

    #[test]
    fn rejects_non_ascii_and_plus_prefixed_hex_and_guids() {
        assert!(Color::from_hex("#café1").is_err());
        assert!(Color::from_hex("#éa").is_err());
        assert!(Color::from_hex("aéé1").is_err());
        assert!(Color::from_hex("#+f+f+f").is_err());
        assert!("+1:+2".parse::<Guid>().is_err());
        assert!("1:+2".parse::<Guid>().is_err());
        assert!("1:²".parse::<Guid>().is_err());
    }

    #[test]
    fn nan_color_and_matrix_are_sanitized() {
        let c = Color::new(f32::NAN, 0.5, f32::INFINITY, 1.0);
        assert_eq!(c.to_hex_rgba(), "#008000");

        let mut m = Matrix2D::identity();
        m.m02 = f32::NAN;
        assert_eq!(m.transform_rect(10.0, 10.0), Rect::default());
    }

    #[test]
    fn text_style_resolves_units() {
        let px = TextStyle {
            font_size: Some(16.0),
            line_height_px: Some(24.0),
            line_height_unit: Some("PIXELS".into()),
            letter_spacing: Some(-0.5),
            letter_spacing_unit: Some("PIXELS".into()),
            ..Default::default()
        };
        assert_eq!(px.resolved_line_height_px(), Some(24.0));
        assert_eq!(px.resolved_letter_spacing_px(), Some(-0.5));

        let pct = TextStyle {
            font_size: Some(20.0),
            line_height_px: Some(120.0),
            line_height_unit: Some("PERCENT".into()),
            letter_spacing: Some(5.0),
            letter_spacing_unit: Some("PERCENT".into()),
            ..Default::default()
        };
        assert_eq!(pct.resolved_line_height_px(), Some(24.0));
        assert_eq!(pct.resolved_letter_spacing_px(), Some(1.0));

        let mut stored_auto = pct.clone();
        stored_auto.line_height_px = Some(100.0);
        assert_eq!(stored_auto.resolved_line_height_px(), None);
        stored_auto.line_height_px = Some(1.0);
        stored_auto.line_height_unit = Some("RAW".into());
        assert_eq!(stored_auto.resolved_line_height_px(), Some(20.0));

        let fs_pct = TextStyle {
            font_size: Some(16.0),
            line_height_px: Some(150.0),
            line_height_unit: Some("FONT_SIZE_%".into()),
            ..Default::default()
        };
        assert_eq!(fs_pct.resolved_line_height_px(), Some(24.0));

        let auto = TextStyle {
            font_size: Some(16.0),
            line_height_px: Some(100.0),
            line_height_unit: Some("AUTO".into()),
            ..Default::default()
        };
        assert_eq!(auto.resolved_line_height_px(), None);
    }

    #[test]
    fn transform_rect_sanitizes_overflow_to_finite_default() {
        let m = Matrix2D {
            m00: -3e38,
            m01: 0.0,
            m02: 0.0,
            m10: 0.0,
            m11: 1.0,
            m12: 0.0,
        };
        let r = m.transform_rect(10.0, 10.0);
        assert_eq!(r, Rect::default());
        assert!(r.x.is_finite() && r.y.is_finite() && r.width.is_finite() && r.height.is_finite());
    }
}
