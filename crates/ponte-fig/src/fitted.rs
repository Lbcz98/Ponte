//! Sizes and positions inside resized instances.
//!
//! When an instance has another size than its component, Figma stores the new outlines of the
//! layers inside, but often leaves out sizes and positions that follow from the layers'
//! constraints or from the scale tool. They are worked out here once, when a design is opened,
//! and added to what the file has.

use std::collections::{HashMap, HashSet};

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
    let mut pass = Pass { doc, done: HashMap::new(), total: 0 };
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

struct Pass<'d> {
    doc: &'d FigDocument,
    /// Instances that were looked at, with their new version if anything was missing.
    done: HashMap<Guid, Option<DesignNode>>,
    total: usize,
}

/// One instance and the way to the layers inside it.
struct Visit<'a> {
    /// What only this instance stores.
    derived: HashMap<&'a [Guid], &'a SymbolOverride>,
    /// Every path in its overrides, and the ways to them.
    named: HashSet<&'a [Guid]>,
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
        while let Some(g) = next.pop() {
            if seen.len() > MAX_LAYERS || !seen.insert(g) {
                continue;
            }
            if let Some(n) = doc.get_node(&g) {
                if n.node_type == "INSTANCE" {
                    self.fit(g, depth + 1);
                }
                next.extend(&n.children);
            }
        }

        let found = self.missing(inst);
        if !found.is_empty() {
            let mut inst = inst.clone();
            for f in found {
                store(&mut inst, f);
            }
            self.done.insert(guid, Some(inst));
        }
    }

    fn missing(&mut self, inst: &DesignNode) -> Vec<Fitted> {
        let Some(sym) = inst.overridden_symbol_id.or(inst.symbol_id).and_then(|s| self.doc.get_node(&s)) else {
            return Vec::new();
        };
        let mut derived = HashMap::new();
        for o in &inst.derived_symbol_data {
            derived.insert(o.guid_path.as_slice(), o);
        }
        let all = inst.derived_symbol_data.iter().chain(&inst.symbol_overrides);
        let named = all.flat_map(|o| (1..=o.guid_path.len()).map(|n| &o.guid_path[..n])).collect();
        let mut visit = Visit { derived, named, layers: 0, found: Vec::new() };
        let before = OverrideChain::root(InstanceOverrideMap::default());
        let after = OverrideChain::root(InstanceOverrideMap::from_instance(inst));
        let set = sym.parent.and_then(|p| self.doc.get_node(&p)).filter(|p| p.is_state_group);
        let props = layer_component_props(&ComponentPropMap::new(), inst, Some(sym), set, &[]);
        let parent = Parent { node: sym, before: size(sym), after: size(inst), scale: scale(inst) };
        self.layers(&mut visit, parent, &[], [&before, &after], &props, 0);
        self.total += visit.layers;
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
        for child in parent.node.children.iter().filter_map(|c| self.node(c)) {
            let mut path = parent_path.to_vec();
            path.push(child_override_id(child));
            let is_instance = child.node_type == "INSTANCE";
            let is_leaf = is_instance || child.children.is_empty();
            if is_leaf && parent.unchanged() && !visit.named.contains(path.as_slice()) {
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
            let (parent, old_chain) = if is_same {
                let parent = Parent { node: sym, before, after: size, ..parent };
                (parent, chains[0].push_nested(child, path.len()))
            } else {
                let scale = parent.scale * scale(child);
                let before = [sym.width, sym.height];
                (Parent { node: sym, before, after: size, scale }, OverrideChain::default())
            };
            let inner = [old_chain, chains[1].push_nested(child, path.len())];
            self.layers(visit, parent, &path, [&inner[0], &inner[1]], &nested, depth + 1);
        }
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
fn store(inst: &mut DesignNode, fitted: Fitted) {
    let set = |o: &mut SymbolOverride| {
        (o.width, o.height) = (Some(fitted.size[0]), Some(fitted.size[1]));
        o.transform = Some(fitted.transform);
    };
    match inst.derived_symbol_data.iter_mut().rev().find(|o| o.guid_path == fitted.path) {
        Some(o) => set(o),
        None => {
            let mut o = SymbolOverride { guid_path: fitted.path.clone(), ..SymbolOverride::default() };
            set(&mut o);
            inst.derived_symbol_data.push(o);
        }
    }
    let explicit = inst.symbol_overrides.iter_mut().filter(|o| o.guid_path == fitted.path);
    for o in explicit.filter(|o| o.width.is_some() || o.height.is_some() || o.transform.is_some()) {
        set(o);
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
    fn components_that_contain_themselves_end() {
        let doc = fitted(
            vec![component(1, 100.0, &[2]), instance(2, 1, 0.0, 50.0, Scale), instance(10, 1, 0.0, 20.0, Scale)],
            Vec::new(),
        );
        assert!(at(&doc, 10, &[2]).is_some());
    }
}
