use ponte_core::{
    why_shape_is_fixed, AutoLayout, BooleanOperation, CornerRadii, DesignNode, Edit, Guid,
    LayoutChild, Paint, PonteError, Result, MAX_LENGTH,
};
use ponte_fig::{sanitize_node, FigDocument};
use ponte_layout::{LayoutEdit, EPSILON};

use crate::layers::Layers;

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
    Boolean(Option<BooleanOperation>),
    Parent(Option<Guid>),
    /// Layers that are added or removed, see `Document::swap_layers`.
    Layers(Layers),
    /// Whether the edit deletes this very layer, see `Document::deleted_themselves`.
    Deleted,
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
            Prop::Boolean(v) => swap(v, &mut node.boolean_operation),
            Prop::Parent(v) => swap(v, &mut node.parent),
            Prop::Layers(_) | Prop::Deleted => {}
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Change {
    pub guid: Guid,
    pub prop: Prop,
}

impl Change {
    /// The layers that change.
    pub fn guids(&self) -> Vec<Guid> {
        match &self.prop {
            Prop::Layers(layers) => layers.guids(),
            _ => vec![self.guid],
        }
    }
}

/// Direct property changes, and what the layout solver has to be told about them.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    pub changes: Vec<Change>,
    pub layout: Vec<LayoutEdit>,
    /// Boolean shapes that get other operands. If one could no longer be drawn, the edit is refused.
    pub shapes: Vec<Guid>,
}

pub(crate) fn plan(fig: &FigDocument, edit: &Edit) -> Result<Plan> {
    let guid = edit.guid();
    let node = fig
        .get_node(&guid)
        .ok_or_else(|| PonteError::NodeNotFound(guid.to_string()))?;
    if let Some(why) = why_shape_is_fixed(edit, |g| fig.get_node(g)) {
        return Err(PonteError::InvalidArgument(why));
    }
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
        Edit::Boolean { operation, .. } => {
            if !node.is_boolean() {
                return Err(PonteError::InvalidArgument(format!("{guid} is not a boolean shape")));
            }
            if node.boolean_operation != Some(*operation) {
                set(Prop::Boolean(Some(*operation)));
            }
        }
        // `Document::plan_layers` plans these.
        Edit::Create { .. } | Edit::Duplicate { .. } | Edit::Delete { .. } | Edit::Reparent { .. } => {}
    }
    Ok(plan)
}

pub(crate) fn finite(values: &[f32]) -> Result<()> {
    if values.iter().all(|v| v.abs() <= MAX_LENGTH) {
        return Ok(());
    }
    Err(PonteError::InvalidArgument(format!("numbers must be finite and at most {MAX_LENGTH}")))
}

fn layer(node: &DesignNode) -> Result<()> {
    if node.is_page() {
        return Err(PonteError::InvalidArgument(format!("{} is a page, not a layer", node.guid)));
    }
    Ok(())
}

fn container(node: &DesignNode) -> Result<&AutoLayout> {
    node.editable_layout().ok_or_else(|| {
        PonteError::InvalidArgument(format!("{} is not an auto-layout container", node.guid))
    })
}

fn parent<'a>(fig: &'a FigDocument, node: &DesignNode) -> Option<&'a DesignNode> {
    node.parent.and_then(|p| fig.get_node(&p))
}

/// The auto-layout parent that places `node`, if any.
pub(crate) fn in_layout<'a>(fig: &'a FigDocument, node: &DesignNode) -> Option<&'a DesignNode> {
    parent(fig, node).filter(|p| node.is_placed_by(p))
}

/// Whether the parent decides the node's size on each axis.
pub(crate) fn filled_axes(fig: &FigDocument, node: &DesignNode) -> [bool; 2] {
    let Some(al) = in_layout(fig, node).and_then(|p| p.auto_layout.as_ref()) else {
        return [false; 2];
    };
    [0, 1].map(|a| {
        if al.main_axis() == a {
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
                .is_some_and(|al| al.main_axis() == a);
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
            if resized && al.hugs(a) {
                let sizing = if al.main_axis() == a {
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
