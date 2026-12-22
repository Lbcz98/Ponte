//! Size, position, alignment and spacing of one layer as CSS and Tailwind 2 classes.
//!
//! The mapping is the one `ponte-layout`'s CSS-Native solver assumes: a filling child is
//! `flex: 1 1 0`, every other child is `flex: none`, sizes that follow the content are left out,
//! and children outside the flow are absolutely positioned from their constraints.
//!
//! Spacing belongs to the container. Where `gap` cannot express it (the legacy baseline, or
//! negative spacing) it becomes a margin rule for the children.

use std::fmt::Write;

use ponte_core::{
    AutoLayout, AutoLayoutDirection, Color, CssBaseline, DesignNode, Guid, LayoutConstraint,
    Paint, TextSizing, TokenCategory,
};

use crate::codegen::{css_dim_or_var, fmt_dim, trim_number, Snippet};
use crate::matcher::match_dimension;
use crate::workspace::DesignSystemWorkspace;

/// Looks up layers of the document a node belongs to.
pub type NodeLookup<'g, 'a> = &'g dyn Fn(&Guid) -> Option<&'a DesignNode>;

/// The spacing scale of Tailwind 2, in quarters of a rem.
const TAILWIND_SPACING: [f32; 34] = [
    0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 14.0,
    16.0, 20.0, 24.0, 28.0, 32.0, 36.0, 40.0, 44.0, 48.0, 52.0, 56.0, 60.0, 64.0, 72.0, 80.0, 96.0,
];

const AXES: [(&str, &str); 2] = [("width", "w"), ("height", "h")];

/// `prefix` with a step of Tailwind's spacing scale, or an arbitrary value when no step fits.
pub(crate) fn tw_space(prefix: &str, px: f32, ws: &DesignSystemWorkspace) -> String {
    let root = ws.platform.root_font_size;
    let step = px.abs() / if root > 0.0 { root } else { 16.0 } * 4.0;
    match TAILWIND_SPACING.iter().find(|s| (**s - step).abs() < 0.01) {
        Some(step) if px < 0.0 => format!("-{prefix}-{step}"),
        Some(step) => format!("{prefix}-{step}"),
        None => format!("{prefix}-[{}]", fmt_dim(px, ws)),
    }
}

/// The layer that surrounds `node` in the generated markup. Components and top-level layers stand
/// on their own.
fn container<'a>(node: &DesignNode, get: NodeLookup<'_, 'a>) -> Option<&'a DesignNode> {
    if node.node_type == "SYMBOL" || node.is_state_group {
        return None;
    }
    let parent = node.parent.and_then(|p| get(&p))?;
    (parent.holds_layers() && parent.node_type != "SECTION" && !parent.is_state_group)
        .then_some(parent)
}

fn is_flex(al: &AutoLayout) -> bool {
    al.direction != AutoLayoutDirection::Grid
}

pub(crate) fn write_box(node: &DesignNode, get: NodeLookup<'_, '_>, out: &mut Snippet<'_>) {
    // An instance without its own layout or children uses its component's.
    let component = (node.node_type == "INSTANCE")
        .then(|| node.overridden_symbol_id.or(node.symbol_id))
        .flatten()
        .and_then(|id| get(&id));
    let layout = node
        .auto_layout
        .as_ref()
        .or_else(|| component?.auto_layout.as_ref());
    let own_children = &node.children;
    let children: Vec<&DesignNode> = match component {
        Some(c) if own_children.is_empty() => &c.children,
        _ => own_children,
    }
    .iter()
    .filter_map(get)
    .filter(|c| c.visible)
    .collect();
    let flex = layout.filter(|al| is_flex(al));
    let parent = container(node, get);

    let is_text = node.node_type == "TEXT";
    let mut follows_content = [0, 1].map(|a| match node.text_sizing() {
        _ if !is_text => flex.is_some_and(|al| al.hugs(a)),
        TextSizing::AutoWidth => true,
        TextSizing::AutoHeight => a == 1,
        TextSizing::Fixed => false,
    });
    let place = match parent {
        None => Place::default(),
        Some(p) => match p.auto_layout.as_ref().filter(|al| is_flex(al)) {
            Some(al) if !node.layout_child.absolute => in_flow(node, al),
            _ => positioned(node, p),
        },
    };
    for a in 0..2 {
        follows_content[a] |= place.sized[a];
    }

    if node.width > 0.0 {
        out.scale_note("width", node.width);
    }
    let own = [node.width, node.height];
    let mut has_fixed_size = false;
    for (a, (property, class)) in AXES.into_iter().enumerate() {
        if !follows_content[a] && own[a] > 0.0 {
            has_fixed_size = true;
            out.length(property, class, own[a]);
        }
        let (min, max) = node.size_limits(a);
        for (bound, value) in [("min", min), ("max", max)] {
            if let Some(v) = value {
                out.length(&format!("{bound}-{property}"), &format!("{bound}-{class}"), v);
            }
        }
    }
    place.write(out);

    // Positioned children need a positioned parent.
    if !place.absolute
        && node.holds_layers()
        && children.iter().any(|c| flex.is_none() || c.layout_child.absolute)
    {
        out.rule("position: relative", "relative");
    }
    if node.clips_content {
        out.rule("overflow: hidden", "overflow-hidden");
    }
    let border = node.stroke_inset();
    if border > 0.0 {
        write_border(node, border, out);
    } else {
        write_outline(node, out);
    }
    if let Some(al) = flex {
        // Outside a flex container, `display: flex` would fill the available width.
        let inline = parent.is_none() && al.hugs(0);
        write_flex(al, inline, &children, out);
        if has_fixed_size && (border > 0.0 || al.padding.iter().any(|p| *p > 0.0)) {
            out.rule("box-sizing: border-box", "box-border");
        }
    } else if layout.is_some() {
        out.notes.push(
            "Grid layout is not translated: its children are positioned absolutely, where the \
             design shows them."
                .into(),
        );
    }
    write_transform(node, out);
    if is_text {
        write_text_flow(node, out);
    }
}

/// How the surrounding layer places a node.
#[derive(Default)]
struct Place {
    absolute: bool,
    /// Axes whose size comes from the declarations below instead of from `width` or `height`.
    sized: [bool; 2],
    rules: Vec<(String, String)>,
    lengths: Vec<(&'static str, &'static str, f32)>,
}

impl Place {
    fn rule(&mut self, css: impl Into<String>, class: impl Into<String>) {
        self.rules.push((css.into(), class.into()));
    }

    fn write(&self, out: &mut Snippet<'_>) {
        for (css, class) in &self.rules {
            out.rule(css, class);
        }
        for (property, class, px) in &self.lengths {
            out.length(property, class, *px);
        }
    }
}

fn align_keyword(align: &str) -> (&'static str, &'static str) {
    match align {
        "CENTER" => ("center", "center"),
        "MAX" => ("flex-end", "end"),
        "BASELINE" => ("baseline", "baseline"),
        _ => ("flex-start", "start"),
    }
}

fn in_flow(node: &DesignNode, al: &AutoLayout) -> Place {
    let mut place = Place::default();
    let main = al.main_axis();
    if node.fills_main_axis() {
        place.sized[main] = true;
        place.rule("flex: 1 1 0", "flex-1");
    } else {
        place.rule("flex: none", "flex-none");
    }
    if node.fills_cross_axis() {
        place.sized[1 - main] = true;
        place.rule("align-self: stretch", "self-stretch");
    } else {
        let align = node.cross_align(al);
        if align != al.counter_align.as_deref().unwrap_or("MIN") {
            let (css, class) = align_keyword(align);
            // Tailwind 2 has no class for a baseline-aligned child.
            let class = if class == "baseline" {
                String::new()
            } else {
                format!("self-{class}")
            };
            place.rule(format!("align-self: {css}"), class);
        }
    }
    place
}

fn positioned(node: &DesignNode, parent: &DesignNode) -> Place {
    let mut place = Place {
        absolute: true,
        ..Place::default()
    };
    place.rule("position: absolute", "absolute");
    let lc = &node.layout_child;
    // Children of a group or a grid do not follow their constraints.
    let constraints = if parent.is_group() || parent.auto_layout.as_ref().is_some_and(|al| !is_flex(al)) {
        [LayoutConstraint::Min; 2]
    } else {
        [lc.horizontal, lc.vertical]
    };
    let border = parent.stroke_inset();
    let own = [node.width, node.height];
    let position = [node.transform.m02, node.transform.m12];
    let extent = [parent.width, parent.height];
    let edges = [
        ["left", "right", "margin-left", "ml"],
        ["top", "bottom", "margin-top", "mt"],
    ];
    for a in 0..2 {
        // Offsets are relative to the parent's padding box, inside any border.
        let room = extent[a] - 2.0 * border;
        let lead = position[a] - border;
        let trail = room - lead - own[a];
        let [start, end, margin, margin_class] = edges[a];
        match constraints[a] {
            LayoutConstraint::Max => place.lengths.push((end, end, trail)),
            LayoutConstraint::Center => {
                place.rule(format!("{start}: 50%"), format!("{start}-1/2"));
                place.lengths.push((margin, margin_class, lead - room * 0.5));
            }
            LayoutConstraint::Stretch if node.axis_aligned() => {
                place.sized[a] = true;
                place.lengths.push((start, start, lead));
                place.lengths.push((end, end, trail));
            }
            LayoutConstraint::Scale if room > 0.0 => {
                let percent = |v: f32| format!("{}%", trim_number(v / room * 100.0));
                let offset = percent(lead);
                place.rule(format!("{start}: {offset}"), format!("{start}-[{offset}]"));
                if node.axis_aligned() {
                    place.sized[a] = true;
                    let size = percent(own[a]);
                    let (property, class) = AXES[a];
                    place.rule(format!("{property}: {size}"), format!("{class}-[{size}]"));
                }
            }
            _ => place.lengths.push((start, start, lead)),
        }
    }
    place
}

fn write_flex(al: &AutoLayout, inline: bool, children: &[&DesignNode], out: &mut Snippet<'_>) {
    if inline {
        out.rule("display: inline-flex", "inline-flex");
    } else {
        out.rule("display: flex", "flex");
    }
    if al.main_axis() == 0 {
        out.rule("flex-direction: row", "flex-row");
    } else {
        out.rule("flex-direction: column", "flex-col");
    }
    match al.primary_align.as_deref() {
        _ if al.has_auto_spacing() => {
            out.rule("justify-content: space-between", "justify-between");
        }
        Some("CENTER") => out.rule("justify-content: center", "justify-center"),
        Some("MAX") => out.rule("justify-content: flex-end", "justify-end"),
        _ => {}
    }
    // Always written, because the CSS default would stretch the children.
    let counter = al.counter_align.as_deref().unwrap_or("MIN");
    let (css, class) = align_keyword(counter);
    out.rule(format!("align-items: {css}"), format!("items-{class}"));
    if al.wraps() {
        out.rule("flex-wrap: wrap", "flex-wrap");
        let (css, class) = match counter {
            _ if al.has_auto_line_spacing() => ("space-between", "between"),
            "CENTER" => ("center", "center"),
            "MAX" => ("flex-end", "end"),
            _ => ("flex-start", "start"),
        };
        out.rule(format!("align-content: {css}"), format!("content-{class}"));
    }
    let padding = write_spacing(al, children, out);
    write_padding(padding, out);
}

/// Writes the space between children and returns the padding the container still needs.
fn write_spacing(al: &AutoLayout, children: &[&DesignNode], out: &mut Snippet<'_>) -> [f32; 4] {
    let ws = out.ws;
    let legacy = ws.platform.css_baseline == CssBaseline::Legacy;
    let wrap = al.wraps();
    let spacing = if al.has_auto_spacing() { 0.0 } else { al.spacing };
    let lines = if wrap { al.counter_spacing.max(0.0) } else { 0.0 };
    let mut padding = al.padding;

    let mut value = |label: &str, px: f32| {
        if px == 0.0 {
            return "0".to_string();
        }
        let m = match_dimension(ws, TokenCategory::Spacing, px);
        let css = css_dim_or_var(px, &m, ws);
        out.token(label, m);
        css
    };
    let main_css = value("spacing", spacing);
    let lines_css = value("line spacing", lines);
    let vertical = al.main_axis() == 1;

    // Without children to carry the space, there is none to give back.
    let has_flow = children.iter().any(|c| !c.layout_child.absolute);
    if wrap && legacy && !has_flow {
        return padding;
    }
    if wrap && legacy && (spacing > 0.0 || lines > 0.0) {
        // Every child carries the space to its right and below it. The container gives the same
        // amount back from its padding, so lines break and align as they do with `gap`.
        let gap = spacing.max(0.0);
        let right = if gap > 0.0 { main_css.as_str() } else { "0" };
        let spaced = children_selector(children, false);
        out.child_rule(&spaced, &format!("margin: 0 {right} {lines_css} 0"));
        out.notes.push(
            "Tailwind 2 has no margin utility for wrapped children: use the child rule from the CSS."
                .into(),
        );
        for (side, name, given) in [(1, "right", gap), (2, "bottom", lines)] {
            if given > padding[side] {
                out.notes.push(format!(
                    "The {name} padding ({}) is smaller than the space between children ({}). \
                     Without `gap`, move the flex rules and the children to an inner element with \
                     `margin-{name}: {}`.",
                    fmt_dim(padding[side], ws),
                    fmt_dim(given, ws),
                    fmt_dim(padding[side] - given, ws),
                ));
            }
            padding[side] = (padding[side] - given).max(0.0);
        }
    } else if !legacy && (spacing > 0.0 || lines > 0.0) {
        let gap = spacing.max(0.0);
        if wrap && lines != gap {
            let column = if gap > 0.0 { main_css.as_str() } else { "0" };
            out.css_line(&format!("gap: {lines_css} {column}"));
            out.class(tw_space("gap-x", gap, ws));
            out.class(tw_space("gap-y", lines, ws));
        } else {
            out.css_line(&format!("gap: {main_css}"));
            out.class(tw_space("gap", gap, ws));
        }
    }

    // `gap` cannot be negative, and the legacy baseline has none.
    if spacing < 0.0 || (legacy && !wrap && spacing > 0.0) {
        let margin = if vertical { "margin-top" } else { "margin-left" };
        let spaced = children_selector(children, true);
        out.child_rule(&spaced, &format!("{margin}: {main_css}"));
        if spaced == "> * + *" {
            out.class(tw_space(if vertical { "space-y" } else { "space-x" }, spacing, ws));
        } else {
            out.notes.push(
                "Tailwind's `space-x` and `space-y` would also move the absolutely positioned \
                 children: use the child rule from the CSS."
                    .into(),
            );
        }
    }
    padding
}

/// Selects the children in the flow, without the first one if `after_first`.
fn children_selector(children: &[&DesignNode], after_first: bool) -> String {
    let is_absolute = |c: &&DesignNode| c.layout_child.absolute;
    if !children.iter().any(is_absolute) {
        return if after_first { "> * + *" } else { "> *" }.into();
    }
    // Positions that `:nth-child` counts from 1.
    let first = children.iter().position(|c| !is_absolute(c)).unwrap_or(0) + 1;
    let mut selector = if after_first {
        format!("> :nth-child(n + {})", first + 1)
    } else {
        "> *".into()
    };
    for (i, child) in children.iter().enumerate() {
        if is_absolute(child) && !(after_first && i < first) {
            let _ = write!(selector, ":not(:nth-child({}))", i + 1);
        }
    }
    selector
}

fn write_padding(padding: [f32; 4], out: &mut Snippet<'_>) {
    let [top, right, bottom, left] = padding.map(|p| p.max(0.0));
    if [top, right, bottom, left] == [0.0; 4] {
        return;
    }
    let ws = out.ws;
    let sides = [top, right, bottom, left].map(|p| fmt_dim(p, ws));
    let css = if sides.iter().all(|s| *s == sides[0]) {
        sides[0].clone()
    } else {
        sides.join(" ")
    };
    out.css_line(&format!("padding: {css}"));
    let mut class = |prefix: &str, px: f32| {
        if px > 0.0 {
            out.class(tw_space(prefix, px, ws));
        }
    };
    if top == bottom && left == right {
        if top == left {
            class("p", top);
        } else {
            class("py", top);
            class("px", left);
        }
    } else {
        class("pt", top);
        class("pr", right);
        class("pb", bottom);
        class("pl", left);
    }
}

fn stroke_color(node: &DesignNode) -> Option<Color> {
    node.strokes.iter().rev().find_map(|p| match p {
        Paint::Solid {
            color,
            opacity,
            visible: true,
            ..
        } => Some(color.with_opacity(*opacity)),
        _ => None,
    })
}

/// A stroke that takes no space is a shadow without blur, inside or outside the box.
fn write_outline(node: &DesignNode, out: &mut Snippet<'_>) {
    let boxed = matches!(
        node.node_type.as_str(),
        "FRAME" | "RECTANGLE" | "ROUNDED_RECTANGLE" | "ELLIPSE" | "SYMBOL" | "INSTANCE"
    );
    let width = node.stroke_weight;
    let Some(color) = stroke_color(node).filter(|_| boxed && width > 0.0) else {
        return;
    };
    let (css_color, hex) = (color.to_css_rgba(), color.to_hex_rgba());
    let ring = |inset: bool, px: f32| {
        let inset = if inset { "inset " } else { "" };
        format!("{inset}0 0 0 {}", fmt_dim(px, out.ws))
    };
    let rings = match node.stroke_align.as_deref() {
        Some("OUTSIDE") => vec![ring(false, width)],
        Some("CENTER") => vec![ring(true, width * 0.5), ring(false, width * 0.5)],
        _ => vec![ring(true, width)],
    };
    let shadow = |color: &str| {
        let parts: Vec<String> = rings.iter().map(|r| format!("{r} {color}")).collect();
        parts.join(", ")
    };
    let class = shadow(&hex).replace(", ", ",").replace(' ', "_");
    let css = format!("box-shadow: {}", shadow(&css_color));
    out.rule(css, format!("shadow-[{class}]"));
}

fn write_border(node: &DesignNode, width: f32, out: &mut Snippet<'_>) {
    let color = stroke_color(node);
    // An invisible or unsupported stroke still takes its space.
    let css = color.map_or("transparent".into(), |c| c.to_css_rgba());
    let class = color.map_or("transparent".into(), |c| format!("[{}]", c.to_hex_rgba()));
    let width = fmt_dim(width, out.ws);
    out.rule(
        format!("border: {width} solid {css}"),
        format!("border-[{width}] border-solid border-{class}"),
    );
}

fn write_transform(node: &DesignNode, out: &mut Snippet<'_>) {
    let t = node.transform;
    let linear = [t.m00, t.m10, t.m01, t.m11];
    if linear.iter().zip([1.0, 0.0, 0.0, 1.0]).all(|(v, one)| (v - one).abs() < 1e-4) {
        return;
    }
    let [a, b, c, d] = linear.map(trim_number);
    out.css_line(&format!("transform: matrix({a}, {b}, {c}, {d}, 0, 0)"));
    out.css_line("transform-origin: 0 0");
    out.notes.push("Tailwind has no class for this rotation: use the transform from the CSS.".into());
}

fn write_text_flow(node: &DesignNode, out: &mut Snippet<'_>) {
    let breaks = node.text.as_deref().is_some_and(|t| t.contains(['\n', '\u{2028}']));
    let style = node.text_style.as_ref();
    let limit = style
        // Auto-width text is never cut, only text after a line break.
        .filter(|_| node.text_sizing() != TextSizing::AutoWidth || breaks)
        .and_then(|s| {
            let line = s.resolved_line_height_px().or(s.font_size.map(|size| size * 1.2));
            s.line_limit(node.height, line.unwrap_or(0.0))
        });
    match limit {
        Some(1) if !breaks => {
            out.css_line("white-space: nowrap");
            out.css_line("overflow: hidden");
            out.css_line("text-overflow: ellipsis");
            out.class("truncate");
        }
        Some(n) => {
            out.css_line("overflow: hidden");
            out.css_line("display: -webkit-box");
            out.css_line("-webkit-box-orient: vertical");
            out.css_line(&format!("-webkit-line-clamp: {n}"));
            out.class("overflow-hidden");
            out.notes.push(format!(
                "Tailwind 2 has no class for text cut off after {n} lines: use the line clamp from the CSS."
            ));
        }
        None => {}
    }
    match (node.text_sizing(), breaks) {
        _ if limit == Some(1) && !breaks => {}
        (TextSizing::AutoWidth, false) => out.rule("white-space: nowrap", "whitespace-nowrap"),
        (TextSizing::AutoWidth, true) => out.rule("white-space: pre", "whitespace-pre"),
        (_, true) => out.rule("white-space: pre-wrap", "whitespace-pre-wrap"),
        (_, false) => {}
    }
    let align = node.text_style.as_ref().and_then(|s| s.align_horizontal.as_deref());
    match align {
        Some("CENTER") => out.rule("text-align: center", "text-center"),
        Some("RIGHT") => out.rule("text-align: right", "text-right"),
        Some("JUSTIFIED") => out.rule("text-align: justify", "text-justify"),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use ponte_core::{Matrix2D, TextStyle};

    use super::*;
    use crate::codegen::{generate_node_snippets, NodeCodeSnippets};

    const HUG: &str = "RESIZE_TO_FIT_WITH_IMPLICIT_SIZE";

    fn id(n: u32) -> Guid {
        Guid::new(1, n)
    }

    fn node(n: u32, kind: &str, rect: [f32; 4]) -> DesignNode {
        let mut node = DesignNode::empty(id(n), kind);
        node.name = format!("Layer {n}");
        [node.transform.m02, node.transform.m12, node.width, node.height] = rect;
        node
    }

    fn row(spacing: f32) -> AutoLayout {
        AutoLayout {
            spacing,
            primary_sizing: Some("FIXED".into()),
            ..AutoLayout::default()
        }
    }

    /// Snippets of `nodes[of]`, with every other node as a child of the first.
    fn snippets(mut nodes: Vec<DesignNode>, of: usize, baseline: CssBaseline) -> NodeCodeSnippets {
        let root = nodes[0].guid;
        nodes[0].children = nodes[1..].iter().map(|n| n.guid).collect();
        for child in &mut nodes[1..] {
            child.parent = Some(root);
        }
        let mut ws = DesignSystemWorkspace::new();
        ws.platform.css_baseline = baseline;
        let get = |g: &Guid| nodes.iter().find(|n| n.guid == *g);
        generate_node_snippets(&nodes[of], &get, None, &ws)
    }

    #[track_caller]
    fn has(text: &str, parts: &[&str]) {
        for part in parts {
            assert!(text.contains(part), "missing `{part}` in:\n{text}");
        }
    }

    #[test]
    fn alignment_and_padding_are_always_written() {
        let mut frame = node(1, "FRAME", [0.0, 0.0, 300.0, 100.0]);
        let mut al = row(12.0);
        al.primary_align = Some("MAX".into());
        al.counter_align = Some("CENTER".into());
        al.padding = [8.0, 16.0, 8.0, 16.0];
        frame.auto_layout = Some(al);
        let sn = snippets(vec![frame.clone()], 0, CssBaseline::Modern);
        has(
            &sn.css,
            &[
                "width: 300px;",
                "display: flex;",
                "justify-content: flex-end;",
                "align-items: center;",
                "gap: 12px;",
                "padding: 8px 16px 8px 16px;",
                "box-sizing: border-box;",
            ],
        );
        has(&sn.tailwind, &["justify-end", "items-center", "gap-3", "py-2 px-4"]);
        assert_eq!(sn.child_css, None);

        // Auto spacing ignores the stored number.
        frame.auto_layout.as_mut().unwrap().primary_align = Some("SPACE_EVENLY".into());
        let sn = snippets(vec![frame], 0, CssBaseline::Modern);
        has(&sn.css, &["justify-content: space-between;"]);
        assert!(!sn.css.contains("gap"), "{}", sn.css);
    }

    #[test]
    fn sizes_that_follow_the_content_or_the_parent_are_left_out() {
        let mut parent = node(1, "FRAME", [0.0, 0.0, 300.0, 100.0]);
        parent.auto_layout = Some(row(0.0));
        let mut hugging = node(2, "FRAME", [0.0, 0.0, 80.0, 40.0]);
        let mut al = row(0.0);
        al.primary_sizing = Some(HUG.into());
        al.counter_sizing = Some(HUG.into());
        hugging.auto_layout = Some(al);
        let mut filling = node(3, "RECTANGLE", [80.0, 0.0, 220.0, 100.0]);
        filling.layout_child.grow = 1.0;
        filling.layout_child.align_self = Some("STRETCH".into());
        filling.layout_child.min_width = Some(50.0);
        let mut text = node(4, "TEXT", [0.0, 0.0, 90.0, 20.0]);
        text.text = Some("Label".into());
        text.text_style = Some(TextStyle {
            auto_resize: Some("WIDTH_AND_HEIGHT".into()),
            align_horizontal: Some("CENTER".into()),
            font_size: Some(16.0),
            line_height_px: Some(150.0),
            line_height_unit: Some("PERCENT".into()),
            ..TextStyle::default()
        });
        let nodes = vec![parent, hugging, filling, text];

        let sn = snippets(nodes.clone(), 1, CssBaseline::Legacy);
        has(&sn.css, &["flex: none;", "display: flex;"]);
        assert!(!sn.css.contains("width") && !sn.css.contains("height"), "{}", sn.css);

        let sn = snippets(nodes.clone(), 2, CssBaseline::Legacy);
        has(&sn.css, &["flex: 1 1 0;", "align-self: stretch;", "min-width: 50px;"]);
        assert!(!sn.css.contains("height"), "{}", sn.css);
        has(&sn.tailwind, &["flex-1", "self-stretch", "min-w-[50px]"]);

        let sn = snippets(nodes, 3, CssBaseline::Legacy);
        has(&sn.css, &["white-space: nowrap;", "text-align: center;", "line-height: 24px;"]);
        assert!(!sn.css.contains("width:"), "{}", sn.css);
    }

    #[test]
    fn truncated_text_ends_in_an_ellipsis() {
        let parent = node(1, "FRAME", [0.0, 0.0, 300.0, 100.0]);
        let mut text = node(2, "TEXT", [0.0, 0.0, 90.0, 20.0]);
        text.text = Some("A long label".into());
        text.text_style = Some(TextStyle {
            auto_resize: Some("HEIGHT".into()),
            truncate: true,
            max_lines: Some(1),
            ..TextStyle::default()
        });
        let with = |change: &dyn Fn(&mut DesignNode)| {
            let mut text = text.clone();
            change(&mut text);
            snippets(vec![parent.clone(), text], 1, CssBaseline::Legacy)
        };
        let ellipsis = ["white-space: nowrap;", "overflow: hidden;", "text-overflow: ellipsis;"];
        let sn = with(&|_| {});
        has(&sn.css, &ellipsis);
        has(&sn.tailwind, &["truncate"]);
        // A fixed box of one line without a number of lines.
        let sn = with(&|t| {
            let style = t.text_style.as_mut().unwrap();
            (style.auto_resize, style.max_lines, style.font_size) = (None, None, Some(16.0));
        });
        has(&sn.css, &ellipsis);
        let sn = with(&|t| t.text_style.as_mut().unwrap().max_lines = Some(2));
        has(&sn.css, &["-webkit-line-clamp: 2;", "display: -webkit-box;"]);
        assert!(sn.layout_notes.iter().any(|n| n.contains("2 lines")), "{:?}", sn.layout_notes);

        let sn = with(&|t| t.text_style.as_mut().unwrap().truncate = false);
        has(&sn.css, &["line-height: normal;"]);
        assert!(!sn.css.contains("overflow"), "{}", sn.css);
    }

    #[test]
    fn legacy_spacing_is_a_working_child_rule() {
        let mut frame = node(1, "FRAME", [0.0, 0.0, 300.0, 100.0]);
        frame.auto_layout = Some(row(12.0));
        let flow = node(2, "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
        let sn = snippets(vec![frame.clone(), flow.clone()], 0, CssBaseline::Legacy);
        assert_eq!(
            sn.child_css.as_deref(),
            Some(".layer-1 > * + * { margin-left: 12px; }\n")
        );
        has(&sn.tailwind, &["space-x-3"]);

        // Absolutely positioned children must keep their place, and must not count as the first.
        let mut badge = node(3, "RECTANGLE", [5.0, 5.0, 10.0, 10.0]);
        badge.layout_child.absolute = true;
        let mut dot = badge.clone();
        dot.guid = id(4);
        let mut last = flow.clone();
        last.guid = id(5);
        let sn = snippets(vec![frame, badge, flow, dot, last], 0, CssBaseline::Legacy);
        assert_eq!(
            sn.child_css.as_deref(),
            Some(".layer-1 > :nth-child(n + 3):not(:nth-child(3)) { margin-left: 12px; }\n")
        );
        has(&sn.css, &["position: relative;"]);
        assert!(!sn.tailwind.contains("space-x"), "{}", sn.tailwind);
        assert_eq!(sn.layout_notes.len(), 1);
    }

    #[test]
    fn negative_spacing_never_uses_gap() {
        let mut frame = node(1, "FRAME", [0.0, 0.0, 300.0, 100.0]);
        let mut al = row(-8.0);
        al.direction = AutoLayoutDirection::Vertical;
        frame.auto_layout = Some(al);
        for baseline in [CssBaseline::Modern, CssBaseline::Legacy] {
            let sn = snippets(vec![frame.clone()], 0, baseline);
            assert!(!sn.css.contains("gap"), "{}", sn.css);
            has(sn.child_css.as_deref().unwrap(), &["> * + * { margin-top: -8px; }"]);
            has(&sn.tailwind, &["-space-y-2"]);
        }
    }

    #[test]
    fn wrapped_rows_space_both_axes() {
        let mut frame = node(1, "FRAME", [0.0, 0.0, 300.0, 100.0]);
        let mut al = row(12.0);
        al.wrap = true;
        al.counter_spacing = 4.0;
        al.padding = [20.0; 4];
        frame.auto_layout = Some(al);
        let sn = snippets(vec![frame.clone()], 0, CssBaseline::Modern);
        has(&sn.css, &["flex-wrap: wrap;", "gap: 4px 12px;", "padding: 20px;"]);
        has(&sn.tailwind, &["gap-x-3", "gap-y-1", "p-5"]);

        let empty = snippets(vec![frame.clone()], 0, CssBaseline::Legacy);
        has(&empty.css, &["padding: 20px;"]);
        let child = node(2, "RECTANGLE", [0.0, 0.0, 20.0, 20.0]);
        let sn = snippets(vec![frame.clone(), child.clone()], 0, CssBaseline::Legacy);
        assert!(!sn.css.contains("gap"), "{}", sn.css);
        has(&sn.css, &["padding: 20px 8px 16px 20px;"]);
        has(sn.child_css.as_deref().unwrap(), &["> * { margin: 0 12px 4px 0; }"]);

        frame.auto_layout.as_mut().unwrap().padding = [0.0; 4];
        let sn = snippets(vec![frame, child], 0, CssBaseline::Legacy);
        has(&sn.layout_notes.join("\n"), &["margin-right: -12px", "margin-bottom: -4px"]);
    }

    #[test]
    fn layers_outside_the_flow_follow_their_constraints() {
        let mut frame = node(1, "FRAME", [0.0, 0.0, 200.0, 100.0]);
        let mut child = node(2, "RECTANGLE", [150.0, 40.0, 40.0, 20.0]);
        child.layout_child.horizontal = LayoutConstraint::Max;
        child.layout_child.vertical = LayoutConstraint::Center;
        let sn = snippets(vec![frame.clone(), child.clone()], 1, CssBaseline::Legacy);
        has(
            &sn.css,
            &["position: absolute;", "right: 10px;", "top: 50%;", "margin-top: -10px;", "width: 40px;"],
        );
        assert!(!sn.css.contains("inset") && !sn.css.contains("left"), "{}", sn.css);

        child.layout_child.horizontal = LayoutConstraint::Stretch;
        child.layout_child.vertical = LayoutConstraint::Scale;
        let sn = snippets(vec![frame.clone(), child.clone()], 1, CssBaseline::Legacy);
        has(&sn.css, &["left: 150px;", "right: 10px;", "top: 40%;", "height: 20%;"]);
        assert!(!sn.css.contains("width"), "{}", sn.css);

        // Grids are not translated, so their children stay where they are.
        frame.auto_layout = Some(AutoLayout {
            direction: AutoLayoutDirection::Grid,
            ..row(8.0)
        });
        let sn = snippets(vec![frame.clone(), child.clone()], 1, CssBaseline::Modern);
        has(&sn.css, &["left: 150px;", "top: 40px;"]);
        let sn = snippets(vec![frame, child], 0, CssBaseline::Modern);
        has(&sn.css, &["position: relative;"]);
        assert!(!sn.css.contains("flex"), "{}", sn.css);
        assert_eq!(sn.layout_notes.len(), 1);
    }

    #[test]
    fn strokes_that_take_no_space_are_still_written() {
        let mut frame = node(1, "RECTANGLE", [0.0, 0.0, 40.0, 40.0]);
        frame.stroke_weight = 2.0;
        frame.strokes = vec![Paint::Solid {
            color: ponte_core::Color::new(1.0, 0.0, 0.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        }];
        let sn = snippets(vec![frame.clone()], 0, CssBaseline::Legacy);
        has(&sn.css, &["box-shadow: inset 0 0 0 2px #ff0000;"]);
        has(&sn.tailwind, &["shadow-[inset_0_0_0_2px_#ff0000]"]);
        assert!(!sn.css.contains("border:"), "{}", sn.css);

        frame.stroke_align = Some("CENTER".into());
        let sn = snippets(vec![frame], 0, CssBaseline::Legacy);
        has(&sn.css, &["box-shadow: inset 0 0 0 1px #ff0000, 0 0 0 1px #ff0000;"]);
    }

    #[test]
    fn rotation_components_and_borders() {
        let mut frame = node(1, "FRAME", [0.0, 0.0, 200.0, 100.0]);
        let mut al = row(0.0);
        al.strokes_take_space = true;
        frame.auto_layout = Some(al);
        frame.stroke_weight = 2.0;
        frame.strokes = vec![Paint::Solid {
            color: ponte_core::Color::new(1.0, 0.0, 0.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        }];
        let mut turned = node(2, "RECTANGLE", [0.0, 0.0, 40.0, 20.0]);
        turned.transform = Matrix2D {
            m00: 0.0,
            m01: -1.0,
            m10: 1.0,
            m11: 0.0,
            ..turned.transform
        };
        let nodes = vec![frame.clone(), turned];
        has(
            &snippets(nodes.clone(), 1, CssBaseline::Legacy).css,
            &["transform: matrix(0, 1, -1, 0, 0, 0);", "transform-origin: 0 0;"],
        );
        has(
            &snippets(nodes, 0, CssBaseline::Legacy).css,
            &["border: 2px solid #ff0000;", "box-sizing: border-box;"],
        );

        // A component stands on its own, wherever it lies on the canvas.
        let component = node(2, "SYMBOL", [40.0, 40.0, 40.0, 20.0]);
        let sn = snippets(vec![frame, component], 1, CssBaseline::Legacy);
        assert!(!sn.css.contains("flex") && !sn.css.contains("position"), "{}", sn.css);
    }
}
