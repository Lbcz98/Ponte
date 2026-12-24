use ponte_code::{match_color, match_dimension, DesignSystemWorkspace};
use ponte_core::{why_shape_is_fixed, MAX_LENGTH, MAX_SHADER_BYTES,
    Color, CornerRadii, DesignNode, Edit, Guid, Paint, TextSizing, TokenCategory, TokenMatch,
    TokenMatchVerdict,
};
use ponte_layout::EPSILON;

use crate::{Finding, Rule, Severity};

/// Check `edit` against the document as it is now, without applying it.
///
/// An edit with an error would be rejected or would not do what it says. Token findings only
/// appear when `ws` has tokens of that kind.
pub fn lint_edit<'a>(
    edit: &Edit,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
    ws: &DesignSystemWorkspace,
) -> Vec<Finding> {
    let guid = edit.guid();
    if edit.is_structural() {
        let why = "Edits that create, duplicate, delete or move whole layers cannot be checked yet.";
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
        Edit::Move { x, y, .. } => finite(&[*x, *y]),
        Edit::Resize { width, height, .. } => finite(&[*width, *height]),
        Edit::Opacity { opacity, .. } => finite(&[*opacity]),
        Edit::CornerRadius { radii, .. } => finite(&corners(radii)),
        Edit::Spacing { spacing, .. } => finite(&[*spacing]),
        Edit::Padding { padding, .. } => finite(padding),
        Edit::Create { layer, .. } => {
            finite(&[layer.x, layer.y, layer.width.unwrap_or_default(), layer.height.unwrap_or_default()])
        }
        Edit::Fills { .. }
        | Edit::Reorder { .. }
        | Edit::Text { .. }
        | Edit::Visible { .. }
        | Edit::Boolean { .. }
        | Edit::Duplicate { .. }
        | Edit::Delete { .. }
        | Edit::Reparent { .. } => true,
    }
}

fn corners(r: &CornerRadii) -> [f32; 4] {
    [r.top_left, r.top_right, r.bottom_right, r.bottom_left]
}

struct Check<'a, 'w> {
    node: &'a DesignNode,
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
            Edit::Fills { fills, .. } => self.fills(fills),
            Edit::Spacing { spacing, .. } => {
                let Some(al) = node.editable_layout() else {
                    self.not_a_container();
                    return true;
                };
                if al.has_auto_spacing() {
                    self.warn(
                        Rule::NoEffect,
                        "The children are spread out automatically, so their spacing is not used.",
                    );
                } else if al.spacing != *spacing {
                    self.dimension(TokenCategory::Spacing, "Spacing", spacing.abs());
                }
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
                let mut seen: Vec<f32> = Vec::new();
                for (new, old) in padding.iter().zip(al.padding) {
                    if *new != old && !seen.contains(new) {
                        seen.push(*new);
                        self.dimension(TokenCategory::Spacing, "Padding", *new);
                    }
                }
                al.padding != *padding
            }
            // Refused before this.
            Edit::Create { .. } | Edit::Duplicate { .. } | Edit::Delete { .. } | Edit::Reparent { .. } => true,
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
            let fills = self
                .placed_by()
                .and_then(|p| p.auto_layout.as_ref())
                .is_some_and(|al| {
                    if al.main_axis() == a {
                        node.fills_main_axis()
                    } else {
                        node.fills_cross_axis()
                    }
                });
            let hugs = if node.node_type == "TEXT" {
                match node.text_sizing() {
                    TextSizing::AutoWidth => true,
                    TextSizing::AutoHeight => a == 1,
                    TextSizing::Fixed => false,
                }
            } else {
                node.auto_layout.as_ref().is_some_and(|al| al.hugs(a))
            };
            if fills {
                self.warn(
                    Rule::Detaches,
                    format!("The {axis} fills the parent now, and would become fixed."),
                );
            } else if hugs {
                self.warn(
                    Rule::Detaches,
                    format!("The {axis} follows the content now, and would become fixed."),
                );
            }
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

    fn fills(&mut self, fills: &[Paint]) -> bool {
        let valid = |c: &Color, opacity: f32| {
            [c.r, c.g, c.b, c.a, opacity]
                .iter()
                .all(|v| (0.0..=1.0).contains(v))
        };
        let mut invalid = false;
        if !fills.iter().all(finite_transform) {
            self.error(Rule::InvalidValue, "Numbers must be finite.");
        }
        for paint in fills {
            match paint {
                Paint::Solid { color, opacity, visible, variable_ref, .. } => {
                    if !valid(color, *opacity) {
                        invalid = true;
                    } else if *visible && variable_ref.is_none() && !self.node.fills.contains(paint)
                    {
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
        self.node.fills != fills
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
