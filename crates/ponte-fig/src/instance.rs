use std::borrow::Cow;
use std::collections::HashMap;

use ponte_core::{
    ComponentPropAssignment, ComponentPropField, ComponentPropVal, DesignNode, GeometryRef,
    GlyphRun, Guid, Matrix2D, Paint, SymbolOverride,
};

use crate::scene::FigDocument;

/// Maximum nested instance expansion depth to protect against cyclic symbols.
pub const MAX_INSTANCE_DEPTH: usize = 24;

/// Active component property assignments (`defID -> value`) inherited from enclosing instances.
pub type ComponentPropMap = HashMap<Guid, ComponentPropVal>;

/// Merged override lookup keyed by `guid_path` (each entry uses `override_key.unwrap_or(guid)`).
#[derive(Debug, Default, Clone)]
pub struct InstanceOverrideMap {
    map: HashMap<Vec<Guid>, SymbolOverride>,
}

impl InstanceOverrideMap {
    pub fn from_instance(inst: &DesignNode) -> Self {
        let mut out = Self::default();
        out.layer_from_node(inst, &[]);
        out
    }

    /// Merge overrides from an instance at `prefix` (derived first, then explicit symbolOverrides).
    pub fn layer_from_node(&mut self, inst: &DesignNode, prefix: &[Guid]) {
        for ov in &inst.derived_symbol_data {
            if ov.guid_path.is_empty() {
                continue;
            }
            let mut full = Vec::with_capacity(prefix.len() + ov.guid_path.len());
            full.extend_from_slice(prefix);
            full.extend_from_slice(&ov.guid_path);
            let entry = self.map.entry(full).or_default();
            merge_override(entry, ov);
        }
        for ov in &inst.symbol_overrides {
            if ov.guid_path.is_empty() {
                continue;
            }
            let mut full = Vec::with_capacity(prefix.len() + ov.guid_path.len());
            full.extend_from_slice(prefix);
            full.extend_from_slice(&ov.guid_path);
            let entry = self.map.entry(full).or_default();
            merge_override(entry, ov);
        }
    }

    pub fn get(&self, path: &[Guid]) -> Option<&SymbolOverride> {
        self.map.get(path)
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Return a new map containing overrides for `path` (re-keyed under `outer_prefix`), preserving outer overrides.
    pub fn with_nested_instance(&self, inst: &DesignNode, path_prefix: &[Guid]) -> Self {
        let mut next = self.clone();
        // Outer instance overrides take precedence over inner instance defaults!
        let mut inner = Self::default();
        inner.layer_from_node(inst, path_prefix);
        for (k, v) in inner.map {
            if let Some(outer) = next.map.get_mut(&k) {
                let mut combined = v;
                merge_override(&mut combined, outer);
                *outer = combined;
            } else {
                next.map.insert(k, v);
            }
        }
        next
    }
}

fn merge_override(dst: &mut SymbolOverride, src: &SymbolOverride) {
    if src.visible.is_some() {
        dst.visible = src.visible;
    }
    if src.opacity.is_some() {
        dst.opacity = src.opacity;
    }
    if src.width.is_some() {
        dst.width = src.width;
    }
    if src.height.is_some() {
        dst.height = src.height;
    }
    if src.transform.is_some() {
        dst.transform = src.transform;
    }
    if src.fills.is_some() {
        dst.fills = src.fills.clone();
    }
    if src.strokes.is_some() {
        dst.strokes = src.strokes.clone();
    }
    if src.text.is_some() {
        dst.text = src.text.clone();
    }
    if src.overridden_symbol_id.is_some() {
        dst.overridden_symbol_id = src.overridden_symbol_id;
    }
    if src.fill_geometry.is_some() {
        dst.fill_geometry = src.fill_geometry.clone();
    }
    if src.stroke_geometry.is_some() {
        dst.stroke_geometry = src.stroke_geometry.clone();
    }
    if src.derived_glyphs.is_some() {
        dst.derived_glyphs = src.derived_glyphs.clone();
    }
    for assign in &src.component_prop_assignments {
        if let Some(existing) = dst
            .component_prop_assignments
            .iter_mut()
            .find(|a| a.def_id == assign.def_id)
        {
            existing.value = assign.value.clone();
        } else {
            dst.component_prop_assignments.push(assign.clone());
        }
    }
}

#[inline]
pub fn child_override_id(node: &DesignNode) -> Guid {
    node.override_key.unwrap_or(node.guid)
}

/// Build the active component property map when entering an `INSTANCE`:
/// component-set defaults -> symbol defaults -> parent active props ->
/// this instance's own assignments -> outer override assignments on this instance.
pub fn layer_component_props(
    parent: &ComponentPropMap,
    inst_node: &DesignNode,
    sym_node: Option<&DesignNode>,
    state_group_node: Option<&DesignNode>,
    ov_assignments: &[ComponentPropAssignment],
) -> ComponentPropMap {
    let mut next = ComponentPropMap::new();
    if let Some(sg) = state_group_node {
        for d in &sg.component_prop_defs {
            next.insert(d.def_id, d.value.clone());
        }
    }
    if let Some(sym) = sym_node {
        for d in &sym.component_prop_defs {
            next.insert(d.def_id, d.value.clone());
        }
    }
    for (k, v) in parent {
        next.insert(*k, v.clone());
    }
    for a in &inst_node.component_prop_assignments {
        next.insert(a.def_id, a.value.clone());
    }
    for a in ov_assignments {
        next.insert(a.def_id, a.value.clone());
    }
    next
}

/// Parent-linked override chain avoiding full cloning of outer override maps for every nested instance.
#[derive(Debug, Default)]
pub struct OverrideChain<'a> {
    parent: Option<&'a OverrideChain<'a>>,
    prefix_len: usize,
    local: Cow<'a, InstanceOverrideMap>,
}

impl<'a> OverrideChain<'a> {
    pub fn root(local: InstanceOverrideMap) -> Self {
        Self {
            parent: None,
            prefix_len: 0,
            local: Cow::Owned(local),
        }
    }

    pub fn push_nested<'b>(&'b self, inst: &DesignNode, prefix_len: usize) -> OverrideChain<'b> {
        OverrideChain {
            parent: Some(self),
            prefix_len,
            local: Cow::Owned(InstanceOverrideMap::from_instance(inst)),
        }
    }

    /// Like `push_nested`, for overrides that were read from the instance before.
    pub(crate) fn push_known<'b>(&'b self, local: &'b InstanceOverrideMap, prefix_len: usize) -> OverrideChain<'b> {
        OverrideChain { parent: Some(self), prefix_len, local: Cow::Borrowed(local) }
    }
}

/// Effective visual properties for a node after applying any enclosing instance overrides.
pub struct EffectiveProps<'a> {
    pub visible: bool,
    pub opacity: f32,
    pub width: f32,
    pub height: f32,
    pub transform: Matrix2D,
    pub fills: &'a [Paint],
    pub strokes: &'a [Paint],
    pub text: Option<&'a str>,
    pub overridden_symbol_id: Option<Guid>,
    pub fill_geometry: &'a [GeometryRef],
    pub stroke_geometry: &'a [GeometryRef],
    pub derived_glyphs: &'a [GlyphRun],
    pub component_prop_assignments: Cow<'a, [ComponentPropAssignment]>,
}

pub fn apply_overrides<'a>(
    node: &'a DesignNode,
    path: &[Guid],
    overrides: &'a InstanceOverrideMap,
) -> EffectiveProps<'a> {
    static EMPTY_PROPS: std::sync::OnceLock<ComponentPropMap> = std::sync::OnceLock::new();
    let empty = EMPTY_PROPS.get_or_init(ComponentPropMap::new);
    apply_overrides_with_props(node, path, overrides, empty)
}

pub fn apply_overrides_with_props<'a>(
    node: &'a DesignNode,
    path: &[Guid],
    overrides: &'a InstanceOverrideMap,
    active_props: &'a ComponentPropMap,
) -> EffectiveProps<'a> {
    let ov = if path.is_empty() {
        None
    } else {
        overrides.get(path)
    };

    let mut prop_visible: Option<bool> = None;
    let mut prop_text: Option<&'a str> = None;
    let mut prop_symbol_id: Option<Guid> = None;
    if !active_props.is_empty() && !node.component_prop_refs.is_empty() {
        for pref in &node.component_prop_refs {
            if let Some(val) = active_props.get(&pref.def_id) {
                match (pref.field, val) {
                    (ComponentPropField::Visible, ComponentPropVal::Bool(b)) => {
                        prop_visible = Some(*b);
                    }
                    (ComponentPropField::TextData, ComponentPropVal::Text(s)) => {
                        prop_text = Some(s.as_str());
                    }
                    (ComponentPropField::OverriddenSymbolId, ComponentPropVal::Guid(g)) => {
                        prop_symbol_id = Some(*g);
                    }
                    _ => {}
                }
            }
        }
    }

    let text = ov
        .and_then(|o| o.text.as_deref())
        .or(prop_text)
        .or(node.text.as_deref());

    let derived_glyphs: &'a [GlyphRun] =
        if let Some(ov_glyphs) = ov.and_then(|o| o.derived_glyphs.as_deref()) {
            ov_glyphs
        } else if text != node.text.as_deref() {
            // Text was changed by an override or component property without matching derived glyphs.
            &[]
        } else {
            &node.derived_glyphs
        };

    EffectiveProps {
        visible: ov
            .and_then(|o| o.visible)
            .or(prop_visible)
            .unwrap_or(node.visible),
        opacity: ov.and_then(|o| o.opacity).unwrap_or(node.opacity),
        width: ov.and_then(|o| o.width).unwrap_or(node.width),
        height: ov.and_then(|o| o.height).unwrap_or(node.height),
        transform: ov.and_then(|o| o.transform).unwrap_or(node.transform),
        fills: ov
            .and_then(|o| o.fills.as_deref())
            .unwrap_or(&node.fills),
        strokes: ov
            .and_then(|o| o.strokes.as_deref())
            .unwrap_or(&node.strokes),
        text,
        overridden_symbol_id: ov
            .and_then(|o| o.overridden_symbol_id)
            .or(prop_symbol_id)
            .or(node.overridden_symbol_id),
        fill_geometry: ov
            .and_then(|o| o.fill_geometry.as_deref())
            .unwrap_or(&node.fill_geometry),
        stroke_geometry: ov
            .and_then(|o| o.stroke_geometry.as_deref())
            .unwrap_or(&node.stroke_geometry),
        derived_glyphs,
        component_prop_assignments: Cow::Borrowed(
            ov.map(|o| o.component_prop_assignments.as_slice())
                .unwrap_or(&[]),
        ),
    }
}

/// Resolve effective properties against a parent-linked `OverrideChain` (outer overrides win over inner).
pub fn apply_override_chain_with_props<'a>(
    node: &'a DesignNode,
    path: &[Guid],
    overrides: &'a OverrideChain<'_>,
    active_props: &'a ComponentPropMap,
) -> EffectiveProps<'a> {
    let mut ov_visible: Option<bool> = None;
    let mut ov_opacity: Option<f32> = None;
    let mut ov_width: Option<f32> = None;
    let mut ov_height: Option<f32> = None;
    let mut ov_transform: Option<Matrix2D> = None;
    let mut ov_fills: Option<&'a [Paint]> = None;
    let mut ov_strokes: Option<&'a [Paint]> = None;
    let mut ov_text: Option<&'a str> = None;
    let mut ov_symbol_id: Option<Guid> = None;
    let mut ov_fill_geometry: Option<&'a [GeometryRef]> = None;
    let mut ov_stroke_geometry: Option<&'a [GeometryRef]> = None;
    let mut ov_glyphs: Option<&'a [GlyphRun]> = None;
    let mut assign_slices: Vec<&'a [ComponentPropAssignment]> = Vec::new();

    // Walk from innermost (self) up to outermost (root), overwriting so outer wins.
    let mut cur: Option<&'a OverrideChain<'_>> = if path.is_empty() {
        None
    } else {
        Some(overrides)
    };
    while let Some(chain) = cur {
        if path.len() > chain.prefix_len
            && let Some(o) = chain.local.get(&path[chain.prefix_len..])
        {
            if let Some(v) = o.visible {
                ov_visible = Some(v);
            }
            if let Some(v) = o.opacity {
                ov_opacity = Some(v);
            }
            if let Some(v) = o.width {
                ov_width = Some(v);
            }
            if let Some(v) = o.height {
                ov_height = Some(v);
            }
            if let Some(v) = o.transform {
                ov_transform = Some(v);
            }
            if let Some(ref v) = o.fills {
                ov_fills = Some(v.as_slice());
            }
            if let Some(ref v) = o.strokes {
                ov_strokes = Some(v.as_slice());
            }
            if let Some(v) = o.overridden_symbol_id {
                ov_symbol_id = Some(v);
            }
            if let Some(ref v) = o.fill_geometry {
                ov_fill_geometry = Some(v.as_slice());
            }
            if let Some(ref v) = o.stroke_geometry {
                ov_stroke_geometry = Some(v.as_slice());
            }
            if let Some(ref t) = o.text {
                ov_text = Some(t.as_str());
                if let Some(ref g) = o.derived_glyphs {
                    ov_glyphs = Some(g.as_slice());
                } else {
                    // Outer text replaced inner text without glyphs; drop stale inner glyphs.
                    ov_glyphs = None;
                }
            } else if let Some(ref g) = o.derived_glyphs {
                ov_glyphs = Some(g.as_slice());
            }
            if !o.component_prop_assignments.is_empty() {
                assign_slices.push(o.component_prop_assignments.as_slice());
            }
        }
        cur = chain.parent;
    }

    let mut prop_visible: Option<bool> = None;
    let mut prop_text: Option<&'a str> = None;
    let mut prop_symbol_id: Option<Guid> = None;
    if !active_props.is_empty() && !node.component_prop_refs.is_empty() {
        for pref in &node.component_prop_refs {
            if let Some(val) = active_props.get(&pref.def_id) {
                match (pref.field, val) {
                    (ComponentPropField::Visible, ComponentPropVal::Bool(b)) => {
                        prop_visible = Some(*b);
                    }
                    (ComponentPropField::TextData, ComponentPropVal::Text(s)) => {
                        prop_text = Some(s.as_str());
                    }
                    (ComponentPropField::OverriddenSymbolId, ComponentPropVal::Guid(g)) => {
                        prop_symbol_id = Some(*g);
                    }
                    _ => {}
                }
            }
        }
    }

    let text = ov_text.or(prop_text).or(node.text.as_deref());
    let derived_glyphs: &'a [GlyphRun] = if let Some(g) = ov_glyphs {
        g
    } else if text != node.text.as_deref() {
        &[]
    } else {
        &node.derived_glyphs
    };

    let component_prop_assignments: Cow<'a, [ComponentPropAssignment]> = match assign_slices.len() {
        0 => Cow::Borrowed(&[]),
        1 => Cow::Borrowed(assign_slices[0]),
        _ => {
            // assign_slices is innermost-first; iterate forward so outer overwrites inner.
            let mut merged: Vec<ComponentPropAssignment> = Vec::new();
            for slice in assign_slices {
                for assign in slice {
                    if let Some(existing) = merged.iter_mut().find(|a| a.def_id == assign.def_id) {
                        existing.value = assign.value.clone();
                    } else {
                        merged.push(assign.clone());
                    }
                }
            }
            Cow::Owned(merged)
        }
    };

    EffectiveProps {
        visible: ov_visible.or(prop_visible).unwrap_or(node.visible),
        opacity: ov_opacity.unwrap_or(node.opacity),
        width: ov_width.unwrap_or(node.width),
        height: ov_height.unwrap_or(node.height),
        transform: ov_transform.unwrap_or(node.transform),
        fills: ov_fills.unwrap_or(&node.fills),
        strokes: ov_strokes.unwrap_or(&node.strokes),
        text,
        overridden_symbol_id: ov_symbol_id
            .or(prop_symbol_id)
            .or(node.overridden_symbol_id),
        fill_geometry: ov_fill_geometry.unwrap_or(&node.fill_geometry),
        stroke_geometry: ov_stroke_geometry.unwrap_or(&node.stroke_geometry),
        derived_glyphs,
        component_prop_assignments,
    }
}

/// Larger components are not searched further.
const MAX_CONTENTS: usize = 200;

/// What a copy of a component shows, in layer order and without hidden layers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InstanceContents {
    /// Name and content of each text layer.
    pub texts: Vec<(String, String)>,
    /// The components inside, such as `Navigation / Back` for an icon. Exchanged ones have the
    /// name of what they were exchanged for.
    pub components: Vec<String>,
}

/// What an instance shows, or a component itself.
pub fn instance_contents(doc: &FigDocument, node: &DesignNode) -> InstanceContents {
    let mut search =
        ContentSearch { doc, symbols: Vec::new(), found: InstanceContents::default(), visited: 0 };
    let chain = OverrideChain::root(InstanceOverrideMap::from_instance(node));
    let symbol = if node.node_type == "SYMBOL" { Some(node.guid) } else { node.overridden_symbol_id };
    search.instance(node, symbol, &[], &chain, &ComponentPropMap::new(), &[]);
    search.found
}

struct ContentSearch<'d> {
    doc: &'d FigDocument,
    symbols: Vec<Guid>,
    found: InstanceContents,
    visited: usize,
}

impl ContentSearch<'_> {
    fn instance(
        &mut self,
        inst: &DesignNode,
        swapped: Option<Guid>,
        path: &[Guid],
        chain: &OverrideChain<'_>,
        props: &ComponentPropMap,
        assignments: &[ComponentPropAssignment],
    ) {
        let doc = self.doc;
        let Some(sym) = swapped.or(inst.symbol_id).and_then(|s| doc.get_node(&s)) else {
            return;
        };
        if self.symbols.contains(&sym.guid) || self.symbols.len() >= MAX_INSTANCE_DEPTH {
            return;
        }
        let set = sym.parent.and_then(|p| doc.get_node(&p)).filter(|p| p.is_state_group);
        let props = layer_component_props(props, inst, Some(sym), set, assignments);
        self.symbols.push(sym.guid);
        self.layers(&sym.children, path, chain, &props, 0);
        self.symbols.pop();
    }

    fn layers(
        &mut self,
        layers: &[Guid],
        parent_path: &[Guid],
        chain: &OverrideChain<'_>,
        props: &ComponentPropMap,
        depth: usize,
    ) {
        let doc = self.doc;
        for layer in layers.iter().filter_map(|l| doc.get_node(l)) {
            self.visited += 1;
            if self.visited > MAX_CONTENTS * 100
                || self.found.texts.len() + self.found.components.len() >= MAX_CONTENTS
                || depth > MAX_INSTANCE_DEPTH * 4
            {
                return;
            }
            // Only instances add a step to override paths.
            let mut path = parent_path.to_vec();
            path.push(child_override_id(layer));
            let shown = apply_override_chain_with_props(layer, &path, chain, props);
            if !shown.visible {
                continue;
            }
            if let Some(text) = shown.text.filter(|t| layer.node_type == "TEXT" && !t.trim().is_empty()) {
                self.found.texts.push((layer.name.clone(), text.to_string()));
            } else if layer.node_type == "INSTANCE" {
                let nested = chain.push_nested(layer, path.len());
                let assignments = shown.component_prop_assignments.to_vec();
                let symbol = shown.overridden_symbol_id.or(layer.symbol_id);
                if let Some(symbol) = symbol.and_then(|s| doc.get_node(&s)) {
                    self.found.components.push(symbol.name.clone());
                }
                self.instance(layer, shown.overridden_symbol_id, &path, &nested, props, &assignments);
            } else {
                self.layers(&layer.children, parent_path, chain, props, depth + 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ponte_core::{Color, ComponentPropRef};

    #[test]
    fn merges_derived_and_explicit_overrides_by_override_key() {
        let ok = Guid::new(9, 100);
        let mut inst = DesignNode::empty(Guid::new(1, 1), "INSTANCE");
        inst.derived_symbol_data.push(SymbolOverride {
            guid_path: vec![ok],
            width: Some(150.0),
            ..Default::default()
        });
        inst.symbol_overrides.push(SymbolOverride {
            guid_path: vec![ok],
            fills: Some(vec![Paint::Solid {
                color: Color::new(1.0, 0.0, 0.0, 1.0),
                opacity: 1.0,
                visible: true,
                blend_mode: None,
                variable_ref: None,
            }]),
            ..Default::default()
        });
        let map = InstanceOverrideMap::from_instance(&inst);

        let mut child = DesignNode::empty(Guid::new(2, 5), "RECTANGLE");
        child.override_key = Some(ok);
        child.width = 40.0;
        let path = vec![child_override_id(&child)];
        let eff = apply_overrides(&child, &path, &map);
        assert_eq!(eff.width, 150.0);
        assert_eq!(eff.fills.len(), 1);
    }

    #[test]
    fn component_prop_refs_apply_visibility_text_and_symbol_swap() {
        let def_vis = Guid::new(10, 1);
        let def_txt = Guid::new(10, 2);
        let def_sym = Guid::new(10, 3);
        let swapped_sym = Guid::new(20, 99);

        let mut inst = DesignNode::empty(Guid::new(1, 1), "INSTANCE");
        inst.component_prop_assignments = vec![
            ComponentPropAssignment {
                def_id: def_vis,
                value: ComponentPropVal::Bool(false),
            },
            ComponentPropAssignment {
                def_id: def_txt,
                value: ComponentPropVal::Text("Live Now".into()),
            },
            ComponentPropAssignment {
                def_id: def_sym,
                value: ComponentPropVal::Guid(swapped_sym),
            },
        ];

        let mut sg = DesignNode::empty(Guid::new(5, 1), "FRAME");
        sg.is_state_group = true;
        sg.component_prop_defs.push(ComponentPropAssignment {
            def_id: def_vis,
            value: ComponentPropVal::Bool(false),
        });

        // Empty instance inherits state-group default Bool(false).
        let empty_inst = DesignNode::empty(Guid::new(1, 2), "INSTANCE");
        let props_default = layer_component_props(
            &ComponentPropMap::new(),
            &empty_inst,
            None,
            Some(&sg),
            &[],
        );

        let props = layer_component_props(
            &ComponentPropMap::new(),
            &inst,
            None,
            Some(&sg),
            &[],
        );
        let ov_map = InstanceOverrideMap::default();

        let mut layer = DesignNode::empty(Guid::new(2, 1), "TEXT");
        layer.visible = true;
        layer.text = Some("Default".into());
        layer.component_prop_refs = vec![
            ComponentPropRef {
                def_id: def_vis,
                field: ComponentPropField::Visible,
            },
            ComponentPropRef {
                def_id: def_txt,
                field: ComponentPropField::TextData,
            },
            ComponentPropRef {
                def_id: def_sym,
                field: ComponentPropField::OverriddenSymbolId,
            },
        ];

        assert!(!apply_overrides_with_props(&layer, &[], &ov_map, &props_default).visible);
        let eff = apply_overrides_with_props(&layer, &[], &ov_map, &props);
        assert!(!eff.visible);
        assert_eq!(eff.text, Some("Live Now"));
        assert_eq!(eff.overridden_symbol_id, Some(swapped_sym));
        assert!(eff.derived_glyphs.is_empty());

        // Outer override assignment flips visibility back to true.
        let props_overridden = layer_component_props(
            &ComponentPropMap::new(),
            &inst,
            None,
            Some(&sg),
            &[ComponentPropAssignment {
                def_id: def_vis,
                value: ComponentPropVal::Bool(true),
            }],
        );
        let eff2 = apply_overrides_with_props(&layer, &[], &ov_map, &props_overridden);
        assert!(eff2.visible);
    }

    #[test]
    fn override_chain_prefers_outer_and_clears_stale_inner_glyphs() {
        let inner_inst_ok = Guid::new(10, 1);
        let leaf_ok = Guid::new(20, 2);

        let mut outer = DesignNode::empty(Guid::new(1, 1), "INSTANCE");
        outer.symbol_overrides.push(SymbolOverride {
            guid_path: vec![inner_inst_ok, leaf_ok],
            text: Some("Outer".into()),
            fills: Some(vec![Paint::Solid {
                color: Color::new(1.0, 0.0, 0.0, 1.0),
                opacity: 1.0,
                visible: true,
                blend_mode: None,
                variable_ref: None,
            }]),
            ..Default::default()
        });

        let mut inner = DesignNode::empty(Guid::new(2, 1), "INSTANCE");
        inner.symbol_overrides.push(SymbolOverride {
            guid_path: vec![leaf_ok],
            width: Some(180.0),
            text: Some("Inner".into()),
            derived_glyphs: Some(vec![GlyphRun {
                blob_index: 0,
                x: 0.0,
                y: 12.0,
                font_size: 16.0,
                rotation: 0.0,
            }]),
            ..Default::default()
        });

        let mut leaf = DesignNode::empty(Guid::new(3, 1), "TEXT");
        leaf.override_key = Some(leaf_ok);
        leaf.width = 50.0;
        leaf.text = Some("Base".into());

        let root_chain = OverrideChain::root(InstanceOverrideMap::from_instance(&outer));
        let nested_chain = root_chain.push_nested(&inner, 1);
        let path = [inner_inst_ok, leaf_ok];
        let empty_props = ComponentPropMap::new();
        let eff = apply_override_chain_with_props(&leaf, &path, &nested_chain, &empty_props);

        assert_eq!(eff.width, 180.0);
        assert_eq!(eff.text, Some("Outer"));
        assert!(eff.derived_glyphs.is_empty());
        assert!(matches!(eff.fills.first(), Some(Paint::Solid { color, .. }) if color.r == 1.0));
    }

    #[test]
    fn nested_component_prop_assignment_prefers_outer_over_inner() {
        let def_id = Guid::new(9, 1);
        let inner_inst_ok = Guid::new(10, 1);

        let mut outer = DesignNode::empty(Guid::new(1, 1), "INSTANCE");
        outer.symbol_overrides.push(SymbolOverride {
            guid_path: vec![inner_inst_ok],
            component_prop_assignments: vec![ComponentPropAssignment {
                def_id,
                value: ComponentPropVal::Text("outer".into()),
            }],
            ..Default::default()
        });

        let mut inner = DesignNode::empty(Guid::new(2, 1), "INSTANCE");
        inner.override_key = Some(inner_inst_ok);
        let mut inner_self = DesignNode::empty(Guid::new(2, 2), "INSTANCE");
        inner_self.override_key = Some(inner_inst_ok);
        inner.symbol_overrides.push(SymbolOverride {
            guid_path: vec![inner_inst_ok],
            component_prop_assignments: vec![ComponentPropAssignment {
                def_id,
                value: ComponentPropVal::Text("inner".into()),
            }],
            ..Default::default()
        });

        let root_chain = OverrideChain::root(InstanceOverrideMap::from_instance(&outer));
        let nested_chain = root_chain.push_nested(&inner, 0);
        let empty_props = ComponentPropMap::new();
        let eff = apply_override_chain_with_props(
            &inner_self,
            &[inner_inst_ok],
            &nested_chain,
            &empty_props,
        );
        let val = eff
            .component_prop_assignments
            .iter()
            .find(|a| a.def_id == def_id)
            .map(|a| &a.value);
        assert_eq!(val, Some(&ComponentPropVal::Text("outer".into())));
    }
}
