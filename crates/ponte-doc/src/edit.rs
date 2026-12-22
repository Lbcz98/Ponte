use ponte_core::{
    AutoLayout, AutoLayoutDirection, CornerRadii, DesignNode, Guid, LayoutChild, Paint,
    PonteError, Result,
};
use ponte_fig::{sanitize_node, FigDocument};
use ponte_layout::{hugs_axis, is_main_axis, LayoutEdit, EPSILON};
use serde::{Deserialize, Serialize};

/// One change to a document, described by its outcome so that it can be written as JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    /// Position in the parent's coordinate space. Not available for children that auto-layout
    /// places: use [`Edit::Reorder`].
    Move { guid: Guid, x: f32, y: f32 },
    /// Set the size. An axis whose size changes stops hugging its content or filling its parent.
    Resize { guid: Guid, width: f32, height: f32 },
    /// Move a child to `index` among the visible in-flow children of its auto-layout parent.
    Reorder { guid: Guid, index: usize },
    Text { guid: Guid, text: String },
    Visible { guid: Guid, visible: bool },
    Opacity { guid: Guid, opacity: f32 },
    CornerRadius { guid: Guid, radii: CornerRadii },
    Fills { guid: Guid, fills: Vec<Paint> },
    /// Space between the children of an auto-layout container. May be negative.
    Spacing { guid: Guid, spacing: f32 },
    /// Padding of an auto-layout container: `[top, right, bottom, left]`.
    Padding { guid: Guid, padding: [f32; 4] },
}

impl Edit {
    pub fn guid(&self) -> Guid {
        match self {
            Edit::Move { guid, .. }
            | Edit::Resize { guid, .. }
            | Edit::Reorder { guid, .. }
            | Edit::Text { guid, .. }
            | Edit::Visible { guid, .. }
            | Edit::Opacity { guid, .. }
            | Edit::CornerRadius { guid, .. }
            | Edit::Fills { guid, .. }
            | Edit::Spacing { guid, .. }
            | Edit::Padding { guid, .. } => *guid,
        }
    }
}

/// A property value. Swapping it with the node's current value applies it and leaves behind what
/// is needed to undo it.
#[derive(Debug, Clone)]
pub(crate) enum Prop {
    /// `[x, y, width, height]`
    Geometry([f32; 4]),
    Children(Vec<Guid>),
    Text(Option<String>),
    TextAutoResize(Option<String>),
    Visible(bool),
    Opacity(f32),
    CornerRadii(CornerRadii),
    Fills(Vec<Paint>),
    AutoLayout(Option<AutoLayout>),
    LayoutChild(LayoutChild),
}

impl Prop {
    pub fn swap(&mut self, node: &mut DesignNode) {
        use std::mem::swap;
        match self {
            Prop::Geometry([x, y, width, height]) => {
                swap(x, &mut node.transform.m02);
                swap(y, &mut node.transform.m12);
                swap(width, &mut node.width);
                swap(height, &mut node.height);
            }
            Prop::Children(v) => swap(v, &mut node.children),
            Prop::Text(v) => swap(v, &mut node.text),
            Prop::TextAutoResize(v) => {
                if v.is_some() || node.text_style.is_some() {
                    swap(v, &mut node.text_style.get_or_insert_default().auto_resize);
                }
            }
            Prop::Visible(v) => swap(v, &mut node.visible),
            Prop::Opacity(v) => swap(v, &mut node.opacity),
            Prop::CornerRadii(v) => swap(v, &mut node.corner_radii),
            Prop::Fills(v) => swap(v, &mut node.fills),
            Prop::AutoLayout(v) => swap(v, &mut node.auto_layout),
            Prop::LayoutChild(v) => swap(v, &mut node.layout_child),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Change {
    pub guid: Guid,
    pub prop: Prop,
}

/// Direct property changes, and what the layout solver has to be told about them.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    pub changes: Vec<Change>,
    pub layout: Vec<LayoutEdit>,
}

pub(crate) fn plan(fig: &FigDocument, edit: &Edit) -> Result<Plan> {
    let guid = edit.guid();
    let node = fig
        .get_node(&guid)
        .ok_or_else(|| PonteError::NodeNotFound(guid.to_string()))?;
    let mut plan = Plan::default();
    let mut set = |prop: Prop| plan.changes.push(Change { guid, prop });
    match edit {
        Edit::Move { x, y, .. } => {
            finite(&[*x, *y])?;
            layer(node)?;
            if in_layout(fig, node).is_some() {
                return Err(PonteError::InvalidArgument(format!(
                    "{guid} is placed by its parent's auto-layout: reorder it instead of moving it"
                )));
            }
            if (*x, *y) != (node.transform.m02, node.transform.m12) {
                set(Prop::Geometry([*x, *y, node.width, node.height]));
                // Only a group reacts: its bounds follow its children.
                if let Some(p) = parent(fig, node)
                    && p.auto_layout.is_none()
                    && (p.node_type == "GROUP" || p.resize_to_fit)
                {
                    plan.layout.push(LayoutEdit::Container(p.guid));
                }
            }
        }
        Edit::Resize { width, height, .. } => {
            finite(&[*width, *height])?;
            layer(node)?;
            let size = [width.max(0.0), height.max(0.0)];
            let resized = [
                (size[0] - node.width).abs() > EPSILON,
                (size[1] - node.height).abs() > EPSILON,
            ];
            if resized != [false, false] {
                for prop in detach(fig, node, resized) {
                    set(prop);
                }
                plan.layout.push(LayoutEdit::Resize {
                    guid,
                    width: size[0],
                    height: size[1],
                });
            }
        }
        Edit::Reorder { index, .. } => {
            let Some(p) = in_layout(fig, node) else {
                return Err(PonteError::InvalidArgument(format!(
                    "{guid} is not placed by auto-layout, so it has no order to change"
                )));
            };
            let children = reordered(fig, p, guid, *index);
            if children != p.children {
                plan.changes.push(Change {
                    guid: p.guid,
                    prop: Prop::Children(children),
                });
                plan.layout.push(LayoutEdit::Container(p.guid));
            }
        }
        Edit::Text { text, .. } => {
            if node.node_type != "TEXT" {
                return Err(PonteError::InvalidArgument(format!("{guid} is not a text layer")));
            }
            if node.text.as_ref() != Some(text) {
                set(Prop::Text(Some(text.clone())));
                plan.layout.push(LayoutEdit::Text(guid));
            }
        }
        Edit::Visible { visible, .. } => {
            layer(node)?;
            if node.visible != *visible {
                set(Prop::Visible(*visible));
                // Figma does not keep the geometry of hidden layers up to date.
                if *visible && node.auto_layout.is_some() {
                    plan.layout.push(LayoutEdit::Container(guid));
                }
                plan.layout.extend(node.parent.map(LayoutEdit::Container));
            }
        }
        Edit::Opacity { opacity, .. } => {
            finite(&[*opacity])?;
            let opacity = opacity.clamp(0.0, 1.0);
            if node.opacity != opacity {
                set(Prop::Opacity(opacity));
            }
        }
        Edit::CornerRadius { radii, .. } => {
            let mut r = *radii;
            for v in [
                &mut r.top_left,
                &mut r.top_right,
                &mut r.bottom_right,
                &mut r.bottom_left,
            ] {
                finite(&[*v])?;
                *v = v.max(0.0);
            }
            if node.corner_radii != r {
                set(Prop::CornerRadii(r));
            }
        }
        Edit::Fills { fills, .. } => {
            let mut valid = DesignNode::empty(guid, "NONE");
            valid.fills = fills.clone();
            sanitize_node(&mut valid);
            if node.fills != valid.fills {
                set(Prop::Fills(valid.fills));
            }
        }
        Edit::Spacing { spacing, .. } => {
            finite(&[*spacing])?;
            let mut al = container(node)?.clone();
            if al.spacing != *spacing {
                al.spacing = *spacing;
                set(Prop::AutoLayout(Some(al)));
                plan.layout.push(LayoutEdit::Container(guid));
            }
        }
        Edit::Padding { padding, .. } => {
            finite(padding)?;
            let mut al = container(node)?.clone();
            let padding = padding.map(|p| p.max(0.0));
            if al.padding != padding {
                al.padding = padding;
                set(Prop::AutoLayout(Some(al)));
                plan.layout.push(LayoutEdit::Container(guid));
            }
        }
    }
    Ok(plan)
}

fn finite(values: &[f32]) -> Result<()> {
    if values.iter().all(|v| v.is_finite()) {
        return Ok(());
    }
    Err(PonteError::InvalidArgument("numbers must be finite".into()))
}

fn layer(node: &DesignNode) -> Result<()> {
    if matches!(node.node_type.as_str(), "CANVAS" | "DOCUMENT") {
        return Err(PonteError::InvalidArgument(format!("{} is a page, not a layer", node.guid)));
    }
    Ok(())
}

fn container(node: &DesignNode) -> Result<&AutoLayout> {
    // An instance's children belong to its main component, so its layout is not edited here.
    node.auto_layout
        .as_ref()
        .filter(|al| al.direction != AutoLayoutDirection::Grid && node.node_type != "INSTANCE")
        .ok_or_else(|| {
            PonteError::InvalidArgument(format!("{} is not an auto-layout container", node.guid))
        })
}

fn parent<'a>(fig: &'a FigDocument, node: &DesignNode) -> Option<&'a DesignNode> {
    node.parent.and_then(|p| fig.get_node(&p))
}

/// The auto-layout parent that places `node`, if any.
pub(crate) fn in_layout<'a>(fig: &'a FigDocument, node: &DesignNode) -> Option<&'a DesignNode> {
    parent(fig, node)
        .filter(|p| p.auto_layout.is_some() && node.visible && !node.layout_child.absolute)
}

/// Whether the parent decides the node's size on each axis.
pub(crate) fn filled_axes(fig: &FigDocument, node: &DesignNode) -> [bool; 2] {
    let Some(al) = in_layout(fig, node).and_then(|p| p.auto_layout.as_ref()) else {
        return [false; 2];
    };
    [0, 1].map(|a| {
        if is_main_axis(al, a) {
            node.layout_child.grow > 0.0
        } else {
            node.layout_child.align_self.as_deref() == Some("STRETCH")
        }
    })
}

/// Settings that let `node` keep an explicit size on the `resized` axes.
fn detach(fig: &FigDocument, node: &DesignNode, resized: [bool; 2]) -> Vec<Prop> {
    let mut props = Vec::new();

    let filled = filled_axes(fig, node);
    let mut lc = node.layout_child.clone();
    for a in 0..2 {
        if resized[a] && filled[a] {
            let main = in_layout(fig, node)
                .and_then(|p| p.auto_layout.as_ref())
                .is_some_and(|al| is_main_axis(al, a));
            if main {
                lc.grow = 0.0;
            } else {
                lc.align_self = None;
            }
        }
    }
    if lc != node.layout_child {
        props.push(Prop::LayoutChild(lc));
    }

    if let Some(al) = crate::instance::layout_of(fig, node) {
        let mut fixed = al.clone();
        for (a, resized) in resized.into_iter().enumerate() {
            if resized && hugs_axis(al, a) {
                let sizing = if is_main_axis(al, a) {
                    &mut fixed.primary_sizing
                } else {
                    &mut fixed.counter_sizing
                };
                *sizing = Some("FIXED".into());
            }
        }
        if fixed != *al {
            props.push(Prop::AutoLayout(Some(fixed)));
        }
    }

    if node.node_type == "TEXT" {
        let current = node.text_style.as_ref().and_then(|s| s.auto_resize.as_deref());
        let next = match current {
            Some("WIDTH_AND_HEIGHT" | "HEIGHT") if resized[1] => "NONE",
            Some("WIDTH_AND_HEIGHT") => "HEIGHT",
            _ => return props,
        };
        props.push(Prop::TextAutoResize(Some(next.into())));
    }
    props
}

/// The parent's children with `guid` moved to `index` among the in-flow ones.
fn reordered(fig: &FigDocument, parent: &DesignNode, guid: Guid, index: usize) -> Vec<Guid> {
    let mut children: Vec<Guid> = parent.children.iter().copied().filter(|c| *c != guid).collect();
    let flow: Vec<usize> = (0..children.len())
        .filter(|&i| {
            fig.get_node(&children[i])
                .is_some_and(|n| n.visible && !n.layout_child.absolute)
        })
        .collect();
    let at = match flow.get(index) {
        Some(&i) => i,
        None => flow.last().map_or(0, |i| i + 1),
    };
    children.insert(at, guid);
    children
}
