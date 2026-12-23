//! Reflow of instance contents.
//!
//! An instance has no children of its own: they belong to its main component, adjusted by
//! overrides. To reflow them, the instance is expanded into ordinary layers, solved like any
//! other subtree, and the differences are written back as overrides.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ponte_core::{
    AutoLayout, ComponentPropAssignment, DesignNode, GeometryRef, GlyphRun, Guid, LayoutConstraint, Matrix2D,
    SymbolOverride,
};
use ponte_fig::{
    apply_override_chain_with_props, child_override_id, layer_component_props, ComponentPropMap, EffectiveProps,
    FigDocument, InstanceOverrideMap, OverrideChain, MAX_INSTANCE_DEPTH,
};
use ponte_layout::{reflow, LayoutEdit, LayoutTree, TextMeasurer, EPSILON};

use crate::derive::{self, Outline};

/// Larger expansions are left as Figma stored them.
const MAX_EXPANDED_NODES: usize = 20_000;
/// Bounds the recursion, which a component whose layers contain themselves would never end.
const MAX_EXPANDED_DEPTH: usize = 128;

type Size = [f32; 2];

/// A design as it is now, or as it was before its edits.
#[derive(Clone, Copy)]
pub(crate) struct Design<'a> {
    pub fig: &'a FigDocument,
    /// Edited layers as they were. Without them, this is the design as it is now.
    pub originals: Option<&'a HashMap<Guid, DesignNode>>,
}

impl<'a> Design<'a> {
    pub fn now(fig: &'a FigDocument) -> Self {
        Self { fig, originals: None }
    }

    fn node(self, guid: &Guid) -> Option<&'a DesignNode> {
        self.originals.and_then(|o| o.get(guid)).or_else(|| self.fig.get_node(guid))
    }

    /// The component an instance shows, taking a swap on the instance itself into account.
    fn main_component(self, inst: &DesignNode) -> Option<&'a DesignNode> {
        self.node(&inst.overridden_symbol_id.or(inst.symbol_id)?)
    }
}

/// Auto-layout settings of a layer. An instance without its own uses its component's.
pub(crate) fn layout_of<'a>(fig: &'a FigDocument, node: &'a DesignNode) -> Option<&'a AutoLayout> {
    match node.auto_layout {
        Some(ref al) => Some(al),
        None if node.node_type == "INSTANCE" => Design::now(fig).main_component(node)?.auto_layout.as_ref(),
        None => None,
    }
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() <= EPSILON
}

/// A layer inside a copy, in one version of the component.
struct Side {
    /// The layer as the component has it, but with the text that the copy shows.
    node: DesignNode,
    /// Whether the copy has a text of its own.
    own_text: bool,
    /// `[x, y, width, height]` once it is laid out for the copy.
    place: [f32; 4],
}

/// A layer that the edits of the component change in a copy.
struct Changed {
    path: Vec<Guid>,
    old: Side,
    new: Side,
}

/// What the edits of a component change in a copy of a certain size.
struct Changes {
    /// The size of the copy before and after them. They differ when the copy hugs its content.
    size: [Size; 2],
    layers: Vec<Changed>,
    index: HashMap<Vec<Guid>, usize>,
}

/// What decides the layout of a copy without overrides of its own.
#[derive(PartialEq, Eq, Hash)]
struct Shape {
    symbol: Guid,
    /// Size and scale.
    numbers: [u32; 3],
    filled: [bool; 2],
}

/// Changes that copies of the same shape and auto-layout settings have in common, while the design
/// stays as it is.
#[derive(Default)]
pub(crate) struct SharedChanges(HashMap<Shape, Vec<KnownChanges>>);

/// Without changes when the component cannot be expanded.
type KnownChanges = (Option<AutoLayout>, Option<Rc<Changes>>);

/// An outline of a layer in a copy that has to be scaled.
pub(crate) struct ScaledOutline {
    pub path: Vec<Guid>,
    pub fill: Vec<GeometryRef>,
    pub stroke: Vec<GeometryRef>,
    pub ratio: (f32, f32),
}

/// An instance that caught up with its component, except for `outlines`.
pub(crate) struct Followed {
    pub inst: DesignNode,
    pub outlines: Vec<ScaledOutline>,
}

/// `inst` as Figma would have stored it after the edits of the component it shows.
///
/// What a copy stores for a layer was fitted to the copy's own size, so it says little about the
/// component. The component is therefore laid out for the copy twice, before and after the edits,
/// and the difference is added to what is stored. Everything the edits do not reach stays as
/// Figma left it, and so do sizes and positions that the design sets for this copy alone. Values
/// that became the component's own are dropped, so that the component shows through.
///
/// `filled` are the axes on which the parent decides the size of the copy.
pub(crate) fn follow_component(
    [old, new]: [Design<'_>; 2],
    inst: &DesignNode,
    filled: [bool; 2],
    shared: &mut SharedChanges,
    measurer: &mut dyn TextMeasurer,
) -> Followed {
    let mut out = Followed { inst: inst.clone(), outlines: Vec::new() };
    let Some(changes) = changes([old, new], inst, filled, shared, measurer) else {
        return out;
    };
    let scale = scale(inst);
    let [before, after] = changes.size;
    for (a, side) in [&mut out.inst.width, &mut out.inst.height].into_iter().enumerate() {
        if !near(before[a], after[a]) {
            *side = (*side + (after[a] - before[a]) * scale).max(0.0);
        }
    }

    let mut entries: Vec<Entries> = Vec::new();
    entries.resize_with(changes.layers.len(), Entries::default);
    for (i, o) in inst.derived_symbol_data.iter().enumerate() {
        if let Some(layer) = changes.index.get(&o.guid_path) {
            entries[*layer].derived.push(i);
        }
    }
    for (i, o) in inst.symbol_overrides.iter().enumerate() {
        if let Some(layer) = changes.index.get(&o.guid_path) {
            entries[*layer].explicit.push(i);
        }
    }
    for (layer, entries) in changes.layers.iter().zip(entries) {
        follow_layer(&mut out, inst, layer, entries, scale, new.fig, measurer);
    }
    out
}

/// The overrides of one layer in a copy, as positions in the copy's two lists. The derived ones may
/// be new, and then the copy as it was does not have them.
#[derive(Default)]
struct Entries {
    derived: Vec<usize>,
    explicit: Vec<usize>,
}

impl Entries {
    /// The value that counts: explicit ones win, and so do later ones.
    fn get<'a, T>(&self, inst: &'a DesignNode, field: fn(&'a SymbolOverride) -> Option<&'a T>) -> Option<&'a T> {
        let explicit = self.explicit.iter().rev().map(|i| &inst.symbol_overrides[*i]);
        let derived = self.derived.iter().rev().filter_map(|i| inst.derived_symbol_data.get(*i));
        explicit.chain(derived).find_map(field)
    }

    /// Replace the value wherever there is one. A new one goes with the derived values.
    fn set<T: Clone>(
        &mut self,
        inst: &mut DesignNode,
        path: &[Guid],
        field: fn(&mut SymbolOverride) -> &mut Option<T>,
        value: Option<T>,
    ) {
        for i in &self.explicit {
            let slot = field(&mut inst.symbol_overrides[*i]);
            if slot.is_some() {
                *slot = value.clone();
            }
        }
        for i in &self.derived {
            let slot = field(&mut inst.derived_symbol_data[*i]);
            if slot.is_some() {
                *slot = value.clone();
            }
        }
        if value.is_some() {
            if self.derived.is_empty() {
                self.derived.push(inst.derived_symbol_data.len());
                let guid_path = path.to_vec();
                inst.derived_symbol_data.push(SymbolOverride { guid_path, ..SymbolOverride::default() });
            }
            *field(&mut inst.derived_symbol_data[self.derived[self.derived.len() - 1]]) = value;
        }
    }

    /// Whether the design itself sets the position, and not only [`FigDocument`], which writes the
    /// place it worked out into explicit overrides too.
    fn sets_position(&self, inst: &DesignNode, worked_out: [f32; 2]) -> bool {
        self.explicit.iter().map(|i| &inst.symbol_overrides[*i]).any(|o| {
            o.transform.is_some_and(|t| {
                let mut derived = self.derived.iter().filter_map(|i| inst.derived_symbol_data.get(*i));
                let is_copied =
                    derived.any(|d| (d.transform, d.width, d.height) == (o.transform, o.width, o.height));
                !is_copied || !near(t.m02, worked_out[0]) || !near(t.m12, worked_out[1])
            })
        })
    }
}

/// Bring one layer of the copy `out` up to date. `inst` is the copy as it was.
fn follow_layer(
    out: &mut Followed,
    inst: &DesignNode,
    layer: &Changed,
    mut entries: Entries,
    scale: f32,
    fig: &FigDocument,
    measurer: &mut dyn TextMeasurer,
) {
    let Changed { path, old, new } = layer;
    let moved = [0, 1, 2, 3].map(|i| {
        let by = new.place[i] - old.place[i];
        if by.abs() <= EPSILON { 0.0 } else { by * scale }
    });

    // The layer as the copy showed it, and as it has to show it now.
    let mut before = old.node.clone();
    let mut after = new.node.clone();
    let width = entries.get(inst, |o| o.width.as_ref()).copied();
    let height = entries.get(inst, |o| o.height.as_ref()).copied();
    let transform = entries.get(inst, |o| o.transform.as_ref()).copied();
    (before.width, before.height) = (width.unwrap_or(before.width), height.unwrap_or(before.height));
    before.transform = transform.unwrap_or(before.transform);
    let sets_size = entries.explicit.iter().any(|i| sets_size(&inst.symbol_overrides[*i]));
    let by = if sets_size { [0.0; 2] } else { [moved[2], moved[3]] };
    after.width = (before.width + by[0]).max(0.0);
    after.height = (before.height + by[1]).max(0.0);

    if by[0] != 0.0 || width.is_none() {
        let own = !near(after.width, new.node.width);
        entries.set(&mut out.inst, path, |o| &mut o.width, own.then_some(after.width));
    }
    if by[1] != 0.0 || height.is_none() {
        let own = !near(after.height, new.node.height);
        entries.set(&mut out.inst, path, |o| &mut o.height, own.then_some(after.height));
    }
    let worked_out = [old.place[0] * scale, old.place[1] * scale];
    if (moved[0], moved[1]) != (0.0, 0.0) && !entries.sets_position(inst, worked_out) || transform.is_none() {
        let place = before.transform;
        let place = Matrix2D { m02: place.m02 + moved[0], m12: place.m12 + moved[1], ..place };
        let shown = new.node.transform;
        let own = !near(place.m02, shown.m02)
            || !near(place.m12, shown.m12)
            || Matrix2D { m02: shown.m02, m12: shown.m12, ..place } != shown;
        entries.set(&mut out.inst, path, |o| &mut o.transform, own.then_some(place));
    }

    let same_blob = |a: u32, b: u32| {
        a == b || fig.blobs.get(a as usize).is_some_and(|x| Some(x) == fig.blobs.get(b as usize))
    };
    if after.node_type == "TEXT" {
        let stored = entries.get(inst, |o| o.derived_glyphs.as_ref());
        if let Some(glyphs) = stored {
            before.derived_glyphs.clone_from(glyphs);
        }
        let is_changed = before.text != after.text || !derive::same_size(&before, &after);
        // The copy's own text without glyphs is laid out when it is drawn.
        let needs_glyphs = match stored {
            Some(_) => is_changed,
            None => !old.own_text,
        };
        if needs_glyphs {
            let glyphs = derive::glyphs(&before, &after, measurer);
            let shown = &new.node.derived_glyphs;
            let is_shown = glyphs.len() == shown.len()
                && glyphs.iter().zip(shown).all(|(a, b)| {
                    near(a.x, b.x)
                        && near(a.y, b.y)
                        && near(a.font_size, b.font_size)
                        && same_blob(a.blob_index, b.blob_index)
                });
            let own = new.own_text || !is_shown;
            entries.set(&mut out.inst, path, |o| &mut o.derived_glyphs, own.then_some(glyphs));
        }
    }

    let same_outline = |a: &[GeometryRef], b: &[GeometryRef]| {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_blob(a.blob_index, b.blob_index))
    };
    let stored_fill = entries.get(inst, |o| o.fill_geometry.as_ref());
    let stored_stroke = entries.get(inst, |o| o.stroke_geometry.as_ref());
    let fill = stored_fill.unwrap_or(&old.node.fill_geometry);
    let stroke = stored_stroke.unwrap_or(&old.node.stroke_geometry);
    match derive::outline(&before, &after) {
        Outline::Keep => {
            if stored_fill.is_none() && !same_outline(fill, &new.node.fill_geometry) {
                entries.set(&mut out.inst, path, |o| &mut o.fill_geometry, Some(fill.clone()));
            }
            if stored_stroke.is_none() && !same_outline(stroke, &new.node.stroke_geometry) {
                entries.set(&mut out.inst, path, |o| &mut o.stroke_geometry, Some(stroke.clone()));
            }
        }
        // The component's own outline was changed in the same way.
        Outline::Scale(..)
            if derive::same_size(&before, &old.node)
                && derive::same_size(&after, &new.node)
                && same_outline(fill, &old.node.fill_geometry)
                && same_outline(stroke, &old.node.stroke_geometry) =>
        {
            entries.set(&mut out.inst, path, |o| &mut o.fill_geometry, None);
            entries.set(&mut out.inst, path, |o| &mut o.stroke_geometry, None);
        }
        Outline::Scale(x, y) => out.outlines.push(ScaledOutline {
            path: path.clone(),
            fill: fill.clone(),
            stroke: stroke.clone(),
            ratio: (x, y),
        }),
        Outline::Redraw => {
            let redraw = |shown: &[GeometryRef]| (!shown.is_empty()).then(Vec::new);
            let (fill, stroke) = (redraw(&new.node.fill_geometry), redraw(&new.node.stroke_geometry));
            entries.set(&mut out.inst, path, |o| &mut o.fill_geometry, fill);
            entries.set(&mut out.inst, path, |o| &mut o.stroke_geometry, stroke);
        }
    }
}

/// The scale tool's factor on an instance.
fn scale(inst: &DesignNode) -> f32 {
    inst.instance_scale.filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0)
}

fn sets_size(o: &SymbolOverride) -> bool {
    o.width.is_some() || o.height.is_some()
}

/// Whether nothing in the overrides of a copy changes its layout.
fn is_bare(inst: &DesignNode) -> bool {
    inst.component_prop_assignments.is_empty()
        && inst.symbol_overrides.iter().all(|o| {
            !sets_size(o)
                && o.text.is_none()
                && o.visible.is_none()
                && o.overridden_symbol_id.is_none()
                && o.component_prop_assignments.is_empty()
        })
}

fn changes(
    [old, new]: [Design<'_>; 2],
    inst: &DesignNode,
    filled: [bool; 2],
    shared: &mut SharedChanges,
    measurer: &mut dyn TextMeasurer,
) -> Option<Rc<Changes>> {
    let sym = old.main_component(inst)?;
    let is_bare = is_bare(inst);
    let shape = Shape {
        symbol: sym.guid,
        numbers: [inst.width, inst.height, scale(inst)].map(f32::to_bits),
        filled,
    };
    let known = shared.0.get(&shape).filter(|_| is_bare);
    if let Some((_, changes)) = known.and_then(|k| k.iter().find(|(al, _)| *al == inst.auto_layout)) {
        return changes.clone();
    }

    // Only its sizes and its own overrides count, and they are looked up for every layer.
    let sizes = |o: &SymbolOverride| SymbolOverride {
        guid_path: o.guid_path.clone(),
        width: o.width,
        height: o.height,
        ..SymbolOverride::default()
    };
    let mut slim = layout_part(inst);
    slim.component_prop_assignments.clone_from(&inst.component_prop_assignments);
    if !is_bare {
        slim.symbol_overrides.clone_from(&inst.symbol_overrides);
        slim.derived_symbol_data = inst.derived_symbol_data.iter().map(sizes).collect();
    }
    let inst = &slim;

    // A copy with the size of its component keeps to it.
    let follows = derive::same_size(inst, sym);
    let mut lay_out = |design: Design<'_>| {
        let sized = if follows { design.main_component(inst)? } else { inst };
        let size = [sized.width, sized.height].map(|v| v / scale(inst));
        lay_out(design, inst, size, filled, measurer)
    };
    let changes = lay_out(old).zip(lay_out(new)).map(|((before, old), (after, new))| {
        let mut new: HashMap<Vec<Guid>, Side> = new.into_iter().collect();
        let sides = old.into_iter().filter_map(|(path, old)| {
            let new = new.remove(&path)?;
            is_changed(&old, &new).then_some(Changed { path, old, new })
        });
        let layers: Vec<Changed> = sides.collect();
        let index = layers.iter().enumerate().map(|(i, l)| (l.path.clone(), i)).collect();
        Rc::new(Changes { size: [before, after], layers, index })
    });
    if is_bare {
        shared.0.entry(shape).or_default().push((inst.auto_layout.clone(), changes.clone()));
    }
    changes
}

fn is_changed(old: &Side, new: &Side) -> bool {
    let (a, b) = (&old.node, &new.node);
    (0..4).any(|i| !near(old.place[i], new.place[i]))
        || !derive::same_size(a, b)
        || a.transform != b.transform
        || a.text != b.text
        || a.corner_radii != b.corner_radii
        || a.derived_glyphs != b.derived_glyphs
        || a.fill_geometry != b.fill_geometry
        || a.stroke_geometry != b.stroke_geometry
}

/// The size of a copy and the layers inside, by path.
type LaidOut = (Size, Vec<(Vec<Guid>, Side)>);

/// The size of `inst` and the layers inside when one version of its component is laid
/// out for `size`. Sizes and positions that the file stores for the copy are left out of it.
fn lay_out(
    design: Design<'_>,
    inst: &DesignNode,
    size: Size,
    filled: [bool; 2],
    measurer: &mut dyn TextMeasurer,
) -> Option<LaidOut> {
    let sym = design.main_component(inst)?;
    let mut expansion = Expansion::new(design);
    expansion.scale = scale(inst);
    let explicit = inst.symbol_overrides.iter().filter(|o| sets_size(o));
    expansion.sized = explicit.map(|o| o.guid_path.as_slice()).collect();
    let component = Scope::component(design, sym);
    let mut root = layout_part(inst);
    (root.width, root.height) = (sym.width, sym.height);
    let root_guid = expansion.root(root, &Scope::copy(design, inst), Some(&component), |al, axis| {
        al.hugs(axis) && !filled[axis]
    })?;

    let is_as_drawn = expansion.edits.is_empty()
        && inst.auto_layout.is_none()
        && near(size[0], sym.width)
        && near(size[1], sym.height);
    if !is_as_drawn {
        let [width, height] = size;
        expansion.edits.push(LayoutEdit::Resize { guid: root_guid, width, height });
    }
    let tree = LayoutTree::new(root_guid, |g| expansion.get(g));
    let result = reflow(&tree, ponte_core::LayoutMode::FigmaExact, &expansion.edits, measurer);
    drop(tree);
    let mut places: HashMap<Guid, [f32; 4]> =
        result.changes.iter().map(|c| (c.guid, [c.x, c.y, c.width, c.height])).collect();
    let size = places.get(&root_guid).map_or([sym.width, sym.height], |p| [p[2], p[3]]);

    // The first is the copy itself.
    let sides = expansion.layers.into_iter().skip(1).map(|Expanded { node, path, own_text }| {
        let as_drawn = [node.transform.m02, node.transform.m12, node.width, node.height];
        let place = places.remove(&node.guid).unwrap_or(as_drawn);
        (path, Side { node, own_text, place })
    });
    Some((size, sides.collect()))
}

/// New geometry for one layer inside an instance.
pub(crate) struct Refitted {
    pub path: Vec<Guid>,
    pub transform: Matrix2D,
    pub width: f32,
    pub height: f32,
    /// Replacement glyphs, for text only.
    pub glyphs: Option<Vec<GlyphRun>>,
    pub outline: Outline,
    /// The layer before the reflow.
    pub before: DesignNode,
}

pub(crate) struct Fit {
    /// The instance's size, with hugging axes adjusted to the content.
    pub size: [f32; 2],
    pub layers: Vec<Refitted>,
}

/// What overrides and component properties say about the layers in a component.
struct Scope<'a> {
    chain: OverrideChain<'a>,
    props: ComponentPropMap,
}

impl<'a> Scope<'a> {
    fn copy(design: Design<'_>, inst: &DesignNode) -> Self {
        let sym = design.main_component(inst);
        let chain = OverrideChain::root(InstanceOverrideMap::from_instance(inst));
        Self { chain, props: props(design, &ComponentPropMap::new(), inst, sym, &[]) }
    }

    /// The component without a copy.
    fn component(design: Design<'_>, sym: &DesignNode) -> Self {
        let none = DesignNode::empty(sym.guid, "INSTANCE");
        let props = props(design, &ComponentPropMap::new(), &none, Some(sym), &[]);
        Self { chain: OverrideChain::default(), props }
    }

    fn look<'s>(&'s self, node: &'s DesignNode, path: &[Guid]) -> EffectiveProps<'s> {
        apply_override_chain_with_props(node, path, &self.chain, &self.props)
    }

    /// The scope inside `inst`, which shows `sym`.
    fn enter<'s>(
        &'s self,
        design: Design<'_>,
        inst: &DesignNode,
        sym: Option<&DesignNode>,
        depth: usize,
        assigned: &[ComponentPropAssignment],
    ) -> Scope<'s> {
        let props = props(design, &self.props, inst, sym, assigned);
        Scope { chain: self.chain.push_nested(inst, depth), props }
    }
}

fn props(
    design: Design<'_>,
    outer: &ComponentPropMap,
    inst: &DesignNode,
    sym: Option<&DesignNode>,
    assigned: &[ComponentPropAssignment],
) -> ComponentPropMap {
    let set = sym.and_then(|s| s.parent).and_then(|p| design.node(&p)).filter(|p| p.is_state_group);
    layer_component_props(outer, inst, sym, set, assigned)
}

/// `node` with only what its layout and its outline depend on, because expansions copy many layers.
/// Children, glyphs, outlines and overrides are left to the caller.
fn layout_part(node: &DesignNode) -> DesignNode {
    DesignNode {
        parent: node.parent,
        visible: node.visible,
        width: node.width,
        height: node.height,
        transform: node.transform,
        strokes: node.strokes.clone(),
        stroke_weight: node.stroke_weight,
        stroke_align: node.stroke_align.clone(),
        corner_radii: node.corner_radii,
        auto_layout: node.auto_layout.clone(),
        layout_child: node.layout_child.clone(),
        resize_to_fit: node.resize_to_fit,
        text: node.text.clone(),
        text_style: node.text_style.clone(),
        symbol_id: node.symbol_id,
        instance_scale: node.instance_scale,
        overridden_symbol_id: node.overridden_symbol_id,
        ..DesignNode::empty(node.guid, node.node_type.as_str())
    }
}

/// A layer inside an instance.
struct Expanded {
    node: DesignNode,
    path: Vec<Guid>,
    /// Whether its text is the copy's own.
    own_text: bool,
}

struct Expansion<'a> {
    design: Design<'a>,
    /// The instance and the layers inside it. Their GUIDs count up from zero in the same order.
    layers: Vec<Expanded>,
    symbols: Vec<Guid>,
    depth: usize,
    /// Layers whose size the copy sets, and the copy's scale. Only for layouts from the component.
    sized: HashSet<&'a [Guid]>,
    scale: f32,
    /// What the copy changes in the component's layout.
    edits: Vec<LayoutEdit>,
}

impl<'a> Expansion<'a> {
    fn new(design: Design<'a>) -> Self {
        Self {
            design,
            layers: Vec::new(),
            symbols: Vec::new(),
            depth: 0,
            sized: HashSet::new(),
            scale: 1.0,
            edits: Vec::new(),
        }
    }

    fn get(&self, guid: &Guid) -> Option<&DesignNode> {
        self.layers.get(guid.local_id as usize).map(|l| &l.node)
    }

    /// Make room for a layer, before those inside it.
    fn reserve(&mut self, path: Vec<Guid>) -> Guid {
        let guid = Guid::new(u32::MAX, self.layers.len() as u32);
        self.layers.push(Expanded { node: DesignNode::empty(guid, "NONE"), path, own_text: false });
        guid
    }

    /// Expand `root`, whose size follows its content on the axes that `hugs` says.
    fn root(
        &mut self,
        mut root: DesignNode,
        all: &Scope<'_>,
        component: Option<&Scope<'_>>,
        hugs: impl Fn(&AutoLayout, usize) -> bool,
    ) -> Option<Guid> {
        let guid = self.reserve(Vec::new());
        root.guid = guid;
        root.parent = None;
        root.transform = Matrix2D::identity();
        root.layout_child = Default::default();
        let mut root = self.frame(root, &[], all, component)?;
        if let Some(ref mut al) = root.auto_layout {
            let main = al.main_axis();
            let hug = [hugs(al, 0), hugs(al, 1)];
            let sizing = |follows: bool| Some(if follows { "RESIZE_TO_FIT" } else { "FIXED" }.to_string());
            al.primary_sizing = sizing(hug[main]);
            al.counter_sizing = sizing(hug[1 - main]);
        }
        self.layers[guid.local_id as usize].node = root;
        Some(guid)
    }

    /// Turn `inst` into a frame that holds its component's children. `None` when it is too large,
    /// recursive, or its component is missing.
    fn frame(
        &mut self,
        mut inst: DesignNode,
        path: &[Guid],
        all: &Scope<'_>,
        component: Option<&Scope<'_>>,
    ) -> Option<DesignNode> {
        let sym = self.design.main_component(&inst)?;
        if self.symbols.contains(&sym.guid) || self.symbols.len() >= MAX_INSTANCE_DEPTH {
            return None;
        }
        self.symbols.push(sym.guid);
        if inst.auto_layout.is_none() {
            inst.auto_layout = sym.auto_layout.clone();
        }
        let children = self.children(&sym.children, inst.guid, path, all, component);
        self.symbols.pop();
        inst.children = children?;
        inst.node_type = "FRAME".into();
        Some(inst)
    }

    fn children(
        &mut self,
        children: &[Guid],
        parent: Guid,
        parent_path: &[Guid],
        all: &Scope<'_>,
        component: Option<&Scope<'_>>,
    ) -> Option<Vec<Guid>> {
        if self.depth >= MAX_EXPANDED_DEPTH {
            return None;
        }
        self.depth += 1;
        let out = self.expand(children, parent, parent_path, all, component);
        self.depth -= 1;
        out
    }

    /// `all` has every override. With `component`, which lacks those of the copy itself, sizes and
    /// positions are the component's, and what the copy changes becomes an edit of the layout.
    fn expand(
        &mut self,
        children: &[Guid],
        parent: Guid,
        parent_path: &[Guid],
        all: &Scope<'_>,
        component: Option<&Scope<'_>>,
    ) -> Option<Vec<Guid>> {
        let design = self.design;
        let mut out = Vec::with_capacity(children.len());
        for child in children.iter().filter_map(|c| design.node(c)) {
            if self.layers.len() >= MAX_EXPANDED_NODES {
                return None;
            }
            let mut path = parent_path.to_vec();
            path.push(child_override_id(child));
            let eff = all.look(child, &path);
            let own = component.map(|c| c.look(child, &path));
            let drawn = own.as_ref().unwrap_or(&eff);
            let mut node = layout_part(child);
            let guid = self.reserve(path.clone());
            node.guid = guid;
            node.parent = Some(parent);
            node.visible = eff.visible;
            node.width = drawn.width;
            node.height = drawn.height;
            node.transform = drawn.transform;
            node.text = eff.text.map(str::to_string);
            node.derived_glyphs = drawn.derived_glyphs.to_vec();
            node.fill_geometry = drawn.fill_geometry.to_vec();
            node.stroke_geometry = drawn.stroke_geometry.to_vec();
            node.overridden_symbol_id = eff.overridden_symbol_id;

            if let Some(ref own) = own {
                let is_swapped = child.node_type == "INSTANCE"
                    && eff.overridden_symbol_id.or(child.symbol_id) != own.overridden_symbol_id.or(child.symbol_id);
                if eff.visible != own.visible {
                    self.edits.push(LayoutEdit::Container(parent));
                }
                if eff.text != own.text {
                    self.layers[guid.local_id as usize].own_text = true;
                    self.edits.push(LayoutEdit::Text(guid));
                }
                if is_swapped || self.sized.contains(path.as_slice()) {
                    if is_swapped && let Some(sym) = design.main_component(&node) {
                        (node.width, node.height) = (sym.width, sym.height);
                    }
                    let [width, height] = [eff.width, eff.height].map(|v| v / self.scale);
                    self.edits.push(LayoutEdit::Resize { guid, width, height });
                    // This is the size for the copy as it is, so its parent must not stretch it again.
                    for rule in [&mut node.layout_child.horizontal, &mut node.layout_child.vertical] {
                        if *rule == LayoutConstraint::Stretch {
                            *rule = LayoutConstraint::Min;
                        }
                    }
                }
            }

            if node.node_type == "INSTANCE" {
                let sym = design.main_component(&node);
                let nested = all.enter(design, child, sym, path.len(), eff.component_prop_assignments.as_ref());
                let inside = component.zip(own.as_ref()).map(|(c, own)| {
                    c.enter(design, child, sym, path.len(), own.component_prop_assignments.as_ref())
                });
                // An instance that cannot be expanded keeps its stored content.
                if let Some(frame) = self.frame(node.clone(), &path, &nested, inside.as_ref()) {
                    node = frame;
                }
            } else {
                // Only instances add a step to override paths, so plain containers pass theirs on.
                node.children = self.children(&child.children, guid, parent_path, all, component)?;
            }
            self.layers[guid.local_id as usize].node = node;
            out.push(guid);
        }
        Some(out)
    }
}

/// Reflow the content of `base`, an instance as Figma stored it, for a new `size`. Axes marked in
/// `hug` follow the content instead.
pub(crate) fn fit(
    fig: &FigDocument,
    base: &DesignNode,
    size: [f32; 2],
    hug: [bool; 2],
    measurer: &mut dyn TextMeasurer,
) -> Option<Fit> {
    let design = Design::now(fig);
    let mut expansion = Expansion::new(design);
    let root_guid = expansion.root(layout_part(base), &Scope::copy(design, base), None, |_, axis| hug[axis])?;

    let tree = LayoutTree::new(root_guid, |g| expansion.get(g));
    let edit = LayoutEdit::Resize {
        guid: root_guid,
        width: size[0],
        height: size[1],
    };
    let result = reflow(&tree, ponte_core::LayoutMode::FigmaExact, &[edit], measurer);

    let mut fitted = Fit {
        size,
        layers: Vec::new(),
    };
    for change in &result.changes {
        if change.guid == root_guid {
            fitted.size = [change.width, change.height];
            continue;
        }
        let Expanded { node: before, path, .. } = &expansion.layers[change.guid.local_id as usize];
        let mut after = before.clone();
        after.width = change.width;
        after.height = change.height;
        after.transform.m02 = change.x;
        after.transform.m12 = change.y;
        let is_text = before.node_type == "TEXT";
        fitted.layers.push(Refitted {
            path: path.clone(),
            transform: after.transform,
            width: change.width,
            height: change.height,
            glyphs: is_text.then(|| derive::glyphs(before, &after, measurer)),
            outline: derive::outline(before, &after),
            before: before.clone(),
        });
    }
    if result.get(root_guid).is_none() {
        fitted.size = [base.width, base.height];
    }
    Some(fitted)
}

/// Write `change` into the overrides for `path`. A value in an explicit override wins over the
/// derived one, so both are updated.
pub(crate) fn write_override(
    inst: &mut DesignNode,
    path: &[Guid],
    change: impl Fn(&mut SymbolOverride),
) {
    match inst.derived_symbol_data.iter_mut().rev().find(|o| o.guid_path == path) {
        Some(o) => change(o),
        None => {
            let mut o = SymbolOverride {
                guid_path: path.to_vec(),
                ..SymbolOverride::default()
            };
            change(&mut o);
            inst.derived_symbol_data.push(o);
        }
    }
    for o in inst.symbol_overrides.iter_mut().filter(|o| o.guid_path == path) {
        change(o);
    }
}
