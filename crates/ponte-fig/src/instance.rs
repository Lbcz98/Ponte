use std::collections::HashMap;

use ponte_core::{
    ComponentPropAssignment, ComponentPropField, ComponentPropVal, DesignNode, GeometryRef,
    GlyphRun, Guid, Matrix2D, Paint, SymbolOverride,
};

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
    pub component_prop_assignments: &'a [ComponentPropAssignment],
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
        component_prop_assignments: ov
            .map(|o| o.component_prop_assignments.as_slice())
            .unwrap_or(&[]),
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
}
