//! `CSS-Native` solver: the whole tree as nested flexboxes, solved by `taffy`.
//!
//! This fixes the CSS mapping that generated code is expected to use:
//!
//! * a filling child is `flex: 1 1 0`, every other child is `flex: none`;
//! * auto-width text is `white-space: nowrap`;
//! * children outside the flow are `position: absolute`, placed from their constraints;
//! * negative spacing becomes a negative leading margin, because `gap` cannot be negative;
//! * strokes only become borders when the design says they take space;
//! * filling children keep the CSS default `min-width: auto`, so they do not shrink below their
//!   content;
//! * rotation is a `transform` with its origin at `0 0`, so it does not affect layout.

use ponte_core::{AutoLayout, LayoutConstraint};
use taffy::prelude::*;
use taffy::{Overflow, Point};

use crate::figma::{
    cross_align, grows, hugs, limits, main_axis, space_between, stretches, stroke_inset, wraps,
};
use crate::measure::{measure_node, text_sizing, TextMeasurer, TextSizing};
use crate::tree::{Item, Kind, LayoutTree};
use crate::{same, GeometryChange, LayoutEdit, LayoutResult};

pub(crate) fn layout(
    tree: &LayoutTree<'_>,
    edits: &[LayoutEdit],
    measurer: &mut dyn TextMeasurer,
) -> LayoutResult {
    let n = tree.items.len();
    let mut remeasure = vec![false; n];
    let mut resized = vec![None; n];
    for edit in edits {
        let Some(idx) = tree.find(edit.guid()) else {
            continue;
        };
        match *edit {
            LayoutEdit::Text(_) => remeasure[idx] = true,
            LayoutEdit::Container(_) => {}
            LayoutEdit::Resize { width, height, .. } => {
                if width.is_finite() && height.is_finite() {
                    resized[idx] = Some([width.max(0.0), height.max(0.0)]);
                }
            }
        }
    }

    let mut result = LayoutResult {
        changes: Vec::new(),
        unsupported: tree.unsupported.clone(),
    };
    if let Some(ids) = solve(tree, &remeasure, &resized, measurer) {
        for (item, solved) in tree.items.iter().zip(ids) {
            let Some([x, y, width, height]) = solved else {
                continue;
            };
            let node = item.node;
            let is_root = item.parent.is_none();
            let (x, y) = if is_root {
                (node.transform.m02, node.transform.m12)
            } else {
                (x, y)
            };
            if !(same(x, node.transform.m02)
                && same(y, node.transform.m12)
                && same(width, node.width)
                && same(height, node.height))
            {
                result.changes.push(GeometryChange {
                    guid: node.guid,
                    x,
                    y,
                    width,
                    height,
                });
            }
        }
    }
    result
}

/// Solved `[x, y, width, height]` per item; `None` for hidden subtrees.
fn solve(
    tree: &LayoutTree<'_>,
    remeasure: &[bool],
    resized: &[Option<[f32; 2]>],
    measurer: &mut dyn TextMeasurer,
) -> Option<Vec<Option<[f32; 4]>>> {
    let n = tree.items.len();
    let mut flex: TaffyTree<usize> = TaffyTree::with_capacity(n);
    flex.disable_rounding();
    let mut ids: Vec<Option<NodeId>> = vec![None; n];

    // Children always come after their parent, so walking backwards builds leaves first.
    for i in (0..n).rev() {
        let item = &tree.items[i];
        if !item.node.visible {
            continue;
        }
        let style = item_style(tree, i, resized[i]);
        let children: Vec<NodeId> = item.children.iter().filter_map(|k| ids[*k]).collect();
        let id = flex.new_with_children(style, &children).ok()?;
        if item.kind == Kind::Text {
            flex.set_node_context(id, Some(i)).ok()?;
        }
        ids[i] = Some(id);
    }

    // A container takes its baseline from its first child, so text anywhere may matter.
    let uses_baselines = tree.items.iter().any(|item| {
        let parent = item.parent.and_then(|p| tree.items[p].auto_layout());
        parent.is_some_and(|al| cross_align(al, item) == "BASELINE")
    });
    let root = (*ids.first()?)?;
    flex.compute_layout_with_measure(root, Size::MAX_CONTENT, |inputs, _, context, style| {
        let text = context.map(|idx| *idx);
        let mut output = taffy::compute_leaf_layout(
            inputs,
            style,
            |_, _| 0.0,
            |known, available| {
                let Some(idx) = text else {
                    return Size::ZERO;
                };
                text_size(&tree.items[idx], remeasure[idx], known, available, measurer)
            },
        );
        if let Some(idx) = text.filter(|_| uses_baselines) {
            let item = &tree.items[idx];
            let wrap_at =
                (text_sizing(item.node) != TextSizing::AutoWidth).then_some(output.size.width);
            let baseline = measure_node(measurer, item.node, wrap_at).baseline;
            output.baselines = taffy::Baselines::from_first(Some(baseline));
        }
        output
    })
    .ok()?;

    let mut solved = Vec::with_capacity(n);
    for (i, id) in ids.iter().enumerate() {
        let hidden_parent = tree.items[i]
            .parent
            .is_some_and(|p| matches!(solved.get(p), Some(None)));
        solved.push(match id {
            Some(id) if !hidden_parent => {
                let l = flex.layout(*id).ok()?;
                Some([l.location.x, l.location.y, l.size.width, l.size.height])
            }
            _ => None,
        });
    }
    Some(solved)
}

fn text_size(
    item: &Item<'_>,
    remeasure: bool,
    known: Size<Option<f32>>,
    available: Size<AvailableSpace>,
    measurer: &mut dyn TextMeasurer,
) -> Size<f32> {
    let node = item.node;
    if text_sizing(node) == TextSizing::AutoWidth {
        let (width, height) = if remeasure {
            let m = measure_node(measurer, node, None);
            (m.width, m.height)
        } else {
            (node.width, node.height)
        };
        return Size {
            width: known.width.unwrap_or(width),
            height: known.height.unwrap_or(height),
        };
    }
    let width = known.width.unwrap_or_else(|| match available.width {
        AvailableSpace::MinContent => measure_node(measurer, node, Some(0.0)).width,
        AvailableSpace::MaxContent => measure_node(measurer, node, None).width,
        AvailableSpace::Definite(w) => {
            let min = measure_node(measurer, node, Some(0.0)).width;
            measure_node(measurer, node, None).width.min(w).max(min)
        }
    });
    let height = known.height.unwrap_or_else(|| {
        if !remeasure && same(width, node.width) {
            node.height
        } else {
            measure_node(measurer, node, Some(width)).height
        }
    });
    Size { width, height }
}

fn item_style(tree: &LayoutTree<'_>, i: usize, resized: Option<[f32; 2]>) -> Style {
    let item = &tree.items[i];
    let node = item.node;
    let own = resized.unwrap_or([node.width, node.height]);
    let sizing = text_sizing(node);
    let mut size: [Dimension; 2] = [0, 1].map(|a| {
        let follows_content = match item.kind {
            Kind::Flex => resized.is_none() && item.auto_layout().is_some_and(|al| hugs(al, a)),
            Kind::Text if a == 0 => resized.is_none() && sizing == TextSizing::AutoWidth,
            Kind::Text => sizing != TextSizing::Fixed,
            _ => false,
        };
        if follows_content { auto() } else { length(own[a]) }
    });

    let mut style = Style {
        display: Display::Flex,
        position: Position::Relative,
        flex_shrink: 0.0,
        ..Style::DEFAULT
    };
    if node.clips_content {
        style.overflow = Point {
            x: Overflow::Hidden,
            y: Overflow::Hidden,
        };
    }
    let (min_w, max_w) = limits(item, 0);
    let (min_h, max_h) = limits(item, 1);
    let limit = |v: Option<f32>| v.map_or(auto(), length);
    style.min_size = Size {
        width: limit(min_w),
        height: limit(min_h),
    };
    style.max_size = Size {
        width: limit(max_w),
        height: limit(max_h),
    };
    if let Some(al) = item.auto_layout() {
        container_style(&mut style, item, al);
    }

    let parent = item.parent.map(|p| &tree.items[p]);
    match parent.map(|p| (p, p.auto_layout())) {
        None => {
            // The root keeps whatever size its own parent gave it.
            if grows(item) || stretches(item) {
                size = own.map(length);
            }
        }
        Some((parent, Some(al))) if item.in_flow() => {
            flow_child_style(&mut style, &mut size, item, parent, al, tree, i);
        }
        Some((parent, _)) => absolute_style(&mut style, &mut size, item, parent, own),
    }
    style.size = Size {
        width: size[0],
        height: size[1],
    };
    style
}

fn align_keyword(align: &str) -> AlignItems {
    match align {
        "CENTER" => AlignItems::CENTER,
        "MAX" => AlignItems::FLEX_END,
        "BASELINE" => AlignItems::BASELINE,
        _ => AlignItems::FLEX_START,
    }
}

fn container_style(style: &mut Style, item: &Item<'_>, al: &AutoLayout) {
    let [top, right, bottom, left] = al.padding;
    style.padding = Rect {
        left: length(left),
        right: length(right),
        top: length(top),
        bottom: length(bottom),
    };
    let border = length(stroke_inset(item));
    style.border = Rect {
        left: border,
        right: border,
        top: border,
        bottom: border,
    };
    let auto_gap = space_between(al.primary_align.as_deref());
    let main_gap = if auto_gap { 0.0 } else { al.spacing.max(0.0) };
    let horizontal = main_axis(al) == 0;
    style.flex_direction = if horizontal {
        FlexDirection::Row
    } else {
        FlexDirection::Column
    };
    style.gap = if horizontal {
        Size {
            width: length(main_gap),
            height: length(if wraps(al) { al.counter_spacing.max(0.0) } else { 0.0 }),
        }
    } else {
        Size {
            width: length(0.0),
            height: length(main_gap),
        }
    };
    style.justify_content = match al.primary_align.as_deref() {
        _ if auto_gap => JustifyContent::SPACE_BETWEEN,
        Some("CENTER") => JustifyContent::CENTER,
        Some("MAX") => JustifyContent::FLEX_END,
        _ => JustifyContent::FLEX_START,
    };
    let counter = al.counter_align.as_deref().unwrap_or("MIN");
    style.align_items = align_keyword(counter);
    if wraps(al) {
        style.flex_wrap = FlexWrap::Wrap;
        style.align_content = match counter {
            _ if space_between(al.counter_align_content.as_deref()) => AlignContent::SPACE_BETWEEN,
            "CENTER" => AlignContent::CENTER,
            "MAX" => AlignContent::FLEX_END,
            _ => AlignContent::FLEX_START,
        };
    }
}

fn flow_child_style(
    style: &mut Style,
    size: &mut [Dimension; 2],
    item: &Item<'_>,
    parent: &Item<'_>,
    al: &AutoLayout,
    tree: &LayoutTree<'_>,
    i: usize,
) {
    let m = main_axis(al);
    if grows(item) {
        size[m] = auto();
        style.flex_grow = 1.0;
        style.flex_shrink = 1.0;
        style.flex_basis = length(0.0);
    }
    style.align_self = Some(if stretches(item) {
        size[1 - m] = auto();
        AlignItems::STRETCH
    } else {
        align_keyword(cross_align(al, item))
    });
    let is_first = parent.children.iter().find(|k| tree.items[**k].in_flow()) == Some(&i);
    if al.spacing < 0.0 && !is_first && !space_between(al.primary_align.as_deref()) {
        let margin = length(al.spacing);
        if m == 0 {
            style.margin.left = margin;
        } else {
            style.margin.top = margin;
        }
    }
}

fn absolute_style(
    style: &mut Style,
    size: &mut [Dimension; 2],
    item: &Item<'_>,
    parent: &Item<'_>,
    own: [f32; 2],
) {
    style.position = Position::Absolute;
    let node = item.node;
    let border = stroke_inset(parent);
    let constraints = match parent.kind {
        Kind::Frame | Kind::Flex => [node.layout_child.horizontal, node.layout_child.vertical],
        _ => [LayoutConstraint::Min; 2],
    };
    let pos = [node.transform.m02, node.transform.m12];
    let extent = [parent.node.width, parent.node.height];
    // Per axis: leading inset, trailing inset, leading margin.
    let mut edges: [(LengthPercentageAuto, LengthPercentageAuto, LengthPercentageAuto); 2] =
        [(auto(), auto(), length(0.0)); 2];
    for a in 0..2 {
        // Offsets are relative to the parent's padding box, inside any border.
        let room = extent[a] - 2.0 * border;
        let lead = pos[a] - border;
        let trail = room - lead - own[a];
        let (start, end, margin) = &mut edges[a];
        match constraints[a] {
            LayoutConstraint::Max => *end = length(trail),
            LayoutConstraint::Center => {
                *start = percent(0.5);
                *margin = length(lead - room * 0.5);
            }
            LayoutConstraint::Stretch if item.axis_aligned() => {
                *start = length(lead);
                *end = length(trail);
                size[a] = auto();
            }
            LayoutConstraint::Scale if room > 0.0 => {
                *start = percent(lead / room);
                if item.axis_aligned() {
                    size[a] = percent(own[a] / room);
                }
            }
            _ => *start = length(lead),
        }
    }
    let [(left, right, margin_left), (top, bottom, margin_top)] = edges;
    style.inset = Rect {
        left,
        right,
        top,
        bottom,
    };
    style.margin.left = margin_left;
    style.margin.top = margin_top;
}
