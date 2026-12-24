//! What edits can set about a layer besides its geometry. A new layer takes the same settings, and
//! the checks before an edit read the same rules, so they cannot disagree.
//!
//! What a setting leaves out stays as it is.

use serde::{Deserialize, Serialize};

use crate::edit::{Edit, MAX_LENGTH};
use crate::layout::TextSizing;
use crate::types::{AutoLayout, AutoLayoutDirection, DesignNode, Guid, Paint, TextStyle};

/// A choice, with the name that `.fig` files have for it and the one that people read.
macro_rules! choice {
    ($(#[$about:meta])* $name:ident { $($(#[$note:meta])* $variant:ident = $stored:literal, $label:literal;)+ }) => {
        $(#[$about])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            $($(#[$note])* $variant,)+
        }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$variant),+];

            pub fn stored(self) -> &'static str {
                match self { $(Self::$variant => $stored,)+ }
            }

            pub fn label(self) -> &'static str {
                match self { $(Self::$variant => $label,)+ }
            }

            pub fn from_stored(stored: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|v| v.stored() == stored)
            }
        }
    };
}

choice! {
    LayoutDirection {
        /// No auto-layout. The children stay where they are.
        None = "NONE", "None";
        Horizontal = "HORIZONTAL", "Row";
        Vertical = "VERTICAL", "Column";
    }
}
choice! {
    /// Where the children are along the direction of their container.
    PrimaryAlign {
        Min = "MIN", "Start";
        Center = "CENTER", "Center";
        Max = "MAX", "End";
        /// All free space goes between the children.
        SpaceBetween = "SPACE_BETWEEN", "Spread";
    }
}
choice! {
    /// Where the children are across the direction of their container.
    CounterAlign {
        Min = "MIN", "Start";
        Center = "CENTER", "Center";
        Max = "MAX", "End";
        /// On one line of text. Only in a row.
        Baseline = "BASELINE", "Baseline";
    }
}
choice! {
    /// What decides a side of a layer.
    Sizing {
        Fixed = "FIXED", "Fixed";
        /// As large as the content: a text, or a container with auto-layout.
        Hug = "HUG", "Hug";
        /// As large as the auto-layout around it has room for.
        Fill = "FILL", "Fill";
    }
}
choice! {
    StrokeAlign {
        Inside = "INSIDE", "Inside";
        Center = "CENTER", "Center";
        Outside = "OUTSIDE", "Outside";
    }
}
choice! {
    TextAlign {
        Left = "LEFT", "Left";
        Center = "CENTER", "Center";
        Right = "RIGHT", "Right";
        Justified = "JUSTIFIED", "Justified";
    }
}
choice! {
    TextVerticalAlign {
        Top = "TOP", "Top";
        Center = "CENTER", "Middle";
        Bottom = "BOTTOM", "Bottom";
    }
}

/// Distance between the lines of a text.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineHeight {
    /// What the font asks for.
    Auto,
    Pixels(f32),
    /// Of the font size.
    Percent(f32),
}

/// Auto-layout of a frame.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LayoutSettings {
    /// Needed to turn auto-layout on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<LayoutDirection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_align: Option<PrimaryAlign>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counter_align: Option<CounterAlign>,
    /// Whether children that do not fit go to the next line. Only in a row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrap: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spacing: Option<f32>,
    /// Space between wrapped lines.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counter_spacing: Option<f32>,
    /// `[top, right, bottom, left]`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding: Option<[f32; 4]>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SizeSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<Sizing>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<Sizing>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct StrokeSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paints: Option<Vec<Paint>>,
    /// In pixels. The first stroke of a layer without a weight is 1 pixel wide.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align: Option<StrokeAlign>,
}

/// How a text looks. It counts for the whole text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TextSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    /// From 100 to 900. 400 is regular, and 700 is bold.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_height: Option<LineHeight>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align_horizontal: Option<TextAlign>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align_vertical: Option<TextVerticalAlign>,
}

fn is_length(v: f32) -> bool {
    v.abs() <= MAX_LENGTH
}

const NOT_A_LENGTH: &str = "Numbers must be finite and at most a million.";

impl LayoutSettings {
    pub fn why_invalid(&self) -> Option<&'static str> {
        let numbers = self.spacing.into_iter().chain(self.counter_spacing).chain(self.padding.into_iter().flatten());
        if !numbers.into_iter().all(is_length) {
            return Some(NOT_A_LENGTH);
        }
        if self.padding.is_some_and(|p| p.iter().any(|v| *v < 0.0)) {
            return Some("Padding cannot be negative.");
        }
        let only_off = Self { direction: self.direction, ..Self::default() };
        if self.direction == Some(LayoutDirection::None) && *self != only_off {
            return Some("Without auto-layout, there is nothing else to set.");
        }
        None
    }

    /// The auto-layout that `node` gets. `None` if it has none then.
    pub fn applied_to(&self, node: &DesignNode) -> Option<AutoLayout> {
        let mut layout = node.auto_layout.clone();
        let direction = match self.direction {
            Some(LayoutDirection::None) => return None,
            Some(LayoutDirection::Horizontal) => AutoLayoutDirection::Horizontal,
            Some(LayoutDirection::Vertical) => AutoLayoutDirection::Vertical,
            None => layout.as_ref()?.direction,
        };
        // Turning it on does not change the size.
        let layout = layout.get_or_insert_with(|| AutoLayout {
            primary_sizing: Some("FIXED".into()),
            counter_sizing: Some("FIXED".into()),
            ..AutoLayout::default()
        });
        layout.turn(direction);
        let align = |old: &mut Option<String>, new: Option<&str>| {
            // Files leave the first one out.
            if let Some(new) = new.filter(|new| old.as_deref().unwrap_or("MIN") != *new) {
                *old = Some(new.into());
            }
        };
        // Both names mean the same.
        let is_spread = layout.has_auto_spacing() && self.primary_align == Some(PrimaryAlign::SpaceBetween);
        align(&mut layout.primary_align, self.primary_align.filter(|_| !is_spread).map(PrimaryAlign::stored));
        align(&mut layout.counter_align, self.counter_align.map(CounterAlign::stored));
        layout.wrap = self.wrap.unwrap_or(layout.wrap);
        layout.spacing = self.spacing.unwrap_or(layout.spacing);
        layout.counter_spacing = self.counter_spacing.unwrap_or(layout.counter_spacing);
        layout.padding = self.padding.unwrap_or(layout.padding);
        Some(layout.clone())
    }
}

impl StrokeSettings {
    pub fn why_invalid(&self) -> Option<&'static str> {
        match self.weight {
            Some(weight) if !is_length(weight) => Some(NOT_A_LENGTH),
            Some(weight) if weight < 0.0 => Some("A stroke cannot have a negative weight."),
            _ => None,
        }
    }

    /// The paints, weight and alignment that `node` gets.
    pub fn applied_to(&self, node: &DesignNode) -> (Vec<Paint>, f32, Option<String>) {
        let is_first = node.strokes.is_empty() && self.paints.as_ref().is_some_and(|p| !p.is_empty());
        let paints = self.paints.clone().unwrap_or_else(|| node.strokes.clone());
        let weight = match self.weight {
            Some(weight) => weight,
            None if is_first && node.stroke_weight <= 0.0 => 1.0,
            None => node.stroke_weight,
        };
        let align = match (self.align, &node.stroke_align) {
            (Some(align), _) => Some(align.stored().to_string()),
            // As in Figma. Letters would lose their shape with a stroke inside.
            (None, None) if is_first => {
                let align = if node.node_type == "TEXT" { StrokeAlign::Outside } else { StrokeAlign::Inside };
                Some(align.stored().to_string())
            }
            (None, old) => old.clone(),
        };
        (paints, weight, align)
    }
}

/// The name of a font's style, such as `Semi Bold Italic`.
fn style_name(weight: u16, is_italic: bool) -> String {
    let name = match weight {
        0..150 => "Thin",
        150..250 => "Extra Light",
        250..350 => "Light",
        350..450 => "Regular",
        450..550 => "Medium",
        550..650 => "Semi Bold",
        650..750 => "Bold",
        750..850 => "Extra Bold",
        _ => "Black",
    };
    match (name, is_italic) {
        ("Regular", true) => "Italic".into(),
        (name, true) => format!("{name} Italic"),
        (name, false) => name.into(),
    }
}

impl TextSettings {
    pub fn why_invalid(&self) -> Option<&'static str> {
        if self.font_family.as_ref().is_some_and(|f| f.trim().is_empty()) {
            return Some("A font needs a name.");
        }
        if !self.font_size.is_none_or(|v| (1.0..=MAX_LENGTH).contains(&v)) {
            return Some("A font size must be from 1 to a million.");
        }
        if !self.font_weight.is_none_or(|w| (100..=900).contains(&w)) {
            return Some("A font weight must be from 100 to 900.");
        }
        match self.line_height {
            Some(LineHeight::Pixels(v) | LineHeight::Percent(v)) if !(v > 0.0 && is_length(v)) => {
                Some("A line height must be more than zero, and at most a million.")
            }
            _ => None,
        }
    }

    pub fn applied_to(&self, old: &TextStyle) -> TextStyle {
        let mut style = old.clone();
        if self.font_family.is_some() {
            style.font_family.clone_from(&self.font_family);
        }
        style.font_size = self.font_size.or(style.font_size);
        if let Some(weight) = self.font_weight.filter(|w| style.font_weight != Some(*w)) {
            style.font_weight = Some(weight);
            style.font_style = Some(style_name(weight, style.is_italic()));
        }
        // As `.fig` files store them.
        let (height, unit) = match self.line_height {
            None => (style.line_height_px, style.line_height_unit.clone()),
            Some(LineHeight::Auto) if style.resolved_line_height_px().is_none() => {
                (style.line_height_px, style.line_height_unit.clone())
            }
            Some(LineHeight::Auto) => (Some(100.0), Some("PERCENT".into())),
            Some(LineHeight::Pixels(v)) => (Some(v), Some("PIXELS".into())),
            Some(LineHeight::Percent(v)) => (Some(v / 100.0), Some("RAW".into())),
        };
        (style.line_height_px, style.line_height_unit) = (height, unit);
        let align = |old: &mut Option<String>, new: Option<&str>, usual: &str| {
            if let Some(new) = new.filter(|new| old.as_deref().unwrap_or(usual) != *new) {
                *old = Some(new.into());
            }
        };
        align(&mut style.align_horizontal, self.align_horizontal.map(TextAlign::stored), "LEFT");
        align(&mut style.align_vertical, self.align_vertical.map(TextVerticalAlign::stored), "TOP");
        style
    }
}

impl SizeSettings {
    pub fn on(&self, axis: usize) -> Option<Sizing> {
        if axis == 0 { self.width } else { self.height }
    }

    /// How a text that is sized as `now` follows its content with these settings. `None` if they
    /// contradict each other: a text as wide as its content is as high, too.
    pub fn of_text(&self, now: TextSizing) -> Option<TextSizing> {
        use Sizing::{Fill, Fixed, Hug};
        Some(match (self.width, self.height) {
            (Some(Hug), None | Some(Hug)) => TextSizing::AutoWidth,
            (Some(Hug), Some(Fixed | Fill)) => return None,
            (_, Some(Fixed | Fill)) => TextSizing::Fixed,
            (Some(Fixed | Fill), Some(Hug)) => TextSizing::AutoHeight,
            (Some(Fixed | Fill), None) if now == TextSizing::AutoWidth => TextSizing::AutoHeight,
            (None, Some(Hug)) if now == TextSizing::Fixed => TextSizing::AutoHeight,
            (_, None) | (None, Some(Hug)) => now,
        })
    }
}

impl TextSizing {
    pub fn stored(self) -> &'static str {
        match self {
            TextSizing::Fixed => "NONE",
            TextSizing::AutoHeight => "HEIGHT",
            TextSizing::AutoWidth => "WIDTH_AND_HEIGHT",
        }
    }
}

impl DesignNode {
    /// What decides a side of the layer now. `parent` is the layer around it, and `layout` its own
    /// auto-layout, which for a copy of a component is mostly the component's.
    pub fn sizing(&self, axis: usize, parent: Option<&DesignNode>, layout: Option<&AutoLayout>) -> Sizing {
        let around = parent.filter(|_| !self.layout_child.absolute).and_then(DesignNode::editable_layout);
        let hugs = match self.text_sizing() {
            _ if self.node_type != "TEXT" => layout.is_some_and(|al| al.hugs(axis)),
            TextSizing::AutoWidth => true,
            TextSizing::AutoHeight => axis == 1,
            TextSizing::Fixed => false,
        };
        if around.is_some_and(|al| self.fills(al, axis)) {
            Sizing::Fill
        } else if hugs {
            Sizing::Hug
        } else {
            Sizing::Fixed
        }
    }
}

fn is_frame(node: &DesignNode) -> bool {
    matches!(node.node_type.as_str(), "FRAME" | "SYMBOL") && !node.is_group()
}

/// The auto-layout that counts for `node` in a design without edits. An instance without its own has
/// its component's. With edits, one that has its own can still follow its component, which only the
/// document knows: `Document::layout_of`.
pub fn own_layout<'a>(node: &'a DesignNode, get: impl Fn(&Guid) -> Option<&'a DesignNode>) -> Option<&'a AutoLayout> {
    let component = node.overridden_symbol_id.or(node.symbol_id).filter(|_| node.node_type == "INSTANCE");
    node.auto_layout.as_ref().or_else(|| component.and_then(|c| get(&c))?.auto_layout.as_ref())
}

/// The auto-layout of `parent` once `node` fills it as `sizing` says, if that changes it. Nothing can
/// fill what is only as large as its content, unless other layers decide how large that is.
pub fn filled_parent<'a>(
    parent: &DesignNode,
    node: &DesignNode,
    sizing: &SizeSettings,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
) -> Option<AutoLayout> {
    let old = parent.editable_layout()?;
    let mut layout = old.clone();
    for axis in (0..2).filter(|a| sizing.on(*a) == Some(Sizing::Fill) && !node.fills(old, *a)) {
        if !is_sized_by_others(parent, old, axis, node.guid, &get) {
            layout.set_hugs(axis, false);
        }
    }
    (layout != *old).then_some(layout)
}

/// Whether a child besides `except` can tell the container how large to be: across its direction,
/// one that does not fill it.
pub fn is_sized_by_others<'a>(
    container: &DesignNode,
    layout: &AutoLayout,
    axis: usize,
    except: Guid,
    get: &impl Fn(&Guid) -> Option<&'a DesignNode>,
) -> bool {
    let mut children = container.children.iter().filter(|c| **c != except).filter_map(get);
    layout.main_axis() != axis && children.any(|n| n.in_flow() && !n.fills(layout, axis))
}

/// Why the value of `edit` can never be right, whatever the layer. Only for edits with settings.
pub fn why_invalid(edit: &Edit) -> Option<&'static str> {
    match edit {
        Edit::Name { name, .. } if name.trim().is_empty() => Some("A layer needs a name."),
        Edit::AutoLayout { layout, .. } => layout.why_invalid(),
        Edit::Stroke { stroke, .. } => stroke.why_invalid(),
        Edit::TextStyle { style, .. } => style.why_invalid(),
        _ => None,
    }
}

/// Why the layer `node` cannot take `edit`, if so. Only for edits with settings. `own` is the
/// auto-layout that counts for `node`: see [`own_layout`].
pub fn why_not_set<'a>(
    edit: &Edit,
    node: &DesignNode,
    own: Option<&AutoLayout>,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
) -> Option<String> {
    let why = match edit {
        Edit::Name { .. }
        | Edit::AutoLayout { .. }
        | Edit::Sizing { .. }
        | Edit::Stroke { .. }
        | Edit::Clip { .. }
        | Edit::TextStyle { .. }
            if node.is_page() =>
        {
            "This is a page, not a layer."
        }
        Edit::AutoLayout { layout, .. } => why_no_layout(layout, node)?,
        Edit::Sizing { sizing, .. } => {
            why_not_sized(sizing, node, node.parent.and_then(|p| get(&p)), own)?
        }
        Edit::Stroke { stroke, .. } => {
            let (_, weight, align) = stroke.applied_to(node);
            let has_path = !node.fill_geometry.is_empty()
                || node.vector_network.is_some()
                || node.is_boolean()
                || is_frame(node)
                || matches!(
                    node.node_type.as_str(),
                    "RECTANGLE" | "ROUNDED_RECTANGLE" | "ELLIPSE" | "LINE" | "SECTION" | "INSTANCE" | "TEXT"
                );
            if node.is_group() {
                "A group has no stroke: give it to the layers inside."
            } else if !has_path && (weight, &align) != (node.stroke_weight, &node.stroke_align) {
                "The file only has the finished outline of this stroke, so its weight and side cannot change."
            } else {
                return None;
            }
        }
        Edit::Clip { .. } if !(is_frame(node) || node.node_type == "INSTANCE") => {
            "Only frames and components can cut off what is outside of them."
        }
        Edit::TextStyle { .. } if node.node_type != "TEXT" => "This is not a text layer.",
        _ => return None,
    };
    Some(why.into())
}

fn why_no_layout(layout: &LayoutSettings, node: &DesignNode) -> Option<&'static str> {
    if node.node_type == "INSTANCE" {
        return Some("The layout of an instance is edited in its main component.");
    }
    if !is_frame(node) {
        return Some("Only frames and main components can have auto-layout.");
    }
    if node.auto_layout.as_ref().is_some_and(|al| al.direction == AutoLayoutDirection::Grid) {
        return Some("Grids cannot be edited yet.");
    }
    let new = layout.applied_to(node);
    if new.is_none() && layout.direction.is_none() {
        return Some("This is not an auto-layout container. Give a direction to make it one.");
    }
    let is_column = new.is_some_and(|al| al.direction == AutoLayoutDirection::Vertical);
    if is_column && layout.wrap == Some(true) {
        return Some("Only a row can wrap.");
    }
    if is_column && layout.counter_align == Some(CounterAlign::Baseline) {
        return Some("Only a row can align its children on their baseline.");
    }
    None
}

fn why_not_sized(
    sizing: &SizeSettings,
    node: &DesignNode,
    parent: Option<&DesignNode>,
    own: Option<&AutoLayout>,
) -> Option<&'static str> {
    let asks = |s: Sizing| [sizing.width, sizing.height].contains(&Some(s));
    if asks(Sizing::Fill) {
        let layout = parent.and_then(DesignNode::editable_layout);
        if layout.is_none() || node.layout_child.absolute {
            return Some("Only a layer that auto-layout places can fill its parent.");
        }
        if node.is_group() {
            return Some("A group is as large as what is in it, so it cannot fill its parent.");
        }
        if !node.axis_aligned() {
            return Some("A turned layer cannot fill its parent.");
        }
    }
    if node.node_type == "TEXT" {
        let is_contradiction = sizing.of_text(node.text_sizing()).is_none();
        return is_contradiction.then_some("A text that is as wide as its content is as high, too.");
    }
    if asks(Sizing::Hug) && !own.is_some_and(|al| al.direction != AutoLayoutDirection::Grid) {
        return Some("Only a text or an auto-layout container can be as large as its content.");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> DesignNode {
        DesignNode::empty(Guid::new(1, 1), "FRAME")
    }

    fn row() -> DesignNode {
        let on = LayoutSettings { direction: Some(LayoutDirection::Horizontal), ..Default::default() };
        DesignNode { auto_layout: on.applied_to(&frame()), ..frame() }
    }

    #[test]
    fn json_only_has_what_is_set() {
        let json = r#"{"op":"auto_layout","guid":"1:1","layout":{"direction":"vertical","primary_align":"space_between"}}"#;
        let edit: Edit = serde_json::from_str(json).unwrap();
        assert_eq!(serde_json::to_string(&edit).unwrap(), json);
        let json = r#"{"op":"text_style","guid":"1:1","style":{"line_height":{"pixels":20.0}}}"#;
        let edit: Edit = serde_json::from_str(json).unwrap();
        assert_eq!(serde_json::to_string(&edit).unwrap(), json);
        assert!(serde_json::from_str::<Edit>(&json.replace("line_height", "leading")).is_err());
        assert!(serde_json::from_str::<Edit>(&json.replace("pixels", "ems")).is_err());
    }

    #[test]
    fn every_choice_is_found_by_its_stored_name() {
        assert!(LayoutDirection::ALL.iter().all(|v| LayoutDirection::from_stored(v.stored()) == Some(*v)));
        assert!(TextVerticalAlign::ALL.iter().all(|v| TextVerticalAlign::from_stored(v.stored()) == Some(*v)));
        assert_eq!(StrokeAlign::from_stored("ELSEWHERE"), None);
    }

    #[test]
    fn turning_a_row_into_a_column_keeps_each_side_as_it_is() {
        let mut node = row();
        node.auto_layout.as_mut().unwrap().set_hugs(0, true);
        let turn = LayoutSettings { direction: Some(LayoutDirection::Vertical), ..Default::default() };
        let layout = turn.applied_to(&node).unwrap();
        assert_eq!((layout.hugs(0), layout.hugs(1)), (true, false));

        // Without a sizing mode, the main axis hugs. Then the file does not say it for both.
        node.auto_layout = Some(AutoLayout::default());
        let layout = turn.applied_to(&node).unwrap();
        assert_eq!((layout.hugs(0), layout.hugs(1)), (true, false));
    }

    #[test]
    fn settings_that_say_what_is_there_change_nothing() {
        let node = row();
        let same = LayoutSettings {
            primary_align: Some(PrimaryAlign::Min),
            counter_align: Some(CounterAlign::Min),
            wrap: Some(false),
            ..Default::default()
        };
        assert_eq!(same.applied_to(&node), node.auto_layout);
        let mut spread = node.clone();
        spread.auto_layout.as_mut().unwrap().primary_align = Some("SPACE_EVENLY".into());
        let same = LayoutSettings { primary_align: Some(PrimaryAlign::SpaceBetween), ..Default::default() };
        assert_eq!(same.applied_to(&spread), spread.auto_layout);

        let style = TextStyle::default();
        let same = TextSettings {
            line_height: Some(LineHeight::Auto),
            align_horizontal: Some(TextAlign::Left),
            align_vertical: Some(TextVerticalAlign::Top),
            ..Default::default()
        };
        assert_eq!(same.applied_to(&style), style);
    }

    #[test]
    fn a_weight_names_the_style_and_keeps_it_italic() {
        let style = TextStyle { font_style: Some("Italic".into()), font_weight: Some(400), ..Default::default() };
        let weight = |w| TextSettings { font_weight: Some(w), ..Default::default() }.applied_to(&style).font_style;
        assert_eq!(weight(600).as_deref(), Some("Semi Bold Italic"));
        assert_eq!(weight(400).as_deref(), Some("Italic"));
        let line = |height| {
            let set = TextSettings { line_height: Some(height), font_size: Some(20.0), ..Default::default() };
            set.applied_to(&style).resolved_line_height_px()
        };
        assert_eq!(line(LineHeight::Pixels(28.0)), Some(28.0));
        assert_eq!(line(LineHeight::Percent(100.0)), Some(20.0));
        assert_eq!(line(LineHeight::Auto), None);
    }

    #[test]
    fn a_first_stroke_can_be_seen() {
        let paint = Paint::Shader { source: String::new(), opacity: 1.0, visible: true };
        let stroke = StrokeSettings { paints: Some(vec![paint]), ..Default::default() };
        assert_eq!(stroke.applied_to(&frame()).1, 1.0);
        assert_eq!(stroke.applied_to(&frame()).2.as_deref(), Some("INSIDE"));
        let text = DesignNode::empty(Guid::new(1, 2), "TEXT");
        assert_eq!(stroke.applied_to(&text).2.as_deref(), Some("OUTSIDE"));
        let thick = DesignNode { stroke_weight: 3.0, stroke_align: Some("CENTER".into()), ..frame() };
        assert_eq!((stroke.applied_to(&thick).1, stroke.applied_to(&thick).2.as_deref()), (3.0, Some("CENTER")));
        let none = StrokeSettings { paints: Some(Vec::new()), ..Default::default() };
        assert_eq!((none.applied_to(&frame()).1, none.applied_to(&frame()).2), (0.0, None));
    }

    #[test]
    fn a_text_follows_its_content_in_three_ways() {
        use Sizing::{Fill, Fixed, Hug};
        use TextSizing::{AutoHeight, AutoWidth, Fixed as Box};
        for (width, height, now, then) in [
            (Some(Hug), None, Box, Some(AutoWidth)),
            (Some(Hug), Some(Fixed), Box, None),
            (Some(Fixed), None, AutoWidth, Some(AutoHeight)),
            (Some(Fill), None, Box, Some(Box)),
            (Some(Fill), Some(Hug), Box, Some(AutoHeight)),
            (None, Some(Hug), Box, Some(AutoHeight)),
            (None, Some(Hug), AutoWidth, Some(AutoWidth)),
            (None, Some(Fill), AutoWidth, Some(Box)),
            (None, None, AutoHeight, Some(AutoHeight)),
        ] {
            assert_eq!(SizeSettings { width, height }.of_text(now), then, "{width:?} {height:?} {now:?}");
        }
    }

    #[test]
    fn invalid_values_are_told() {
        let text = |style| Edit::TextStyle { guid: Guid::new(1, 1), style };
        let good = TextSettings { font_size: Some(1.0), font_weight: Some(900), ..Default::default() };
        assert_eq!(why_invalid(&text(good)), None);
        for style in [
            TextSettings { font_size: Some(0.5), ..Default::default() },
            TextSettings { font_size: Some(f32::NAN), ..Default::default() },
            TextSettings { font_weight: Some(50), ..Default::default() },
            TextSettings { font_family: Some(" ".into()), ..Default::default() },
            TextSettings { line_height: Some(LineHeight::Pixels(0.0)), ..Default::default() },
            TextSettings { line_height: Some(LineHeight::Percent(f32::INFINITY)), ..Default::default() },
        ] {
            assert!(why_invalid(&text(style.clone())).is_some(), "{style:?}");
        }
        for layout in [
            LayoutSettings { spacing: Some(f32::NAN), ..Default::default() },
            LayoutSettings { padding: Some([0.0, -1.0, 0.0, 0.0]), ..Default::default() },
            LayoutSettings { direction: Some(LayoutDirection::None), wrap: Some(true), ..Default::default() },
        ] {
            let edit = Edit::AutoLayout { guid: Guid::new(1, 1), layout };
            assert!(why_invalid(&edit).is_some(), "{edit:?}");
        }
        let stroke = StrokeSettings { weight: Some(-1.0), ..Default::default() };
        assert!(why_invalid(&Edit::Stroke { guid: Guid::new(1, 1), stroke }).is_some());
    }
}
