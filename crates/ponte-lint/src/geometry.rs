use std::collections::HashMap;

use ponte_core::{Color, DesignNode, Guid, Matrix2D, Paint, Rect, TextSizing, TextStyle};
use ponte_layout::{GeometryChange, LayoutResult, TextMetrics, MAX_LAYOUT_DEPTH};

use crate::{px, Finding, Rule, Severity};

/// Text boxes include line spacing, so stacked text may share this part of its height.
const TEXT_OVERLAP_ALLOWED: f32 = 0.2;
/// Letters rarely reach the edges of their box, so only this part of a line may be missing.
const LINE_CUT_ALLOWED: f32 = 0.2;
/// Text is too high when at least this part of a line has no room.
const LINE_OVERFLOW_ALLOWED: f32 = 0.5;
/// A background counts when it covers more than this part of the text; it can only be judged when
/// it covers all of it.
const PARTIAL_COVER_ALLOWED: f32 = 0.1;

/// Measures a text layer at the given box width. `None` when this machine cannot, for example
/// because the font is not installed.
pub type TextFit<'f> = &'f mut dyn FnMut(&DesignNode, f32) -> Option<TextMetrics>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeometryOptions {
    /// Differences up to this many pixels are ignored.
    pub tolerance: f32,
    /// What lies behind the checked layers. Without it, text whose background is not one of them
    /// is not checked for contrast.
    pub backdrop: Option<Color>,
    /// WCAG 2 AA by default.
    pub min_contrast: f32,
    /// For text of at least 24 px, or 18.66 px when bold.
    pub min_contrast_large: f32,
}

impl Default for GeometryOptions {
    fn default() -> Self {
        Self {
            tolerance: 0.5,
            backdrop: None,
            min_contrast: 4.5,
            min_contrast_large: 3.0,
        }
    }
}

/// Check the layers at and below `root` where they lie now.
///
/// `solved` replaces the stored geometry, so the result of either layout mode can be checked
/// without writing it to the document. The contents of instances are not checked: they belong to
/// the main component. Opacity of nested layers is multiplied, which is exact unless the layers of
/// one translucent group cover each other.
pub fn lint_geometry<'a>(
    root: Guid,
    get: impl Fn(&Guid) -> Option<&'a DesignNode>,
    solved: Option<&LayoutResult>,
    options: &GeometryOptions,
    fit: TextFit<'_>,
) -> Vec<Finding> {
    let Some(node) = get(&root) else {
        return Vec::new();
    };
    let mut lint = Lint {
        get: &get,
        solved: solved
            .iter()
            .flat_map(|r| &r.changes)
            .map(|c| (c.guid, c))
            .collect(),
        options,
        fit,
        layers: Vec::new(),
        findings: Vec::new(),
    };
    let mut local = lint.place(node);
    // The root's own position does not matter.
    local.matrix.m02 = 0.0;
    local.matrix.m12 = 0.0;
    lint.visit(&local, Matrix2D::identity(), None, 1.0, 0);
    lint.findings
}

/// A layer with its geometry in its parent's coordinate space.
#[derive(Clone, Copy)]
struct Placed<'a> {
    node: &'a DesignNode,
    matrix: Matrix2D,
    size: [f32; 2],
}

impl Placed<'_> {
    fn bounds(&self) -> Rect {
        self.matrix.transform_rect(self.size[0], self.size[1])
    }
}

/// Something painted before the current layer. `None` hides what its color is.
struct Painted {
    rect: Rect,
    color: Option<Color>,
}

struct Lint<'a, 'g, 'f> {
    get: &'g dyn Fn(&Guid) -> Option<&'a DesignNode>,
    solved: HashMap<Guid, &'g GeometryChange>,
    options: &'g GeometryOptions,
    fit: TextFit<'f>,
    layers: Vec<Painted>,
    findings: Vec<Finding>,
}

impl<'a> Lint<'a, '_, '_> {
    fn place(&self, node: &'a DesignNode) -> Placed<'a> {
        let mut matrix = node.transform;
        let mut size = [node.width, node.height];
        if let Some(c) = self.solved.get(&node.guid) {
            matrix.m02 = c.x;
            matrix.m12 = c.y;
            size = [c.width, c.height];
        }
        Placed { node, matrix, size }
    }

    fn report(&mut self, rule: Rule, severity: Severity, guid: Guid, message: String) {
        self.findings.push(Finding::new(rule, severity, guid, message));
    }

    /// Checks a layer and everything in it, in paint order.
    fn visit(&mut self, at: &Placed<'a>, parent: Matrix2D, clip: Option<Rect>, opacity: f32, depth: usize) {
        let node = at.node;
        let world = parent.multiply(at.matrix);
        let rect = world.transform_rect(at.size[0], at.size[1]);
        let opacity = opacity * node.opacity;
        let expand = matches!(
            node.node_type.as_str(),
            "CANVAS" | "FRAME" | "GROUP" | "SECTION" | "SYMBOL"
        ) && depth < MAX_LAYOUT_DEPTH;
        let children: Vec<Placed<'a>> = if expand {
            node.children
                .iter()
                .filter_map(|c| (self.get)(c))
                .filter(|c| c.visible)
                .map(|c| self.place(c))
                .collect()
        } else {
            Vec::new()
        };

        if self.is_collapsed(at, !children.is_empty()) {
            let axis = usize::from(at.size[0] > self.options.tolerance);
            let message = format!(
                "This layer has content, but its {} is {}.",
                ["width", "height"][axis],
                px(at.size[axis])
            );
            self.report(Rule::Collapsed, Severity::Error, node.guid, message);
            // Nothing in it can fit, which would only repeat the same problem.
            return;
        }

        if node.node_type == "TEXT" {
            self.text(at, &world, rect, clip, opacity);
            return;
        }
        self.paint(node, visible_part(rect, clip), opacity);
        // Layers on a page are independent of each other.
        if !node.is_page() {
            self.content(at, &children);
            self.overlaps(at, &children);
        }

        let clip = if node.clips_content {
            Some(visible_part(rect, clip))
        } else {
            clip
        };
        for child in &children {
            self.visit(child, world, clip, opacity, depth + 1);
        }
    }

    fn is_collapsed(&self, at: &Placed<'_>, has_children: bool) -> bool {
        let node = at.node;
        if node.is_page() || at.size.iter().all(|v| *v > self.options.tolerance) {
            return false;
        }
        match node.node_type.as_str() {
            "TEXT" => node.text.as_deref().is_some_and(|t| !t.trim().is_empty()),
            // A shape without a path draws nothing, whatever its fill.
            "VECTOR" | "BOOLEAN_OPERATION" | "STAR" | "POLYGON" | "REGULAR_POLYGON" => false,
            // A flat rectangle with a stroke is a line.
            "RECTANGLE" | "ROUNDED_RECTANGLE" | "ELLIPSE" => {
                node.strokes.is_empty() && node.fills.iter().any(is_visible)
            }
            "INSTANCE" => true,
            _ => has_children || node.fills.iter().any(is_visible),
        }
    }

    /// Children in the flow of `at` that do not fit into it.
    fn content(&mut self, at: &Placed<'a>, children: &[Placed<'a>]) {
        let node = at.node;
        if node.auto_layout.is_none() {
            return;
        }
        let mut worst: Option<(f32, Guid)> = None;
        let mut count = 0;
        for child in children.iter().filter(|c| c.node.in_flow()) {
            let b = child.bounds();
            let excess = (-b.x)
                .max(-b.y)
                .max(b.right() - at.size[0])
                .max(b.bottom() - at.size[1]);
            if excess > self.options.tolerance {
                count += 1;
                if worst.is_none_or(|(most, _)| excess > most) {
                    worst = Some((excess, child.node.guid));
                }
            }
        }
        let Some((excess, child)) = worst else {
            return;
        };
        let children = if count == 1 { "child".into() } else { format!("children ({count})") };
        let (rule, message) = if node.clips_content {
            (Rule::Clipped, format!("This layer cuts off its {children}, by up to {}.", px(excess)))
        } else {
            (Rule::Overflow, format!("This layer is too small for its {children}, by up to {}.", px(excess)))
        };
        self.findings
            .push(Finding::new(rule, Severity::Warning, node.guid, message).with(child));
    }

    /// Children that cover each other although the layout sets them apart, and text on text.
    fn overlaps(&mut self, at: &Placed<'a>, children: &[Placed<'a>]) {
        let layout = at.node.auto_layout.as_ref();
        // Negative spacing is there to make children overlap.
        let apart = layout.is_some_and(|al| al.has_auto_spacing() || al.spacing >= 0.0);
        let is_text = |p: &Placed<'_>| p.node.node_type == "TEXT";
        for (i, a) in children.iter().enumerate() {
            for b in &children[i + 1..] {
                let in_flow = layout.is_some() && a.node.in_flow() && b.node.in_flow();
                if in_flow && !apart || !in_flow && !(is_text(a) && is_text(b)) {
                    continue;
                }
                let (ra, rb) = (a.bounds(), b.bounds());
                let Some(shared) = intersection(ra, rb) else {
                    continue;
                };
                let allowed = if in_flow {
                    self.options.tolerance
                } else {
                    ra.height.min(rb.height) * TEXT_OVERLAP_ALLOWED
                };
                if shared.width > self.options.tolerance && shared.height > allowed {
                    let message = format!(
                        "This layer covers another one by {} × {}.",
                        px(shared.width),
                        px(shared.height)
                    );
                    self.findings.push(
                        Finding::new(Rule::Overlap, Severity::Warning, b.node.guid, message)
                            .with(a.node.guid),
                    );
                }
            }
        }
    }

    fn text(&mut self, at: &Placed<'a>, world: &Matrix2D, rect: Rect, clip: Option<Rect>, opacity: f32) {
        let node = at.node;
        if node.text.as_deref().is_none_or(|t| t.trim().is_empty()) {
            return;
        }
        let tolerance = self.options.tolerance;
        let style = node.text_style.as_ref();
        let line = style.map_or(0.0, |s| {
            s.resolved_line_height_px().unwrap_or(s.font_size.unwrap_or(0.0) * 1.2)
        });
        // Room between the letters and the left and right edges of the box.
        let mut spare = 0.0;
        // An automatic width always fits, and truncated text is made to fit.
        if node.text_sizing() != TextSizing::AutoWidth
            && !style.is_some_and(|s| s.truncate)
            && let Some(needed) = (self.fit)(node, at.size[0])
        {
            if style.and_then(|s| s.align_horizontal.as_deref()) == Some("CENTER") {
                spare = ((at.size[0] - needed.width) * 0.5).max(0.0);
            }
            let excess = [needed.width - at.size[0], needed.height - at.size[1]];
            let allowed = [tolerance, tolerance.max(line * LINE_OVERFLOW_ALLOWED)];
            for ((axis, excess), allowed) in ["wide", "high"].iter().zip(excess).zip(allowed) {
                if excess > allowed {
                    let message = format!("The text is {} too {axis} for its box.", px(excess));
                    self.report(Rule::Overflow, Severity::Warning, node.guid, message);
                }
            }
        }
        let shown = visible_part(rect, clip);
        // Text that is out of view altogether is usually there to be scrolled to.
        if shown.width <= tolerance || shown.height <= tolerance {
            return;
        }
        let [across, down] = [rect.width - shown.width, rect.height - shown.height];
        let cut = across > tolerance.max(spare) || down > tolerance.max(line * LINE_CUT_ALLOWED);
        let hidden = across.max(down);
        // Flow children have been reported by their container.
        let parent = node.parent.and_then(|p| (self.get)(&p));
        let reported = parent
            .is_some_and(|p| p.clips_content && p.auto_layout.is_some() && node.in_flow());
        if cut && !reported {
            let message = format!("{} of this text are cut off.", px(hidden));
            self.report(Rule::Clipped, Severity::Warning, node.guid, message);
        }
        if world.is_axis_aligned() {
            self.contrast(node, shown, opacity);
        }
    }

    fn contrast(&mut self, node: &DesignNode, rect: Rect, opacity: f32) {
        let Some(background) = self.background(rect) else {
            return;
        };
        let mut color = None;
        for paint in node.fills.iter().filter(|p| is_visible(p)) {
            let Some(c) = solid(paint) else { return };
            color = Some(over(c.with_opacity(opacity), color.unwrap_or(background)));
        }
        if !blends_normally(node.blend_mode.as_deref()) {
            return;
        }
        // Invisible text is not there to be read.
        let Some(color) = color.filter(|_| opacity > 0.05) else {
            return;
        };
        let style = node.text_style.as_ref();
        let needed = if is_large(style) {
            self.options.min_contrast_large
        } else {
            self.options.min_contrast
        };
        let ratio = contrast_ratio(color, background);
        if ratio < needed {
            let message = format!(
                "Contrast is {:.1}:1 ({} on {}), below {needed}:1.",
                // Rounded down, so that it never reads as the limit itself.
                (ratio * 10.0).floor() / 10.0,
                color.to_hex_rgba(),
                background.to_hex_rgba()
            );
            self.report(Rule::LowContrast, Severity::Warning, node.guid, message);
        }
    }

    /// The color behind `rect`, if it is one known color.
    fn background(&self, rect: Rect) -> Option<Color> {
        let area = rect.width * rect.height;
        let mut background = self.options.backdrop;
        for layer in &self.layers {
            let covered = intersection(layer.rect, rect).map_or(0.0, |r| r.width * r.height);
            if covered <= area * PARTIAL_COVER_ALLOWED {
                continue;
            }
            background = match layer.color {
                Some(c) if covered < area * 0.99 => {
                    // Text that hangs over the edge of a surface has two backgrounds.
                    if c.a > 0.0 { None } else { background }
                }
                Some(c) if c.a > 0.999 => Some(c),
                Some(c) => background.map(|b| over(c, b)),
                None => None,
            };
        }
        background
    }

    fn paint(&mut self, node: &DesignNode, rect: Rect, opacity: f32) {
        let normal = blends_normally(node.blend_mode.as_deref());
        let is_box = !matches!(
            node.node_type.as_str(),
            "VECTOR" | "BOOLEAN_OPERATION" | "STAR" | "POLYGON" | "REGULAR_POLYGON" | "LINE"
        );
        if opacity <= 0.0 || node.is_mask {
            return;
        }
        for paint in node.fills.iter().filter(|p| is_visible(p)) {
            let color = solid(paint)
                .filter(|_| normal && is_box)
                .map(|c| c.with_opacity(opacity));
            self.layers.push(Painted { rect, color });
        }
        if node.node_type == "INSTANCE" {
            self.layers.push(Painted { rect, color: None });
        }
    }
}

fn blends_normally(mode: Option<&str>) -> bool {
    matches!(mode, None | Some("NORMAL" | "PASS_THROUGH"))
}

fn is_visible(paint: &Paint) -> bool {
    match paint {
        Paint::Solid { visible, opacity, .. }
        | Paint::GradientLinear { visible, opacity, .. }
        | Paint::GradientRadial { visible, opacity, .. }
        | Paint::GradientAngular { visible, opacity, .. }
        | Paint::Image { visible, opacity, .. }
        | Paint::Video { visible, opacity, .. }
        | Paint::Shader { visible, opacity, .. } => *visible && *opacity > 0.0,
        Paint::Other { visible, .. } => *visible,
    }
}

/// The color of a solid paint. Images, gradients and special blend modes have no single color.
fn solid(paint: &Paint) -> Option<Color> {
    match paint {
        Paint::Solid { color, opacity, blend_mode, .. }
            if blends_normally(blend_mode.as_deref()) =>
        {
            Some(color.with_opacity(*opacity))
        }
        _ => None,
    }
}

fn is_large(style: Option<&TextStyle>) -> bool {
    let size = style.and_then(|s| s.font_size).unwrap_or(0.0);
    let bold = style.and_then(|s| s.font_weight).is_some_and(|w| w >= 700);
    size >= 24.0 || bold && size >= 18.66
}

fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let width = a.right().min(b.right()) - x;
    let height = a.bottom().min(b.bottom()) - y;
    (width > 0.0 && height > 0.0).then(|| Rect::new(x, y, width, height))
}

fn visible_part(rect: Rect, clip: Option<Rect>) -> Rect {
    match clip {
        Some(clip) => intersection(rect, clip).unwrap_or_default(),
        None => rect,
    }
}

/// `top` painted over an opaque `bottom`.
fn over(top: Color, bottom: Color) -> Color {
    let mix = |t: f32, b: f32| t * top.a + b * (1.0 - top.a);
    Color::new(
        mix(top.r, bottom.r),
        mix(top.g, bottom.g),
        mix(top.b, bottom.b),
        1.0,
    )
}

/// WCAG 2 contrast ratio of two opaque colors, from 1 to 21.
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    let luminance = |c: Color| {
        let linear = |v: f32| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
