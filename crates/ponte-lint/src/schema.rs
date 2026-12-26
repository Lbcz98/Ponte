use ponte_code::{match_color, match_dimension, parse_dimension_px, DesignSystemWorkspace};
use ponte_core::{
    filled_parent, why_invalid, why_not_set, why_shape_is_fixed, AutoLayout, Color, CornerRadii, DesignNode, Edit,
    Guid, LayoutSettings, LineHeight, Paint, SizeSettings, Sizing, StrokeSettings, TextSettings,
    TokenCategory, TokenMatch, TokenMatchVerdict, MAX_LENGTH, MAX_SHADER_BYTES,
};
use ponte_layout::EPSILON;

use crate::{Finding, Rule, Severity};

/// Check `edit` against the document as it is now, without applying it.
///
/// An edit with an error would be rejected or would not do what it says. Token findings only
/// appear when `ws` has tokens of that kind. `layout_of` tells which auto-layout counts for a layer:
/// `Document::layout_of`, or [`ponte_core::own_layout`] for a design without edits.
pub fn lint_edit<'a>(
    edit: &Edit,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
    layout_of: impl Fn(&'a DesignNode) -> Option<AutoLayout>,
    ws: &DesignSystemWorkspace,
) -> Vec<Finding> {
    let guid = edit.guid();
    if matches!(edit, Edit::Place { .. }) {
        return ponte_core::why_not_place(edit, get, |_, _| true)
            .map(|why| Finding::new(Rule::NotApplicable, Severity::Error, guid, why))
            .into_iter().collect();
    }
    if edit.is_structural() {
        let why = "Edits that create, duplicate, delete, move or group whole layers cannot be checked yet.";
        return vec![Finding::new(Rule::NotApplicable, Severity::Error, guid, why)];
    }
    let Some(node) = get(&guid) else {
        return vec![Finding::new(
            Rule::UnknownLayer,
            Severity::Error,
            guid,
            "There is no such layer in this document.",
        )];
    };
    let parent = node.parent.and_then(|p| get(&p));
    let mut check = Check {
        node,
        own: layout_of(node),
        parent,
        ws,
        findings: Vec::new(),
    };
    if node.is_page() && !matches!(edit, Edit::Fills { .. }) {
        check.error(Rule::NotApplicable, "This is a page, not a layer.");
        return check.findings;
    }
    if !valid_numbers(edit) {
        check.error(Rule::InvalidValue, "Numbers must be finite and at most a million.");
        return check.findings;
    }
    if let Some(why) = why_invalid(edit) {
        check.error(Rule::InvalidValue, why);
        return check.findings;
    }
    if let Some(why) = why_not_set(edit, node, check.own.as_ref(), &get) {
        check.error(Rule::NotApplicable, why);
        return check.findings;
    }
    if let Some(why) = why_shape_is_fixed(edit, &get).filter(|_| node.is_boolean() || !matches!(edit, Edit::Boolean { .. })) {
        check.error(Rule::NotApplicable, why);
    }
    let changes = check.edit(edit, &get);
    if !changes && check.findings.is_empty() {
        check.warn(Rule::NoEffect, "The layer already has this value.");
    }
    check.findings
}

/// A number that does not fit becomes infinity, which a saved file cannot hold.
fn finite_transform(paint: &Paint) -> bool {
    let transform = match paint {
        Paint::GradientLinear { transform, .. }
        | Paint::GradientRadial { transform, .. }
        | Paint::GradientAngular { transform, .. }
        | Paint::Image { transform, .. }
        | Paint::Video { transform, .. } => transform,
        Paint::Solid { .. } | Paint::Shader { .. } | Paint::Other { .. } => return true,
    };
    transform.is_none_or(|m| [m.m00, m.m01, m.m02, m.m10, m.m11, m.m12].iter().all(|v| v.is_finite()))
}

fn valid_numbers(edit: &Edit) -> bool {
    let finite = |values: &[f32]| values.iter().all(|v| v.abs() <= MAX_LENGTH);
    match edit {
        Edit::Place { x, y, .. } | Edit::Move { x, y, .. } => finite(&[*x, *y]),
        Edit::Resize { width, height, .. } => finite(&[*width, *height]),
        Edit::Opacity { opacity, .. } => finite(&[*opacity]),
        Edit::CornerRadius { radii, .. } => finite(&corners(radii)),
        Edit::Spacing { spacing, .. } => finite(&[*spacing]),
        Edit::Padding { padding, .. } => finite(padding),
        Edit::Create { layer, .. } => {
            finite(&[layer.x, layer.y, layer.width.unwrap_or_default(), layer.height.unwrap_or_default()])
        }
        // `why_invalid` looks at those of the settings.
        Edit::AutoLayout { .. } | Edit::Sizing { .. } | Edit::Stroke { .. } | Edit::TextStyle { .. } => true,
        Edit::Fills { .. }
        | Edit::Name { .. }
        | Edit::Clip { .. }
        | Edit::Reorder { .. }
        | Edit::Text { .. }
        | Edit::Visible { .. }
        | Edit::Boolean { .. }
        | Edit::Duplicate { .. }
        | Edit::Delete { .. }
        | Edit::Reparent { .. }
        | Edit::Group { .. }
        | Edit::Ungroup { .. } => true,
    }
}

fn corners(r: &CornerRadii) -> [f32; 4] {
    [r.top_left, r.top_right, r.bottom_right, r.bottom_left]
}

struct Check<'a, 'w> {
    node: &'a DesignNode,
    /// The auto-layout that counts for it.
    own: Option<AutoLayout>,
    parent: Option<&'a DesignNode>,
    ws: &'w DesignSystemWorkspace,
    findings: Vec<Finding>,
}

impl<'a> Check<'a, '_> {
    fn error(&mut self, rule: Rule, message: impl Into<String>) {
        self.findings
            .push(Finding::new(rule, Severity::Error, self.node.guid, message));
    }

    fn warn(&mut self, rule: Rule, message: impl Into<String>) {
        self.findings
            .push(Finding::new(rule, Severity::Warning, self.node.guid, message));
    }

    /// The parent, when its auto-layout places this layer.
    fn placed_by(&self) -> Option<&'a DesignNode> {
        self.parent.filter(|p| self.node.is_placed_by(p))
    }

    /// Returns whether the edit would change anything.
    fn edit(&mut self, edit: &Edit, get: &impl Fn(&Guid) -> Option<&'a DesignNode>) -> bool {
        let node = self.node;
        match edit {
            Edit::Move { x, y, .. } => {
                if let Some(p) = self.placed_by() {
                    self.error(
                        Rule::NotApplicable,
                        "The parent's auto-layout places this layer: reorder it instead.",
                    );
                    self.relate(p.guid);
                }
                (*x, *y) != (node.transform.m02, node.transform.m12)
            }
            Edit::Resize { width, height, .. } => self.resize([*width, *height]),
            Edit::Reorder { index, .. } => self.reorder(*index, get),
            Edit::Text { text, .. } => {
                if node.node_type != "TEXT" {
                    self.error(Rule::NotApplicable, "This is not a text layer.");
                }
                node.text.as_ref() != Some(text)
            }
            Edit::Visible { visible, .. } => node.visible != *visible,
            Edit::Boolean { operation, .. } => {
                if !node.is_boolean() {
                    self.error(Rule::NotApplicable, "This is not a boolean shape.");
                }
                node.boolean_operation != Some(*operation)
            }
            Edit::Opacity { opacity, .. } => {
                if !(0.0..=1.0).contains(opacity) {
                    self.error(Rule::InvalidValue, "Opacity must be between 0 and 1.");
                }
                node.opacity != *opacity
            }
            Edit::CornerRadius { radii, .. } => self.radii(radii),
            Edit::Fills { fills, .. } => {
                self.paints(fills, &node.fills);
                node.fills != *fills
            }
            Edit::Name { name, .. } => node.name != *name,
            Edit::Clip { clips, .. } => node.clips_content != *clips,
            Edit::Stroke { stroke, .. } => self.stroke(stroke),
            Edit::TextStyle { style, .. } => self.text_style(style),
            Edit::AutoLayout { layout, .. } => self.auto_layout(layout),
            Edit::Sizing { sizing, .. } => self.sizing(sizing, get),
            Edit::Spacing { spacing, .. } => {
                let Some(al) = node.editable_layout() else {
                    self.not_a_container();
                    return true;
                };
                self.spacing(*spacing, al.spacing, al.has_auto_spacing());
                al.spacing != *spacing
            }
            Edit::Padding { padding, .. } => {
                let Some(al) = node.editable_layout() else {
                    self.not_a_container();
                    return true;
                };
                if padding.iter().any(|p| *p < 0.0) {
                    self.error(Rule::InvalidValue, "Padding cannot be negative.");
                }
                self.padding(*padding, al.padding);
                al.padding != *padding
            }
            // Refused before this.
            Edit::Place { .. }
            | Edit::Create { .. }
            | Edit::Duplicate { .. }
            | Edit::Delete { .. }
            | Edit::Reparent { .. }
            | Edit::Group { .. }
            | Edit::Ungroup { .. } => true,
        }
    }

    fn spacing(&mut self, new: f32, old: f32, is_spread: bool) {
        if is_spread {
            self.warn(
                Rule::NoEffect,
                "The children are spread out automatically, so their spacing is not used.",
            );
        } else if old != new {
            self.dimension(TokenCategory::Spacing, "Spacing", new.abs());
        }
    }

    fn padding(&mut self, new: [f32; 4], old: [f32; 4]) {
        let mut seen: Vec<f32> = Vec::new();
        for (new, old) in new.into_iter().zip(old) {
            if new != old && !seen.contains(&new) {
                seen.push(new);
                self.dimension(TokenCategory::Spacing, "Padding", new);
            }
        }
    }

    fn auto_layout(&mut self, layout: &LayoutSettings) -> bool {
        let new = layout.applied_to(self.node);
        if let Some(new) = &new {
            let old = self.node.auto_layout.clone().unwrap_or_default();
            if let Some(spacing) = layout.spacing {
                self.spacing(spacing, old.spacing, new.has_auto_spacing());
            }
            match layout.counter_spacing {
                Some(_) if !new.wraps() => {
                    self.warn(Rule::NoEffect, "The children do not wrap, so there are no lines to put space between.");
                }
                Some(spacing) if spacing != old.counter_spacing => {
                    self.dimension(TokenCategory::Spacing, "Line spacing", spacing.abs());
                }
                _ => {}
            }
            self.padding(new.padding, old.padding);
        }
        new != self.node.auto_layout
    }

    fn sizing(&mut self, sizing: &SizeSettings, get: &impl Fn(&Guid) -> Option<&'a DesignNode>) -> bool {
        let node = self.node;
        if let Some(parent) = self.parent
            && let Some(old) = parent.editable_layout()
            && let Some(new) = filled_parent(parent, node, sizing, get)
        {
            for (axis, name) in ["width", "height"].into_iter().enumerate() {
                if old.hugs(axis) != new.hugs(axis) {
                    self.warn(
                        Rule::Detaches,
                        format!("The {name} of the parent follows its content now, and would become fixed."),
                    );
                    self.relate(parent.guid);
                }
            }
        }
        let own = self.own.as_ref();
        // A text can only follow its content in some ways, so one side can change the other.
        let is_text_new = node.node_type == "TEXT" && sizing.of_text(node.text_sizing()) != Some(node.text_sizing());
        is_text_new || (0..2).any(|a| sizing.on(a).is_some_and(|to| to != node.sizing(a, self.parent, own)))
    }

    fn stroke(&mut self, stroke: &StrokeSettings) -> bool {
        let node = self.node;
        let (paints, weight, align) = stroke.applied_to(node);
        self.paints(&paints, &node.strokes);
        if weight != node.stroke_weight {
            self.dimension(TokenCategory::BorderWidth, "Stroke weight", weight);
        }
        (&paints, weight, &align) != (&node.strokes, node.stroke_weight, &node.stroke_align)
    }

    fn text_style(&mut self, style: &TextSettings) -> bool {
        let old = self.node.text_style.clone().unwrap_or_default();
        let new = style.applied_to(&old);
        if let Some(family) = new.font_family.as_ref().filter(|_| new.font_family != old.font_family) {
            // A token can have fonts to fall back to.
            let first = |fonts: &str| fonts.split(',').next().unwrap_or_default().trim().trim_matches(['"', '\'']).to_lowercase();
            self.one_of(TokenCategory::FontFamily, "Font", family, |token| Some(first(token) == first(family)));
        }
        if let Some(size) = new.font_size.filter(|_| new.font_size != old.font_size) {
            self.dimension(TokenCategory::FontSize, "Font size", size);
        }
        if let Some(weight) = new.font_weight.filter(|_| new.font_weight != old.font_weight) {
            let is_weight = |token: &str| Some(token.trim().parse::<f32>().ok()? == f32::from(weight));
            self.one_of(TokenCategory::FontWeight, "Font weight", &weight.to_string(), is_weight);
        }
        if let Some(height) = style.line_height.filter(|h| *h != LineHeight::Auto)
            && let Some(px) = new.resolved_line_height_px().filter(|px| Some(*px) != old.resolved_line_height_px())
        {
            let shown = match height {
                LineHeight::Percent(v) => format!("{v}%"),
                _ => format!("{px}px"),
            };
            let (rem, size) = (self.ws.platform.root_font_size, new.font_size);
            let is_height = |token: &str| {
                let token = token.trim();
                // Without a unit, it counts in font sizes.
                let value = match (token.parse::<f32>(), token.strip_suffix('%').map(|t| t.trim().parse::<f32>())) {
                    (Ok(times), _) => times * size?,
                    (_, Some(percent)) => percent.ok()? / 100.0 * size?,
                    _ => parse_dimension_px(token, rem)?,
                };
                Some((value - px).abs() <= 0.1)
            };
            self.one_of(TokenCategory::LineHeight, "Line height", &shown, is_height);
        }
        new != old
    }

    /// Warn if none of the tokens is the value `shown`. `is_it` is `None` for a token that says
    /// something else than a value.
    fn one_of(&mut self, category: TokenCategory, label: &str, shown: &str, is_it: impl Fn(&str) -> Option<bool>) {
        let tokens = self.ws.tokens.iter().filter(|t| t.category == category);
        let matches: Vec<bool> = tokens.filter_map(|t| is_it(&t.value)).collect();
        if !matches.is_empty() && !matches.contains(&true) {
            self.warn(Rule::OffToken, format!("{label} {shown} is not a token."));
        }
    }

    fn relate(&mut self, guid: Guid) {
        if let Some(last) = self.findings.last_mut() {
            last.related = Some(guid);
        }
    }

    fn not_a_container(&mut self) {
        let message = if self.node.node_type == "INSTANCE" {
            "The layout of an instance is edited in its main component."
        } else {
            "This is not an auto-layout container."
        };
        self.error(Rule::NotApplicable, message);
    }

    fn resize(&mut self, size: [f32; 2]) -> bool {
        let node = self.node;
        if size.iter().any(|v| *v < 0.0) {
            self.error(Rule::InvalidValue, "Sizes cannot be negative.");
        }
        let current = [node.width, node.height];
        let changed = [0, 1].map(|a| (size[a] - current[a]).abs() > EPSILON);
        for a in 0..2 {
            if !changed[a] {
                continue;
            }
            let axis = ["width", "height"][a];
            let what = match node.sizing(a, self.parent, self.own.as_ref()) {
                Sizing::Fill => "fills the parent",
                Sizing::Hug => "follows the content",
                Sizing::Fixed => continue,
            };
            self.warn(Rule::Detaches, format!("The {axis} {what} now, and would become fixed."));
        }
        changed != [false, false]
    }

    fn reorder(&mut self, index: usize, get: &impl Fn(&Guid) -> Option<&'a DesignNode>) -> bool {
        let Some(parent) = self.placed_by() else {
            self.error(
                Rule::NotApplicable,
                "Auto-layout does not place this layer, so it has no order to change.",
            );
            return true;
        };
        let siblings: Vec<Guid> = parent
            .children
            .iter()
            .filter(|c| get(c).is_some_and(DesignNode::in_flow))
            .copied()
            .collect();
        if index >= siblings.len() {
            self.error(
                Rule::InvalidValue,
                format!("The last position is {}.", siblings.len().saturating_sub(1)),
            );
            self.relate(parent.guid);
        }
        siblings.get(index) != Some(&self.node.guid)
    }

    fn radii(&mut self, radii: &CornerRadii) -> bool {
        let node = self.node;
        let new = corners(radii);
        if new.iter().any(|r| *r < 0.0) {
            self.error(Rule::InvalidValue, "Corner radii cannot be negative.");
        }
        // From here on the ends are round, whatever the number.
        let round = node.width.min(node.height) * 0.5;
        let mut seen: Vec<f32> = Vec::new();
        for (r, old) in new.into_iter().zip(corners(&node.corner_radii)) {
            if r != old && r < round && !seen.contains(&r) {
                seen.push(r);
                self.dimension(TokenCategory::Radius, "Corner radius", r);
            }
        }
        node.corner_radii != *radii
    }

    /// Check the paints that `old` does not have.
    fn paints(&mut self, paints: &[Paint], old: &[Paint]) {
        let valid = |c: &Color, opacity: f32| {
            [c.r, c.g, c.b, c.a, opacity]
                .iter()
                .all(|v| (0.0..=1.0).contains(v))
        };
        let mut invalid = false;
        if !paints.iter().all(finite_transform) {
            self.error(Rule::InvalidValue, "Numbers must be finite.");
        }
        for paint in paints {
            match paint {
                Paint::Solid { color, opacity, visible, variable_ref, .. } => {
                    if !valid(color, *opacity) {
                        invalid = true;
                    } else if *visible && variable_ref.is_none() && !old.contains(paint) {
                        let m = match_color(self.ws, color.with_opacity(*opacity));
                        self.token("Color", &m);
                    }
                }
                Paint::GradientLinear { stops, opacity, .. }
                | Paint::GradientRadial { stops, opacity, .. }
                | Paint::GradientAngular { stops, opacity, .. } => {
                    invalid |= stops
                        .iter()
                        .any(|s| !valid(&s.color, *opacity) || !(0.0..=1.0).contains(&s.position));
                }
                Paint::Image { opacity, .. } | Paint::Video { opacity, .. } => {
                    invalid |= !(0.0..=1.0).contains(opacity);
                }
                Paint::Shader { source, opacity, .. } => {
                    invalid |= !(0.0..=1.0).contains(opacity);
                    if source.len() > MAX_SHADER_BYTES {
                        self.error(Rule::InvalidValue, "The shader is too long.");
                    }
                }
                Paint::Other { .. } => {}
            }
        }
        if invalid {
            self.error(
                Rule::InvalidValue,
                "Color channels, opacities and gradient positions must be between 0 and 1.",
            );
        }
    }

    fn dimension(&mut self, category: TokenCategory, label: &str, value: f32) {
        if value > 0.0 {
            let m = match_dimension(self.ws, category, value);
            self.token(label, &m);
        }
    }

    fn token(&mut self, label: &str, m: &TokenMatch) {
        let (Some(token), Some(value)) = (&m.token_path, &m.token_value) else {
            return;
        };
        let message = match m.verdict {
            TokenMatchVerdict::ExactSemantic => return,
            TokenMatchVerdict::CoreOnly => format!(
                "{label} {} is the core token `{token}`, which has no semantic name.",
                m.observed
            ),
            TokenMatchVerdict::NearDrift | TokenMatchVerdict::Untracked => format!(
                "{label} {} is not a token. The nearest is `{token}` ({value}).",
                m.observed
            ),
        };
        self.warn(Rule::OffToken, message);
    }
}
