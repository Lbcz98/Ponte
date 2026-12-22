//! Reflow of instance contents.
//!
//! An instance has no children of its own: they belong to its main component, adjusted by
//! overrides. To reflow them, the instance is expanded into ordinary layers, solved like any
//! other subtree, and the differences are written back as overrides.

use std::collections::HashMap;

use ponte_core::{
    AutoLayout, DesignNode, GeometryRef, GlyphRun, Guid, Matrix2D, SymbolOverride,
};
use ponte_fig::{
    apply_override_chain_with_props, child_override_id, layer_component_props, ComponentPropMap,
    FigDocument, InstanceOverrideMap, OverrideChain, MAX_INSTANCE_DEPTH,
};
use ponte_layout::{reflow, LayoutEdit, LayoutTree, TextMeasurer, EPSILON};

use crate::derive::{self, Outline};

/// Larger expansions are left as Figma stored them.
const MAX_EXPANDED_NODES: usize = 20_000;
/// Bounds the recursion, which a component whose layers contain themselves would never end.
const MAX_EXPANDED_DEPTH: usize = 128;

/// The component an instance shows, taking a swap on the instance itself into account.
pub(crate) fn main_component<'a>(fig: &'a FigDocument, inst: &DesignNode) -> Option<&'a DesignNode> {
    fig.get_node(&inst.overridden_symbol_id.or(inst.symbol_id)?)
}

/// Auto-layout settings of a layer. An instance without its own uses its component's.
pub(crate) fn layout_of<'a>(fig: &'a FigDocument, node: &'a DesignNode) -> Option<&'a AutoLayout> {
    match node.auto_layout {
        Some(ref al) => Some(al),
        None if node.node_type == "INSTANCE" => main_component(fig, node)?.auto_layout.as_ref(),
        None => None,
    }
}

/// Original versions of the edited component layers, by the ID that overrides use for them.
pub(crate) type EditedLayers<'a> = HashMap<Guid, &'a DesignNode>;

/// `inst` as Figma would have stored it after the component edits in `edited`.
///
/// Figma stores derived geometry and glyphs in every instance, also where they equal the
/// component's. Those copies are dropped so that the edited component shows through; values that
/// belong to this instance alone stay.
pub(crate) fn follow_component(
    fig: &FigDocument,
    inst: &DesignNode,
    original_symbol: Option<&DesignNode>,
    edited: &EditedLayers<'_>,
) -> DesignNode {
    let mut inst = inst.clone();
    if let Some(original) = original_symbol
        && derive::same_size(&inst, original)
        && let Some(sym) = fig.get_node(&original.guid)
    {
        inst.width = sym.width;
        inst.height = sym.height;
    }

    let near = |a: f32, b: f32| (a - b).abs() <= EPSILON;
    let same_blob = |a: u32, b: u32| {
        a == b || fig.blobs.get(a as usize).is_some_and(|x| Some(x) == fig.blobs.get(b as usize))
    };
    let same_outline = |a: &[GeometryRef], b: &[GeometryRef]| {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_blob(a.blob_index, b.blob_index))
    };
    for o in &mut inst.derived_symbol_data {
        let Some(old) = o.guid_path.last().and_then(|id| edited.get(id)) else {
            continue;
        };
        let Some(new) = fig.get_node(&old.guid) else {
            continue;
        };
        // A copy is stale when the component changed and the copy still shows the old value.
        let stale = |copy: f32, old: f32, new: f32| near(copy, old) && !near(old, new);
        o.width = o.width.filter(|w| !stale(*w, old.width, new.width));
        o.height = o.height.filter(|h| !stale(*h, old.height, new.height));
        let moved = !near(old.transform.m02, new.transform.m02)
            || !near(old.transform.m12, new.transform.m12);
        o.transform = o.transform.filter(|t| {
            !moved || !near(t.m02, old.transform.m02) || !near(t.m12, old.transform.m12)
        });
        if new.derived_glyphs != old.derived_glyphs {
            o.derived_glyphs = o.derived_glyphs.take().filter(|glyphs| {
                glyphs.len() != old.derived_glyphs.len()
                    || !glyphs.iter().zip(&old.derived_glyphs).all(|(a, b)| {
                        near(a.x, b.x)
                            && near(a.y, b.y)
                            && near(a.font_size, b.font_size)
                            && same_blob(a.blob_index, b.blob_index)
                    })
            });
        }
        if new.fill_geometry != old.fill_geometry {
            o.fill_geometry = o
                .fill_geometry
                .take()
                .filter(|g| !same_outline(g, &old.fill_geometry));
        }
        if new.stroke_geometry != old.stroke_geometry {
            o.stroke_geometry = o
                .stroke_geometry
                .take()
                .filter(|g| !same_outline(g, &old.stroke_geometry));
        }
    }
    inst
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

struct Expansion<'a> {
    fig: &'a FigDocument,
    nodes: HashMap<Guid, DesignNode>,
    paths: HashMap<Guid, Vec<Guid>>,
    symbols: Vec<Guid>,
    depth: usize,
}

impl Expansion<'_> {
    fn next_guid(&self) -> Guid {
        Guid::new(u32::MAX, self.nodes.len() as u32)
    }

    /// Turn `inst` into a frame that holds its component's children. `None` when it is too large,
    /// recursive, or its component is missing.
    fn frame(
        &mut self,
        mut inst: DesignNode,
        path: &[Guid],
        chain: &OverrideChain<'_>,
        props: &ComponentPropMap,
    ) -> Option<DesignNode> {
        let fig = self.fig;
        let sym = main_component(fig, &inst)?;
        if self.symbols.contains(&sym.guid) || self.symbols.len() >= MAX_INSTANCE_DEPTH {
            return None;
        }
        self.symbols.push(sym.guid);
        if inst.auto_layout.is_none() {
            inst.auto_layout = sym.auto_layout.clone();
        }
        let children = self.children(&sym.children, inst.guid, path, chain, props);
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
        chain: &OverrideChain<'_>,
        props: &ComponentPropMap,
    ) -> Option<Vec<Guid>> {
        if self.depth >= MAX_EXPANDED_DEPTH {
            return None;
        }
        self.depth += 1;
        let out = self.layers(children, parent, parent_path, chain, props);
        self.depth -= 1;
        out
    }

    fn layers(
        &mut self,
        children: &[Guid],
        parent: Guid,
        parent_path: &[Guid],
        chain: &OverrideChain<'_>,
        props: &ComponentPropMap,
    ) -> Option<Vec<Guid>> {
        let fig = self.fig;
        let mut out = Vec::with_capacity(children.len());
        for child in children.iter().filter_map(|c| fig.get_node(c)) {
            if self.nodes.len() >= MAX_EXPANDED_NODES {
                return None;
            }
            let mut path = parent_path.to_vec();
            path.push(child_override_id(child));
            let eff = apply_override_chain_with_props(child, &path, chain, props);
            let mut node = child.clone();
            node.guid = self.next_guid();
            node.parent = Some(parent);
            node.visible = eff.visible;
            node.width = eff.width;
            node.height = eff.height;
            node.transform = eff.transform;
            node.text = eff.text.map(str::to_string);
            node.derived_glyphs = eff.derived_glyphs.to_vec();
            node.fill_geometry = eff.fill_geometry.to_vec();
            node.stroke_geometry = eff.stroke_geometry.to_vec();
            node.overridden_symbol_id = eff.overridden_symbol_id;
            // Reserve the GUID before descending.
            let guid = node.guid;
            self.nodes.insert(guid, DesignNode::empty(guid, "NONE"));
            self.paths.insert(guid, path.clone());

            if node.node_type == "INSTANCE" {
                let sym = main_component(fig, &node);
                let set = sym
                    .and_then(|s| s.parent)
                    .and_then(|p| fig.get_node(&p))
                    .filter(|p| p.is_state_group);
                let nested = chain.push_nested(child, path.len());
                let nested_props = layer_component_props(
                    props,
                    child,
                    sym,
                    set,
                    eff.component_prop_assignments.as_ref(),
                );
                // An instance that cannot be expanded keeps its stored content.
                if let Some(frame) = self.frame(node.clone(), &path, &nested, &nested_props) {
                    node = frame;
                }
            } else {
                // Only instances add a step to override paths, so plain containers pass theirs on.
                node.children =
                    self.children(&child.children, guid, parent_path, chain, props)?;
            }
            self.nodes.insert(guid, node);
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
    let mut expansion = Expansion {
        fig,
        nodes: HashMap::new(),
        paths: HashMap::new(),
        symbols: Vec::new(),
        depth: 0,
    };
    let sym = main_component(fig, base);
    let set = sym
        .and_then(|s| s.parent)
        .and_then(|p| fig.get_node(&p))
        .filter(|p| p.is_state_group);
    let props = layer_component_props(&ComponentPropMap::new(), base, sym, set, &[]);
    let chain = OverrideChain::root(InstanceOverrideMap::from_instance(base));
    let mut root = base.clone();
    root.guid = expansion.next_guid();
    root.parent = None;
    root.transform = Matrix2D::identity();
    root.layout_child = Default::default();
    let root_guid = root.guid;
    expansion.nodes.insert(root_guid, DesignNode::empty(root_guid, "NONE"));
    let mut root = expansion.frame(root, &[], &chain, &props)?;
    if let Some(ref mut al) = root.auto_layout {
        let main = al.main_axis();
        let sizing = |follows: bool| Some(if follows { "RESIZE_TO_FIT" } else { "FIXED" }.to_string());
        al.primary_sizing = sizing(hug[main]);
        al.counter_sizing = sizing(hug[1 - main]);
    }
    expansion.nodes.insert(root_guid, root);

    let nodes = &expansion.nodes;
    let tree = LayoutTree::new(root_guid, |g| nodes.get(g));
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
        let before = nodes[&change.guid].clone();
        let mut after = before.clone();
        after.width = change.width;
        after.height = change.height;
        after.transform.m02 = change.x;
        after.transform.m12 = change.y;
        let is_text = before.node_type == "TEXT";
        fitted.layers.push(Refitted {
            path: expansion.paths[&change.guid].clone(),
            transform: after.transform,
            width: change.width,
            height: change.height,
            glyphs: is_text.then(|| derive::glyphs(&before, &after, measurer)),
            outline: derive::outline(&before, &after),
            before,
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
