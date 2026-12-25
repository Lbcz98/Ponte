//! Sizes and positions inside resized instances.
//!
//! When an instance has another size than its component, Figma stores the new outlines of the
//! layers inside, but often leaves out sizes and positions that follow from the layers'
//! constraints or from the scale tool. They are worked out here once, when a design is opened,
//! and added to what the file has.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ponte_core::{
    ComponentPropVal, DesignNode, GeometryRef, Guid, LayoutConstraint, Matrix2D, SymbolOverride,
};

use crate::instance::{
    apply_override_chain_with_props, child_override_id, layer_component_props, ComponentPropMap,
    InstanceOverrideMap, OverrideChain, MAX_INSTANCE_DEPTH,
};
use crate::scene::FigDocument;

/// Layers looked at in one instance, and in a whole design.
const MAX_LAYERS: usize = 20_000;
const MAX_TOTAL_LAYERS: usize = 5_000_000;
/// Sizes and positions that a whole design can keep for the layers in its copies, at about 300
/// bytes each. A small file of many large resized copies took over a gigabyte.
const MAX_TOTAL_FITTED: usize = 1_000_000;
/// Nesting of layers between two instances.
const MAX_DEPTH: usize = 64;
const EPSILON: f32 = 0.01;

type Size = [f32; 2];

struct Fitted {
    path: Vec<Guid>,
    size: Size,
    transform: Matrix2D,
}

/// Adds the missing sizes and positions to every instance.
pub(crate) fn fit_instances(doc: &mut FigDocument) {
    let instances: Vec<Guid> =
        doc.nodes.iter().filter(|n| n.node_type == "INSTANCE").map(|n| n.guid).collect();
    let mut pass = pass(doc);
    for guid in instances {
        pass.fit(guid, 0);
    }
    let done = pass.done;
    for (guid, node) in done {
        if let (Some(node), Some(&i)) = (node, doc.guid_to_idx.get(&guid)) {
            doc.nodes[i] = node;
        }
    }
}

fn pass(doc: &FigDocument) -> Pass<'_> {
    Pass {
        doc,
        done: HashMap::new(),
        searched: HashMap::new(),
        components: RefCell::default(),
        room: Cell::new(2 * doc.nodes.len()),
        overrides: RefCell::default(),
        total: 0,
        kept: 0,
    }
}

struct Pass<'d> {
    doc: &'d FigDocument,
    /// Instances that were looked at, with their new version if anything was missing.
    done: HashMap<Guid, Option<DesignNode>>,
    /// Layers whose instances inside are all in `done`, with how many layers they have.
    searched: HashMap<Guid, usize>,
    /// Kept for all copies of a component.
    components: RefCell<HashMap<Guid, Rc<Component>>>,
    /// How many more layers `components` can hold. A layer is in one component, unless a file
    /// has components inside each other, which would take far more memory than the file.
    room: Cell<usize>,
    /// What the instances inside components store, kept for all copies of those.
    overrides: RefCell<HashMap<Guid, Rc<InstanceOverrideMap>>>,
    total: usize,
    /// How many sizes and positions are kept.
    kept: usize,
}

/// Where the layers of a component are, without those of the instances inside.
#[derive(Default)]
struct Component {
    /// Layers by the id that paths have for them.
    named: HashMap<Guid, Vec<Guid>>,
    places: HashMap<Guid, Place>,
}

#[derive(Default)]
struct Place {
    /// The parent and the position in there, except for the component itself.
    parent: Option<(Guid, usize)>,
    /// How many layers with children there are, from this one down.
    groups: usize,
    /// The same for the layers before it in its parent.
    before: usize,
}

/// The ways to the layers of a component that an instance names. Only these can be different in
/// a copy that was not resized, so a copy with few changes takes little time.
struct Ways {
    component: Rc<Component>,
    /// Positions of the children to look at, by parent.
    children: HashMap<Guid, Vec<usize>>,
}

impl Ways {
    fn new(component: Rc<Component>, names: &[Guid]) -> Self {
        let mut children: HashMap<Guid, Vec<usize>> = HashMap::new();
        let mut seen = HashSet::new();
        for layer in names.iter().filter_map(|n| component.named.get(n)).flatten() {
            let mut layer = *layer;
            while seen.insert(layer) && let Some((parent, position)) = component.places[&layer].parent {
                children.entry(parent).or_default().push(position);
                layer = parent;
            }
        }
        children.values_mut().for_each(|c| c.sort_unstable());
        Self { component, children }
    }

    fn children(&self, parent: &DesignNode) -> &[usize] {
        self.children.get(&parent.guid).map_or(&[], Vec::as_slice)
    }

    /// How many layers with children there are before `layer` in its parent, and up to its end.
    fn groups(&self, layer: &DesignNode) -> (usize, usize) {
        let place = &self.component.places[&layer.guid];
        (place.before, place.before + place.groups)
    }
}

/// One instance and the way to the layers inside it.
struct Visit<'a> {
    /// What only this instance stores.
    derived: HashMap<&'a [Guid], &'a SymbolOverride>,
    /// Every path in its overrides and the ways to them, with the ids that follow on each.
    named: HashMap<&'a [Guid], Vec<Guid>>,
    /// How many were looked at. Those left out because nothing changes them count as well, so
    /// that the limits do not depend on them.
    layers: usize,
    found: Vec<Fitted>,
}

/// The layer around the ones that are looked at.
#[derive(Clone, Copy)]
struct Parent<'a> {
    node: &'a DesignNode,
    /// Its size without the instance's own changes, and with them.
    before: Size,
    after: Size,
    /// How much the scale tool changed everything inside, after the resize.
    scale: f32,
    /// The component around it, with the ways in there once they are needed. None in a component
    /// that was swapped, where every layer can be different.
    component: Option<(&'a DesignNode, &'a OnceCell<Option<Ways>>)>,
}

impl Parent<'_> {
    fn unchanged(&self) -> bool {
        same(self.before, self.after) && self.scale == 1.0
    }
}

impl Pass<'_> {
    fn node(&self, guid: &Guid) -> Option<&DesignNode> {
        match self.done.get(guid) {
            Some(Some(node)) => Some(node),
            _ => self.doc.get_node(guid),
        }
    }

    fn fit(&mut self, guid: Guid, depth: usize) {
        let doc = self.doc;
        if depth > MAX_INSTANCE_DEPTH || self.done.contains_key(&guid) {
            return;
        }
        // Also ends cycles.
        self.done.insert(guid, None);
        let Some(inst) = doc.get_node(&guid) else {
            return;
        };
        // The instances inside come first, because this one builds on them.
        let own = inst.overridden_symbol_id.or(inst.symbol_id);
        let mut next: Vec<Guid> = own.into_iter().collect();
        next.extend(inst.symbol_overrides.iter().filter_map(|o| o.overridden_symbol_id));
        let defaults = own.and_then(|s| doc.get_node(&s)).map(|s| &s.component_prop_defs);
        let assigned = inst.symbol_overrides.iter().flat_map(|o| &o.component_prop_assignments);
        let props = assigned.chain(&inst.component_prop_assignments).chain(defaults.into_iter().flatten());
        next.extend(props.filter_map(|p| match p.value {
            ComponentPropVal::Guid(g) => Some(g),
            _ => None,
        }));
        let mut seen: HashSet<Guid> = HashSet::new();
        let mut layers = 0;
        while let Some(g) = next.pop() {
            if seen.insert(g) {
                layers = self.fit_inside(g, depth, layers);
            }
        }

        let found = self.missing(inst);
        if !found.is_empty() {
            let mut inst = inst.clone();
            store(&mut inst, &found);
            self.overrides.get_mut().remove(&guid);
            self.done.insert(guid, Some(inst));
        }
    }

    /// Fits the instances from the layer `root` down, unless that was done for another copy.
    /// Takes and returns how many layers one instance has looked at.
    fn fit_inside(&mut self, root: Guid, depth: usize, before: usize) -> usize {
        if let Some(layers) = self.searched.get(&root) {
            return before + layers;
        }
        let mut layers = before;
        let mut next = vec![root];
        while layers <= MAX_LAYERS && let Some(g) = next.pop() {
            layers += 1;
            if let Some(n) = self.doc.get_node(&g) {
                if n.node_type == "INSTANCE" {
                    self.fit(g, depth + 1);
                }
                next.extend(&n.children);
            }
        }
        // Instances that are nested too deep are not done yet, nor what is past the limit. Starting
        // from none, no other instance gets further than this one.
        if depth < MAX_INSTANCE_DEPTH && (before == 0 || layers <= MAX_LAYERS) {
            self.searched.insert(root, layers - before);
        }
        layers
    }

    /// Where the layers of a component are, if there is room for them.
    fn component(&self, sym: &DesignNode) -> Option<Rc<Component>> {
        if let Some(known) = self.components.borrow().get(&sym.guid) {
            return Some(known.clone());
        }
        let mut component = Component::default();
        component.places.insert(sym.guid, Place { groups: 1, ..Place::default() });
        let mut groups = vec![sym];
        let mut i = 0;
        while let Some(&group) = groups.get(i) {
            i += 1;
            for (position, child) in group.children.iter().enumerate() {
                let Some(child) = self.doc.get_node(child) else {
                    continue;
                };
                self.room.set(self.room.get().checked_sub(1)?);
                let is_group = child.node_type != "INSTANCE" && !child.children.is_empty();
                let parent = Some((group.guid, position));
                let place = Place { parent, groups: usize::from(is_group), before: 0 };
                component.places.insert(child.guid, place);
                component.named.entry(child_override_id(child)).or_default().push(child.guid);
                if is_group {
                    groups.push(child);
                }
            }
        }
        // Every group comes after its parent.
        for group in groups.iter().rev() {
            let place = &component.places[&group.guid];
            let inside = place.groups;
            if let Some(parent) = place.parent.and_then(|(p, _)| component.places.get_mut(&p)) {
                parent.groups += inside;
            }
        }
        for group in &groups {
            let mut before = 0;
            for child in &group.children {
                if let Some(place) = component.places.get_mut(child) {
                    place.before = before;
                    before += place.groups;
                }
            }
        }
        let component = Rc::new(component);
        self.components.borrow_mut().insert(sym.guid, component.clone());
        Some(component)
    }

    fn overrides(&self, inst: &DesignNode) -> Rc<InstanceOverrideMap> {
        let mut known = self.overrides.borrow_mut();
        known.entry(inst.guid).or_insert_with(|| Rc::new(InstanceOverrideMap::from_instance(inst))).clone()
    }

    fn missing(&mut self, inst: &DesignNode) -> Vec<Fitted> {
        let Some(sym) = inst.overridden_symbol_id.or(inst.symbol_id).and_then(|s| self.doc.get_node(&s)) else {
            return Vec::new();
        };
        if self.total > MAX_TOTAL_LAYERS {
            return Vec::new();
        }
        let mut derived = HashMap::new();
        for o in &inst.derived_symbol_data {
            derived.insert(o.guid_path.as_slice(), o);
        }
        let all = inst.derived_symbol_data.iter().chain(&inst.symbol_overrides);
        let mut named: HashMap<&[Guid], Vec<Guid>> = HashMap::new();
        for path in all.map(|o| o.guid_path.as_slice()) {
            for n in 1..=path.len() {
                if let Entry::Vacant(new) = named.entry(&path[..n]) {
                    new.insert(Vec::new());
                    named.entry(&path[..n - 1]).or_default().push(path[n - 1]);
                }
            }
        }
        let mut visit = Visit { derived, named, layers: 0, found: Vec::new() };
        let before = OverrideChain::root(InstanceOverrideMap::default());
        let after = OverrideChain::root(InstanceOverrideMap::from_instance(inst));
        let set = sym.parent.and_then(|p| self.doc.get_node(&p)).filter(|p| p.is_state_group);
        let props = layer_component_props(&ComponentPropMap::new(), inst, Some(sym), set, &[]);
        let ways = OnceCell::new();
        let component = Some((sym, &ways));
        let parent = Parent { node: sym, before: size(sym), after: size(inst), scale: scale(inst), component };
        self.layers(&mut visit, parent, &[], [&before, &after], &props, 0);
        self.total += visit.layers.min(MAX_LAYERS + 1);
        if visit.found.len() > MAX_TOTAL_FITTED - self.kept {
            return Vec::new();
        }
        self.kept += visit.found.len();
        visit.found
    }

    /// `chains` are the overrides without those of the instance itself, and with them.
    fn layers(
        &self,
        visit: &mut Visit<'_>,
        parent: Parent<'_>,
        parent_path: &[Guid],
        chains: [&OverrideChain<'_>; 2],
        props: &ComponentPropMap,
        depth: usize,
    ) {
        let doc = self.doc;
        let none = ComponentPropMap::new();
        let all = &parent.node.children;
        let ways = parent.component.filter(|_| parent.unchanged()).and_then(|(component, ways)| {
            let names = visit.named.get(parent_path).map_or(&[][..], Vec::as_slice);
            ways.get_or_init(|| Some(Ways::new(self.component(component)?, names))).as_ref()
        });
        let some = ways.map(|w| w.children(parent.node));
        let children = (0..some.map_or(all.len(), <[usize]>::len)).map(|i| all[some.map_or(i, |s| s[i])]);
        let mut counted = 0;
        for child in children.filter_map(|c| self.node(&c)) {
            if let Some((before, end)) = ways.map(|w| w.groups(child)) {
                visit.layers += before - counted;
                counted = end;
            }
            let mut path = parent_path.to_vec();
            path.push(child_override_id(child));
            let is_instance = child.node_type == "INSTANCE";
            let is_leaf = is_instance || child.children.is_empty();
            if is_leaf && parent.unchanged() && !visit.named.contains_key(path.as_slice()) {
                continue;
            }
            visit.layers += 1;
            if visit.layers > MAX_LAYERS || self.total > MAX_TOTAL_LAYERS || depth > MAX_DEPTH {
                return;
            }
            let old = apply_override_chain_with_props(child, &path, chains[0], &none);
            let new = apply_override_chain_with_props(child, &path, chains[1], props);
            let stored = visit.derived.get(path.as_slice()).copied();
            let before = [old.width, old.height];
            let now = ([new.width, new.height], new.transform);
            let (size, transform) = self.place(child, parent, (before, old.transform), now, stored);
            if !same(size, now.0) || !same_place(transform, now.1) {
                visit.found.push(Fitted { path: path.clone(), size, transform });
            }

            if !is_instance {
                let parent = Parent { node: child, before, after: size, ..parent };
                self.layers(visit, parent, parent_path, chains, props, depth + 1);
                continue;
            }
            let shown = new.overridden_symbol_id.or(child.symbol_id).and_then(|s| doc.get_node(&s));
            let Some(sym) = shown else {
                continue;
            };
            let set = sym.parent.and_then(|p| doc.get_node(&p)).filter(|p| p.is_state_group);
            let assigned = new.component_prop_assignments.as_ref();
            let nested = layer_component_props(props, child, Some(sym), set, assigned);
            // What is known of a component that was swapped says nothing about the new one.
            let is_same = old.overridden_symbol_id.or(child.symbol_id) == Some(sym.guid);
            let own = self.overrides(child);
            let ways = OnceCell::new();
            let (parent, old_chain) = if is_same {
                let component = parent.component.map(|_| (sym, &ways));
                let parent = Parent { node: sym, before, after: size, component, ..parent };
                (parent, chains[0].push_known(&own, path.len()))
            } else {
                let scale = parent.scale * scale(child);
                let before = [sym.width, sym.height];
                (Parent { node: sym, before, after: size, scale, component: None }, OverrideChain::default())
            };
            let inner = [old_chain, chains[1].push_known(&own, path.len())];
            self.layers(visit, parent, &path, [&inner[0], &inner[1]], &nested, depth + 1);
        }
        // An empty layer that the instance names has none, not even itself.
        let inside = ways.map_or(0, |w| w.component.places[&parent.node.guid].groups);
        visit.layers += inside.saturating_sub(1 + counted);
    }

    /// Where a layer is after its parent was resized. What the file stores comes first.
    fn place(
        &self,
        node: &DesignNode,
        parent: Parent<'_>,
        old: (Size, Matrix2D),
        new: (Size, Matrix2D),
        stored: Option<&SymbolOverride>,
    ) -> (Size, Matrix2D) {
        let stored_size = stored.and_then(|s| match (s.width, s.height) {
            (Some(w), Some(h)) => Some([w, h]),
            _ => self.outline_size(node, s.fill_geometry.as_deref()?),
        });
        // Overrides hold sizes and positions from before the scaling.
        let set_size = (!same(new.0, old.0)).then(|| new.0.map(|v| v * parent.scale));
        let set_place = (!same_place(new.1, old.1)).then(|| scaled(new.1, parent.scale));
        let (size, place) = predict(node, parent, old, stored_size.or(set_size));
        (size, stored.and_then(|s| s.transform).or(set_place).unwrap_or(place))
    }

    /// The size of a layer, from its stored outline.
    fn outline_size(&self, node: &DesignNode, outline: &[GeometryRef]) -> Option<Size> {
        let end = |outline: &[GeometryRef]| match outline {
            [only] => outline_end(self.doc.blobs.get(only.blob_index as usize)?),
            _ => None,
        };
        // Not every outline fills its layer.
        let fills_layer = match node.node_type.as_str() {
            "TEXT" => false,
            "INSTANCE" | "FRAME" | "RECTANGLE" | "ROUNDED_RECTANGLE" => true,
            _ => end(&node.fill_geometry).is_some_and(|own| same(own, size(node))),
        };
        if fills_layer { end(outline) } else { None }
    }
}

/// The size and position that follow from the layer's constraints, unless its size is `known`.
fn predict(
    node: &DesignNode,
    parent: Parent<'_>,
    (size, place): (Size, Matrix2D),
    known: Option<Size>,
) -> (Size, Matrix2D) {
    let scale = parent.scale;
    let known = known.map(|size| size.map(|v| v / scale));
    let (old, new) = (parent.before, parent.after.map(|v| v / scale));
    let (size, place) = if flows(node, parent.node) || same(old, new) {
        (known.unwrap_or(size), place)
    } else {
        resize(constraints(node, parent.node), (size, place), old, new, known)
    };
    (size.map(|v| v * scale), scaled(place, scale))
}

fn resize(
    constraints: [LayoutConstraint; 2],
    (size, place): (Size, Matrix2D),
    old: Size,
    new: Size,
    known: Option<Size>,
) -> (Size, Matrix2D) {
    let linear = [[place.m00, place.m01], [place.m10, place.m11]];
    // Start and length of the box around the layer on one axis, seen from its position.
    let around = |size: Size, a: usize| {
        let (x, y) = (linear[a][0] * size[0], linear[a][1] * size[1]);
        (x.min(0.0) + y.min(0.0), x.abs() + y.abs())
    };
    let is_upright = place.m01.abs() < 1e-3 && place.m10.abs() < 1e-3;
    let resized = known.unwrap_or_else(|| {
        [0, 1].map(|a| match constraints[a] {
            _ if !is_upright => size[a],
            LayoutConstraint::Stretch => (size[a] + new[a] - old[a]).max(0.0),
            LayoutConstraint::Scale if old[a] > 0.0 => size[a] * new[a] / old[a],
            _ => size[a],
        })
    });
    let moved = [0, 1].map(|a| {
        let ((start, length), (new_start, new_length)) = (around(size, a), around(resized, a));
        let corner = [place.m02, place.m12][a] + start;
        let room = new[a] - old[a] + length - new_length;
        let corner = match constraints[a] {
            LayoutConstraint::Center => corner + room * 0.5,
            LayoutConstraint::Max => corner + room,
            LayoutConstraint::Scale if old[a] > 0.0 => corner * new[a] / old[a],
            _ => corner,
        };
        corner - new_start
    });
    (resized, Matrix2D { m02: moved[0], m12: moved[1], ..place })
}

fn constraints(node: &DesignNode, parent: &DesignNode) -> [LayoutConstraint; 2] {
    if is_group(parent) {
        return [LayoutConstraint::Scale; 2];
    }
    [node.layout_child.horizontal, node.layout_child.vertical]
}

/// The scale tool's factor on an instance.
fn scale(node: &DesignNode) -> f32 {
    node.instance_scale.filter(|s| s.is_finite() && *s > 0.0).unwrap_or(1.0)
}

fn scaled(place: Matrix2D, scale: f32) -> Matrix2D {
    Matrix2D { m02: place.m02 * scale, m12: place.m12 * scale, ..place }
}

fn is_group(node: &DesignNode) -> bool {
    node.auto_layout.is_none() && (node.node_type == "GROUP" || node.resize_to_fit)
}

/// Whether the parent's auto layout places the layer.
fn flows(node: &DesignNode, parent: &DesignNode) -> bool {
    parent.auto_layout.is_some() && !node.layout_child.absolute
}

fn size(node: &DesignNode) -> Size {
    [node.width, node.height]
}

fn same(a: Size, b: Size) -> bool {
    (0..2).all(|i| (a[i] - b[i]).abs() <= EPSILON)
}

fn same_place(a: Matrix2D, b: Matrix2D) -> bool {
    same([a.m02, a.m12], [b.m02, b.m12])
        && same([a.m00, a.m01], [b.m00, b.m01])
        && same([a.m10, a.m11], [b.m10, b.m11])
}

/// The far corner of an outline.
fn outline_end(blob: &[u8]) -> Option<Size> {
    let mut end = [0.0f32; 2];
    let mut rest = blob;
    while let Some((&op, tail)) = rest.split_first() {
        let points = match op {
            0 => 0,
            1 | 2 => 1,
            3 => 2,
            4 => 3,
            _ => return None,
        };
        let (coordinates, tail) = tail.split_at_checked(points * 8)?;
        for (i, bytes) in coordinates.as_chunks::<4>().0.iter().enumerate() {
            let v = f32::from_le_bytes(*bytes);
            if !v.is_finite() {
                return None;
            }
            end[i % 2] = end[i % 2].max(v);
        }
        rest = tail;
    }
    (end[0] > 0.0 && end[1] > 0.0).then_some(end)
}

/// Explicit overrides win over derived ones, so both get the values.
fn store(inst: &mut DesignNode, found: &[Fitted]) {
    let set = |o: &mut SymbolOverride, fitted: &Fitted| {
        (o.width, o.height) = (Some(fitted.size[0]), Some(fitted.size[1]));
        o.transform = Some(fitted.transform);
    };
    let by_path: HashMap<&[Guid], &Fitted> = found.iter().map(|f| (f.path.as_slice(), f)).collect();
    // The last of several entries for a layer counts.
    let mut stored: HashSet<&[Guid]> = HashSet::new();
    for o in inst.derived_symbol_data.iter_mut().rev() {
        if let Some(fitted) = by_path.get(o.guid_path.as_slice()).filter(|f| stored.insert(&f.path)) {
            set(o, fitted);
        }
    }
    for path in found.iter().map(|f| f.path.as_slice()).filter(|p| stored.insert(p)) {
        let mut o = SymbolOverride { guid_path: path.to_vec(), ..SymbolOverride::default() };
        set(&mut o, by_path[path]);
        inst.derived_symbol_data.push(o);
    }
    for o in &mut inst.symbol_overrides {
        if (o.width.is_some() || o.height.is_some() || o.transform.is_some())
            && let Some(fitted) = by_path.get(o.guid_path.as_slice())
        {
            set(o, fitted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::{FigMeta, MediaStats};
    use crate::scene::LoadTimings;
    use crate::variables::VariableTable;
    use LayoutConstraint::{Center, Max, Scale, Stretch};

    fn id(n: u32) -> Guid {
        Guid::new(1, n)
    }

    fn layer(n: u32, kind: &str, x: f32, size: f32, rule: LayoutConstraint) -> DesignNode {
        let mut node = DesignNode::empty(id(n), kind);
        (node.width, node.height) = (size, size);
        (node.transform.m02, node.transform.m12) = (x, x);
        (node.layout_child.horizontal, node.layout_child.vertical) = (rule, rule);
        node
    }

    fn component(n: u32, size: f32, children: &[u32]) -> DesignNode {
        let mut node = layer(n, "SYMBOL", 0.0, size, Center);
        node.children = children.iter().map(|c| id(*c)).collect();
        node
    }

    fn instance(n: u32, of: u32, x: f32, size: f32, rule: LayoutConstraint) -> DesignNode {
        let mut node = layer(n, "INSTANCE", x, size, rule);
        node.symbol_id = Some(id(of));
        node
    }

    /// The outline of a square.
    fn square(size: f32) -> Vec<u8> {
        let mut blob = Vec::new();
        for (op, x, y) in [(1u8, 0.0, 0.0), (2, size, 0.0), (2, size, size), (2, 0.0, size)] {
            blob.push(op);
            blob.extend([x, y].iter().flat_map(|v: &f32| v.to_le_bytes()));
        }
        blob.push(0);
        blob
    }

    fn outline(path: &[u32], blob_index: u32) -> SymbolOverride {
        SymbolOverride {
            guid_path: path.iter().map(|p| id(*p)).collect(),
            fill_geometry: Some(vec![GeometryRef { blob_index, winding_nonzero: true }]),
            ..SymbolOverride::default()
        }
    }

    fn fitted(nodes: Vec<DesignNode>, blobs: Vec<Vec<u8>>) -> FigDocument {
        let mut doc = FigDocument {
            path: "t.fig".into(),
            meta: FigMeta { file_name: None, exported_at: None },
            version: 110,
            origin_file_key: None,
            guid_to_idx: nodes.iter().enumerate().map(|(i, n)| (n.guid, i)).collect(),
            nodes,
            blobs,
            pages: Vec::new(),
            internal_canvas: None,
            variables: VariableTable::default(),
            media_stats: MediaStats::default(),
            bytes_consumed: 0,
            total_msg_bytes: 0,
            load_timings: LoadTimings::default(),
            styles_count: 0,
            state_groups_count: 0,
            symbols_count: 0,
            instances_count: 0,
            instances_resolved_locally: 0,
            instances_via_internal_canvas: 0,
        };
        fit_instances(&mut doc);
        doc
    }

    /// Position and size of the layer at `path` in the instance `n`, if they were set.
    fn at(doc: &FigDocument, n: u32, path: &[u32]) -> Option<(f32, f32)> {
        let path: Vec<Guid> = path.iter().map(|p| id(*p)).collect();
        let map = InstanceOverrideMap::from_instance(doc.get_node(&id(n)).unwrap());
        let o = map.get(&path)?;
        Some((o.transform?.m02, o.width?))
    }

    #[test]
    fn layers_follow_their_constraints_in_a_resized_instance() {
        let doc = fitted(
            vec![
                component(1, 100.0, &[2, 3, 4, 5, 6]),
                layer(2, "ELLIPSE", 10.0, 80.0, Scale),
                layer(3, "ELLIPSE", 40.0, 20.0, Center),
                layer(4, "ELLIPSE", 70.0, 20.0, Max),
                layer(5, "ELLIPSE", 10.0, 80.0, Stretch),
                layer(6, "ELLIPSE", 10.0, 20.0, LayoutConstraint::Min),
                instance(10, 1, 0.0, 50.0, Center),
                instance(11, 1, 0.0, 100.0, Center),
            ],
            Vec::new(),
        );
        assert_eq!(at(&doc, 10, &[2]), Some((5.0, 40.0)));
        assert_eq!(at(&doc, 10, &[3]), Some((15.0, 20.0)));
        assert_eq!(at(&doc, 10, &[4]), Some((20.0, 20.0)));
        assert_eq!(at(&doc, 10, &[5]), Some((10.0, 30.0)));
        assert_eq!(at(&doc, 10, &[6]), None, "stays as it is");
        assert!(doc.get_node(&id(11)).unwrap().derived_symbol_data.is_empty());
    }

    #[test]
    fn a_mirrored_layer_stays_in_place() {
        let mut mirrored = layer(2, "ELLIPSE", 0.0, 100.0, Scale);
        (mirrored.transform.m11, mirrored.transform.m12) = (-1.0, 100.0);
        let doc =
            fitted(vec![component(1, 100.0, &[2]), mirrored, instance(10, 1, 0.0, 50.0, Center)], vec![]);
        let o = &doc.get_node(&id(10)).unwrap().derived_symbol_data[0];
        assert_eq!((o.transform.unwrap().m12, o.height), (50.0, Some(50.0)));
    }

    #[test]
    fn what_the_file_stores_wins_and_reaches_nested_instances() {
        // A button (1) holds a round base (5), which holds a ring.
        let mut button = instance(10, 1, 0.0, 88.0, Center);
        button.derived_symbol_data = vec![outline(&[2], 0), outline(&[2, 6], 0)];
        // An override from before the resize does not win from the new outline.
        button.symbol_overrides = vec![SymbolOverride {
            guid_path: vec![id(2)],
            width: Some(200.0),
            height: Some(200.0),
            ..SymbolOverride::default()
        }];
        let doc = fitted(
            vec![
                component(1, 128.0, &[2]),
                instance(2, 5, 12.0, 104.0, Center),
                component(5, 104.0, &[6]),
                layer(6, "ELLIPSE", 0.0, 104.0, Scale),
                button,
            ],
            vec![square(70.0)],
        );
        assert_eq!(at(&doc, 10, &[2]), Some((9.0, 70.0)));
        assert_eq!(at(&doc, 10, &[2, 6]), Some((0.0, 70.0)));
    }

    #[test]
    fn the_scale_tool_changes_everything_alike() {
        let mut small = instance(10, 1, 0.0, 64.0, Center);
        small.instance_scale = Some(0.5);
        // Resized to 150 first, then scaled.
        let mut both = instance(11, 1, 0.0, 75.0, Center);
        both.instance_scale = Some(0.5);
        let doc = fitted(
            vec![
                component(1, 128.0, &[2]),
                instance(2, 5, 16.0, 96.0, Center),
                component(5, 96.0, &[6]),
                layer(6, "ELLIPSE", 8.0, 80.0, Center),
                small,
                both,
            ],
            Vec::new(),
        );
        assert_eq!(at(&doc, 10, &[2]), Some((8.0, 48.0)));
        assert_eq!(at(&doc, 10, &[2, 6]), Some((4.0, 40.0)));
        assert_eq!(at(&doc, 11, &[2]), Some((13.5, 48.0)));
        assert_eq!(at(&doc, 11, &[2, 6]), Some((4.0, 40.0)));
    }

    #[test]
    fn a_swapped_component_fits_the_space_it_gets() {
        let mut swapped = instance(10, 1, 0.0, 100.0, Center);
        swapped.symbol_overrides = vec![SymbolOverride {
            guid_path: vec![id(2)],
            overridden_symbol_id: Some(id(7)),
            ..SymbolOverride::default()
        }];
        let doc = fitted(
            vec![
                component(1, 100.0, &[2]),
                instance(2, 5, 40.0, 20.0, Center),
                component(5, 20.0, &[]),
                component(7, 40.0, &[8]),
                layer(8, "ELLIPSE", 4.0, 32.0, Scale),
                swapped,
            ],
            Vec::new(),
        );
        assert_eq!(at(&doc, 10, &[2, 8]), Some((2.0, 16.0)));
    }

    #[test]
    fn the_last_of_several_entries_for_a_layer_counts() {
        let sized = |path: &[u32], size| SymbolOverride { width: Some(size), ..outline(path, 0) };
        let mut button = instance(10, 1, 0.0, 50.0, Center);
        let text = |path: &[u32]| SymbolOverride { text: Some("a".into()), fill_geometry: None, ..outline(path, 0) };
        button.derived_symbol_data =
            vec![outline(&[2, 6], 0), outline(&[2, 6], 1), text(&[2, 7]), text(&[2, 7]), outline(&[2, 6], 0)];
        button.symbol_overrides = vec![sized(&[2, 6], 200.0), text(&[2, 6]), sized(&[2, 6], 300.0)];
        let doc = fitted(
            vec![
                component(1, 100.0, &[2]),
                instance(2, 5, 0.0, 100.0, Scale),
                component(5, 100.0, &[6, 7]),
                layer(6, "RECTANGLE", 0.0, 80.0, Scale),
                layer(7, "ELLIPSE", 0.0, 20.0, Scale),
                button,
            ],
            vec![square(70.0), square(30.0)],
        );
        let button = doc.get_node(&id(10)).unwrap();
        let entries = |list: &[SymbolOverride]| -> Vec<(u32, Option<f32>)> {
            list.iter().map(|o| (o.guid_path.last().unwrap().local_id, o.width)).collect()
        };
        let derived =
            [(6, None), (6, None), (7, None), (7, Some(10.0)), (6, Some(70.0)), (2, Some(50.0))];
        assert_eq!(entries(&button.derived_symbol_data), derived);
        assert_eq!(entries(&button.symbol_overrides), [(6, Some(70.0)), (6, None), (6, Some(70.0))]);
    }

    #[test]
    fn a_swapped_component_gets_what_the_instance_inside_changes() {
        // Both components have a layer with the same key, and the one inside has another size.
        let mut inside = instance(2, 5, 0.0, 100.0, Center);
        let key = |n: u32| SymbolOverride { guid_path: vec![id(n)], ..SymbolOverride::default() };
        inside.symbol_overrides = vec![SymbolOverride { width: Some(50.0), height: Some(50.0), ..key(6) }];
        let mut frame = layer(8, "FRAME", 0.0, 100.0, Center);
        (frame.override_key, frame.children) = (Some(id(6)), vec![id(9)]);
        let mut swapped = instance(10, 1, 0.0, 100.0, Center);
        swapped.symbol_overrides = vec![SymbolOverride { overridden_symbol_id: Some(id(7)), ..key(2) }];
        let doc = fitted(
            vec![
                component(1, 100.0, &[2]),
                inside,
                component(5, 100.0, &[6]),
                layer(6, "ELLIPSE", 0.0, 100.0, Center),
                component(7, 100.0, &[8]),
                frame,
                layer(9, "ELLIPSE", 20.0, 40.0, Scale),
                swapped,
            ],
            Vec::new(),
        );
        assert_eq!(at(&doc, 10, &[2, 9]), Some((10.0, 20.0)));
    }

    #[test]
    fn layers_are_found_by_their_key() {
        // The GUIDs are only in the design. Overrides use the keys, here 20 more.
        let keyed = |mut node: DesignNode| {
            node.override_key = Some(id(node.guid.local_id + 20));
            node
        };
        let mut shrunk = instance(10, 1, 0.0, 100.0, Center);
        shrunk.symbol_overrides = vec![SymbolOverride {
            guid_path: vec![id(22), id(26)],
            width: Some(50.0),
            height: Some(50.0),
            ..SymbolOverride::default()
        }];
        let mut frame = keyed(layer(6, "FRAME", 0.0, 100.0, Center));
        frame.children = vec![id(7)];
        let doc = fitted(
            vec![
                component(1, 100.0, &[2]),
                keyed(instance(2, 5, 0.0, 100.0, Center)),
                component(5, 100.0, &[6]),
                frame,
                keyed(layer(7, "ELLIPSE", 20.0, 40.0, Scale)),
                shrunk,
                instance(11, 1, 0.0, 100.0, Center),
            ],
            Vec::new(),
        );
        assert_eq!(at(&doc, 10, &[22, 27]), Some((10.0, 20.0)));
        assert!(doc.get_node(&id(11)).unwrap().derived_symbol_data.is_empty());
    }

    #[test]
    fn deep_nesting_does_not_stop_the_copies_inside() {
        // Each component holds a smaller copy of the next, down to one layer.
        // The first instance gets to component 25, but no further. The second one starts there.
        let mut nodes =
            vec![instance(10, 100, 0.0, 50.0, Center), instance(11, 2500, 0.0, 50.0, Center)];
        for n in 1..=40 {
            nodes.push(component(100 * n, 100.0, &[100 * n + 1]));
            nodes.push(instance(100 * n + 1, 100 * (n + 1), 0.0, 50.0, Scale));
        }
        nodes.extend([component(4100, 100.0, &[4101]), layer(4101, "ELLIPSE", 0.0, 100.0, Scale)]);
        let doc = fitted(nodes, Vec::new());
        let entries = |n: u32| doc.get_node(&id(n)).unwrap().derived_symbol_data.len();
        assert_eq!([10, 11, 1201, 1301, 2401, 2501, 4001].map(entries), [12, 12, 12, 28, 17, 12, 1]);
    }

    #[test]
    fn components_inside_each_other_take_no_more_memory_than_the_design() {
        // A chain of 500 components, with a copy of each. The last layer changes its size.
        let mut nodes: Vec<DesignNode> = (1..=500).map(|n| component(n, 100.0, &[n + 1])).collect();
        nodes.push(component(501, 100.0, &[502]));
        nodes.push(layer(502, "ELLIPSE", 0.0, 100.0, Scale));
        nodes.extend((1..=500).map(|n| {
            let mut copy = instance(1000 + n, n, 0.0, 100.0, Center);
            let mut change = SymbolOverride { guid_path: vec![id(501)], ..SymbolOverride::default() };
            (change.width, change.height) = (Some(50.0), Some(50.0));
            copy.symbol_overrides = vec![change];
            copy
        }));
        let doc = fitted(nodes, Vec::new());
        // A layer more than 64 levels down is not reached.
        let has_size = |n: u32| at(&doc, 1000 + n, &[502]) == Some((0.0, 50.0));
        assert_eq!((1..=500).filter(|n| has_size(*n)).collect::<Vec<_>>(), (437..=500).collect::<Vec<_>>());
        let pass = pass(&doc);
        for node in &doc.nodes {
            pass.component(node);
        }
        let held: usize = pass.components.borrow().values().map(|c| c.places.len()).sum();
        assert!(held <= 3 * doc.nodes.len(), "{held} layers");
    }

    #[test]
    fn components_that_contain_themselves_end() {
        let doc = fitted(
            vec![component(1, 100.0, &[2]), instance(2, 1, 0.0, 50.0, Scale), instance(10, 1, 0.0, 20.0, Scale)],
            Vec::new(),
        );
        assert!(at(&doc, 10, &[2]).is_some());
    }
}
