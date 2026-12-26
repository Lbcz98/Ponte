//! Reflow of instance contents.
//!
//! An instance has no children of its own: they belong to its main component, adjusted by
//! overrides. To reflow them, the instance is expanded into ordinary layers, solved like any
//! other subtree, and the differences are written back as overrides.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use ponte_core::{
    AutoLayout, ComponentPropAssignment, DesignNode, GeometryRef, GlyphRun, Guid, Matrix2D, SymbolOverride, TextSizing,
};
use ponte_fig::{
    apply_override_chain_with_props, child_override_id, layer_component_props, ComponentPropMap, EffectiveProps,
    FigDocument, InstanceOverrideMap, OverrideChain, MAX_INSTANCE_DEPTH,
};
use ponte_layout::{reflow, LayoutEdit, LayoutTree, TextMeasurer, EPSILON};

use crate::boolean::{self, Growth};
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
    /// Edited layers as they were.
    originals: &'a HashMap<Guid, DesignNode>,
    is_now: bool,
}

impl<'a> Design<'a> {
    pub fn now(fig: &'a FigDocument, originals: &'a HashMap<Guid, DesignNode>) -> Self {
        Self { fig, originals, is_now: true }
    }

    pub fn before(fig: &'a FigDocument, originals: &'a HashMap<Guid, DesignNode>) -> Self {
        Self { fig, originals, is_now: false }
    }

    fn node(self, guid: &Guid) -> Option<&'a DesignNode> {
        let original = self.originals.get(guid).filter(|_| !self.is_now);
        original.or_else(|| self.fig.get_node(guid))
    }

    /// Whether edits made the renderer work out `node`, a boolean shape.
    fn redrawn(self, node: &DesignNode) -> Redrawn {
        let original = self.originals.get(&node.guid).filter(|_| self.is_now && node.is_boolean());
        match original {
            Some(o) if boolean::outline(self.fig, self.originals, o, node) == Outline::Redraw => {
                if boolean::growth(self.fig, self.originals, o, node) != Growth::Edited {
                    Redrawn::IfResized
                } else {
                    Redrawn::Always
                }
            }
            _ => Redrawn::No,
        }
    }

    /// Auto-layout settings of `inst`, a version of the instance `guid`. The file may store them on
    /// the copy too, so one that agrees with the component before the edits is not the copy's own,
    /// and follows them. Edits only change how the copy itself hugs its content, but note all of
    /// the component's settings with that, so the others are not taken from there.
    pub fn layout(self, guid: Guid, inst: &DesignNode) -> Option<AutoLayout> {
        let component = self.main_component(inst)?;
        let current = component.auto_layout.as_ref();
        let original = self.originals.get(&guid).unwrap_or(inst).auto_layout.as_ref();
        let before = self.originals.get(&component.guid).filter(|_| self.is_now);
        let mut layout = match (original, before.and_then(|b| b.auto_layout.as_ref()), current) {
            (None, _, current) => current?.clone(),
            (Some(_), Some(_), None) => return None,
            (Some(own), Some(old), Some(new)) => followed(own, old, new),
            (Some(own), ..) => own.clone(),
        };
        if let Some(own) = inst.auto_layout.as_ref().filter(|own| original != Some(*own)) {
            (0..2).for_each(|a| layout.set_hugs(a, own.hugs(a)));
        }
        Some(layout)
    }

    /// Auto-layout settings that count for a layer. Those of an instance are mostly its component's.
    pub fn layout_of(self, node: &DesignNode) -> Option<AutoLayout> {
        if node.node_type == "INSTANCE" && self.main_component(node).is_some() {
            return self.layout(node.guid, node);
        }
        node.auto_layout.clone()
    }

    /// The axes on which the parent of `original`, a layer as it was before the edits, sized it.
    pub fn was_filled(self, original: &DesignNode) -> [bool; 2] {
        let parent = original.parent.and_then(|p| Design { is_now: false, ..self }.node(&p));
        let around = parent.and_then(|p| p.auto_layout.as_ref()).filter(|_| original.in_flow());
        [0, 1].map(|a| around.is_some_and(|al| original.fills(al, a)))
    }

    /// Where Figma has the first baseline of a text, from the top of its lines. It stays there with
    /// other letters, but not in another style. `drawn` are the glyphs of a copy, if it has any.
    pub fn baseline(self, node: &DesignNode, drawn: &[GlyphRun]) -> Option<f32> {
        let original = self.originals.get(&node.guid).unwrap_or(node);
        if !std::ptr::eq(original, node) && !derive::same_lines(original, node) {
            return None;
        }
        let glyphs = if drawn.is_empty() { &original.derived_glyphs } else { drawn };
        let align = original.text_style.as_ref().and_then(|s| s.align_vertical.as_deref());
        // Its lines are not at the top of a box that is higher than they are.
        let is_at_top = !matches!(align, Some("CENTER" | "BOTTOM"))
            || original.text_sizing() != TextSizing::Fixed && !self.was_filled(original)[1];
        derive::first_baseline(glyphs, original.text_style.as_ref()?).filter(|_| is_at_top)
    }

    /// The component an instance shows, taking a swap on the instance itself into account.
    fn main_component(self, inst: &DesignNode) -> Option<&'a DesignNode> {
        self.node(&inst.overridden_symbol_id.or(inst.symbol_id)?)
    }
}

/// The settings `own` of a copy, after those of its component went from `old` to `new`.
fn followed(own: &AutoLayout, old: &AutoLayout, new: &AutoLayout) -> AutoLayout {
    fn pick<T: PartialEq + Clone>(own: &T, old: &T, new: &T) -> T {
        if own == old { new.clone() } else { own.clone() }
    }
    let mut layout = AutoLayout {
        direction: pick(&own.direction, &old.direction, &new.direction),
        spacing: pick(&own.spacing, &old.spacing, &new.spacing),
        counter_spacing: pick(&own.counter_spacing, &old.counter_spacing, &new.counter_spacing),
        padding: std::array::from_fn(|i| pick(&own.padding[i], &old.padding[i], &new.padding[i])),
        primary_align: pick(&own.primary_align, &old.primary_align, &new.primary_align),
        counter_align: pick(&own.counter_align, &old.counter_align, &new.counter_align),
        wrap: pick(&own.wrap, &old.wrap, &new.wrap),
        ..own.clone()
    };
    (0..2).for_each(|a| layout.set_hugs(a, pick(&own.hugs(a), &old.hugs(a), &new.hugs(a))));
    layout
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() <= EPSILON
}

/// `[x, y, width, height]`
type Place = [f32; 4];

/// Whether the outline that the file has for a boolean shape no longer fits its operands.
#[derive(Clone, Copy, PartialEq)]
enum Redrawn {
    No,
    /// The operands only grew with the shape, so it still fits a copy that did not grow.
    IfResized,
    Always,
}

/// A layer inside a copy, in one version of the component.
struct Side<'a> {
    /// The layer as the component has it, but as large as a component that the copy swapped in.
    node: &'a DesignNode,
    /// Its size in a copy that stores none, whatever it swapped in.
    size: Size,
    /// The text that the copy shows, if it has one of its own.
    own_text: Option<&'a String>,
    /// Where it is once it is laid out for the copy.
    place: Place,
    redrawn: Redrawn,
}

impl Side<'_> {
    /// The layer as a copy shows it that only has its text.
    fn shown(&self) -> DesignNode {
        let mut node = self.node.clone();
        [node.width, node.height] = self.size;
        if let Some(text) = self.own_text {
            node.text = Some(text.clone());
        }
        node
    }
}

/// A layer that the edits of the component change in a copy: its positions in the two templates,
/// and where it is before and after the edits.
struct Changed {
    layers: [usize; 2],
    places: [Place; 2],
}

/// What the edits of a component change in a copy of a certain size.
struct Changes {
    templates: [Arc<Template>; 2],
    /// The size of the copy before and after them. They differ when the copy hugs its content.
    size: [Size; 2],
    layers: Vec<Changed>,
    /// Layers absent in the original template have no stored geometry to adjust.
    added: Vec<(usize, Place)>,
}

/// What decides the layout of a copy without overrides of its own.
#[derive(PartialEq, Eq, Hash)]
struct Shape {
    symbol: Guid,
    /// Size and scale.
    numbers: [u32; 3],
    filled: [bool; 2],
}

/// A component and the components that a copy swapped in, by path. Copies that agree on these have
/// the same layers inside.
type Contents = (Guid, Vec<(Vec<Guid>, Guid)>);

/// One version of a component with everything inside it, as copies start from it.
struct Template {
    /// The component and the layers inside it.
    layers: Vec<Expanded>,
    places: Vec<Place>,
    index: HashMap<Vec<Guid>, usize>,
}

/// The component as it is now, and how its layers compare to those before the edits.
struct Edited {
    template: Arc<Template>,
    pairs: Vec<Pair>,
    added: Vec<usize>,
}

struct Pair {
    layers: [usize; 2],
    /// Whether the layer itself changed, and its text.
    is_changed: bool,
    is_text_changed: bool,
}

/// What a copy sets for one layer inside it.
#[derive(Default)]
struct Own {
    text: Option<String>,
    visible: Option<bool>,
    symbol: Option<Guid>,
    /// Only for layers whose size the copy decides. Sides that are not stored are the component's.
    size: Option<[Option<f32>; 2]>,
}

/// What the file says about a copy, for the component as it was.
struct Original {
    contents: Contents,
    own: HashMap<Vec<Guid>, Own>,
    /// The size and the places of the layers before the edits, for the axes that are filled.
    laid_out: Option<([bool; 2], LaidOut)>,
}

/// The size of a copy, and the places of the layers in a template.
type LaidOut = (Size, Vec<Place>);

/// Layouts that [`follow_component`] needs more than once.
#[derive(Default)]
pub(crate) struct CopyLayouts {
    /// These depend on the file alone, so no edit, undo or reload makes them wrong.
    originals: HashMap<Guid, Original>,
    before: HashMap<Contents, Option<Arc<Template>>>,
    /// These hold while the design stays as it is.
    now: HashMap<Contents, Option<Arc<Edited>>>,
    bare: HashMap<Shape, Vec<BareChanges>>,
}

/// The changes that copies without layout overrides have in common, by their auto-layout settings.
type BareChanges = (Option<AutoLayout>, Option<Arc<Changes>>);

impl CopyLayouts {
    /// Forget what no longer holds after an edit.
    pub fn design_changed(&mut self) {
        self.now.clear();
        self.bare.clear();
    }
}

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
    layouts: &mut CopyLayouts,
    measurer: &mut dyn TextMeasurer,
) -> Followed {
    let mut out = Followed { inst: inst.clone(), outlines: Vec::new() };
    let Some(changes) = changes([old, new], inst, filled, layouts, measurer) else {
        return out;
    };
    let scale = scale(inst);
    let [before, after] = changes.size;
    for (a, side) in [&mut out.inst.width, &mut out.inst.height].into_iter().enumerate() {
        if !near(before[a], after[a]) {
            *side = (*side + (after[a] - before[a]) * scale).max(0.0);
        }
    }

    let [old, now] = &changes.templates;
    for &(index, place) in &changes.added {
        let layer = &now.layers[index];
        // Start with the main's drawing, then apply the result of this copy's constraints.
        // The solver works in unscaled units, so convert only the destination.
        let side = |place| Side {
            node: &layer.node, size: layer.size, place, own_text: None, redrawn: layer.redrawn,
        };
        let from = now.places[index].map(|v| v / scale);
        let sides = [side(from), side(place)];
        follow_layer(&mut out, inst, &layer.path, &sides, Entries::default(), new.fig, measurer);
    }
    if changes.layers.is_empty() {
        return out;
    }
    // The changed layers, by their position in the template.
    let mut changed: Vec<Option<usize>> = vec![None; old.layers.len()];
    for (i, layer) in changes.layers.iter().enumerate() {
        changed[layer.layers[0]] = Some(i);
    }
    let mut entries: Vec<Entries> = Vec::new();
    entries.resize_with(changes.layers.len(), Entries::default);
    let find = |o: &SymbolOverride| changed[*old.index.get(&o.guid_path)?];
    for (i, o) in inst.derived_symbol_data.iter().enumerate() {
        if let Some(layer) = find(o) {
            entries[layer].derived.push(i);
        }
    }
    for (i, o) in inst.symbol_overrides.iter().enumerate() {
        if let Some(layer) = find(o) {
            entries[layer].explicit.push(i);
        }
    }
    let own = layouts.originals.get(&inst.guid).map(|o| &o.own);
    for (layer, entries) in changes.layers.iter().zip(entries) {
        let path = &old.layers[layer.layers[0]].path;
        let text = own.and_then(|own| own.get(path)?.text.as_ref());
        let sides = [old.side(layer, 0, text), now.side(layer, 1, text)];
        follow_layer(&mut out, inst, path, &sides, entries, new.fig, measurer);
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
    path: &[Guid],
    [old, new]: &[Side<'_>; 2],
    mut entries: Entries,
    fig: &FigDocument,
    measurer: &mut dyn TextMeasurer,
) {
    let scale = scale(inst);
    let moved = [0, 1, 2, 3].map(|i| {
        let by = new.place[i] - old.place[i];
        if by.abs() <= EPSILON { 0.0 } else { by * scale }
    });

    // The layer as the copy showed it, and as it has to show it now.
    let mut before = old.shown();
    let mut after = new.shown();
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
        let own = !near(after.width, new.size[0]);
        entries.set(&mut out.inst, path, |o| &mut o.width, own.then_some(after.width));
    }
    if by[1] != 0.0 || height.is_none() {
        let own = !near(after.height, new.size[1]);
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
        let is_changed = !derive::same_letters(&before, &after) || !derive::same_size(&before, &after);
        // The copy's own text without glyphs is laid out when it is drawn.
        let needs_glyphs = match stored {
            Some(_) => is_changed,
            None => old.own_text.is_none(),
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
            let own = new.own_text.is_some() || !is_shown;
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
    // Its size does not tell that a boolean shape has other operands.
    let outline = match (new.redrawn, derive::outline(&before, &after)) {
        (Redrawn::No, outline) | (Redrawn::IfResized, outline @ Outline::Keep) => outline,
        _ => Outline::Redraw,
    };
    // Of its own weight or side, a stroke is drawn along the fill.
    let is_stroke_new = derive::is_stroke_new(&before, &after);
    match outline {
        Outline::Keep => {
            if is_stroke_new {
                let redrawn = (!new.node.stroke_geometry.is_empty()).then(Vec::new);
                entries.set(&mut out.inst, path, |o| &mut o.stroke_geometry, redrawn);
            }
            if stored_fill.is_none() && !same_outline(fill, &new.node.fill_geometry) {
                entries.set(&mut out.inst, path, |o| &mut o.fill_geometry, Some(fill.clone()));
            }
            if !is_stroke_new && stored_stroke.is_none() && !same_outline(stroke, &new.node.stroke_geometry) {
                entries.set(&mut out.inst, path, |o| &mut o.stroke_geometry, Some(stroke.clone()));
            }
        }
        // The component's own outline was changed in the same way.
        Outline::Scale(..)
            if derive::same_size(&before, old.node)
                && derive::same_size(&after, new.node)
                && same_outline(fill, &old.node.fill_geometry)
                && same_outline(stroke, &old.node.stroke_geometry) =>
        {
            entries.set(&mut out.inst, path, |o| &mut o.fill_geometry, None);
            entries.set(&mut out.inst, path, |o| &mut o.stroke_geometry, None);
        }
        Outline::Scale(x, y) => out.outlines.push(ScaledOutline {
            path: path.to_vec(),
            fill: fill.clone(),
            stroke: if is_stroke_new { Vec::new() } else { stroke.clone() },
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
    layouts: &mut CopyLayouts,
    measurer: &mut dyn TextMeasurer,
) -> Option<Arc<Changes>> {
    let sym = old.main_component(inst)?;
    let is_bare = is_bare(inst);
    let shape = Shape {
        symbol: sym.guid,
        numbers: [inst.width, inst.height, scale(inst)].map(f32::to_bits),
        filled,
    };
    let known = layouts.bare.get(&shape).filter(|_| is_bare);
    if let Some((_, changes)) = known.and_then(|k| k.iter().find(|(al, _)| *al == inst.auto_layout)) {
        return changes.clone();
    }

    let nothing = HashMap::new();
    let (contents, own, laid_out) = if is_bare {
        (&(sym.guid, Vec::new()), &nothing, &mut None)
    } else {
        let original = layouts.originals.entry(inst.guid).or_insert_with(|| Original::of(old, inst, sym.guid));
        (&original.contents, &original.own, &mut original.laid_out)
    };
    let before = layouts.before.entry(contents.clone());
    let before = before.or_insert_with(|| Template::new(old, inst).map(Arc::new)).clone();
    let after = layouts.now.entry(contents.clone()).or_insert_with(|| {
        let template = Arc::new(Template::new(new, inst)?);
        let original = before.as_ref()?;
        let pairs = original.pairs(&template);
        let added = template.layers.iter().enumerate().skip(1)
            .filter(|(_, layer)| !original.index.contains_key(&layer.path))
            .map(|(index, _)| index).collect();
        Some(Arc::new(Edited { template, pairs, added }))
    });

    // A copy with the size of its component keeps to it.
    let follows = derive::same_size(inst, sym);
    let mut lay_out = |design: Design<'_>, template: &Template| {
        let sized = if follows { design.main_component(inst)? } else { inst };
        let size = [sized.width, sized.height].map(|v| v / scale(inst));
        Some(template.lay_out(inst, design.layout(inst.guid, inst), own, size, filled, measurer))
    };
    let changes = before.zip(after.clone()).and_then(|(before, edited)| {
        if laid_out.as_ref().is_none_or(|(axes, _)| *axes != filled) {
            *laid_out = Some((filled, lay_out(old, &before)?));
        }
        let (_, (old_size, old_places)) = laid_out.as_ref()?;
        let (new_size, new_places) = lay_out(new, &edited.template)?;
        let changed = edited.pairs.iter().filter_map(|pair| {
            let [a, b] = pair.layers;
            let places = [old_places[a], new_places[b]];
            let has_own_text = || own.get(&before.layers[a].path).is_some_and(|o| o.text.is_some());
            let is_changed = pair.is_changed
                || (0..4).any(|i| !near(places[0][i], places[1][i]))
                || pair.is_text_changed && !has_own_text();
            is_changed.then_some(Changed { layers: pair.layers, places })
        });
        let layers = changed.collect();
        let size = [*old_size, new_size];
        let added = edited.added.iter().copied()
            .filter(|i| (0..4).any(|a| !near(edited.template.places[*i][a], new_places[*i][a] * scale(inst))))
            .map(|i| (i, new_places[i])).collect();
        Some(Arc::new(Changes { size, layers, added, templates: [before.clone(), edited.template.clone()] }))
    });
    if is_bare {
        layouts.bare.entry(shape).or_default().push((inst.auto_layout.clone(), changes.clone()));
    }
    changes
}

impl Original {
    /// `design` is the one before the edits.
    fn of(design: Design<'_>, inst: &DesignNode, symbol: Guid) -> Self {
        let set = InstanceOverrideMap::from_instance(inst);
        let explicit = inst.symbol_overrides.iter().filter(|o| sets_size(o));
        let mut expansion = Expansion::new(design);
        expansion.sets = Some((&set, explicit.map(|o| o.guid_path.as_slice()).collect()));
        // Whether it can be expanded is up to the template.
        expansion.component(inst);
        let own = expansion.own;
        let swapped = own.iter().filter_map(|(path, o)| Some((path.clone(), o.symbol?)));
        let mut swapped: Vec<_> = swapped.collect();
        swapped.sort_unstable();
        Self { contents: (symbol, swapped), own, laid_out: None }
    }
}

impl Template {
    /// The component that `inst` shows. Of the copy itself, only what it swapped counts.
    fn new(design: Design<'_>, inst: &DesignNode) -> Option<Self> {
        let mut expansion = Expansion::new(design);
        expansion.component(inst)?;
        let layers = expansion.layers;
        let place = |n: &DesignNode| [n.transform.m02, n.transform.m12, n.width, n.height];
        let places = layers.iter().map(|l| place(&l.node)).collect();
        // The first is the component itself.
        let index = layers.iter().enumerate().skip(1).map(|(i, l)| (l.path.clone(), i)).collect();
        Some(Self { layers, places, index })
    }

    /// The layers that this version of the component has in common with a `new` one.
    fn pairs(&self, new: &Self) -> Vec<Pair> {
        let layers = self.layers.iter().enumerate().skip(1);
        let pairs = layers.filter_map(|(i, layer)| {
            let (j, a) = (*new.index.get(&layer.path)?, &layer.node);
            let b = &new.layers[j].node;
            let is_changed = !derive::same_size(a, b)
                || a.transform != b.transform
                || a.corner_radii != b.corner_radii
                || a.derived_glyphs != b.derived_glyphs
                || a.fill_geometry != b.fill_geometry
                || a.stroke_geometry != b.stroke_geometry
                || !derive::same_style(a, b)
                || derive::is_stroke_new(a, b)
                || new.layers[j].redrawn != Redrawn::No;
            Some(Pair { layers: [i, j], is_changed, is_text_changed: a.text != b.text })
        });
        pairs.collect()
    }

    /// One side of a changed layer. `text` is the copy's own.
    fn side<'a>(&'a self, layer: &Changed, i: usize, text: Option<&'a String>) -> Side<'a> {
        let Expanded { node, size, redrawn, .. } = &self.layers[layer.layers[i]];
        let own_text = text.filter(|t| node.text.as_ref() != Some(*t));
        Side { node, size: *size, own_text, place: layer.places[i], redrawn: *redrawn }
    }

    /// Lay the component out for `size`, with what the copy `inst` sets. Sizes and positions that
    /// the file stores for the copy are left out of it.
    fn lay_out(
        &self,
        inst: &DesignNode,
        layout: Option<AutoLayout>,
        own: &HashMap<Vec<Guid>, Own>,
        size: Size,
        filled: [bool; 2],
        measurer: &mut dyn TextMeasurer,
    ) -> LaidOut {
        let component = &self.layers[0].node;
        let mut root = DesignNode { guid: component.guid, ..layout_part(inst) };
        root.children.clone_from(&component.children);
        root.auto_layout = layout;
        as_root(&mut root, |al, axis| al.hugs(axis) && !filled[axis]);
        (root.width, root.height) = (component.width, component.height);
        let root_guid = root.guid;

        // Only the layers that the copy changes are copied. They replace those of the template.
        let mut replaced = vec![(0, root)];
        let mut edits = Vec::new();
        let mut sizes = Vec::new();
        let set = own.iter().filter_map(|(path, own)| Some((*self.index.get(path)?, own)));
        let mut set: Vec<(usize, &Own)> = set.collect();
        set.sort_unstable_by_key(|(i, _)| *i);
        for (i, own) in set {
            let layer = &self.layers[i];
            let mut node = layout_part(&layer.node);
            node.children.clone_from(&layer.node.children);
            if let Some(visible) = own.visible.filter(|v| *v != node.visible) {
                node.visible = visible;
                edits.extend(node.parent.map(LayoutEdit::Container));
            }
            if own.text.is_some() && own.text != node.text {
                node.text.clone_from(&own.text);
                edits.push(LayoutEdit::Text(node.guid));
            }
            if let Some(stored) = own.size {
                let [width, height] = [0, 1].map(|a| stored[a].unwrap_or(layer.size[a]) / scale(inst));
                sizes.push(LayoutEdit::Resize { guid: node.guid, width, height });
                // Constraints move it with its parent, but have to give it this size at once: one on
                // the way could leave no room for the layers inside, which they do not get back.
                let parent = node.parent.and_then(|p| self.layers.get(p.local_id as usize));
                if node.node_type != "TEXT" && !parent.is_some_and(|p| node.is_placed_by(&p.node)) {
                    fix_size(&mut node, [width, height]);
                }
            }
            replaced.push((i, node));
        }

        let is_as_drawn = edits.is_empty()
            && sizes.is_empty()
            && inst.auto_layout.is_none()
            && near(size[0], component.width)
            && near(size[1], component.height);
        if is_as_drawn {
            return ([component.width, component.height], self.places.clone());
        }
        let [width, height] = size;
        edits.push(LayoutEdit::Resize { guid: root_guid, width, height });
        // These are sizes in the copy as it is. Before it has its own size, it would scale them again.
        edits.append(&mut sizes);
        let tree = LayoutTree::new(root_guid, |g| {
            let i = g.local_id as usize;
            match replaced.binary_search_by_key(&i, |(i, _)| *i) {
                Ok(at) => Some(&replaced[at].1),
                Err(_) => self.layers.get(i).map(|l| &l.node),
            }
        });
        let tree = tree.with_known_baselines(|n| self.layers.get(n.guid.local_id as usize)?.baseline);
        let result = reflow(&tree, ponte_core::LayoutMode::FigmaExact, &edits, measurer);
        let mut places = self.places.clone();
        for c in &result.changes {
            places[c.guid.local_id as usize] = [c.x, c.y, c.width, c.height];
        }
        ([places[0][2], places[0][3]], places)
    }
}

/// Let nothing around `node` give it another size, except on the axes where it hugs its content.
fn fix_size(node: &mut DesignNode, [width, height]: Size) {
    let hugs = [0, 1].map(|a| node.auto_layout.as_ref().is_some_and(|al| al.hugs(a)));
    let limits = &mut node.layout_child;
    if !hugs[0] {
        (limits.min_width, limits.max_width) = (Some(width), Some(width));
    }
    if !hugs[1] {
        (limits.min_height, limits.max_height) = (Some(height), Some(height));
    }
}

/// Let an expanded instance follow its content on the axes that `hugs` says, on its own.
fn as_root(root: &mut DesignNode, hugs: impl Fn(&AutoLayout, usize) -> bool) {
    root.parent = None;
    root.transform = Matrix2D::identity();
    root.layout_child = Default::default();
    root.node_type = "FRAME".into();
    if let Some(ref mut al) = root.auto_layout {
        let main = al.main_axis();
        let hug = [hugs(al, 0), hugs(al, 1)];
        let sizing = |follows: bool| Some(if follows { "RESIZE_TO_FIT" } else { "FIXED" }.to_string());
        al.primary_sizing = sizing(hug[main]);
        al.counter_sizing = sizing(hug[1 - main]);
    }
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
    /// Its size as an instance inside the component stores it, also when something else is shown.
    size: Size,
    redrawn: Redrawn,
    /// See [`Design::baseline`].
    baseline: Option<f32>,
}

struct Expansion<'a> {
    design: Design<'a>,
    /// The instance and the layers inside it. Their GUIDs count up from zero in the same order.
    layers: Vec<Expanded>,
    symbols: Vec<Guid>,
    depth: usize,
    /// The overrides of a copy, and the paths whose size it sets, to find out what is its own.
    sets: Option<(&'a InstanceOverrideMap, HashSet<&'a [Guid]>)>,
    own: HashMap<Vec<Guid>, Own>,
}

impl<'a> Expansion<'a> {
    fn new(design: Design<'a>) -> Self {
        Self {
            design,
            layers: Vec::new(),
            symbols: Vec::new(),
            depth: 0,
            sets: None,
            own: HashMap::new(),
        }
    }

    fn get(&self, guid: &Guid) -> Option<&DesignNode> {
        self.layers.get(guid.local_id as usize).map(|l| &l.node)
    }

    /// Make room for a layer, before those inside it.
    fn reserve(&mut self, path: Vec<Guid>) -> Guid {
        let guid = Guid::new(u32::MAX, self.layers.len() as u32);
        let node = DesignNode::empty(guid, "NONE");
        self.layers.push(Expanded { node, path, size: [0.0; 2], redrawn: Redrawn::No, baseline: None });
        guid
    }

    /// Expand `root`, a copy with everything it stores.
    fn root(&mut self, mut root: DesignNode, all: &Scope<'_>, component: Option<&Scope<'_>>) -> Option<Guid> {
        root.auto_layout = self.design.layout(root.guid, &root);
        let guid = self.reserve(Vec::new());
        root.guid = guid;
        self.layers[guid.local_id as usize].node = self.frame(root, &[], all, component)?;
        Some(guid)
    }

    /// Expand the component that `inst` shows, with the components that the copy swapped in.
    fn component(&mut self, inst: &DesignNode) -> Option<()> {
        let sym = self.design.main_component(inst)?;
        let root = DesignNode { symbol_id: Some(sym.guid), ..layout_part(sym) };
        // Only its overrides count, and they are looked up for every layer.
        let mut copy = DesignNode::empty(inst.guid, "INSTANCE");
        (copy.symbol_id, copy.symbol_overrides) = (Some(sym.guid), inst.symbol_overrides.clone());
        copy.component_prop_assignments.clone_from(&inst.component_prop_assignments);
        let all = Scope::copy(self.design, &copy);
        self.root(root, &all, Some(&Scope::component(self.design, sym)))?;
        Some(())
    }

    /// Note what the copy itself sets for `child`. `all` and `component` are as in `expand`.
    fn note_own(
        &mut self,
        child: &DesignNode,
        path: &[Guid],
        eff: &EffectiveProps<'_>,
        [all, component]: [&Scope<'_>; 2],
        swapped_to: Option<Guid>,
    ) {
        let Some((set, sized)) = &self.sets else {
            return;
        };
        let set = set.get(path);
        let mut own = Own { symbol: swapped_to, ..Own::default() };
        own.text = set.and_then(|o| o.text.clone());
        own.visible = set.and_then(|o| o.visible);
        if !child.component_prop_refs.is_empty() {
            // A property of the copy may agree with the component now, and not after an edit. So
            // look at the layer with another text and visibility as well.
            let mut other = child.clone();
            (other.text, other.visible) = (None, !child.visible);
            for node in [child, &other] {
                let (all, component) = (all.look(node, path), component.look(node, path));
                if all.text != component.text {
                    own.text = eff.text.map(str::to_string);
                }
                if all.visible != component.visible {
                    own.visible = Some(eff.visible);
                }
            }
        }
        if swapped_to.is_some() || sized.contains(path) {
            own.size = Some([set.and_then(|o| o.width), set.and_then(|o| o.height)]);
        }
        if own.text.is_some() || own.visible.is_some() || own.size.is_some() {
            self.own.insert(path.to_vec(), own);
        }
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

    /// `all` has every override. With `component`, which lacks those of the copy itself, the layers
    /// are the component's, except for the components that the copy swapped in.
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
            node.visible = drawn.visible;
            node.width = drawn.width;
            node.height = drawn.height;
            node.transform = drawn.transform;
            node.text = drawn.text.map(str::to_string);
            node.derived_glyphs = drawn.derived_glyphs.to_vec();
            node.fill_geometry = drawn.fill_geometry.to_vec();
            node.stroke_geometry = drawn.stroke_geometry.to_vec();
            node.overridden_symbol_id = eff.overridden_symbol_id;

            let layer = &mut self.layers[guid.local_id as usize];
            layer.size = [drawn.width, drawn.height];
            layer.redrawn = design.redrawn(child);
            if child.node_type == "TEXT" {
                layer.baseline = design.baseline(child, drawn.derived_glyphs);
            }
            if let (Some(component), Some(own)) = (component, &own) {
                let shown = |e: &EffectiveProps<'_>| e.overridden_symbol_id.or(child.symbol_id);
                let swapped_to = shown(&eff).filter(|s| child.node_type == "INSTANCE" && shown(own) != Some(*s));
                if let Some(sym) = swapped_to.and_then(|s| design.node(&s)) {
                    (node.width, node.height) = (sym.width, sym.height);
                }
                self.note_own(child, &path, &eff, [all, component], swapped_to);
            }

            if node.node_type == "INSTANCE" {
                let sym = design.main_component(&node);
                let nested = all.enter(design, child, sym, path.len(), eff.component_prop_assignments.as_ref());
                let inside = component.zip(own.as_ref()).map(|(c, own)| {
                    c.enter(design, child, sym, path.len(), own.component_prop_assignments.as_ref())
                });
                // An instance that cannot be expanded keeps its stored content.
                let inst = DesignNode { auto_layout: design.layout(child.guid, &node), ..node.clone() };
                if let Some(frame) = self.frame(inst, &path, &nested, inside.as_ref()) {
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
    design: Design<'_>,
    base: &DesignNode,
    size: [f32; 2],
    hug: [bool; 2],
    measurer: &mut dyn TextMeasurer,
) -> Option<Fit> {
    let mut expansion = Expansion::new(design);
    let root_guid = expansion.root(layout_part(base), &Scope::copy(design, base), None)?;
    as_root(&mut expansion.layers[0].node, |_, axis| hug[axis]);

    let tree = LayoutTree::new(root_guid, |g| expansion.get(g))
        .with_known_baselines(|n| expansion.layers.get(n.guid.local_id as usize)?.baseline);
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
