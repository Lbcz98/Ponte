use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Deref;
use std::path::{Path, PathBuf};

use ponte_core::{DesignNode, Edit, Guid, LayoutMode, Result};
use ponte_fig::{child_override_id, FigDocument};
use ponte_layout::{reflow, LayoutEdit, LayoutTree, TextMeasurer, EPSILON};

use crate::boolean;
use crate::derive::{self, Outline, ScaledBlobs};
use crate::edit::{filled_axes, plan, Change, Prop};
use crate::file::{NodePatch, Source};
use crate::flow::FlowSiblings;
use crate::instance::{self, EditedLayers};

pub const MAX_UNDO_STEPS: usize = 500;

/// Instance heights and their surroundings can depend on each other. Real designs settle in two.
const MAX_LAYOUT_PASSES: usize = 4;

/// One undo step. Applying it swaps the stored values with the document's.
#[derive(Debug)]
struct Step {
    id: u64,
    guid: Guid,
    changes: Vec<Change>,
}

/// A continuous gesture, such as a drag, whose edits become one undo step.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Gesture {
    guid: Guid,
    kind: std::mem::Discriminant<Edit>,
    /// Whether the newest undo step belongs to this gesture.
    has_step: bool,
}

/// A design with edits. Reads like the [`FigDocument`] it wraps; changes go through [`Edit`]s.
pub struct Document {
    fig: FigDocument,
    measurer: Box<dyn TextMeasurer + Send + Sync>,
    /// Edited layers as they are in the `.fig`.
    pub(crate) base: HashMap<Guid, DesignNode>,
    /// The layers in `base` that belong to a component, so finding them does not mean a walk over
    /// every edited layer.
    component_edits: Vec<Guid>,
    /// Saved edits for layers that the current `.fig` does not have.
    pub(crate) orphans: BTreeMap<Guid, NodePatch>,
    pub(crate) source: Option<Source>,
    pub(crate) path: Option<PathBuf>,
    /// Fingerprint of the `.ponte` file as this document last read or wrote it.
    pub(crate) on_disk: Option<u64>,
    /// The file was there and is gone, so this document may be the only copy of its edits.
    pub(crate) file_missing: bool,
    /// How often the edits were replaced by those of the file.
    pub(crate) replaced: u64,
    /// Whether the edits are to be saved for another export of the design.
    new_source: bool,
    component_changes: u64,
    scaled: ScaledBlobs,
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    gesture: Option<Gesture>,
    next_step: u64,
    /// State reached by undoing everything that can still be undone.
    oldest_state: u64,
    saved_state: u64,
}

impl Deref for Document {
    type Target = FigDocument;

    fn deref(&self) -> &FigDocument {
        &self.fig
    }
}

impl Document {
    pub fn new(fig: FigDocument, measurer: Box<dyn TextMeasurer + Send + Sync>) -> Self {
        Self {
            fig,
            measurer,
            base: HashMap::new(),
            component_edits: Vec::new(),
            orphans: BTreeMap::new(),
            source: None,
            path: None,
            on_disk: None,
            file_missing: false,
            replaced: 0,
            new_source: false,
            component_changes: 0,
            scaled: ScaledBlobs::default(),
            undo: VecDeque::new(),
            redo: Vec::new(),
            gesture: None,
            next_step: 1,
            oldest_state: 0,
            saved_state: 0,
        }
    }

    /// The `.ponte` file this document was opened from or last saved to.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Apply an edit as its own undo step. Returns whether it changed anything.
    pub fn edit(&mut self, edit: &Edit) -> Result<bool> {
        self.end_gesture();
        self.perform(edit)
    }

    /// Apply an edit that is part of a drag or slider movement. Consecutive edits of the same kind
    /// to the same layer replace each other until [`Document::end_gesture`].
    pub fn edit_live(&mut self, edit: &Edit) -> Result<bool> {
        let kind = std::mem::discriminant(edit);
        let same = self.gesture.filter(|g| g.guid == edit.guid() && g.kind == kind);
        if same.is_some_and(|g| g.has_step) {
            self.discard_last_step();
        }
        // The previous edit of the gesture is gone, even if this one fails.
        let mut gesture = Gesture {
            guid: edit.guid(),
            kind,
            has_step: false,
        };
        self.gesture = Some(gesture);
        gesture.has_step = self.perform(edit)?;
        self.gesture = Some(gesture);
        Ok(gesture.has_step)
    }

    pub fn end_gesture(&mut self) {
        self.gesture = None;
    }

    /// End the gesture and drop its edits.
    pub fn cancel_gesture(&mut self) {
        if self.gesture.take().is_some_and(|g| g.has_step) {
            self.discard_last_step();
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Undo one step and return the layer it edited.
    pub fn undo(&mut self) -> Option<Guid> {
        self.end_gesture();
        let mut step = self.undo.pop_back()?;
        self.swap(&mut step, true);
        let guid = step.guid;
        self.redo.push(step);
        Some(guid)
    }

    pub fn redo(&mut self) -> Option<Guid> {
        self.end_gesture();
        let mut step = self.redo.pop()?;
        self.swap(&mut step, false);
        let guid = step.guid;
        self.undo.push_back(step);
        Some(guid)
    }

    /// Whether [`Document::save`] has something to write: edits, or all of them again because the
    /// file is gone.
    pub fn has_unsaved_changes(&self) -> bool {
        self.file_missing || self.new_source || self.has_unsaved_edits()
    }

    /// Whether edits were made since the file was last read or written. Following another
    /// program's version of the file would lose them.
    pub fn has_unsaved_edits(&self) -> bool {
        self.state() != self.saved_state
    }

    /// Whether the `.ponte` file was there and has been removed, as [`Document::reload`] found.
    pub fn file_missing(&self) -> bool {
        self.file_missing
    }

    /// Goes up each time [`Document::reload`] replaces the edits.
    pub fn times_replaced(&self) -> u64 {
        self.replaced
    }

    /// Goes up whenever a layer inside a component changes. Until then, every component looks the
    /// same as before.
    pub fn component_changes(&self) -> u64 {
        self.component_changes
    }

    pub(crate) fn mark_saved(&mut self) {
        // Later edits of a running gesture would otherwise replace the saved step.
        self.end_gesture();
        self.saved_state = self.state();
        self.file_missing = false;
        self.new_source = false;
    }

    /// Count the change to another export of the design as unsaved, so that saving keeps it.
    pub fn keep_new_export(&mut self) {
        self.new_source = true;
    }

    /// The layers changed by the latest `steps` undo steps, including those that auto-layout moved.
    pub fn changed_layers(&self, steps: usize) -> BTreeSet<Guid> {
        let steps = self.undo.iter().rev().take(steps);
        steps.flat_map(|s| &s.changes).map(|c| c.guid).collect()
    }

    /// Back to the original design, without any undo history. Returns the layers that had edits:
    /// the caller must pass them to [`Document::refresh_layers`].
    pub(crate) fn reset(&mut self) -> BTreeSet<Guid> {
        let edited = self.base.keys().copied().collect();
        for (guid, original) in self.base.drain() {
            if let Some(&idx) = self.fig.guid_to_idx.get(&guid) {
                self.fig.nodes[idx] = original;
            }
        }
        self.component_edits.clear();
        self.orphans.clear();
        self.undo.clear();
        self.redo.clear();
        self.gesture = None;
        self.oldest_state = self.next_step;
        self.saved_state = self.next_step;
        self.next_step += 1;
        self.file_missing = false;
        self.replaced += 1;
        edited
    }

    /// Siblings that a layer can be reordered among, or `None` if auto-layout does not place it.
    pub fn flow_siblings(&self, guid: &Guid) -> Option<FlowSiblings> {
        FlowSiblings::of(&self.fig, guid)
    }

    /// Whether the layer's position is decided by its parent's auto-layout.
    pub fn is_placed_by_layout(&self, guid: &Guid) -> bool {
        self.fig
            .get_node(guid)
            .is_some_and(|n| crate::edit::in_layout(&self.fig, n).is_some())
    }

    fn state(&self) -> u64 {
        self.undo.back().map_or(self.oldest_state, |s| s.id)
    }

    fn discard_last_step(&mut self) {
        if let Some(mut step) = self.undo.pop_back() {
            self.swap(&mut step, true);
        }
    }

    fn perform(&mut self, edit: &Edit) -> Result<bool> {
        let plan = plan(&self.fig, edit)?;
        if plan.changes.is_empty() && plan.layout.is_empty() {
            return Ok(false);
        }
        let mut step = Step {
            id: self.next_step,
            guid: edit.guid(),
            changes: plan.changes,
        };
        for change in &mut step.changes {
            self.swap_one(change);
        }
        let mut resized = HashSet::new();
        let mut pending = VecDeque::from([(edit.guid(), plan.layout)]);
        while let Some((guid, edits)) = pending.pop_front() {
            let mut geometry = self.reflow(guid, edits);
            for change in &mut geometry {
                self.swap_one(change);
            }
            // Instances take over a new size of their component. Each component is followed once,
            // which also ends any cycle.
            for change in &geometry {
                if let Prop::Geometry([_, _, width, height]) = change.prop
                    && self.is_symbol(&change.guid)
                    && resized.insert(change.guid)
                {
                    pending.extend(self.follow_symbol_size(&change.guid, [width, height]));
                }
            }
            step.changes.extend(geometry);
        }
        self.refresh(&step);
        if step.changes.is_empty() {
            return Ok(false);
        }

        self.next_step += 1;
        self.redo.clear();
        self.undo.push_back(step);
        if self.undo.len() > MAX_UNDO_STEPS
            && let Some(dropped) = self.undo.pop_front()
        {
            self.oldest_state = dropped.id;
        }
        Ok(true)
    }

    /// Solve the layout around an edit. The document still has the geometry from before it.
    fn reflow(&mut self, guid: Guid, mut edits: Vec<LayoutEdit>) -> Vec<Change> {
        if edits.is_empty() {
            return Vec::new();
        }
        let root = self.top_layer(guid);
        let mut result = Default::default();
        for _ in 0..MAX_LAYOUT_PASSES {
            let tree = LayoutTree::new(root, |g| self.fig.get_node(g));
            result = reflow(&tree, LayoutMode::FigmaExact, &edits, self.measurer.as_mut());
            // Instances are solved as plain boxes. Ask those that hug their content how large they
            // want to be at the size they were given.
            let mut settled = true;
            for change in &result.changes {
                let size = [change.width, change.height];
                let Some(wanted) = self.instance_size(&change.guid, size) else {
                    continue;
                };
                if (0..2).all(|a| (wanted[a] - size[a]).abs() <= EPSILON) {
                    continue;
                }
                edits.retain(
                    |e| !matches!(e, LayoutEdit::Resize { guid, .. } if *guid == change.guid),
                );
                edits.push(LayoutEdit::Resize {
                    guid: change.guid,
                    width: wanted[0],
                    height: wanted[1],
                });
                settled = false;
            }
            if settled {
                break;
            }
        }
        result
            .changes
            .iter()
            .map(|c| Change {
                guid: c.guid,
                prop: Prop::Geometry([c.x, c.y, c.width, c.height]),
            })
            .collect()
    }

    fn is_symbol(&self, guid: &Guid) -> bool {
        self.fig.get_node(guid).is_some_and(|n| n.node_type == "SYMBOL")
    }

    /// Layout edits, by top layer, for the instances that had the `old` size of their component.
    fn follow_symbol_size(&self, symbol: &Guid, old: [f32; 2]) -> Vec<(Guid, Vec<LayoutEdit>)> {
        let Some(sym) = self.fig.get_node(symbol) else {
            return Vec::new();
        };
        let mut by_root: BTreeMap<Guid, Vec<LayoutEdit>> = BTreeMap::new();
        for inst in self.fig.nodes.iter().filter(|n| n.node_type == "INSTANCE") {
            if inst.overridden_symbol_id.or(inst.symbol_id) != Some(*symbol)
                || (inst.width - old[0]).abs() > EPSILON
                || (inst.height - old[1]).abs() > EPSILON
            {
                continue;
            }
            let filled = filled_axes(&self.fig, inst);
            let size = [
                if filled[0] { inst.width } else { sym.width },
                if filled[1] { inst.height } else { sym.height },
            ];
            by_root
                .entry(self.top_layer(inst.guid))
                .or_default()
                .push(LayoutEdit::Resize {
                    guid: inst.guid,
                    width: size[0],
                    height: size[1],
                });
        }
        by_root.into_iter().collect()
    }

    /// The original of an instance, brought up to date with the edits to its component.
    fn instance_base(&self, guid: &Guid) -> Option<DesignNode> {
        let base = self.base.get(guid).or_else(|| self.fig.get_node(guid))?;
        let original_symbol = instance::main_component(&self.fig, base)
            .and_then(|s| self.base.get(&s.guid));
        Some(instance::follow_component(
            &self.fig,
            base,
            original_symbol,
            &self.edited_component_layers(),
        ))
    }

    fn edited_component_layers(&self) -> EditedLayers<'_> {
        self.component_edits
            .iter()
            .filter_map(|g| self.base.get(g))
            .map(|n| (child_override_id(n), n))
            .collect()
    }

    /// The size a resized instance would take if its hugging axes followed the content.
    fn instance_size(&mut self, guid: &Guid, size: [f32; 2]) -> Option<[f32; 2]> {
        let node = self.fig.get_node(guid)?;
        if node.node_type != "INSTANCE"
            || (node.width - size[0]).abs() <= EPSILON && (node.height - size[1]).abs() <= EPSILON
        {
            return None;
        }
        let layout = instance::layout_of(&self.fig, node)?;
        let filled = filled_axes(&self.fig, node);
        let hug = [0, 1].map(|a| layout.hugs(a) && !filled[a]);
        if hug == [false, false] {
            return None;
        }
        let base = self.instance_base(guid)?;
        instance::fit(&self.fig, &base, size, hug, self.measurer.as_mut()).map(|f| f.size)
    }

    fn swap(&mut self, step: &mut Step, reverse: bool) {
        if reverse {
            for change in step.changes.iter_mut().rev() {
                self.swap_one(change);
            }
        } else {
            for change in &mut step.changes {
                self.swap_one(change);
            }
        }
        self.refresh(step);
    }

    fn swap_one(&mut self, change: &mut Change) {
        if let Some(node) = self.node_mut(change.guid) {
            change.prop.swap(node);
        }
    }

    /// Mutable access to a layer. Remembers the original the first time.
    pub(crate) fn node_mut(&mut self, guid: Guid) -> Option<&mut DesignNode> {
        let idx = *self.fig.guid_to_idx.get(&guid)?;
        if !self.base.contains_key(&guid) {
            self.base.insert(guid, self.fig.nodes[idx].clone());
            // Edits never move a layer to another parent, so this stays true.
            if self.is_in_component(guid) {
                self.component_edits.push(guid);
            }
        }
        Some(&mut self.fig.nodes[idx])
    }

    /// Outermost layer that contains `guid`.
    fn top_layer(&self, guid: Guid) -> Guid {
        let mut top = guid;
        for _ in 0..256 {
            let parent = self.fig.get_node(&top).and_then(|n| n.parent);
            match parent.and_then(|p| self.fig.get_node(&p)) {
                Some(p) if !matches!(p.node_type.as_str(), "CANVAS" | "DOCUMENT") => top = p.guid,
                _ => break,
            }
        }
        top
    }

    fn refresh(&mut self, step: &Step) {
        self.refresh_layers(step.changes.iter().map(|c| c.guid).collect());
    }

    /// Bring everything that follows from the edited properties up to date.
    pub(crate) fn refresh_layers(&mut self, guids: BTreeSet<Guid>) {
        let roots: BTreeSet<Guid> = guids.iter().map(|g| self.top_layer(*g)).collect();
        for root in &roots {
            self.fig.refresh_abs_bounds(root);
        }
        for guid in &guids {
            if self.fig.get_node(guid).is_some_and(|n| n.node_type != "INSTANCE") {
                self.refresh_outlines(*guid);
            }
        }
        // Content of a resized instance also depends on its component.
        let component_edited = guids.iter().any(|g| self.is_in_component(*g));
        self.component_changes += u64::from(component_edited);
        let instances: Vec<Guid> = if component_edited {
            let edited: HashSet<Guid> = self.edited_component_layers().into_keys().collect();
            self.fig
                .nodes
                .iter()
                .filter(|n| n.node_type == "INSTANCE")
                .filter(|n| {
                    self.base.contains_key(&n.guid)
                        || n.derived_symbol_data
                            .iter()
                            .any(|o| o.guid_path.last().is_some_and(|id| edited.contains(id)))
                })
                .map(|n| n.guid)
                .collect()
        } else {
            guids.iter().copied().collect()
        };
        for guid in instances {
            if self.fig.get_node(&guid).is_none_or(|n| n.node_type != "INSTANCE") {
                continue;
            }
            self.refresh_outlines(guid);
            self.refresh_instance(guid);
        }
    }

    fn is_in_component(&self, guid: Guid) -> bool {
        let mut cur = Some(guid);
        for _ in 0..256 {
            let Some(node) = cur.and_then(|g| self.fig.get_node(&g)) else {
                return false;
            };
            if node.node_type == "SYMBOL" {
                return true;
            }
            cur = node.parent;
        }
        false
    }

    fn refresh_outlines(&mut self, guid: Guid) {
        // The outline of a boolean shape also depends on its operands.
        for shape in boolean::shapes_around(&self.fig, guid) {
            self.node_mut(shape);
            self.refresh_outline(shape);
        }
        self.refresh_outline(guid);
    }

    fn refresh_outline(&mut self, guid: Guid) {
        let (Some(base), Some(&idx)) = (self.base.get(&guid), self.fig.guid_to_idx.get(&guid))
        else {
            return;
        };
        let node = &self.fig.nodes[idx];
        if node.node_type == "TEXT" {
            let glyphs = derive::glyphs(base, node, self.measurer.as_mut());
            self.fig.nodes[idx].derived_glyphs = glyphs;
            return;
        }
        let owner = guid.to_string();
        let outline = boolean::outline(&self.fig, &self.base, base, node);
        let mut resolve = |refs: &[_]| match outline {
            Outline::Keep => refs.to_vec(),
            Outline::Redraw => Vec::new(),
            Outline::Scale(x, y) => {
                self.scaled.scale(&mut self.fig.blobs, &owner, refs, (x, y))
            }
        };
        let fill = resolve(&base.fill_geometry);
        let stroke = resolve(&base.stroke_geometry);
        let node = &mut self.fig.nodes[idx];
        node.fill_geometry = fill;
        node.stroke_geometry = stroke;
    }

    /// Reflow the content of an instance for its current size.
    fn refresh_instance(&mut self, guid: Guid) {
        let (Some(base), Some(&idx)) = (self.instance_base(&guid), self.fig.guid_to_idx.get(&guid))
        else {
            return;
        };
        self.node_mut(guid);
        let node = &self.fig.nodes[idx];
        let mut fitted = base.clone();
        if !derive::same_size(&base, node)
            && let Some(fit) = instance::fit(
                &self.fig,
                &base,
                [node.width, node.height],
                [false, false],
                self.measurer.as_mut(),
            )
        {
            for layer in fit.layers {
                let path = layer.path.iter().map(Guid::to_string);
                let owner = path.fold(guid.to_string(), |acc, g| acc + "/" + &g);
                let mut resolve = |refs: &[_]| match layer.outline {
                    Outline::Keep => None,
                    Outline::Redraw => Some(Vec::new()),
                    Outline::Scale(x, y) => {
                        Some(self.scaled.scale(&mut self.fig.blobs, &owner, refs, (x, y)))
                    }
                };
                let fill = resolve(&layer.before.fill_geometry);
                let stroke = resolve(&layer.before.stroke_geometry);
                instance::write_override(&mut fitted, &layer.path, |o| {
                    o.transform = Some(layer.transform);
                    o.width = Some(layer.width);
                    o.height = Some(layer.height);
                    if let Some(ref glyphs) = layer.glyphs {
                        o.derived_glyphs = Some(glyphs.clone());
                    }
                    if let Some(ref fill) = fill {
                        o.fill_geometry = Some(fill.clone());
                    }
                    if let Some(ref stroke) = stroke {
                        o.stroke_geometry = Some(stroke.clone());
                    }
                });
            }
        }
        let node = &mut self.fig.nodes[idx];
        node.symbol_overrides = fitted.symbol_overrides;
        node.derived_symbol_data = fitted.derived_symbol_data;
    }
}
