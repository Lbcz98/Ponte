use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ponte_core::{ComponentPropVal, DesignNode, Edit, GeometryRef, Guid, LayoutMode, PonteError, Result};
use ponte_fig::{FigDocument, MAX_INSTANCE_DEPTH};
use ponte_layout::{reflow, LayoutEdit, LayoutTree, TextMeasurer, EPSILON};

use crate::boolean;
use crate::derive::{self, Outline, ScaledBlobs};
use crate::edit::{filled_axes, plan, Change, Prop};
use crate::file::{NodePatch, Source};
use crate::flow::FlowSiblings;
use crate::instance::{self, CopyLayouts, Design, Followed};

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
    /// The instances that may show each component. Edits never change them.
    shown_by: OnceLock<HashMap<Guid, Vec<Guid>>>,
    copy_layouts: CopyLayouts,
    /// Instances on the page that a running [`Document::edit_live`] still has to refresh.
    deferred: HashSet<Guid>,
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
            shown_by: OnceLock::new(),
            copy_layouts: CopyLayouts::default(),
            deferred: HashSet::new(),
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

    /// Apply edits in order as one undo step, or none of them if one fails. Returns whether they
    /// changed anything.
    pub fn edit_all(&mut self, edits: &[Edit]) -> Result<bool> {
        if edits.len() > MAX_UNDO_STEPS {
            return Err(PonteError::LimitExceeded(format!("at most {MAX_UNDO_STEPS} edits at once")));
        }
        self.end_gesture();
        let (undo, redo) = (std::mem::take(&mut self.undo), std::mem::take(&mut self.redo));
        let result = edits.iter().try_for_each(|edit| self.edit(edit).map(drop));
        if result.is_err() {
            while self.undo().is_some() {}
        }
        let made = std::mem::replace(&mut self.undo, undo);
        self.redo = redo;
        result?;
        let Some(guid) = made.front().map(|step| step.guid) else {
            return Ok(false);
        };
        let changes = made.into_iter().flat_map(|step| step.changes).collect();
        self.push_step(Step { id: self.next_step, guid, changes });
        Ok(true)
    }

    /// Let `work` edit the document, and take everything back. What can be undone and redone stays
    /// the same too, and a running gesture goes on. `work` must not save or reload, nor make more than [`MAX_UNDO_STEPS`] edits.
    pub fn attempt<T>(&mut self, work: impl FnOnce(&mut Self) -> T) -> T {
        let gesture = self.gesture.take();
        let (undo, redo) = (std::mem::take(&mut self.undo), std::mem::take(&mut self.redo));
        let oldest_state = self.oldest_state;
        let result = work(self);
        while self.undo().is_some() {}
        (self.undo, self.redo, self.oldest_state) = (undo, redo, oldest_state);
        self.gesture = gesture;
        result
    }

    /// Apply an edit that is part of a drag or slider movement. Consecutive edits of the same kind
    /// to the same layer replace each other until [`Document::end_gesture`].
    pub fn edit_live(&mut self, edit: &Edit) -> Result<bool> {
        let kind = std::mem::discriminant(edit);
        let same = self.gesture.filter(|g| g.guid == edit.guid() && g.kind == kind);
        if same.is_some_and(|g| g.has_step)
            && let Some(mut step) = self.undo.pop_back()
        {
            self.swap_values(&mut step, true);
            let changed = step.changes.iter().map(|c| c.guid).collect();
            self.refresh_or_defer(changed, true);
        }
        // The previous edit of the gesture is gone, even if this one fails.
        let mut gesture = Gesture {
            guid: edit.guid(),
            kind,
            has_step: false,
        };
        self.gesture = Some(gesture);
        let performed = self.perform(edit);
        // Usually none, because the new edit reaches the same copies as the one it replaces.
        let left = std::mem::take(&mut self.deferred);
        if !left.is_empty() {
            self.refresh_layers(left.into_iter().collect());
        }
        gesture.has_step = performed?;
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

    /// The layers that differ from the `.fig`, each as it is there and as it is now.
    pub fn edited_layers(&self) -> Vec<(&DesignNode, &DesignNode)> {
        let mut layers: Vec<_> = self.base.values().filter_map(|old| Some((old, self.fig.get_node(&old.guid)?))).collect();
        layers.sort_by_key(|(old, _)| old.guid);
        layers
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
        let mut pending = VecDeque::from([(edit.guid(), plan.layout)]);
        let mut asked = HashMap::new();
        // Each round brings the size of a copy one component further out.
        for _ in 0..=MAX_INSTANCE_DEPTH {
            let mut resized = HashSet::new();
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
            // Copies of another size only grow or shrink with what they contain.
            let mut unsettled = self.refresh(&step);
            unsettled.retain(|(guid, size)| asked.insert(*guid, *size) != Some(*size));
            if unsettled.is_empty() {
                break;
            }
            pending.extend(self.resizes(unsettled));
        }
        if step.changes.is_empty() {
            return Ok(false);
        }

        self.push_step(step);
        Ok(true)
    }

    fn push_step(&mut self, step: Step) {
        self.next_step += 1;
        self.redo.clear();
        self.undo.push_back(step);
        if self.undo.len() > MAX_UNDO_STEPS
            && let Some(dropped) = self.undo.pop_front()
        {
            self.oldest_state = dropped.id;
        }
    }

    /// Solve the layout around an edit. The document still has the geometry from before it.
    fn reflow(&mut self, guid: Guid, mut edits: Vec<LayoutEdit>) -> Vec<Change> {
        if edits.is_empty() {
            return Vec::new();
        }
        let root = self.top_layer(guid);
        let mut result = Default::default();
        let mut outdated = None;
        self.copy_layouts.design_changed();
        for _ in 0..MAX_LAYOUT_PASSES {
            let tree = LayoutTree::new(root, |g| self.fig.get_node(g));
            result = reflow(&tree, LayoutMode::FigmaExact, &edits, self.measurer.as_mut());
            // Instances are solved as plain boxes. Ask those that hug their content how large they
            // want to be at the size they were given.
            let mut settled = true;
            for change in &result.changes {
                let size = [change.width, change.height];
                let Some(wanted) = self.instance_size(&change.guid, size, &mut outdated) else {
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
        let mut sizes = Vec::new();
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
            sizes.push((inst.guid, size));
        }
        self.resizes(sizes)
    }

    /// Layout edits, by top layer, that give layers a new size.
    fn resizes(&self, sizes: Vec<(Guid, [f32; 2])>) -> Vec<(Guid, Vec<LayoutEdit>)> {
        let mut by_root: BTreeMap<Guid, Vec<LayoutEdit>> = BTreeMap::new();
        for (guid, [width, height]) in sizes {
            let edits = by_root.entry(self.top_layer(guid)).or_default();
            edits.push(LayoutEdit::Resize { guid, width, height });
        }
        by_root.into_iter().collect()
    }

    /// The original of an instance, brought up to date with the edits to its component. `outdated`
    /// are the instances that such edits reach.
    fn instance_base(&mut self, guid: &Guid, outdated: &HashSet<Guid>) -> Option<Followed> {
        let inst = self.base.get(guid).or_else(|| self.fig.get_node(guid))?;
        if !outdated.contains(guid) {
            return Some(Followed { inst: inst.clone(), outlines: Vec::new() });
        }
        let filled = filled_axes(&self.fig, inst);
        let designs = [Design::before(&self.fig, &self.base), Design::now(&self.fig, &self.base)];
        Some(instance::follow_component(designs, inst, filled, &mut self.copy_layouts, self.measurer.as_mut()))
    }

    /// Instances whose content the edits of components change.
    fn outdated_copies(&self) -> HashSet<Guid> {
        let edited = self.component_edits.iter().filter(|g| {
            self.base.get(g).zip(self.fig.get_node(g)).is_some_and(|(old, new)| changes_copies(old, new))
        });
        self.copies_showing(edited).into_iter().collect()
    }

    /// Every instance that shows the component around one of `layers`, directly or in an instance
    /// inside. Those that others contain come first.
    fn copies_showing<'a>(&self, layers: impl Iterator<Item = &'a Guid>) -> Vec<Guid> {
        let mut components: Vec<Guid> = layers.filter_map(|g| self.component_around(*g)).collect();
        if components.is_empty() {
            return components;
        }
        let shown_by = self.shown_by.get_or_init(|| shown_by(&self.fig));
        let mut seen: HashSet<Guid> = HashSet::new();
        // The copies, which of the components each one shows, and which are inside each component.
        let mut copies: Vec<Guid> = Vec::new();
        let mut shows: HashMap<Guid, Vec<Guid>> = HashMap::new();
        let mut inside: HashMap<Guid, Vec<Guid>> = HashMap::new();
        while let Some(component) = components.pop() {
            if !seen.insert(component) {
                continue;
            }
            for copy in shown_by.get(&component).into_iter().flatten() {
                let shown = shows.entry(*copy).or_default();
                if shown.is_empty() {
                    copies.push(*copy);
                    if let Some(outer) = self.component_around(*copy) {
                        inside.entry(outer).or_default().push(*copy);
                        components.push(outer);
                    }
                }
                shown.push(component);
            }
        }
        // Depth first, without recursion: a copy follows once those inside it are done.
        let mut done: HashSet<Guid> = HashSet::new();
        let mut entered: HashSet<Guid> = HashSet::new();
        let mut order = Vec::with_capacity(copies.len());
        let mut stack = copies;
        while let Some(&copy) = stack.last() {
            if entered.insert(copy) {
                let within = shows[&copy].iter().filter_map(|c| inside.get(c)).flatten();
                stack.extend(within.filter(|c| !entered.contains(c)));
            } else {
                stack.pop();
                if done.insert(copy) {
                    order.push(copy);
                }
            }
        }
        order
    }

    /// The size a resized instance would take if its hugging axes followed the content.
    fn instance_size(
        &mut self,
        guid: &Guid,
        size: [f32; 2],
        outdated: &mut Option<HashSet<Guid>>,
    ) -> Option<[f32; 2]> {
        let node = self.fig.get_node(guid)?;
        if node.node_type != "INSTANCE" || same_size([node.width, node.height], size) {
            return None;
        }
        let hug = self.hugged_axes(node)?;
        let outdated = outdated.get_or_insert_with(|| self.outdated_copies());
        let base = self.instance_base(guid, outdated)?.inst;
        self.settled_size(&base, size, hug)
    }

    /// The axes on which an instance hugs its content, if there are any.
    fn hugged_axes(&self, inst: &DesignNode) -> Option<[bool; 2]> {
        let layout = instance::layout_of(&self.fig, inst)?;
        let filled = filled_axes(&self.fig, inst);
        let hug = [0, 1].map(|a| layout.hugs(a) && !filled[a]);
        (hug != [false; 2]).then_some(hug)
    }

    /// `size` with the axes in `hug` adjusted to the content of `base`, an instance that is up to
    /// date with its component.
    fn settled_size(&mut self, base: &DesignNode, size: [f32; 2], hug: [bool; 2]) -> Option<[f32; 2]> {
        let own = [base.width, base.height];
        if (0..2).all(|a| hug[a] || (own[a] - size[a]).abs() <= EPSILON) {
            return Some(own);
        }
        let design = Design::now(&self.fig, &self.base);
        instance::fit(design, base, size, hug, self.measurer.as_mut()).map(|f| f.size)
    }

    fn swap(&mut self, step: &mut Step, reverse: bool) {
        self.swap_values(step, reverse);
        self.refresh(step);
    }

    fn swap_values(&mut self, step: &mut Step, reverse: bool) {
        if reverse {
            for change in step.changes.iter_mut().rev() {
                self.swap_one(change);
            }
        } else {
            for change in &mut step.changes {
                self.swap_one(change);
            }
        }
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
            if self.component_around(guid).is_some() {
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

    fn refresh(&mut self, step: &Step) -> Vec<(Guid, [f32; 2])> {
        self.refresh_layers(step.changes.iter().map(|c| c.guid).collect())
    }

    /// Bring everything that follows from the edited properties up to date. Returns the instances
    /// that need another size to hug their content, with that size.
    pub(crate) fn refresh_layers(&mut self, guids: BTreeSet<Guid>) -> Vec<(Guid, [f32; 2])> {
        self.refresh_or_defer(guids, false)
    }

    /// With `defer`, instances outside of components wait in `deferred`. No edit reads what is
    /// refreshed in them, and the next one of a gesture mostly refreshes them anyway.
    fn refresh_or_defer(&mut self, guids: BTreeSet<Guid>, defer: bool) -> Vec<(Guid, [f32; 2])> {
        let roots: BTreeSet<Guid> = guids.iter().map(|g| self.top_layer(*g)).collect();
        for root in &roots {
            self.fig.refresh_abs_bounds(root);
        }
        for guid in &guids {
            if self.fig.get_node(guid).is_some_and(|n| n.node_type != "INSTANCE") {
                self.refresh_outlines(*guid);
            }
        }
        let component_edited = guids.iter().any(|g| self.component_around(*g).is_some());
        self.component_changes += u64::from(component_edited);
        // The content of an instance also depends on its component.
        let copies = self.copies_showing(guids.iter());
        let known: HashSet<Guid> = copies.iter().copied().collect();
        let outdated = if copies.is_empty() && guids.iter().all(|g| !self.is_instance(g)) {
            HashSet::new()
        } else {
            self.outdated_copies()
        };
        self.copy_layouts.design_changed();
        let mut unsettled = Vec::new();
        for guid in guids.into_iter().filter(|g| !known.contains(g)).chain(copies) {
            if !self.is_instance(&guid) {
                continue;
            }
            if defer && self.component_around(guid).is_none() {
                self.deferred.insert(guid);
                continue;
            }
            self.deferred.remove(&guid);
            self.refresh_outlines(guid);
            let size = self.refresh_instance(guid, &outdated);
            unsettled.extend(size.map(|s| (guid, s)));
        }
        unsettled
    }

    fn is_instance(&self, guid: &Guid) -> bool {
        self.fig.get_node(guid).is_some_and(|n| n.node_type == "INSTANCE")
    }

    fn component_around(&self, guid: Guid) -> Option<Guid> {
        let mut cur = Some(guid);
        for _ in 0..256 {
            let node = cur.and_then(|g| self.fig.get_node(&g))?;
            if node.node_type == "SYMBOL" {
                return cur;
            }
            cur = node.parent;
        }
        None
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

    /// Bring the content of an instance up to date with its component and its current size. Returns
    /// the size it needs, if an edit of the component gave it another one to hug its content.
    fn refresh_instance(&mut self, guid: Guid, outdated: &HashSet<Guid>) -> Option<[f32; 2]> {
        let idx = *self.fig.guid_to_idx.get(&guid)?;
        let Followed { inst: mut base, outlines } = self.instance_base(&guid, outdated)?;
        self.node_mut(guid);
        for o in outlines {
            let owner = owner(guid, &o.path);
            let mut scale = |refs: &[_]| self.scaled.scale(&mut self.fig.blobs, &owner, refs, o.ratio);
            let (fill, stroke) = (scale(&o.fill), scale(&o.stroke));
            write_outline(&mut base, &o.path, Some(fill), Some(stroke));
        }
        let node = &self.fig.nodes[idx];
        let size = [node.width, node.height];
        let hug = self.hugged_axes(node).filter(|_| outdated.contains(&guid));
        let wanted = hug.and_then(|hug| self.settled_size(&base, size, hug));
        let node = &self.fig.nodes[idx];
        if !derive::same_size(&base, node)
            && let Some(fit) =
                instance::fit(
                    Design::now(&self.fig, &self.base),
                    &base,
                    size,
                    [false, false],
                    self.measurer.as_mut(),
                )
        {
            for layer in fit.layers {
                let owner = owner(guid, &layer.path);
                let mut resolve = |refs: &[_]| match layer.outline {
                    Outline::Keep => None,
                    Outline::Redraw => Some(Vec::new()),
                    Outline::Scale(x, y) => {
                        Some(self.scaled.scale(&mut self.fig.blobs, &owner, refs, (x, y)))
                    }
                };
                let fill = resolve(&layer.before.fill_geometry);
                let stroke = resolve(&layer.before.stroke_geometry);
                instance::write_override(&mut base, &layer.path, |o| {
                    o.transform = Some(layer.transform);
                    o.width = Some(layer.width);
                    o.height = Some(layer.height);
                    if let Some(ref glyphs) = layer.glyphs {
                        o.derived_glyphs = Some(glyphs.clone());
                    }
                });
                write_outline(&mut base, &layer.path, fill, stroke);
            }
        }
        let node = &mut self.fig.nodes[idx];
        node.symbol_overrides = base.symbol_overrides;
        node.derived_symbol_data = base.derived_symbol_data;
        wanted.filter(|wanted| !same_size(*wanted, size))
    }
}

fn same_size(a: [f32; 2], b: [f32; 2]) -> bool {
    (0..2).all(|i| (a[i] - b[i]).abs() <= EPSILON)
}

/// Tells apart the layers that share an outline.
fn owner(instance: Guid, path: &[Guid]) -> String {
    path.iter().map(Guid::to_string).fold(instance.to_string(), |acc, g| acc + "/" + &g)
}

fn write_outline(
    inst: &mut DesignNode,
    path: &[Guid],
    fill: Option<Vec<GeometryRef>>,
    stroke: Option<Vec<GeometryRef>>,
) {
    if fill.is_none() && stroke.is_none() {
        return;
    }
    instance::write_override(inst, path, |o| {
        if fill.is_some() {
            o.fill_geometry.clone_from(&fill);
        }
        if stroke.is_some() {
            o.stroke_geometry.clone_from(&stroke);
        }
    });
}

/// Whether copies of a component show or place anything differently when one of its layers changes
/// from `old` to `new`. Colors and opacity show through by themselves.
fn changes_copies(old: &DesignNode, new: &DesignNode) -> bool {
    old.transform != new.transform
        || (old.width, old.height) != (new.width, new.height)
        || old.visible != new.visible
        || old.corner_radii != new.corner_radii
        || old.text != new.text
        || old.text_style != new.text_style
        || old.auto_layout != new.auto_layout
        || old.layout_child != new.layout_child
        || old.children != new.children
        || old.boolean_operation != new.boolean_operation
}

/// The instances that may show each component: as their own, or in place of one inside them.
fn shown_by(fig: &FigDocument) -> HashMap<Guid, Vec<Guid>> {
    let mut out: HashMap<Guid, Vec<Guid>> = HashMap::new();
    for inst in fig.nodes.iter().filter(|n| n.node_type == "INSTANCE") {
        let own = inst.overridden_symbol_id.or(inst.symbol_id);
        let swapped = inst.symbol_overrides.iter().filter_map(|o| o.overridden_symbol_id);
        let nested = inst.symbol_overrides.iter().flat_map(|o| &o.component_prop_assignments);
        let sym = own.and_then(|s| fig.get_node(&s));
        let set = sym.and_then(|s| s.parent).and_then(|p| fig.get_node(&p));
        let defaults = [sym, set].into_iter().flatten().flat_map(|n| &n.component_prop_defs);
        let props = nested.chain(&inst.component_prop_assignments).chain(defaults);
        let by_prop = props.filter_map(|p| match p.value {
            ComponentPropVal::Guid(g) => Some(g),
            _ => None,
        });
        let shown: BTreeSet<Guid> = own.into_iter().chain(swapped).chain(by_prop).collect();
        for component in shown {
            out.entry(component).or_default().push(inst.guid);
        }
    }
    out
}
