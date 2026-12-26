//! Layers that come and go: creating, duplicating, deleting, and moving to another parent.
//!
//! `base` in a [`Document`] has the original of each edited layer. The one of a created layer is
//! what it was made from: a blank layer, or the layer of the `.fig` that it is a copy of, with the
//! GUID it has there. Outlines, glyphs and pictures are worked out from it as for any other layer,
//! and never have to be saved.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::sync::OnceLock;

use ponte_core::{
    filled_parent, why_not_a_parent, why_not_combined, why_not_movable, why_shape_is_fixed, BooleanOperation, Color,
    DesignNode, Edit, Guid, LayerKind, LayoutChild, LayoutDirection, Matrix2D, NewLayer, Paint, PonteError, Rect,
    Result, SizeSettings, Sizing, TextStyle,
};
use ponte_fig::{sanitize_node, FigDocument};
use ponte_layout::LayoutEdit;
use serde::{Deserialize, Serialize};

use crate::boolean;
use crate::document::{components_of, Document, Step};
use crate::edit::{finite, values, Change, Plan, Prop};
use crate::file::SavedPlace;

/// Layers that one document can create.
const MAX_CREATED: usize = 50_000;
/// How deep below its page a layer can be put. Deeper ones would not be laid out or drawn.
const MAX_DEPTH: usize = 60;
/// How far out to look for a layer that moves.
const MAX_ANCESTORS: usize = 256;
/// Figma numbers its sessions from 0. Those of Ponte have this bit, so their GUIDs differ.
const OWN_SESSION: u32 = 1 << 31;

/// Where the GUIDs of created layers come from. Each open document has a session of its own, so
/// that programs with the same `.ponte` file can create layers at the same time.
#[derive(Debug)]
pub(crate) struct Guids {
    session: u32,
    next: u32,
}

impl Guids {
    pub fn new() -> Self {
        let random = RandomState::new().hash_one(std::process::id()) as u32 | OWN_SESSION;
        // That number means "none" in a design.
        Self { session: random.min(u32::MAX - 1), next: 1 }
    }

    /// The first of `count` GUIDs that follow each other.
    fn take(&mut self, count: usize) -> Guid {
        let guid = Guid::new(self.session, self.next);
        self.next = self.next.saturating_add(u32::try_from(count).unwrap_or(u32::MAX));
        guid
    }

    fn was_used(&mut self, guid: Guid) {
        if guid.session_id == self.session {
            self.next = self.next.max(guid.local_id.saturating_add(1));
        }
    }
}

/// A layer that is not in the design at the moment.
#[derive(Debug, Clone)]
pub(crate) struct Held {
    slot: usize,
    node: DesignNode,
    /// What a created layer was made from. `None` for a layer of the `.fig`.
    made_from: Option<DesignNode>,
}

/// Layers as they were when they were copied, for [`Document::paste`]. They stay so, whatever happens
/// to the originals.
#[derive(Debug, Clone)]
pub struct Copied {
    /// The document they are from, and how often it had been replaced by then.
    from: (u32, u64),
    /// Each followed by what is inside it, the lowest one first.
    layers: Vec<CopiedLayer>,
    /// How many of them are not inside another one.
    count: usize,
    levels: usize,
    /// The components of the design that copies among them show.
    components: BTreeSet<Guid>,
    bounds: Rect,
}

/// A layer that goes into another parent, for [`Document::drag_into_live`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dragged {
    pub guid: Guid,
    /// Where its corner goes on the page.
    pub corner: (f32, f32),
    /// Whether it keeps the parent it has, for one that is in the new parent already.
    pub stays: bool,
}

#[derive(Debug, Clone)]
struct CopiedLayer {
    node: DesignNode,
    made_from: DesignNode,
    is_blank: bool,
    /// Whether it is an instance that did not follow the size of its component.
    has_own_size: bool,
    /// The space of the parent on the page. `None` if the parent was copied too.
    space: Option<Matrix2D>,
}

impl Copied {
    /// How many layers there are, without those inside another one.
    pub fn count(&self) -> usize {
        self.count
    }

    /// The box around them on the page.
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Whether `guid` was copied, by itself or with a layer around it.
    pub fn has(&self, guid: &Guid) -> bool {
        self.layers.iter().any(|layer| layer.node.guid == *guid)
    }
}

struct Leaving {
    gone: Vec<Guid>,
    /// Main components that leave the page only.
    kept: Vec<Guid>,
}

/// Layers to add or remove. Doing one leaves behind the other.
#[derive(Debug, Clone)]
pub(crate) enum Layers {
    Here(Vec<Guid>),
    Gone(Vec<Held>),
}

impl Layers {
    pub fn guids(&self) -> Vec<Guid> {
        match self {
            Layers::Here(guids) => guids.clone(),
            Layers::Gone(held) => held.iter().map(|h| h.node.guid).collect(),
        }
    }
}

fn refused(why: impl Into<String>) -> PonteError {
    PonteError::InvalidArgument(why.into())
}

/// What a new layer is made from. Groups and boolean shapes are only made around other layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Blank {
    Frame,
    Rectangle,
    Ellipse,
    Text,
    Group,
    Boolean,
}

impl From<LayerKind> for Blank {
    fn from(kind: LayerKind) -> Self {
        match kind {
            LayerKind::Frame => Self::Frame,
            LayerKind::Rectangle => Self::Rectangle,
            LayerKind::Ellipse => Self::Ellipse,
            LayerKind::Text => Self::Text,
        }
    }
}

/// A layer as Figma creates it. `.ponte` files only have what differs from this, so it must stay as
/// it is.
pub(crate) fn blank(guid: Guid, kind: Blank) -> DesignNode {
    let (node_type, name) = match kind {
        Blank::Frame => ("FRAME", "Frame"),
        Blank::Rectangle => ("ROUNDED_RECTANGLE", "Rectangle"),
        Blank::Ellipse => ("ELLIPSE", "Ellipse"),
        Blank::Text => ("TEXT", "Text"),
        Blank::Group => ("FRAME", "Group"),
        Blank::Boolean => ("BOOLEAN_OPERATION", "Boolean"),
    };
    let mut node = DesignNode::empty(guid, node_type);
    node.name = name.into();
    node.clips_content = kind == Blank::Frame;
    let gray = match kind {
        Blank::Frame => 1.0,
        Blank::Rectangle | Blank::Ellipse => 217.0 / 255.0,
        Blank::Text => 0.0,
        Blank::Group | Blank::Boolean => {
            // Files from Figma have groups as frames with this.
            node.resize_to_fit = kind == Blank::Group;
            return node;
        }
    };
    node.fills = vec![Paint::Solid {
        color: Color::new(gray, gray, gray, 1.0),
        opacity: 1.0,
        visible: true,
        blend_mode: None,
        variable_ref: None,
    }];
    if kind == Blank::Text {
        node.text = Some(String::new());
        node.text_style = Some(TextStyle {
            font_family: Some("Inter".into()),
            font_style: Some("Regular".into()),
            font_size: Some(12.0),
            font_weight: Some(400),
            align_horizontal: Some("LEFT".into()),
            align_vertical: Some("TOP".into()),
            auto_resize: Some("WIDTH_AND_HEIGHT".into()),
            ..TextStyle::default()
        });
    }
    node
}

/// How large a new layer is. A container without a width is as wide as its content, as a text is.
fn sizing_of(layer: &NewLayer) -> SizeSettings {
    let mut sizing = layer.sizing.unwrap_or_default();
    let is_container = layer.layout.as_ref().is_some_and(|l| l.direction.is_some_and(|d| d != LayoutDirection::None));
    if is_container {
        let hug = |size: Option<f32>| size.is_none().then_some(Sizing::Hug);
        sizing.width = sizing.width.or(hug(layer.width));
        sizing.height = sizing.height.or(hug(layer.height));
    }
    sizing
}

/// The edits that give a new layer what `layer` asks for, besides its place, size and text.
fn settings_of(guid: Guid, layer: &NewLayer, sizing: SizeSettings) -> Vec<Edit> {
    let layer = layer.clone();
    let edits = [
        layer.name.map(|name| Edit::Name { guid, name }),
        layer.fills.map(|fills| Edit::Fills { guid, fills }),
        layer.style.map(|style| Edit::TextStyle { guid, style }),
        layer.layout.map(|layout| Edit::AutoLayout { guid, layout }),
        layer.clips.map(|clips| Edit::Clip { guid, clips }),
        layer.stroke.map(|stroke| Edit::Stroke { guid, stroke }),
        layer.radii.map(|radii| Edit::CornerRadius { guid, radii }),
        layer.opacity.map(|opacity| Edit::Opacity { guid, opacity }),
        (sizing != SizeSettings::default()).then_some(Edit::Sizing { guid, sizing }),
    ];
    edits.into_iter().flatten().collect()
}

/// The kind that [`blank`] made `node` from.
pub(crate) fn kind_of(node: &DesignNode) -> Option<Blank> {
    let kinds = [Blank::Frame, Blank::Rectangle, Blank::Ellipse, Blank::Text, Blank::Group, Blank::Boolean];
    let is_from = |blank: DesignNode| blank.node_type == node.node_type && blank.resize_to_fit == node.resize_to_fit;
    kinds.into_iter().find(|k| is_from(blank(node.guid, *k)))
}

/// `node` as a layer of its own, without a place yet.
pub(crate) fn as_copy(node: &DesignNode, guid: Guid) -> DesignNode {
    DesignNode {
        guid,
        parent: None,
        children: Vec::new(),
        sort_position: None,
        // Copies of a component find its layers by this, and it has no meaning outside of one.
        override_key: None,
        component_prop_refs: Vec::new(),
        ..node.clone()
    }
}

/// The box belongs to the instance. Its layout and children come from the linked symbol.
fn instance(main: &DesignNode, guid: Guid) -> DesignNode {
    DesignNode {
        node_type: "INSTANCE".into(),
        symbol_id: Some(main.guid),
        transform: Matrix2D::identity(),
        visible: true,
        is_mask: false,
        auto_layout: None,
        layout_child: LayoutChild::default(),
        component_prop_defs: Vec::new(),
        component_key: None,
        publish_id: None,
        ..as_copy(main, guid)
    }
}

/// Why `node` cannot be duplicated, if so.
fn why_not_copied(node: &DesignNode) -> Option<String> {
    if node.is_page() {
        return Some(format!("{} is a page, not a layer.", node.guid));
    }
    if node.node_type == "SYMBOL" || node.is_state_group {
        return Some(format!("{} is a main component, which cannot be duplicated.", node.guid));
    }
    node.style_type.is_some().then(|| format!("{} defines a style.", node.guid))
}

/// `guid` and everything inside it, parents first.
fn subtree(fig: &FigDocument, guid: Guid) -> Vec<Guid> {
    subtree_where(fig, guid, |_, _| true)
}

fn subtree_where(fig: &FigDocument, guid: Guid, includes_child: impl Fn(Guid, &Guid) -> bool) -> Vec<Guid> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    let mut stack = vec![guid];
    while let Some(guid) = stack.pop() {
        if let Some(node) = fig.get_node(&guid)
            && seen.insert(guid)
        {
            found.push(guid);
            stack.extend(node.children.iter().rev().filter(|c| includes_child(guid, c)));
        }
    }
    found
}

/// The layers around `guid`, from the inside out.
fn around(fig: &FigDocument, guid: Guid) -> impl Iterator<Item = &DesignNode> {
    std::iter::successors(fig.get_node(&guid), |n| n.parent.and_then(|p| fig.get_node(&p)))
        .skip(1)
        .take(fig.layer_count())
}

/// How many layers are below the page down to `guid`, with it.
fn depth(fig: &FigDocument, guid: Guid) -> usize {
    around(fig, guid).filter(|n| !n.is_page()).count()
        + usize::from(fig.get_node(&guid).is_some_and(|n| !n.is_page()))
}

/// How many levels of layers `guid` has, with itself but without the `deleted` ones.
fn height(fig: &FigDocument, guid: Guid, deleted: &BTreeSet<Guid>) -> usize {
    let mut level = vec![guid];
    let mut height = 0;
    while !level.is_empty() && height <= MAX_DEPTH {
        height += 1;
        let around = level.iter().filter_map(|g| fig.get_node(g));
        // While a file is opened, a parent also lists the layers that are leaving it.
        let is_inside = |c: &Guid, parent: Guid| fig.get_node(c).is_some_and(|c| c.parent == Some(parent));
        level = around
            .flat_map(|n| n.children.iter().filter(move |c| is_inside(c, n.guid)))
            .filter(|c| !deleted.contains(c))
            .copied()
            .collect();
    }
    height
}

fn inverse(m: Matrix2D) -> Option<Matrix2D> {
    let det = m.m00 * m.m11 - m.m01 * m.m10;
    if det.abs() < 1e-6 || !det.is_finite() {
        return None;
    }
    let (m00, m01, m10, m11) = (m.m11 / det, -m.m01 / det, -m.m10 / det, m.m00 / det);
    Some(Matrix2D {
        m00,
        m01,
        m02: -(m00 * m.m02 + m01 * m.m12),
        m10,
        m11,
        m12: -(m10 * m.m02 + m11 * m.m12),
    })
}

/// The box around a layer with the place `t`, in the space of its parent.
fn box_of(t: Matrix2D, node: &DesignNode) -> Rect {
    let corners = [(0.0, 0.0), (node.width, 0.0), (0.0, node.height), (node.width, node.height)];
    let points = corners.map(|(x, y)| t.transform_point(x, y)).map(|(x, y)| Rect::new(x, y, 0.0, 0.0));
    points.into_iter().reduce(Rect::union).unwrap_or_default()
}

/// Give `node` another place in its parent, and turn it if it has to look the same there.
fn put_at(node: &DesignNode, to: Matrix2D, plan: &mut Plan) -> Result<()> {
    let (from, guid) = (node.transform, node.guid);
    finite(&[to.m02, to.m12])?;
    if (to.m02, to.m12) != (from.m02, from.m12) {
        plan.changes.push(Change { guid, prop: Prop::Geometry([to.m02, to.m12, node.width, node.height]) });
    }
    let turn = [to.m00, to.m01, to.m10, to.m11];
    if turn != [from.m00, from.m01, from.m10, from.m11] {
        finite(&turn)?;
        plan.changes.push(Change { guid, prop: Prop::Turn(turn) });
    }
    Ok(())
}

/// New lists of children, while an edit is planned.
struct Children<'a> {
    fig: &'a FigDocument,
    changed: BTreeMap<Guid, Vec<Guid>>,
}

impl Children<'_> {
    fn of(&mut self, parent: Guid) -> &mut Vec<Guid> {
        self.changed
            .entry(parent)
            .or_insert_with(|| self.fig.get_node(&parent).map_or_else(Vec::new, |n| n.children.clone()))
    }

    fn insert(&mut self, parent: Guid, index: Option<usize>, guid: Guid) {
        let children = self.of(parent);
        children.insert(index.unwrap_or(usize::MAX).min(children.len()), guid);
    }

    /// Take `guid` out of its parent, and the groups and boolean shapes that this leaves empty. They
    /// are returned from the outside in.
    fn remove(&mut self, guid: Guid) -> Vec<Guid> {
        let mut emptied = Vec::new();
        let mut gone = guid;
        while let Some(parent) = self.fig.get_node(&gone).and_then(|n| n.parent) {
            self.of(parent).retain(|c| *c != gone);
            let holds_nothing = self.of(parent).is_empty();
            if !holds_nothing || !self.fig.get_node(&parent).is_some_and(|p| p.is_group() || p.is_boolean()) {
                break;
            }
            self.changed.remove(&parent);
            emptied.push(parent);
            gone = parent;
        }
        emptied.reverse();
        emptied
    }

    /// The layers of the design that have other children now, and what the layout needs to know.
    fn into_plan(self, plan: &mut Plan) {
        for (guid, children) in self.changed {
            let Some(node) = self.fig.get_node(&guid).filter(|n| n.children != children) else { continue };
            plan.changes.push(Change { guid, prop: Prop::Children(children) });
            if node.auto_layout.is_some() || node.is_group() {
                plan.layout.push(LayoutEdit::Container(guid));
            }
        }
    }
}

impl Document {
    /// A GUID for a layer to create. It is never given out again.
    pub fn new_guid(&mut self) -> Guid {
        self.guids.take(1)
    }

    /// The layers that are not from the `.fig`.
    pub fn created_layers(&self) -> &HashSet<Guid> {
        &self.created
    }

    /// Whether the layer is not from the `.fig`.
    pub fn is_created(&self, guid: &Guid) -> bool {
        self.created.contains(guid)
    }

    /// The GUIDs for `count` layers, the first of which is `first`.
    fn free_guids(&self, first: Guid, count: usize) -> Result<Vec<Guid>> {
        if first.session_id & OWN_SESSION == 0 || first.session_id == u32::MAX {
            return Err(refused(format!("{first} is not a GUID for a new layer")));
        }
        if self.created.len() + count > MAX_CREATED {
            return Err(PonteError::LimitExceeded(format!("a document can have {MAX_CREATED} new layers")));
        }
        let guid = |i: usize| {
            let local_id = first.local_id.checked_add(u32::try_from(i).ok()?)?;
            let guid = Guid::new(first.session_id, local_id);
            let is_used = self.fig.guid_to_idx.contains_key(&guid)
                || self.base.contains_key(&guid)
                || self.orphans.contains_key(&guid)
                || self.absent.contains(&guid);
            (!is_used).then_some(guid)
        };
        (0..count)
            .map(|i| guid(i).ok_or_else(|| refused(format!("the GUIDs from {first} on are already used"))))
            .collect()
    }

    fn known(&self, guid: Guid) -> Result<&DesignNode> {
        self.fig.get_node(&guid).ok_or_else(|| PonteError::NodeNotFound(guid.to_string()))
    }

    /// `parent`, if something with `levels` levels of layers can be put into it.
    fn roomy_parent(&self, parent: Guid, levels: usize) -> Result<&DesignNode> {
        let node = self.known(parent)?;
        if let Some(why) = why_not_a_parent(node, |g| self.fig.get_node(g)) {
            return Err(refused(why));
        }
        if depth(&self.fig, parent) + levels > MAX_DEPTH {
            return Err(PonteError::LimitExceeded(format!("layers can be nested {MAX_DEPTH} deep")));
        }
        Ok(node)
    }

    /// `parent` and the shapes around it that would be combined from other operands.
    fn shapes_from(&self, parent: Guid) -> Vec<Guid> {
        let itself = self.fig.get_node(&parent).filter(|p| p.is_boolean()).map(|p| p.guid);
        itself.into_iter().chain(boolean::shapes_around(&self.fig, parent)).collect()
    }

    pub(crate) fn plan_layers(&self, edit: &Edit) -> Result<Plan> {
        if let Some(why) = why_shape_is_fixed(edit, |g| self.fig.get_node(g)) {
            return Err(refused(why));
        }
        match edit {
            Edit::Place { guid, component, parent, index, x, y } => {
                self.free_guids(*guid, 1)?;
                if let Some(why) = ponte_core::why_not_place(edit, |g| self.fig.get_node(g), |_, _| true) {
                    return Err(refused(why));
                }
                let main = self.known(*component)?;
                // Compare to the original size, even when placing after an edit to the main.
                let made_from = instance(self.base.get(component).unwrap_or(main), *guid);
                let mut node = instance(main, *guid);
                node.parent = Some(*parent);
                (node.transform.m02, node.transform.m12) = (*x, *y);
                let held = Held { slot: self.fig.nodes.len(), node, made_from: Some(made_from) };
                Ok(self.plan_added(*parent, *index, vec![held]))
            }
            Edit::Create { guid, parent, index, layer } => self.plan_create(*guid, *parent, *index, layer),
            Edit::Duplicate { guid, of } => self.plan_duplicate(*guid, *of),
            Edit::Delete { guid } => self.plan_delete(*guid),
            Edit::Reparent { guid, parent, index } => self.plan_reparent(&[*guid], *parent, |_| *index),
            Edit::Group { guid, layers, operation } => self.plan_group(*guid, layers, *operation),
            Edit::Ungroup { guid } => self.plan_ungroup(*guid),
            _ => Err(refused("this edit does not add, move or remove a layer")),
        }
    }

    fn plan_create(&self, guid: Guid, parent: Guid, index: Option<usize>, layer: &NewLayer) -> Result<Plan> {
        self.free_guids(guid, 1)?;
        self.roomy_parent(parent, 1)?;
        let is_text = layer.kind == LayerKind::Text;
        if layer.text.is_some() && !is_text {
            return Err(refused("only a text layer has a text"));
        }
        let size = [layer.width, layer.height].map(|v| v.unwrap_or(if is_text { 0.0 } else { 100.0 }));
        finite(&[layer.x, layer.y, size[0], size[1]])?;

        let mut made_from = blank(guid, layer.kind.into());
        if let Some(name) = &layer.name {
            made_from.name.clone_from(name);
        }
        let mut node = DesignNode { parent: Some(parent), ..made_from.clone() };
        (node.transform.m02, node.transform.m12) = (layer.x, layer.y);
        [node.width, node.height] = size;
        if let Some(text) = &layer.text {
            node.text = Some(text.clone());
        }
        if let Some(style) = &mut node.text_style {
            let resize = match (layer.width, layer.height) {
                (_, Some(_)) => "NONE",
                (Some(_), None) => "HEIGHT",
                (None, None) => "WIDTH_AND_HEIGHT",
            };
            style.auto_resize = Some(resize.into());
        }
        sanitize_node(&mut node);
        let sizing = sizing_of(layer);
        for edit in settings_of(guid, layer, sizing) {
            let own = node.auto_layout.clone();
            for mut prop in values(&edit, &node, &self.fig, own.as_ref())? {
                prop.swap(&mut node);
            }
        }

        let before = self.known(parent)?;
        let is_container = node.auto_layout.is_some();
        let unsized_node = DesignNode { layout_child: Default::default(), ..node.clone() };
        let around = filled_parent(before, &unsized_node, &sizing, |g| self.fig.get_node(g));
        let held = Held { slot: self.fig.nodes.len(), node, made_from: Some(made_from) };
        let mut plan = self.plan_added(parent, index, vec![held]);
        plan.changes.extend(around.map(|al| Change { guid: parent, prop: Prop::AutoLayout(Some(al)) }));
        if is_text {
            plan.layout.push(LayoutEdit::Text(guid));
        } else if is_container {
            plan.layout.push(LayoutEdit::Container(guid));
        }
        Ok(plan)
    }

    fn plan_duplicate(&self, guid: Guid, of: Guid) -> Result<Plan> {
        let copied = self.copy(&[of])?;
        let parent = self.known(of)?.parent.ok_or_else(|| refused(format!("{of} is not on a page")))?;
        let held = self.new_layers(&copied, guid, parent)?;
        let index = self.known(parent)?.children.iter().position(|c| *c == of).map(|i| i + 1);
        Ok(self.plan_copied(&copied, parent, index, held))
    }

    /// `held` are the layers that `copied` turned into.
    fn plan_copied(&self, copied: &Copied, parent: Guid, index: Option<usize>, held: Vec<Held>) -> Plan {
        let both = copied.layers.iter().zip(&held);
        let own_sizes: Vec<Change> = both
            .filter(|(old, _)| old.has_own_size && self.has_symbol_size(&old.node))
            .map(|(_, new)| Change { guid: new.node.guid, prop: Prop::OwnSize })
            .collect();
        let mut plan = self.plan_added(parent, index, held);
        plan.changes.extend(own_sizes);
        plan
    }

    /// Duplicate layers that are not inside each other, each right above the original, as one undo
    /// step. Returns the new ones.
    pub fn duplicate(&mut self, layers: &[Guid]) -> Result<Vec<Guid>> {
        let copy = |of: &Guid| Edit::Duplicate { guid: self.guids.take(subtree(&self.fig, *of).len()), of: *of };
        let edits: Vec<Edit> = layers.iter().map(copy).collect();
        self.edit_all(&edits)?;
        Ok(edits.iter().map(Edit::guid).collect())
    }

    /// Copy layers that are not inside each other, for [`Document::paste`].
    pub fn copy(&self, layers: &[Guid]) -> Result<Copied> {
        let mut tops = self.as_drawn(layers);
        tops.dedup();
        let mut copied = Copied {
            from: self.origin(),
            layers: Vec::new(),
            count: tops.len(),
            levels: 0,
            components: BTreeSet::new(),
            bounds: Rect::default(),
        };
        for top in tops {
            let node = self.known(top)?;
            let bounds = node.abs_bounds;
            copied.bounds = if copied.layers.is_empty() { bounds } else { copied.bounds.union(bounds) };
            copied.levels = copied.levels.max(height(&self.fig, top, &BTreeSet::new()));
            for guid in subtree(&self.fig, top) {
                let node = self.known(guid)?;
                if self.libraries.contains_key(&node.guid.session_id) {
                    return Err(refused("Place a library component instead of copying its layers."));
                }
                if let Some(why) = why_not_copied(node) {
                    return Err(refused(why));
                }
                if node.node_type == "INSTANCE" {
                    let shown = components_of(&self.fig, node);
                    copied.components.extend(shown.iter().filter(|c| self.fig.get_node(c).is_some()));
                }
                copied.layers.push(CopiedLayer {
                    node: node.clone(),
                    made_from: self.base.get(&guid).unwrap_or(node).clone(),
                    is_blank: self.is_blank(&guid),
                    has_own_size: self.own_sizes.contains(&guid) || !self.has_symbol_size(node),
                    space: (guid == top).then(|| self.fig.parent_world_transform(&top)),
                });
            }
        }
        Ok(copied)
    }

    /// Add copied layers to `parent` as one undo step, moved `by` that much on the page. The lowest one
    /// gets the `index` among the children, or else they go above all of them. Returns the new layers,
    /// without those inside them.
    pub fn paste(&mut self, copied: &Copied, parent: Guid, index: Option<usize>, by: (f32, f32)) -> Result<Vec<Guid>> {
        if copied.from != self.origin() {
            return Err(refused("the design was loaded again since these layers were copied"));
        }
        if let Some(gone) = copied.components.iter().find(|c| self.fig.get_node(c).is_none()) {
            return Err(refused(format!("a copied layer shows the component {gone}, which was deleted since")));
        }
        self.end_gesture();
        let first = self.guids.take(copied.layers.len());
        let mut held = self.new_layers(copied, first, parent)?;
        let into = self.space_in(self.known(parent)?);
        let from_page = inverse(into);
        for (layer, new) in copied.layers.iter().zip(&mut held) {
            // Without a way there and back, the numbers stay exactly as they are.
            if let (Some(space), Some(from_page)) = (layer.space, from_page)
                && (space != into || by != (0.0, 0.0))
            {
                let place = &mut new.node.transform;
                let (x, y) = space.transform_point(place.m02, place.m12);
                let (x, y) = from_page.transform_point(x + by.0, y + by.1);
                finite(&[x, y])?;
                (place.m02, place.m12) = (x, y);
            }
        }
        let tops = |held: &[Held]| held.iter().filter(|h| h.node.parent == Some(parent)).map(|h| h.node.guid).collect();
        let new: Vec<Guid> = tops(&held);
        let plan = self.plan_copied(copied, parent, index, held);
        let step = self.carry_out(plan, new.clone(), std::iter::empty())?;
        self.record(step);
        Ok(new)
    }

    /// Tells this document, as it was loaded last, from others.
    fn origin(&self) -> (u32, u64) {
        (self.guids.session, self.times_replaced())
    }

    /// Layers in the order in which they are drawn, the lowest one first.
    pub fn as_drawn(&self, layers: &[Guid]) -> Vec<Guid> {
        let mut layers = layers.to_vec();
        layers.sort_by_cached_key(|guid| self.way_to(*guid));
        layers
    }

    /// Put `layers` into `parent`, for [`Document::drag_into_live`].
    pub(crate) fn move_into(&mut self, parent: Guid, before: &[Guid], layers: &[Dragged]) -> Result<Option<Step>> {
        let mut all = self.empty_step();
        let leaving: Vec<Guid> = layers.iter().filter(|l| !l.stays).map(|l| l.guid).collect();
        if !leaving.is_empty() {
            leaving.iter().try_for_each(|guid| self.why_deleted(*guid))?;
            // A group that these leave empty goes away.
            let index = |siblings: &[Guid]| before.iter().find_map(|next| siblings.iter().position(|c| c == next));
            let plan = self.plan_reparent(&leaving, parent, index)?;
            let step = self.carry_out(plan, leaving.clone(), std::iter::empty())?;
            all.changes.extend(step.into_iter().flat_map(|step| step.changes));
            all.edited = leaving;
        }
        // Only now is it known where everything is that made room or closed a gap.
        let place = |Dragged { guid, corner, .. }: &Dragged| {
            let from_page = inverse(self.fig.parent_world_transform(guid))?;
            let (x, y) = from_page.transform_point(corner.0, corner.1);
            (!self.is_placed_by_layout(guid)).then_some(Edit::Move { guid: *guid, x, y })
        };
        let moves: Vec<Edit> = layers.iter().filter_map(place).collect();
        if !moves.is_empty() {
            self.perform_next(&mut all, &moves)?;
        }
        Ok((!all.changes.is_empty()).then_some(all))
    }

    /// Where a layer is below its page: the index in each parent, from the outside in. Sorts layers as
    /// they are drawn.
    fn way_to(&self, guid: Guid) -> Vec<usize> {
        let itself = self.fig.get_node(&guid);
        let mut way: Vec<usize> = itself
            .into_iter()
            .chain(around(&self.fig, guid))
            .filter_map(|n| self.fig.get_node(&n.parent?)?.children.iter().position(|c| *c == n.guid))
            .collect();
        way.reverse();
        way
    }

    /// The space of the layers in `node`, on the page.
    fn space_in(&self, node: &DesignNode) -> Matrix2D {
        match node.is_page() {
            true => Matrix2D::identity(),
            false => self.fig.parent_world_transform(&node.guid).multiply(node.transform),
        }
    }

    /// The layers that `copied` turns into, with GUIDs from `first` on. They keep their place in the
    /// parent they had.
    fn new_layers(&self, copied: &Copied, first: Guid, parent: Guid) -> Result<Vec<Held>> {
        let guids = self.free_guids(first, copied.layers.len())?;
        self.roomy_parent(parent, copied.levels)?;
        if let Some(why) = self.why_recursive_paste(copied, parent) {
            return Err(refused(why));
        }
        let new: HashMap<Guid, Guid> = copied.layers.iter().map(|l| l.node.guid).zip(guids).collect();
        let slot = self.fig.nodes.len();
        let copy = |(i, CopiedLayer { node: old, made_from, is_blank, space, .. }): (usize, &CopiedLayer)| {
            let guid = new[&old.guid];
            let mut node = as_copy(old, guid);
            node.parent = match space {
                Some(_) => Some(parent),
                None => old.parent.and_then(|p| new.get(&p).copied()),
            };
            node.children = old.children.iter().filter_map(|c| new.get(c).copied()).collect();
            let mut made_from = made_from.clone();
            if *is_blank {
                made_from.guid = guid;
            }
            Held { slot: slot + i, node, made_from: Some(made_from) }
        };
        Ok(copied.layers.iter().enumerate().map(copy).collect())
    }

    /// Whether the layer was created without an original.
    pub(crate) fn is_blank(&self, guid: &Guid) -> bool {
        self.is_created(guid) && self.base.get(guid).is_some_and(|b| b.guid == *guid)
    }

    /// `held` are layers for `parent`, each followed by what is inside it.
    fn plan_added(&self, parent: Guid, index: Option<usize>, held: Vec<Held>) -> Plan {
        let mut children = Children { fig: &self.fig, changed: BTreeMap::new() };
        let mut plan = Plan { shapes: self.shapes_from(parent), ..Plan::default() };
        let tops = held.iter().map(|h| &h.node).filter(|n| n.parent == Some(parent)).map(|n| n.guid);
        for (i, top) in tops.enumerate() {
            children.insert(parent, index.map(|index| index + i), top);
        }
        if let Some(first) = held.first() {
            plan.changes.push(Change { guid: first.node.guid, prop: Prop::Layers(Layers::Gone(held)) });
        }
        children.into_plan(&mut plan);
        plan
    }

    /// A layer that can be taken out of its parent.
    fn movable(&self, guid: Guid) -> Result<&DesignNode> {
        let node = self.known(guid)?;
        match why_not_movable(node, |g| self.fig.get_node(g)) {
            Some(why) => Err(refused(why)),
            None => Ok(node),
        }
    }

    fn plan_delete(&self, guid: Guid) -> Result<Plan> {
        self.movable(guid)?;
        let mut plan = Plan { shapes: boolean::shapes_around(&self.fig, guid), ..Plan::default() };
        let mut children = Children { fig: &self.fig, changed: BTreeMap::new() };
        let mut gone = children.remove(guid);
        self.plan_deleted(gone.iter().copied().chain([guid]), &mut plan);
        gone.extend(subtree(&self.fig, guid));
        children.into_plan(&mut plan);
        let leaving = self.leaving(gone);
        for component in leaving.kept {
            plan.changes.push(Change { guid: component, prop: Prop::Parent(None) });
        }
        if !leaving.gone.is_empty() {
            plan.changes.push(Change { guid, prop: Prop::Layers(Layers::Here(leaving.gone)) });
        }
        Ok(plan)
    }

    fn plan_deleted(&self, layers: impl Iterator<Item = Guid>, plan: &mut Plan) {
        let of_the_fig = layers.filter(|g| !self.is_created(g));
        plan.changes.extend(of_the_fig.map(|guid| Change { guid, prop: Prop::Deleted }));
    }

    /// What happens to layers that are deleted. As in Figma, a main component that a copy elsewhere
    /// shows leaves the page but stays in the document, with the set it is a variant of. Once the last
    /// copy is deleted, it goes too.
    fn leaving(&self, mut gone: Vec<Guid>) -> Leaving {
        let mut components: Vec<Guid> = Vec::new();
        let mut inside: HashMap<Guid, Guid> = HashMap::new();
        for guid in gone.iter().copied().chain(self.kept_components()) {
            let is_component = self.fig.get_node(&guid).is_some_and(|n| n.node_type == "SYMBOL" || n.is_state_group);
            if is_component && !inside.contains_key(&guid) {
                components.push(guid);
                inside.extend(subtree(&self.fig, guid).into_iter().map(|g| (g, guid)));
            }
        }
        if components.is_empty() {
            return Leaving { gone, kept: Vec::new() };
        }

        // Which components each of them shows, and those that a layer elsewhere shows.
        let deleted: HashSet<Guid> = gone.iter().copied().collect();
        let mut shows: HashMap<Guid, Vec<Guid>> = HashMap::new();
        let mut needed: Vec<Guid> = Vec::new();
        let shown_by = self.shown_by();
        for (layer, component) in &inside {
            for copy in shown_by.get(layer).into_iter().flatten() {
                match inside.get(copy) {
                    Some(around) => shows.entry(*around).or_default().push(*component),
                    None if deleted.contains(copy) => {}
                    None => needed.push(*component),
                }
            }
        }
        let mut stay: HashSet<Guid> = HashSet::new();
        while let Some(component) = needed.pop() {
            if stay.insert(component) {
                needed.extend(shows.get(&component).into_iter().flatten());
            }
        }

        gone.retain(|g| !inside.get(g).is_some_and(|c| stay.contains(c)));
        let mut kept = Vec::new();
        for component in components {
            match (deleted.contains(&component), stay.contains(&component)) {
                (true, true) => kept.push(component),
                (false, false) => gone.extend(subtree(&self.fig, component)),
                _ => {}
            }
        }
        Leaving { gone, kept }
    }

    /// The deleted main components, and sets of them, that copies still show.
    fn kept_components(&self) -> impl Iterator<Item = Guid> {
        self.base.keys().copied().filter(|g| self.is_kept(g))
    }

    /// Look at the original parent chain, even for layers since removed from the page.
    pub(crate) fn was_inside_main(&self, guid: Guid) -> bool {
        self.original_main(guid).is_some()
    }

    fn original_main(&self, guid: Guid) -> Option<Guid> {
        let original = |g: &Guid| self.base.get(g).or_else(|| self.fig.get_node(g));
        let mut cur = original(&guid);
        for _ in 0..MAX_ANCESTORS {
            cur = cur.and_then(|n| n.parent).and_then(|p| original(&p));
            let Some(node) = cur else { break };
            if node.node_type == "SYMBOL" {
                return Some(node.guid);
            }
        }
        None
    }

    /// Variants can reuse the same override key. A layer entering a different main must
    /// not acquire the overrides of a namesake there. Reserve a session that neither
    /// Figma nor new layers use. Slots of original layers are stable across undo. No
    /// derived key is serialized, so another export can assign different slots.
    pub(crate) fn rebind(&mut self, root: Guid) {
        if self.is_symbol(&root) || self.fig.get_node(&root).is_some_and(|n| n.is_state_group) {
            return;
        }
        for guid in subtree(&self.fig, root) {
            if self.is_created(&guid) || self.is_symbol(&guid) {
                continue;
            }
            let node = &self.fig.nodes[self.fig.guid_to_idx[&guid]];
            let original = self.base.get(&guid).unwrap_or(node);
            let owner = self.component_around(guid);
            let key = if owner.is_some() && owner != self.original_main(guid) {
                Some(Guid::new(u32::MAX, self.fig.guid_to_idx[&guid] as u32))
            } else {
                original.override_key
            };
            if node.override_key != key && let Some(node) = self.node_mut(guid) {
                node.override_key = key;
            }
        }
    }

    pub(crate) fn is_kept(&self, guid: &Guid) -> bool {
        self.fig.get_node(guid).is_some_and(|n| n.parent.is_none())
            && self.base.get(guid).is_some_and(|b| b.parent.is_some())
    }

    /// Whether the layer belongs to a deleted main component that is only there for its copies.
    pub fn is_deleted(&self, guid: &Guid) -> bool {
        self.is_kept(&self.top_layer(*guid))
    }

    /// Check the clipboard snapshot, even if the original layers have since been cut.
    pub fn why_recursive_paste(&self, copied: &Copied, parent: Guid) -> Option<String> {
        let main = self.component_around(parent)?;
        ponte_core::why_recursive(main, copied.components.iter().copied(), |g| self.fig.get_node(g), |_, _| true)
    }

    /// A selection containing a main or set cannot enter any main. Otherwise exclude
    /// only mains reached by the selection, including through nested instances and swaps.
    pub fn allowed_mains(&self, dragged: &HashSet<Guid>) -> impl Fn(Guid) -> bool {
        let get = |g: &Guid| self.fig.get_node(g);
        let contains_main = dragged.iter().any(|g| subtree(&self.fig, *g).iter()
            .any(|id| get(id).is_some_and(|n| n.node_type == "SYMBOL" || n.is_state_group)));
        let mut blocked = HashSet::new();
        if !contains_main {
            let reached = ponte_core::component_graph(dragged.iter().copied(), get, |_, _| true);
            blocked.extend(reached.filter(|g| self.is_symbol(g)));
        }
        move |main| !contains_main && !blocked.contains(&main)
    }

    /// A main can contain other instances, but neither another main nor a path back to itself.
    fn check_insertion(&self, parent: Guid, guid: Guid) -> Result<()> {
        self.check_insertion_where(parent, guid, |_, _| true)
    }

    fn check_insertion_where(&self, parent: Guid, guid: Guid, includes_child: impl Fn(Guid, &Guid) -> bool) -> Result<()> {
        let Some(main) = self.component_around(parent) else { return Ok(()) };
        if subtree_where(&self.fig, guid, &includes_child).iter().any(|g| self.fig.get_node(g).is_some_and(|n| n.node_type == "SYMBOL" || n.is_state_group)) {
            return Err(refused("A main component cannot contain another main or a set."));
        }
        if let Some(why) = ponte_core::why_recursive(main, [guid], |g| self.fig.get_node(g), includes_child) {
            return Err(refused(why));
        }
        Ok(())
    }

    /// Move layers that are not inside each other into `parent`, one after the other, so that the layout
    /// only has to follow once. `index` gets what is in `parent` by then, without the next layer.
    fn plan_reparent(&self, layers: &[Guid], parent: Guid, index: impl Fn(&[Guid]) -> Option<usize>) -> Result<Plan> {
        let mut children = Children { fig: &self.fig, changed: BTreeMap::new() };
        let mut plan = Plan::default();
        let mut shapes: BTreeSet<Guid> = self.shapes_from(parent).into_iter().collect();
        let mut emptied = Vec::new();
        let from_page = self.fig.get_node(&parent).and_then(|p| inverse(self.space_in(p)));
        for &guid in layers {
            if let Some(why) = why_shape_is_fixed(&Edit::Reparent { guid, parent, index: None }, |g| self.fig.get_node(g)) {
                return Err(refused(why));
            }
            let node = self.movable(guid)?;
            if guid == parent || around(&self.fig, parent).any(|n| n.guid == guid) {
                return Err(refused(format!("{guid} cannot be moved into itself")));
            }
            self.roomy_parent(parent, height(&self.fig, guid, &BTreeSet::new()))?;
            self.check_insertion(parent, guid)?;
            children.of(parent).retain(|c| *c != guid);
            let index = index(children.of(parent));
            children.insert(parent, index, guid);
            if node.parent == Some(parent) {
                continue;
            }
            shapes.extend(boolean::shapes_around(&self.fig, guid));
            // In this order, a group is not taken for empty when the layer moves into it from one inside.
            emptied.extend(children.remove(guid));
            plan.changes.push(Change { guid, prop: Prop::Parent(Some(parent)) });

            // Its corner stays at the same place on the page.
            if let Some(from_page) = from_page {
                let old = self.fig.parent_world_transform(&guid);
                let (x, y) = old.transform_point(node.transform.m02, node.transform.m12);
                let (x, y) = from_page.transform_point(x, y);
                finite(&[x, y])?;
                if (x, y) != (node.transform.m02, node.transform.m12) {
                    plan.changes.push(Change { guid, prop: Prop::Geometry([x, y, node.width, node.height]) });
                }
            }
        }
        plan.shapes = shapes.into_iter().collect();
        children.into_plan(&mut plan);
        self.plan_deleted(emptied.iter().copied(), &mut plan);
        if !emptied.is_empty() {
            plan.changes.push(Change { guid: emptied[0], prop: Prop::Layers(Layers::Here(emptied)) });
        }
        Ok(plan)
    }

    /// Put layers that are not inside each other into a new group, or a boolean shape with an
    /// `operation`, as one undo step. Returns it.
    pub fn group(&mut self, layers: &[Guid], operation: Option<BooleanOperation>) -> Result<Guid> {
        let guid = self.new_guid();
        self.edit(&Edit::Group { guid, layers: layers.to_vec(), operation })?;
        Ok(guid)
    }

    /// Put what is inside groups and boolean shapes in their place, as one undo step. Returns the
    /// layers that were in them.
    pub fn ungroup(&mut self, groups: &[Guid]) -> Result<Vec<Guid>> {
        let inside = groups.iter().filter_map(|g| self.fig.get_node(g)).flat_map(|n| n.children.iter().copied());
        let layers: Vec<Guid> = inside.collect();
        let edits: Vec<Edit> = groups.iter().map(|guid| Edit::Ungroup { guid: *guid }).collect();
        self.edit_all(&edits)?;
        Ok(layers)
    }

    fn plan_group(&self, guid: Guid, layers: &[Guid], operation: Option<BooleanOperation>) -> Result<Plan> {
        self.free_guids(guid, 1)?;
        let all: HashSet<Guid> = layers.iter().copied().collect();
        if all.len() != layers.len() {
            return Err(refused("a layer can only be in a group once"));
        }
        let mut levels = 0;
        for layer in layers {
            self.movable(*layer)?;
            if around(&self.fig, *layer).any(|n| all.contains(&n.guid)) {
                return Err(refused(format!("{layer} is inside another one of these layers")));
            }
            levels = levels.max(height(&self.fig, *layer, &BTreeSet::new()));
        }
        let layers = self.as_drawn(layers);
        let top = layers.last().ok_or_else(|| refused("a group needs at least one layer"))?;
        let top = self.known(*top)?;
        let parent = top.parent.ok_or_else(|| refused(format!("{} is not on a page", top.guid)))?;
        let around = self.roomy_parent(parent, levels + 1)?;
        for layer in &layers {
            self.check_insertion(parent, *layer)?;
        }

        // Where each layer is in the parent of the group, before anything moves.
        let from_page = inverse(self.space_in(around));
        let place = |node: &DesignNode| match from_page {
            Some(from_page) if node.parent != Some(parent) => from_page.multiply(self.space_in(node)),
            _ => node.transform,
        };
        let placed: Vec<(&DesignNode, Matrix2D)> =
            layers.iter().filter_map(|g| self.fig.get_node(g)).map(|n| (n, place(n))).collect();
        // As the layout does it, only what is visible makes a group large.
        let is_any_visible = placed.iter().any(|(n, _)| n.visible);
        let boxes = placed.iter().filter(|(n, _)| n.visible || !is_any_visible).map(|(n, t)| box_of(*t, n));
        let bounds = boxes.reduce(Rect::union).unwrap_or_default();
        finite(&[bounds.x, bounds.y, bounds.width, bounds.height])?;

        let made_from = match operation {
            None => blank(guid, Blank::Group),
            Some(operation) => DesignNode { name: operation.label().into(), ..blank(guid, Blank::Boolean) },
        };
        let mut node = DesignNode { parent: Some(parent), children: layers.clone(), ..made_from.clone() };
        (node.transform.m02, node.transform.m12) = (bounds.x, bounds.y);
        (node.width, node.height) = (bounds.width, bounds.height);
        // It would take room in a row although nothing in it can be seen.
        node.visible = is_any_visible;
        node.layout_child = LayoutChild {
            absolute: top.layout_child.absolute,
            horizontal: top.layout_child.horizontal,
            vertical: top.layout_child.vertical,
            ..LayoutChild::default()
        };
        if let Some(operation) = operation {
            self.combine(&mut node, operation)?;
        }

        let mut shapes: BTreeSet<Guid> = self.shapes_from(parent).into_iter().collect();
        shapes.extend(layers.iter().flat_map(|g| boolean::shapes_around(&self.fig, *g)));
        let mut plan = Plan { shapes: shapes.into_iter().collect(), ..Plan::default() };
        let held = Held { slot: self.fig.nodes.len(), node, made_from: Some(made_from) };
        plan.changes.push(Change { guid, prop: Prop::Layers(Layers::Gone(vec![held])) });
        let mut children = Children { fig: &self.fig, changed: BTreeMap::new() };
        // In this order, no group around the new one is taken for empty.
        let index = around.children.iter().position(|c| *c == top.guid).map(|i| i + 1);
        children.insert(parent, index, guid);
        let emptied: Vec<Guid> = layers.iter().flat_map(|g| children.remove(*g)).collect();
        children.into_plan(&mut plan);
        for (node, at) in placed {
            plan.changes.push(Change { guid: node.guid, prop: Prop::Parent(Some(guid)) });
            put_at(node, Matrix2D { m02: at.m02 - bounds.x, m12: at.m12 - bounds.y, ..at }, &mut plan)?;
        }
        self.plan_deleted(emptied.iter().copied(), &mut plan);
        if !emptied.is_empty() {
            plan.changes.push(Change { guid: emptied[0], prop: Prop::Layers(Layers::Here(emptied)) });
        }
        Ok(plan)
    }

    /// Make the new boolean shape `shape` combine its layers. As in Figma, it looks like the topmost
    /// one, or like the lowest one if the others are cut out of that.
    fn combine(&self, shape: &mut DesignNode, operation: BooleanOperation) -> Result<()> {
        shape.boolean_operation = Some(operation);
        if let Some(why) = why_not_combined(shape, |g| self.fig.get_node(g)) {
            return Err(refused(format!("These layers cannot be combined: {why}.")));
        }
        let mut inside = shape.children.clone();
        while let Some(node) = inside.pop().and_then(|g| self.fig.get_node(&g)) {
            if node.is_group() || node.is_boolean() {
                inside.extend(&node.children);
            } else if node.holds_layers() {
                return Err(refused("These layers cannot be combined: a frame is among them."));
            }
        }
        let mut model = shape as &DesignNode;
        while model.is_group() || model.guid == shape.guid {
            let next = match operation {
                BooleanOperation::Subtract => model.children.first(),
                _ => model.children.last(),
            };
            let Some(next) = next.and_then(|g| self.fig.get_node(g)) else { return Ok(()) };
            model = next;
        }
        let model = model.clone();
        shape.fills = model.fills;
        shape.strokes = model.strokes;
        shape.stroke_weight = model.stroke_weight;
        shape.stroke_align = model.stroke_align;
        shape.effects = model.effects;
        Ok(())
    }

    fn plan_ungroup(&self, guid: Guid) -> Result<Plan> {
        let group = self.movable(guid)?;
        if !group.is_group() && !group.is_boolean() || group.is_state_group {
            return Err(refused(format!("{guid} is not a group or a boolean shape")));
        }
        if group.children.is_empty() {
            return self.plan_delete(guid);
        }
        let parent = group.parent.ok_or_else(|| refused(format!("{guid} is not on a page")))?;
        let around = self.roomy_parent(parent, 0)?;
        let mut plan = Plan { shapes: boolean::shapes_around(&self.fig, guid), ..Plan::default() };
        let mut children = Children { fig: &self.fig, changed: BTreeMap::new() };
        let siblings = children.of(parent);
        if let Some(at) = siblings.iter().position(|c| *c == guid) {
            siblings.splice(at..=at, group.children.iter().copied());
        }
        children.into_plan(&mut plan);
        for node in group.children.iter().filter_map(|c| self.fig.get_node(c)) {
            let mut set = |prop: Prop| plan.changes.push(Change { guid: node.guid, prop });
            set(Prop::Parent(Some(parent)));
            if node.visible && !group.visible {
                set(Prop::Visible(false));
            }
            if group.opacity != 1.0 {
                set(Prop::Opacity(node.opacity * group.opacity));
            }
            // What the group was for the layout, they are now.
            let (old, of_group) = (&node.layout_child, &group.layout_child);
            if around.auto_layout.is_some() && old.absolute != of_group.absolute {
                set(Prop::LayoutChild(LayoutChild {
                    absolute: of_group.absolute,
                    horizontal: of_group.horizontal,
                    vertical: of_group.vertical,
                    ..old.clone()
                }));
            }
            put_at(node, group.transform.multiply(node.transform), &mut plan)?;
        }
        self.plan_deleted(std::iter::once(guid), &mut plan);
        plan.changes.push(Change { guid, prop: Prop::Layers(Layers::Here(vec![guid])) });
        Ok(plan)
    }

    /// Why a boolean shape can no longer be drawn with the operands it has now.
    pub(crate) fn why_shape_is_broken(&self, shape: &Guid) -> Option<String> {
        let node = self.fig.get_node(shape)?;
        let why = match node.boolean_operation {
            None => "its operation is not known",
            Some(_) => why_not_combined(node, |g| self.fig.get_node(g))?,
        };
        Some(format!("The boolean shape {shape} could not be drawn: {why}."))
    }

    /// Add or remove layers, and leave behind what takes that back.
    pub(crate) fn swap_layers(&mut self, layers: &mut Layers) {
        *layers = match std::mem::replace(layers, Layers::Here(Vec::new())) {
            Layers::Here(guids) => {
                self.component_changes += u64::from(guids.iter().any(|g| self.is_symbol(g)));
                Layers::Gone(self.take_out(&guids))
            }
            Layers::Gone(held) => {
                self.component_changes += u64::from(held.iter().any(|h| h.node.node_type == "SYMBOL"));
                let guids = held.iter().map(|h| h.node.guid).collect();
                held.into_iter().for_each(|h| self.put_in(h));
                Layers::Here(guids)
            }
        };
        self.shown_by = OnceLock::new();
    }

    fn take_out(&mut self, guids: &[Guid]) -> Vec<Held> {
        // Notes the originals, for which the layers around them must still be there.
        for guid in guids {
            self.node_mut(*guid);
        }
        let mut held = Vec::with_capacity(guids.len());
        for guid in guids {
            let Some((slot, node)) = self.fig.take_node(guid) else { continue };
            let made_from = if self.created.remove(guid) {
                self.base.remove(guid)
            } else {
                self.removed.insert(*guid, slot);
                None
            };
            held.push(Held { slot, node, made_from });
        }
        held
    }

    fn put_in(&mut self, held: Held) {
        let guid = held.node.guid;
        if let Some(made_from) = held.made_from {
            self.guids.was_used(guid);
            self.created.insert(guid);
            self.base.insert(guid, made_from);
        } else {
            self.removed.remove(&guid);
        }
        self.fig.put_node(held.slot, held.node);
    }

    /// Take out all created layers, and put back all removed ones as they were in the `.fig`.
    pub(crate) fn reset_layers(&mut self) {
        for guid in std::mem::take(&mut self.created) {
            self.fig.take_node(&guid);
            self.base.remove(&guid);
        }
        self.deleted_themselves.clear();
        for (guid, slot) in std::mem::take(&mut self.removed) {
            if let Some(original) = self.base.remove(&guid) {
                self.fig.put_node(slot, original);
            }
        }
        self.shown_by = OnceLock::new();
    }

    /// The places in a file, each after those of what is around its parent and of the layer below it.
    pub(crate) fn parents_first(&self, placed: Vec<SavedPlace>) -> Vec<SavedPlace> {
        // The first one counts if a layer has several.
        let by_guid: HashMap<Guid, usize> = placed.iter().enumerate().rev().map(|(i, p)| (p.guid, i)).collect();
        // The parent can be in a layer that moves. Nothing can be put into one that is nested deeper.
        let parent = |place: &SavedPlace| {
            let around = around(&self.fig, place.parent).take(MAX_ANCESTORS).map(|n| n.guid);
            std::iter::once(place.parent).chain(around).find_map(|g| by_guid.get(&g).copied())
        };
        let mut seen = vec![false; placed.len()];
        let mut order = Vec::with_capacity(placed.len());
        let mut stack = Vec::new();
        for start in 0..placed.len() {
            stack.push((start, false));
            while let Some((i, is_ready)) = stack.pop() {
                if is_ready {
                    order.push(i);
                } else if !std::mem::replace(&mut seen[i], true) {
                    stack.push((i, true));
                    let below = placed[i].after.and_then(|g| by_guid.get(&g).copied());
                    stack.extend(below.into_iter().chain(parent(&placed[i])).map(|i| (i, false)));
                }
            }
        }
        let mut placed: Vec<Option<SavedPlace>> = placed.into_iter().map(Some).collect();
        order.into_iter().filter_map(|i| placed[i].take()).collect()
    }

    /// Take the layers that a file moves off the page, for [`Document::place`] to put each where it
    /// belongs. Nothing then depends on where the others are on the way there. Their old parents
    /// list them until [`Document::leave_old_parents`], so that one can also stay where it is.
    pub(crate) fn lift(&mut self, placed: &[SavedPlace]) -> BTreeSet<Guid> {
        let moved = placed.iter().filter(|p| p.kind.is_none() && p.copy_of.is_none() && p.component.is_none()).map(|p| p.guid);
        let lifted: BTreeSet<Guid> = moved.filter(|g| self.movable(*g).is_ok()).collect();
        for guid in &lifted {
            if let Some(node) = self.node_mut(*guid) {
                node.parent = None;
            }
        }
        lifted
    }

    /// Take the layers `moved` off the lists of the parents they had in the design.
    pub(crate) fn leave_old_parents<'a>(&mut self, moved: impl Iterator<Item = &'a Guid>) {
        let old: BTreeSet<Guid> = moved.filter_map(|g| self.base.get(g)?.parent).collect();
        for parent in old {
            let is_inside = |c: &Guid| self.fig.get_node(c).is_some_and(|c| c.parent == Some(parent));
            let Some(node) = self.fig.get_node(&parent) else { continue };
            let children: Vec<Guid> = node.children.iter().copied().filter(is_inside).collect();
            if children.len() != node.children.len()
                && let Some(node) = self.node_mut(parent)
            {
                node.children = children;
            }
        }
    }

    /// Create or move a layer as a file says, which deletes the layers `deleted` later.
    pub(crate) fn place(
        &mut self,
        saved: &SavedPlace,
        lifted: &mut BTreeSet<Guid>,
        deleted: &BTreeSet<Guid>,
    ) -> Result<()> {
        let (guid, parent) = (saved.guid, saved.parent);
        // Only filter containment edges. A deleted main can still be referenced by copies.
        let includes_child = |parent, child: &Guid| {
            !deleted.contains(child) && self.fig.get_node(child).is_some_and(|n| n.parent == Some(parent))
        };
        let made_from = match (saved.component, saved.kind, saved.copy_of) {
            (Some(component), _, _) => {
                let edit = Edit::Place {
                    guid, component, parent, index: None,
                    x: saved.x.unwrap_or_default(), y: saved.y.unwrap_or_default(),
                };
                // Another move can still have the main or an ancestor temporarily off the page.
                let get = |g: &Guid| if lifted.contains(g) { self.base.get(g) } else { self.fig.get_node(g) };
                if let Some(why) = ponte_core::why_not_place(&edit, get, includes_child) {
                    return Err(refused(why));
                }
                Some(instance(self.known(component)?, guid))
            }
            (_, Some(kind), _) => {
                let blank = blank(guid, kind);
                Some(DesignNode { name: saved.name.clone().unwrap_or(blank.name), ..blank })
            }
            (_, None, Some(original)) if self.is_created(&original) => {
                return Err(refused(format!("{original} is not in the design")));
            }
            (_, None, Some(original)) => {
                let node = self.base.get(&original).map_or_else(|| self.known(original), Ok)?;
                if self.libraries.contains_key(&node.guid.session_id) {
                    return Err(refused("Place a library component instead of copying its layers."));
                }
                if let Some(why) = why_not_copied(node) {
                    return Err(refused(why));
                }
                if node.node_type == "INSTANCE" {
                    self.check_insertion_where(parent, original, includes_child)?;
                }
                Some(node.clone())
            }
            (_, None, None) => None,
        };
        if let Some(made_from) = made_from {
            self.roomy_parent(parent, 1)?;
            self.free_guids(guid, 1)?;
            let node = as_copy(&made_from, guid);
            self.put_in(Held { slot: self.fig.nodes.len(), node, made_from: Some(made_from) });
        } else {
            if !lifted.remove(&guid) {
                return Err(refused(format!("{guid} cannot be moved")));
            }
            // What is inside it is not on a page now, and no parent for it either.
            let room = self.roomy_parent(parent, height(&self.fig, guid, deleted))
                .and_then(|_| self.check_insertion_where(parent, guid, includes_child));
            if room.is_err() {
                let old = self.base.get(&guid).and_then(|b| b.parent);
                if let Some(node) = self.node_mut(guid) {
                    node.parent = old;
                }
                return room;
            }
            // A newer export can have it there already.
            if let Some(parent) = self.node_mut(parent) {
                parent.children.retain(|c| *c != guid);
            }
        }
        if let Some(node) = self.node_mut(guid) {
            node.parent = Some(parent);
            node.transform.m02 = saved.x.unwrap_or(node.transform.m02);
            node.transform.m12 = saved.y.unwrap_or(node.transform.m12);
            sanitize_node(node);
        }
        if let Some(parent) = self.node_mut(parent) {
            // Mostly the topmost one, so look from there.
            let below = saved.after.and_then(|after| parent.children.iter().rposition(|c| *c == after));
            let index = match saved.after {
                None => 0,
                Some(_) => below.map_or(parent.children.len(), |i| i + 1),
            };
            parent.children.insert(index, guid);
        }
        self.shown_by = OnceLock::new();
        Ok(())
    }

    /// Delete layers of the design as a file says. Returns those that could not be deleted.
    pub(crate) fn delete_saved(&mut self, layers: BTreeSet<Guid>) -> BTreeSet<Guid> {
        let (going, staying): (BTreeSet<Guid>, BTreeSet<Guid>) =
            layers.into_iter().partition(|g| !self.is_created(g) && self.movable(*g).is_ok());
        let mut seen = HashSet::new();
        let all = going.iter().flat_map(|g| subtree(&self.fig, *g)).filter(|g| seen.insert(*g)).collect();
        for guid in &going {
            let parent = self.fig.get_node(guid).and_then(|n| n.parent);
            if let Some(parent) = parent.and_then(|p| self.node_mut(p)) {
                parent.children.retain(|c| c != guid);
            }
        }
        let leaving = self.leaving(all);
        for component in leaving.kept {
            if let Some(node) = self.node_mut(component) {
                node.parent = None;
            }
        }
        self.take_out(&leaving.gone);
        self.shown_by = OnceLock::new();
        staying
    }

    /// Whether a layer has another parent than in the `.fig`, or is not in it.
    fn is_placed(&self, node: &DesignNode) -> bool {
        self.is_created(&node.guid) || self.base.get(&node.guid).is_some_and(|b| b.parent != node.parent)
    }

    /// The created and moved layers, each after its parent and the layer below it.
    pub(crate) fn placed_layers(&self) -> Vec<SavedPlace> {
        let of = |guid: &Guid| self.fig.get_node(guid).filter(|n| self.is_placed(n));
        if !self.base.keys().any(|g| of(g).is_some()) {
            return Vec::new();
        }
        let mut placed = Vec::new();
        let pages = self.fig.pages.iter().filter_map(|i| self.fig.nodes.get(*i));
        // Detached mains still have editable history that their surviving instances display.
        let kept: BTreeSet<_> = self.kept_components().collect();
        let roots = pages.map(|page| page.guid).chain(kept);
        for parent in roots.flat_map(|root| subtree(&self.fig, root)) {
            let children = self.fig.get_node(&parent).map_or(&[][..], |n| &n.children);
            for (i, guid) in children.iter().enumerate() {
                let Some(node) = of(guid) else { continue };
                let made_from = self.base.get(guid).filter(|_| self.is_created(guid));
                let kind = made_from.filter(|b| b.guid == *guid).and_then(kind_of);
                placed.push(SavedPlace {
                    guid: *guid,
                    parent,
                    after: i.checked_sub(1).map(|i| children[i]),
                    x: Some(node.transform.m02),
                    y: Some(node.transform.m12),
                    kind,
                    name: kind.map(|k| blank(*guid, k).name).filter(|n| *n != node.name).map(|_| node.name.clone()),
                    component: made_from.filter(|b| b.guid == *guid && b.node_type == "INSTANCE").and_then(|b| b.symbol_id),
                    copy_of: made_from.map(|b| b.guid).filter(|g| g != guid),
                });
            }
        }
        placed
    }

    /// The order of the children, if more changed than what [`Document::placed_layers`] and
    /// [`Document::deleted_layers`] say.
    pub(crate) fn new_order(&self, base: &DesignNode, node: &DesignNode) -> Option<Vec<Guid>> {
        if base.children == node.children || self.is_created(&node.guid) {
            return None;
        }
        let stayed = |c: &&Guid| {
            self.fig.get_node(c).is_some_and(|c| c.parent == Some(node.guid) && !self.is_placed(c))
        };
        let is_same = base.children.iter().filter(stayed).eq(node.children.iter().filter(stayed));
        (!is_same).then(|| node.children.clone())
    }

    /// The deleted layers of the `.fig`, without those that only went with one around them.
    pub(crate) fn deleted_layers(&self) -> BTreeSet<Guid> {
        let mut deleted: BTreeSet<Guid> = self.kept_components().chain(self.removed.keys().copied()).collect();
        let all = deleted.clone();
        let parent = |g: &Guid| self.base.get(g).and_then(|b| b.parent);
        // A main kept for its copies still has children. Record removals from it explicitly.
        deleted.retain(|g| parent(g).is_none_or(|p| !all.contains(&p) || self.is_kept(&p)) && !self.absent.contains(g));
        // Another design can have one of these, or a layer around it, somewhere else.
        deleted.extend(&self.deleted_themselves);
        // One of these can be inside a layer that is only absent.
        deleted.extend(&self.deleted_before);
        deleted
    }
}
