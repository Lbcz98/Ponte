use std::collections::BTreeMap;

use ponte_core::{
    filled_parent, is_sized_by_others, why_invalid, why_not_set, why_shape_is_fixed, AutoLayout, BooleanOperation, CornerRadii, DesignNode, Edit, Guid,
    LayoutChild, Paint, PonteError, Result, SizeSettings, Sizing, TextStyle, MAX_LENGTH,
};
use ponte_fig::{sanitize_node, FigDocument};
use ponte_layout::{LayoutEdit, EPSILON};

use crate::instance::Design;
use crate::layers::Layers;

/// A property value. Swapping it with the node's current value applies it and leaves behind what
/// is needed to undo it.
#[derive(Debug, Clone)]
pub(crate) enum Prop {
    /// `[x, y, width, height]`
    Geometry([f32; 4]),
    /// How the layer is turned or mirrored: `[m00, m01, m10, m11]`.
    Turn([f32; 4]),
    Children(Vec<Guid>),
    Text(Option<String>),
    TextAutoResize(Option<String>),
    TextStyle(Option<TextStyle>),
    Name(String),
    Visible(bool),
    Clips(bool),
    Opacity(f32),
    CornerRadii(CornerRadii),
    Fills(Vec<Paint>),
    Strokes(Vec<Paint>),
    StrokeWeight(f32),
    StrokeAlign(Option<String>),
    AutoLayout(Option<AutoLayout>),
    LayoutChild(LayoutChild),
    Boolean(Option<BooleanOperation>),
    Parent(Option<Guid>),
    /// Layers that are added or removed, see `Document::swap_layers`.
    Layers(Layers),
    /// Whether the edit deletes this very layer, see `Document::deleted_themselves`.
    Deleted,
    /// Whether the layer is in `Document::own_sizes`.
    OwnSize,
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
            Prop::Turn([m00, m01, m10, m11]) => {
                swap(m00, &mut node.transform.m00);
                swap(m01, &mut node.transform.m01);
                swap(m10, &mut node.transform.m10);
                swap(m11, &mut node.transform.m11);
            }
            Prop::Children(v) => swap(v, &mut node.children),
            Prop::Text(v) => swap(v, &mut node.text),
            Prop::TextAutoResize(v) => {
                if v.is_some() || node.text_style.is_some() {
                    swap(v, &mut node.text_style.get_or_insert_default().auto_resize);
                }
            }
            Prop::TextStyle(v) => swap(v, &mut node.text_style),
            Prop::Name(v) => swap(v, &mut node.name),
            Prop::Visible(v) => swap(v, &mut node.visible),
            Prop::Clips(v) => swap(v, &mut node.clips_content),
            Prop::Opacity(v) => swap(v, &mut node.opacity),
            Prop::CornerRadii(v) => swap(v, &mut node.corner_radii),
            Prop::Fills(v) => swap(v, &mut node.fills),
            Prop::Strokes(v) => swap(v, &mut node.strokes),
            Prop::StrokeWeight(v) => swap(v, &mut node.stroke_weight),
            Prop::StrokeAlign(v) => swap(v, &mut node.stroke_align),
            Prop::AutoLayout(v) => swap(v, &mut node.auto_layout),
            Prop::LayoutChild(v) => swap(v, &mut node.layout_child),
            Prop::Boolean(v) => swap(v, &mut node.boolean_operation),
            Prop::Parent(v) => swap(v, &mut node.parent),
            Prop::Layers(_) | Prop::Deleted | Prop::OwnSize => {}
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
            Prop::OwnSize => Vec::new(),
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

pub(crate) fn plan(design: Design<'_>, edit: &Edit) -> Result<Plan> {
    let fig = design.fig;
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
                let own = design.layout_of(node);
                sized(node, parent(fig, node), own.as_ref(), &fixed(resized)).into_iter().for_each(set);
                plan.layout.push(LayoutEdit::Resize {
                    guid,
                    width: size[0],
                    height: size[1],
                });
            }
        }
        Edit::Reorder { .. } => return plan_order(fig, std::slice::from_ref(edit)),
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
        Edit::Opacity { .. }
        | Edit::CornerRadius { .. }
        | Edit::Fills { .. }
        | Edit::Name { .. }
        | Edit::Clip { .. }
        | Edit::Stroke { .. }
        | Edit::TextStyle { .. }
        | Edit::AutoLayout { .. }
        | Edit::Sizing { .. } => {
            let own = design.layout_of(node);
            values(edit, node, fig, own.as_ref())?.into_iter().for_each(set);
            if !plan.changes.is_empty() {
                follow_up(edit, node, fig, &mut plan);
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
        Edit::Create { .. }
        | Edit::Place { .. }
        | Edit::Duplicate { .. }
        | Edit::Delete { .. }
        | Edit::Reparent { .. }
        | Edit::Group { .. }
        | Edit::Ungroup { .. } => {}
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

/// What `edit` sets about `node` alone. `own` is its auto-layout, see [`Design::layout_of`]. The
/// layer may be a new one that is not in `fig` yet.
pub(crate) fn values(
    edit: &Edit,
    node: &DesignNode,
    fig: &FigDocument,
    own: Option<&AutoLayout>,
) -> Result<Vec<Prop>> {
    let why = why_invalid(edit).map(String::from);
    if let Some(why) = why.or_else(|| why_not_set(edit, node, own, |g| fig.get_node(g))) {
        return Err(PonteError::InvalidArgument(format!("{}: {why}", node.guid)));
    }
    let mut props = Vec::new();
    match edit {
        Edit::Opacity { opacity, .. } => {
            finite(&[*opacity])?;
            let opacity = opacity.clamp(0.0, 1.0);
            if node.opacity != opacity {
                props.push(Prop::Opacity(opacity));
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
                props.push(Prop::CornerRadii(r));
            }
        }
        Edit::Fills { fills, .. } => {
            let fills = valid_paints(fills);
            if node.fills != fills {
                props.push(Prop::Fills(fills));
            }
        }
        Edit::Name { name, .. } => {
            if node.name != *name {
                props.push(Prop::Name(name.clone()));
            }
        }
        Edit::Clip { clips, .. } => {
            if node.clips_content != *clips {
                props.push(Prop::Clips(*clips));
            }
        }
        Edit::Stroke { stroke, .. } => {
            let (paints, weight, align) = stroke.applied_to(node);
            let paints = valid_paints(&paints);
            if node.strokes != paints {
                props.push(Prop::Strokes(paints));
            }
            if node.stroke_weight != weight {
                props.push(Prop::StrokeWeight(weight));
            }
            if node.stroke_align != align {
                props.push(Prop::StrokeAlign(align));
            }
        }
        Edit::TextStyle { style, .. } => {
            let old = node.text_style.clone().unwrap_or_default();
            let new = style.applied_to(&old);
            if new != old {
                props.push(Prop::TextStyle(Some(new)));
            }
        }
        Edit::AutoLayout { layout, .. } => {
            let new = layout.applied_to(node);
            if new != node.auto_layout {
                props.push(Prop::AutoLayout(new));
            }
        }
        Edit::Sizing { sizing, .. } => props = sized(node, parent(fig, node), own, sizing),
        // These also change other layers, or are planned elsewhere.
        _ => {}
    }
    Ok(props)
}

fn valid_paints(paints: &[Paint]) -> Vec<Paint> {
    let mut valid = DesignNode::empty(Guid::new(0, 0), "NONE");
    valid.fills = paints.to_vec();
    sanitize_node(&mut valid);
    valid.fills
}

fn fixed(axes: [bool; 2]) -> SizeSettings {
    let [width, height] = axes.map(|is_fixed| is_fixed.then_some(Sizing::Fixed));
    SizeSettings { width, height }
}

/// Settings that let `node` follow its content or its `parent` as `sizing` says.
fn sized(
    node: &DesignNode,
    parent: Option<&DesignNode>,
    own: Option<&AutoLayout>,
    sizing: &SizeSettings,
) -> Vec<Prop> {
    let mut props = Vec::new();
    let around = parent.and_then(DesignNode::editable_layout).filter(|_| !node.layout_child.absolute);
    let mut child = node.layout_child.clone();
    let mut layout = own.cloned();
    // Figma can keep that a layer hugs its content when it fills its parent, which has to stay.
    let is_new = |(axis, to): &(usize, Sizing)| node.sizing(*axis, parent, own) != *to;
    for (axis, to) in [0, 1].into_iter().filter_map(|a| Some((a, sizing.on(a)?))).filter(is_new) {
        if let Some(around) = around.filter(|al| node.fills(al, axis) != (to == Sizing::Fill)) {
            child.set_fills(around, axis, to == Sizing::Fill);
        }
        if let Some(layout) = &mut layout {
            layout.set_hugs(axis, to == Sizing::Hug);
        }
    }
    if child != node.layout_child {
        props.push(Prop::LayoutChild(child));
    }
    if node.node_type == "TEXT" {
        let now = node.text_sizing();
        if let Some(next) = sizing.of_text(now).filter(|next| *next != now) {
            props.push(Prop::TextAutoResize(Some(next.stored().into())));
        }
    } else if layout.as_ref() != own {
        props.push(Prop::AutoLayout(layout));
    }
    props
}

/// What an edit of `node` means for the layers around and inside it, and for the layout.
fn follow_up(edit: &Edit, node: &DesignNode, fig: &FigDocument, plan: &mut Plan) {
    let guid = node.guid;
    let mut children = |set: &dyn Fn(&mut LayoutChild)| {
        for child in node.children.iter().filter_map(|c| fig.get_node(c)).filter(|c| !c.layout_child.absolute) {
            let mut new = child.layout_child.clone();
            set(&mut new);
            if new != child.layout_child {
                plan.changes.push(Change { guid: child.guid, prop: Prop::LayoutChild(new) });
            }
        }
    };
    match edit {
        Edit::Stroke { .. } if node.auto_layout.as_ref().is_some_and(|al| al.strokes_take_space) => {
            plan.layout.push(LayoutEdit::Container(guid));
        }
        Edit::TextStyle { style, .. } => {
            let unaligned = TextStyle {
                align_horizontal: None,
                align_vertical: None,
                ..node.text_style.clone().unwrap_or_default()
            };
            // Its size stays as Figma measured it if the letters stay.
            let style = ponte_core::TextSettings { align_horizontal: None, align_vertical: None, ..style.clone() };
            if style.applied_to(&unaligned) != unaligned {
                plan.layout.push(LayoutEdit::Text(guid));
            }
        }
        Edit::AutoLayout { layout, .. } => {
            let (old, new) = (node.auto_layout.as_ref(), layout.applied_to(node));
            match (old, &new) {
                // What was set for an auto-layout that is gone means nothing in this one.
                (None, Some(new)) => children(&|c| (0..2).for_each(|a| c.set_fills(new, a, false))),
                (Some(old), Some(new)) if old.main_axis() != new.main_axis() => {
                    children(&|c| {
                        let is_filled = [c.grow > 0.0, c.align_self.as_deref() == Some("STRETCH")];
                        c.set_fills(new, 1 - old.main_axis(), is_filled[1]);
                        c.set_fills(new, old.main_axis(), is_filled[0]);
                    });
                }
                _ => {}
            }
            plan.layout.push(LayoutEdit::Container(guid));
        }
        Edit::Sizing { sizing, .. } => {
            if let Some(own) = node.editable_layout() {
                for axis in (0..2).filter(|a| sizing.on(*a) == Some(Sizing::Hug) && !own.hugs(*a)) {
                    if !is_sized_by_others(node, own, axis, guid, &|g| fig.get_node(g)) {
                        children(&|c| c.set_fills(own, axis, false));
                    }
                }
            }
            // It still has the size that its parent gave it.
            let filled = filled_axes(fig, node);
            let is_measured = (0..2).any(|a| sizing.on(a) == Some(Sizing::Hug) && filled[a])
                || matches!(sizing.of_text(node.text_sizing()), Some(to) if to != node.text_sizing());
            plan.layout.push(match node.node_type == "TEXT" && is_measured && sizing_hugs(sizing) {
                true => LayoutEdit::Text(guid),
                false => LayoutEdit::Container(guid),
            });
            if let Some(parent) = parent(fig, node) {
                if let Some(layout) = filled_parent(parent, node, sizing, |g| fig.get_node(g)) {
                    plan.changes.push(Change { guid: parent.guid, prop: Prop::AutoLayout(Some(layout)) });
                }
                if parent.auto_layout.is_some() {
                    plan.layout.push(LayoutEdit::Container(parent.guid));
                }
            }
        }
        _ => {}
    }
}

fn sizing_hugs(sizing: &SizeSettings) -> bool {
    [sizing.width, sizing.height].contains(&Some(Sizing::Hug))
}

/// Several [`Edit::Reorder`], each for the order that those before it leave behind. The layout only has
/// to follow the last one.
pub(crate) fn plan_order(fig: &FigDocument, edits: &[Edit]) -> Result<Plan> {
    let mut orders: BTreeMap<Guid, (&DesignNode, Vec<Guid>)> = BTreeMap::new();
    for edit in edits {
        let Edit::Reorder { guid, index } = edit else { continue };
        let node = fig.get_node(guid).ok_or_else(|| PonteError::NodeNotFound(guid.to_string()))?;
        if let Some(why) = why_shape_is_fixed(edit, |g| fig.get_node(g)) {
            return Err(PonteError::InvalidArgument(why));
        }
        let Some(p) = in_layout(fig, node) else {
            return Err(PonteError::InvalidArgument(format!(
                "{guid} is not placed by auto-layout, so it has no order to change"
            )));
        };
        let (_, children) = orders.entry(p.guid).or_insert_with(|| (p, p.children.clone()));
        *children = reordered(fig, children, *guid, *index);
    }
    let mut plan = Plan::default();
    for (guid, (_, children)) in orders.into_iter().filter(|(_, (p, children))| p.children != *children) {
        plan.changes.push(Change { guid, prop: Prop::Children(children) });
        plan.layout.push(LayoutEdit::Container(guid));
    }
    Ok(plan)
}

/// `children` with `guid` moved to `index` among the in-flow ones.
fn reordered(fig: &FigDocument, children: &[Guid], guid: Guid, index: usize) -> Vec<Guid> {
    let mut children: Vec<Guid> = children.iter().copied().filter(|c| *c != guid).collect();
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
