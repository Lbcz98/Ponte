use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ponte_core::{
    AutoLayout, DesignNode, Edit, GeometryRef, Guid, LayoutMode, PonteError, Result, TextSizing,
};
use ponte_fig::{FigDocument, MAX_INSTANCE_DEPTH};
use ponte_layout::{reflow, KnownText, LayoutEdit, LayoutTree, TextMeasurer, EPSILON};

use crate::boolean;
use crate::derive::{self, Outline, ScaledBlobs};
use crate::edit::{self, filled_axes, Change, Plan, Prop};
use crate::file::{NodePatch, SavedPlace, Source};
use crate::flow::FlowSiblings;
use crate::instance::{self, CopyLayouts, Design, Followed};
use crate::layers::{Dragged, Guids};

pub const MAX_UNDO_STEPS: usize = 500;

/// Instance heights and their surroundings can depend on each other. Real designs settle in two.
const MAX_LAYOUT_PASSES: usize = 4;

/// One undo step. Applying it swaps the stored values with the document's.
#[derive(Debug)]
pub(crate) struct Step {
    id: u64,
    /// The layers that the edits named, each once and in that order.
    pub(crate) edited: Vec<Guid>,
    pub(crate) changes: Vec<Change>,
}

impl Step {
    fn guids(&self) -> BTreeSet<Guid> {
        self.changes.iter().flat_map(Change::guids).collect()
    }
}

/// The copies of a component that an edit resizes. An edit can do that more than once, and copies go
/// along by the size that the component had before it, not by one that it only passes through.
struct Copies {
    old: [f32; 2],
    /// Those that had the `old` size, and not as one of their own.
    following: Vec<Guid>,
    /// Those that had another size.
    others: Vec<Guid>,
}

/// What tells a running gesture from the next one.
#[derive(Debug, PartialEq)]
enum GestureOf {
    /// The layers and kinds of its edits.
    Edits(Vec<(Guid, std::mem::Discriminant<Edit>)>),
    Drag,
}

/// A continuous gesture, such as a drag, whose edits become one undo step.
#[derive(Debug)]
struct Gesture {
    of: GestureOf,
    /// Whether the newest undo step belongs to this gesture.
    has_step: bool,
}

/// A design with edits. Reads like the [`FigDocument`] it wraps; changes go through [`Edit`]s.
pub struct Document {
    pub(crate) fig: FigDocument,
    pub(crate) libraries: BTreeMap<u32, crate::library::Library>,
    measurer: Box<dyn TextMeasurer + Send + Sync>,
    /// Edited layers as they are in the `.fig`, and created ones as what they were made from.
    pub(crate) base: HashMap<Guid, DesignNode>,
    /// Layers edited inside a main, including those that have since moved elsewhere.
    component_edits: HashSet<Guid>,
    /// Layers that the `.fig` does not have.
    pub(crate) created: HashSet<Guid>,
    /// Deleted layers of the `.fig`, with their slot in it. `base` has the layers.
    pub(crate) removed: BTreeMap<Guid, usize>,
    /// The layers of the `.fig` that edits deleted, without those that only went with one around them.
    /// Main components that copies still show are among them.
    pub(crate) deleted_themselves: BTreeSet<Guid>,
    /// The instances with a size of their own that happens to be the one of their component now. They
    /// look like those that follow it, so this is the only thing that tells them apart.
    pub(crate) own_sizes: BTreeSet<Guid>,
    pub(crate) guids: Guids,
    /// The instances that may show each component. Adding or removing layers changes them.
    pub(crate) shown_by: OnceLock<HashMap<Guid, Vec<Guid>>>,
    copy_layouts: CopyLayouts,
    /// Instances on the page that a running [`Document::edit_live`] still has to refresh.
    deferred: HashSet<Guid>,
    /// Saved edits for layers that the current `.fig` does not have.
    pub(crate) orphans: BTreeMap<Guid, NodePatch>,
    /// Saved layers that could not be created, moved or deleted in the current `.fig`.
    pub(crate) orphan_places: Vec<SavedPlace>,
    pub(crate) orphan_deletions: BTreeSet<Guid>,
    /// Unresolved placements or deletions can still belong to a component in the original export.
    pub(crate) missing_component_edits: bool,
    /// Those of `orphan_places` that are not here at all. Some went with a layer around them that the
    /// file deletes, but only because this design has no place for them outside of it.
    pub(crate) absent: BTreeSet<Guid>,
    /// Layers that were already deleted in the file.
    pub(crate) deleted_before: BTreeSet<Guid>,
    /// `None` if the design did not start from a `.fig`.
    pub(crate) source: Option<Source>,
    /// Whether the design started from an empty page, and not from a `.fig`.
    pub(crate) blank: bool,
    pub(crate) path: Option<PathBuf>,
    /// Fingerprint of the `.ponte` file as this document last read or wrote it.
    pub(crate) on_disk: Option<u64>,
    /// The file was there and is gone, so this document may be the only copy of its edits.
    pub(crate) file_missing: bool,
    /// How often the edits were replaced by those of the file.
    pub(crate) replaced: u64,
    /// Whether the edits are to be saved for another export of the design.
    new_source: bool,
    pub(crate) component_changes: u64,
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
            libraries: BTreeMap::new(),
            measurer,
            base: HashMap::new(),
            component_edits: HashSet::new(),
            created: HashSet::new(),
            removed: BTreeMap::new(),
            deleted_themselves: BTreeSet::new(),
            own_sizes: BTreeSet::new(),
            guids: Guids::new(),
            shown_by: OnceLock::new(),
            copy_layouts: CopyLayouts::default(),
            deferred: HashSet::new(),
            orphans: BTreeMap::new(),
            orphan_places: Vec::new(),
            orphan_deletions: BTreeSet::new(),
            missing_component_edits: false,
            absent: BTreeSet::new(),
            deleted_before: BTreeSet::new(),
            source: None,
            blank: false,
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
        self.edit_all(std::slice::from_ref(edit))
    }

    /// Apply edits in order as one undo step, or none of them if one fails. Returns whether they
    /// changed anything.
    pub fn edit_all(&mut self, edits: &[Edit]) -> Result<bool> {
        why_too_many(edits.len())?;
        self.end_gesture();
        let step = self.perform_all(edits.chunks(1))?;
        Ok(self.record(step))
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
        self.edit_all_live(std::slice::from_ref(edit))
    }

    /// Like [`Document::edit_live`] for several edits, all of them or none if one fails. They replace
    /// the previous ones if those were of the same kinds to the same layers, in the same order.
    ///
    /// Unlike in [`Document::edit_all`], moves that follow each other are made at once: each place is
    /// in the parent as it was before all of them, also in a group that they make larger. They must
    /// be for different layers.
    pub fn edit_all_live(&mut self, edits: &[Edit]) -> Result<bool> {
        let of = edits.iter().map(|e| (e.guid(), std::mem::discriminant(e))).collect();
        self.edits_live(GestureOf::Edits(of), edits)
    }

    /// Like [`Document::edit_all_live`] for a drag of layers, whose edits can change on the way: they
    /// replace the previous ones of the drag whatever those were.
    pub fn drag_live(&mut self, edits: &[Edit]) -> Result<bool> {
        self.edits_live(GestureOf::Drag, edits)
    }

    /// Like [`Document::drag_live`], but the layers go into `parent`, above what is there or below the
    /// first of `before` that is still in it. Each gets its corner where it says on the page, unless the
    /// parent places it.
    pub fn drag_into_live(&mut self, parent: Guid, before: &[Guid], layers: &[Dragged]) -> Result<bool> {
        why_too_many(layers.len())?;
        self.live(GestureOf::Drag, |doc| doc.move_into(parent, before, layers))
    }

    fn edits_live(&mut self, of: GestureOf, edits: &[Edit]) -> Result<bool> {
        why_too_many(edits.len())?;
        let is_run = |a: &Edit, b: &Edit| {
            matches!((a, b), (Edit::Move { .. }, Edit::Move { .. }) | (Edit::Reorder { .. }, Edit::Reorder { .. }))
        };
        self.live(of, |doc| doc.perform_all(edits.chunk_by(is_run)))
    }

    /// Replace what the running gesture did, if `of` is the same, by what `perform` does.
    fn live(&mut self, of: GestureOf, perform: impl FnOnce(&mut Self) -> Result<Option<Step>>) -> Result<bool> {
        if self.gesture.take().is_some_and(|g| g.has_step && g.of == of)
            && let Some(mut step) = self.undo.pop_back()
        {
            self.swap_values(&mut step, true);
            self.refresh_or_defer(step.guids(), true);
        }
        let result = perform(self).map(|step| self.record(step));
        // Usually none, because the new edits reach the same copies as those they replace.
        let left = std::mem::take(&mut self.deferred);
        if !left.is_empty() {
            self.refresh_layers(left.into_iter().collect());
        }
        // The previous edits of the gesture are gone, even if these fail.
        self.gesture = Some(Gesture { of, has_step: matches!(result, Ok(true)) });
        result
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

    /// Undo one step and return the layer it edited, or the first of [`Document::undone_layers`].
    pub fn undo(&mut self) -> Option<Guid> {
        self.end_gesture();
        let mut step = self.undo.pop_back()?;
        self.swap(&mut step, true);
        let guid = step.edited.first().copied();
        self.redo.push(step);
        guid
    }

    pub fn redo(&mut self) -> Option<Guid> {
        self.end_gesture();
        let mut step = self.redo.pop()?;
        self.swap(&mut step, false);
        let guid = step.edited.first().copied();
        self.undo.push_back(step);
        guid
    }

    /// The layers that the edits of the step undone last were for. Some may not be there now.
    pub fn undone_layers(&self) -> &[Guid] {
        self.redo.last().map_or(&[], |step| &step.edited)
    }

    /// The layers that the edits of the latest step were for. Some may not be there now.
    pub fn done_layers(&self) -> &[Guid] {
        self.undo.back().map_or(&[], |step| &step.edited)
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
        steps.flat_map(Step::guids).collect()
    }

    /// The layers that differ from the `.fig`, each as it is there and as it is now. Created and
    /// deleted layers are only in one of the two, so they are left out.
    pub fn edited_layers(&self) -> Vec<(&DesignNode, &DesignNode)> {
        let of_the_fig = self.base.iter().filter(|(guid, _)| !self.created.contains(guid) && !self.is_deleted(guid));
        let mut layers: Vec<_> = of_the_fig.filter_map(|(guid, old)| Some((old, self.fig.get_node(guid)?))).collect();
        layers.sort_by_key(|(old, _)| old.guid);
        layers
    }

    /// Back to the original design, without any undo history. Returns the layers that had edits:
    /// the caller must pass them to [`Document::refresh_layers`].
    pub(crate) fn reset(&mut self) -> BTreeSet<Guid> {
        let edited = self.base.keys().copied().collect();
        self.reset_layers();
        for (guid, original) in self.base.drain() {
            if let Some(&idx) = self.fig.guid_to_idx.get(&guid) {
                self.fig.nodes[idx] = original;
            }
        }
        self.component_edits.clear();
        self.own_sizes.clear();
        self.orphans.clear();
        self.orphan_places.clear();
        self.orphan_deletions.clear();
        self.missing_component_edits = false;
        self.absent.clear();
        self.deleted_before.clear();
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

    /// Siblings that layers of the same parent can be reordered among, or `None` if no row or column
    /// places them.
    pub fn flow_siblings(&self, layers: &[Guid]) -> Option<FlowSiblings> {
        FlowSiblings::of(&self.fig, layers)
    }

    /// The layers of the row or column `parent` that other layers can be put between, without those of
    /// `dragged`. `None` if it is neither.
    pub fn flow_in(&self, parent: Guid, dragged: &HashSet<Guid>) -> Option<FlowSiblings> {
        FlowSiblings::inside(&self.fig, parent, dragged)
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

    /// Apply runs of edits one after the other, or none of them if one fails. Returns the step that
    /// undoes them, if they changed anything.
    fn perform_all<'a>(&mut self, runs: impl Iterator<Item = &'a [Edit]>) -> Result<Option<Step>> {
        let mut all = self.empty_step();
        for run in runs {
            self.perform_next(&mut all, run)?;
        }
        Ok((!all.changes.is_empty()).then_some(all))
    }

    pub(crate) fn empty_step(&self) -> Step {
        Step { id: self.next_step, edited: Vec::new(), changes: Vec::new() }
    }

    /// The layers that `edit` is for. Those of a group are there without it too.
    fn edited_by(&self, edit: &Edit) -> Vec<Guid> {
        let guid = edit.guid();
        let inside = match edit {
            Edit::Group { layers, .. } => layers.as_slice(),
            Edit::Ungroup { .. } => self.fig.get_node(&guid).map(|n| n.children.as_slice()).unwrap_or_default(),
            _ => &[],
        };
        std::iter::once(guid).chain(inside.iter().copied()).collect()
    }

    /// Make edits part of the step `all`, which is taken back if they fail.
    pub(crate) fn perform_next(&mut self, all: &mut Step, edits: &[Edit]) -> Result<()> {
        let edited: Vec<Guid> = edits.iter().flat_map(|edit| self.edited_by(edit)).collect();
        match self.perform(edits) {
            Ok(step) => all.changes.extend(step.into_iter().flat_map(|step| step.changes)),
            Err(error) => {
                self.swap(all, true);
                return Err(error);
            }
        }
        for guid in edited {
            if !all.edited.contains(&guid) {
                all.edited.push(guid);
            }
        }
        Ok(())
    }

    /// Apply edits that are all planned for the design as it is now, or several [`Edit::Reorder`]
    /// that follow each other. Returns the step that undoes them, if they changed anything.
    fn perform(&mut self, edits: &[Edit]) -> Result<Option<Step>> {
        edits.iter().try_for_each(|edit| self.why_deleted(edit.guid()))?;
        if let [Edit::Reorder { .. }, _, ..] = edits {
            let plan = edit::plan_order(&self.fig, edits)?;
            return self.carry_out(plan, edits.iter().map(Edit::guid).collect(), std::iter::empty());
        }
        let mut plan = Plan::default();
        for edit in edits {
            let one = if edit.is_structural() {
                self.plan_layers(edit)?
            } else {
                edit::plan(Design::now(&self.fig, &self.base), edit)?
            };
            plan.changes.extend(one.changes);
            plan.shapes.extend(one.shapes);
            // Many layers of a group ask for the same.
            for layout in one.layout {
                if !plan.layout.contains(&layout) {
                    plan.layout.push(layout);
                }
            }
        }
        let sized = edits.iter().filter(|e| matches!(e, Edit::Sizing { .. })).map(Edit::guid);
        self.carry_out(plan, edits.iter().map(Edit::guid).collect(), sized)
    }

    pub(crate) fn why_deleted(&self, guid: Guid) -> Result<()> {
        if self.libraries.contains_key(&guid.session_id) {
            return Err(PonteError::InvalidArgument("Attached library layers are read-only".into()));
        }
        match self.is_deleted(&guid) {
            true => Err(PonteError::InvalidArgument(format!("{guid} was deleted"))),
            false => Ok(()),
        }
    }

    /// Change what was planned, lay out what depends on it, and bring the rest up to date. `sized` are
    /// layers that got another sizing. Returns the step that undoes it, if it changed anything.
    pub(crate) fn carry_out(
        &mut self,
        mut plan: Plan,
        edited: Vec<Guid>,
        sized: impl Iterator<Item = Guid>,
    ) -> Result<Option<Step>> {
        if plan.changes.is_empty() && plan.layout.is_empty() {
            return Ok(None);
        }
        let mut step = Step { id: self.next_step, edited, changes: plan.changes };
        for change in &mut step.changes {
            self.swap_one(change);
        }
        if let Some(why) = plan.shapes.iter().find_map(|s| self.why_shape_is_broken(s)) {
            self.swap_values(&mut step, true);
            return Err(PonteError::InvalidArgument(why));
        }
        for guid in sized {
            plan.layout.extend(self.hug_instance(guid));
        }
        let mut pending = VecDeque::from(self.by_top_layer(plan.layout));
        let mut asked = HashMap::new();
        let mut copies = BTreeMap::new();
        // Each round brings the size of a copy one component further out.
        for _ in 0..=MAX_INSTANCE_DEPTH {
            let mut followed = HashSet::new();
            let mut outgrown = BTreeSet::new();
            while let Some((guid, edits)) = pending.pop_front() {
                let mut geometry = self.reflow(guid, edits);
                for change in &mut geometry {
                    self.swap_one(change);
                }
                // Instances take over a new size of their component. Each component is followed once per
                // round, which also ends any cycle. If more of its content grows, the next round goes on.
                for change in &geometry {
                    asked.remove(&change.guid);
                    if let Prop::Geometry([_, _, width, height]) = change.prop
                        && let Some(symbol) = self.fig.get_node(&change.guid).filter(|n| n.node_type == "SYMBOL")
                    {
                        let old = [width, height];
                        if followed.insert(symbol.guid) {
                            let copies = copies.entry(symbol.guid).or_insert_with(|| self.copies_of(&symbol.guid, old));
                            pending.extend(self.follow_symbol_size(&symbol.guid, &copies.following));
                        } else if !same_size([symbol.width, symbol.height], old) {
                            outgrown.insert(symbol.guid);
                        }
                    }
                }
                step.changes.extend(geometry);
            }
            // Copies of another size only grow or shrink with what they contain. To ask for the same size
            // again only helps if the copy was resized since.
            let mut unsettled = self.refresh(&step);
            unsettled.retain(|(guid, size)| asked.insert(*guid, *size) != Some(*size));
            if unsettled.is_empty() && outgrown.is_empty() {
                break;
            }
            for symbol in &outgrown {
                pending.extend(self.follow_symbol_size(symbol, &copies[symbol].following));
            }
            pending.extend(self.resizes(unsettled));
        }
        let others = copies.values().flat_map(|c| c.others.iter().map(|g| (g, c.old)));
        let met = others.filter(|(g, old)| !self.own_sizes.contains(g) && self.has_met_symbol(g, *old));
        let left = self.own_sizes.iter().filter(|g| !self.may_have_own_size(g));
        let own_sizes: Vec<Guid> = met.map(|(g, _)| g).chain(left).copied().collect();
        for guid in own_sizes {
            let mut change = Change { guid, prop: Prop::OwnSize };
            self.swap_one(&mut change);
            step.changes.push(change);
        }
        Ok((!step.changes.is_empty()).then_some(step))
    }

    /// Note a step that was just made. Returns whether there was one.
    pub(crate) fn record(&mut self, step: Option<Step>) -> bool {
        let Some(step) = step else { return false };
        self.push_step(Step { id: self.next_step, ..step });
        true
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

    /// What Figma measured for an edited text, if it is as it was in the `.fig` again. A duplicate has
    /// the size of what it was made from.
    fn known_text(&self, node: &DesignNode) -> Option<KnownText> {
        let original = self.base.get(&node.guid).filter(|_| !self.is_blank(&node.guid))?;
        if original.text_sizing() == TextSizing::Fixed || !derive::same_room(original, node) {
            return None;
        }
        // A side that filled the parent says nothing about the text.
        let filled = Design::now(&self.fig, &self.base).was_filled(original);
        (!filled[1]).then(|| KnownText {
            size: [original.width, original.height],
            is_natural: original.text_sizing() == TextSizing::AutoWidth && !filled[0],
        })
    }

    /// Solve the layout around an edit. The document still has the geometry from before it.
    fn reflow(&mut self, guid: Guid, mut edits: Vec<LayoutEdit>) -> Vec<Change> {
        if edits.is_empty() {
            return Vec::new();
        }
        let root = self.top_layer(guid);
        let mut result = Default::default();
        self.copy_layouts.design_changed();
        for _ in 0..MAX_LAYOUT_PASSES {
            let tree = LayoutTree::new(root, |g| self.fig.get_node(g))
                .with_known_texts(|n| self.known_text(n))
                .with_known_baselines(|n| self.baseline_of(n));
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

    pub(crate) fn is_symbol(&self, guid: &Guid) -> bool {
        self.fig.get_node(guid).is_some_and(|n| n.node_type == "SYMBOL")
    }

    /// The copies of a component that had the `old` size until now.
    fn copies_of(&self, symbol: &Guid, old: [f32; 2]) -> Copies {
        let mut copies = Copies { old, following: Vec::new(), others: Vec::new() };
        let shown_by = self.shown_by().get(symbol).into_iter().flatten();
        for inst in shown_by.filter_map(|g| self.fig.get_node(g)) {
            // Others show it in place of a component inside them.
            if inst.overridden_symbol_id.or(inst.symbol_id) != Some(*symbol) {
                continue;
            }
            if !same_size([inst.width, inst.height], old) {
                copies.others.push(inst.guid);
            } else if !self.own_sizes.contains(&inst.guid) {
                copies.following.push(inst.guid);
            }
        }
        copies
    }

    /// Layout edits, by top layer, that give copies the size of their component.
    fn follow_symbol_size(&self, symbol: &Guid, following: &[Guid]) -> Vec<(Guid, Vec<LayoutEdit>)> {
        let Some(sym) = self.fig.get_node(symbol) else {
            return Vec::new();
        };
        let size = |inst: &DesignNode| {
            let filled = filled_axes(&self.fig, inst);
            let width = if filled[0] { inst.width } else { sym.width };
            let height = if filled[1] { inst.height } else { sym.height };
            (inst.guid, [width, height])
        };
        self.resizes(following.iter().filter_map(|g| self.fig.get_node(g)).map(size).collect())
    }

    /// Whether an instance has `size` on each side that neither its content nor its parent decides.
    fn is_given_size(&self, inst: &DesignNode, size: [f32; 2]) -> bool {
        let own = [inst.width, inst.height];
        let hug = self.hugged_axes(inst).unwrap_or_default();
        let filled = filled_axes(&self.fig, inst);
        (0..2).all(|a| hug[a] || filled[a] || (own[a] - size[a]).abs() <= EPSILON)
    }

    fn symbol_size(&self, inst: &DesignNode) -> Option<[f32; 2]> {
        let symbol = inst.overridden_symbol_id.or(inst.symbol_id).filter(|_| inst.node_type == "INSTANCE")?;
        self.fig.get_node(&symbol).map(|n| [n.width, n.height])
    }

    pub(crate) fn has_symbol_size(&self, inst: &DesignNode) -> bool {
        self.symbol_size(inst).is_some_and(|now| self.is_given_size(inst, now))
    }

    /// Whether a layer can be in `own_sizes`.
    pub(crate) fn may_have_own_size(&self, guid: &Guid) -> bool {
        self.fig.get_node(guid).is_some_and(|n| self.has_symbol_size(n))
    }

    /// Whether the component of an instance, which had the `old` size, came to have the instance's.
    fn has_met_symbol(&self, guid: &Guid, old: [f32; 2]) -> bool {
        let inst = self.fig.get_node(guid);
        inst.and_then(|n| Some((n, self.symbol_size(n)?))).is_some_and(|(inst, now)| {
            let has = |size: [f32; 2], a: usize| ([inst.width, inst.height][a] - size[a]).abs() <= EPSILON;
            // The numbers alone already rule out most instances.
            (0..2).any(|a| has(now, a) && !has(old, a))
                && self.is_given_size(inst, now)
                && !self.is_given_size(inst, old)
        })
    }

    /// Layout edits, by top layer, that give layers a new size.
    fn resizes(&self, sizes: Vec<(Guid, [f32; 2])>) -> Vec<(Guid, Vec<LayoutEdit>)> {
        let resize = |(guid, [width, height]): (Guid, [f32; 2])| LayoutEdit::Resize { guid, width, height };
        self.by_top_layer(sizes.into_iter().map(resize).collect())
    }

    fn by_top_layer(&self, edits: Vec<LayoutEdit>) -> Vec<(Guid, Vec<LayoutEdit>)> {
        let mut by_root: BTreeMap<Guid, Vec<LayoutEdit>> = BTreeMap::new();
        for edit in edits {
            by_root.entry(self.top_layer(edit.guid())).or_default().push(edit);
        }
        by_root.into_iter().collect()
    }

    /// The original of an instance, brought up to date with the edits to its component if it
    /// `is_outdated`.
    fn instance_base(&mut self, guid: &Guid, is_outdated: bool) -> Option<Followed> {
        let now = self.fig.get_node(guid)?;
        // It can be in another parent now, and what a created one was made from is another layer.
        let original = self.base.get(guid).unwrap_or(now).clone();
        let inst = &DesignNode { guid: now.guid, parent: now.parent, ..original };
        if !is_outdated {
            return Some(Followed { inst: inst.clone(), outlines: Vec::new() });
        }
        let filled = filled_axes(&self.fig, inst);
        let designs = [Design::before(&self.fig, &self.base), Design::now(&self.fig, &self.base)];
        Some(instance::follow_component(designs, inst, filled, &mut self.copy_layouts, self.measurer.as_mut()))
    }

    /// Instances whose content the edits of components change.
    fn outdated_copies(&self) -> HashSet<Guid> {
        self.copies_showing(self.component_edits.iter().filter(|g| self.is_changed_in_copies(g))).into_iter().collect()
    }

    /// Whether an instance is one of the [`Document::outdated_copies`]. To find all of them for every
    /// instance that is resized would be slow, so this looks only at what the instance shows.
    fn is_outdated(&self, inst: &DesignNode) -> bool {
        if self.component_edits.is_empty() {
            return false;
        }
        let mut seen = components_of(&self.fig, inst);
        let mut layers: Vec<Guid> = seen.iter().copied().filter(|c| self.is_symbol(c)).collect();
        while let Some(guid) = layers.pop() {
            let Some(node) = self.fig.get_node(&guid) else { continue };
            if self.is_changed_in_copies(&guid) {
                return true;
            }
            layers.extend(&node.children);
            if node.node_type == "INSTANCE" {
                let shown = components_of(&self.fig, node).into_iter();
                layers.extend(shown.filter(|c| self.is_symbol(c) && seen.insert(*c)));
            }
        }
        false
    }

    /// Whether the edits of a layer in a component change the copies of it.
    fn is_changed_in_copies(&self, guid: &Guid) -> bool {
        self.base.get(guid).zip(self.fig.get_node(guid)).is_some_and(|(old, new)| changes_copies(old, new))
    }

    pub(crate) fn shown_by(&self) -> &HashMap<Guid, Vec<Guid>> {
        self.shown_by.get_or_init(|| shown_by(&self.fig))
    }

    /// Every instance that shows the component around one of `layers`, directly or in an instance
    /// inside. Those that others contain come first.
    fn copies_showing<'a>(&self, layers: impl Iterator<Item = &'a Guid>) -> Vec<Guid> {
        let mut components: Vec<Guid> = layers.filter_map(|g| self.component_around(*g)).collect();
        if components.is_empty() {
            return components;
        }
        let shown_by = self.shown_by();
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
    fn instance_size(&mut self, guid: &Guid, size: [f32; 2]) -> Option<[f32; 2]> {
        let node = self.fig.get_node(guid)?;
        if node.node_type != "INSTANCE" || same_size([node.width, node.height], size) {
            return None;
        }
        let hug = self.hugged_axes(node)?;
        let is_outdated = self.is_outdated(node);
        let base = self.instance_base(guid, is_outdated)?.inst;
        self.settled_size(&base, size, hug)
    }

    /// The auto-layout that counts for a layer of this document. That of a copy is mostly its
    /// component's, as it is after the edits.
    pub fn layout_of(&self, node: &DesignNode) -> Option<AutoLayout> {
        Design::now(&self.fig, &self.base).layout_of(node)
    }

    /// Where Figma has the first baseline of a text, from the top of its lines, if the text still has
    /// the style it had there.
    pub fn baseline_of(&self, node: &DesignNode) -> Option<f32> {
        Design::now(&self.fig, &self.base).baseline(node, &[])
    }

    /// The axes on which an instance hugs its content, if there are any.
    fn hugged_axes(&self, inst: &DesignNode) -> Option<[bool; 2]> {
        let layout = self.layout_of(inst)?;
        let filled = filled_axes(&self.fig, inst);
        let hug = [0, 1].map(|a| layout.hugs(a) && !filled[a]);
        (hug != [false; 2]).then_some(hug)
    }

    /// The size an instance needs for its content, if it hugs it. The solver does not look inside.
    fn hug_instance(&mut self, guid: Guid) -> Option<LayoutEdit> {
        let node = self.fig.get_node(&guid).filter(|n| n.node_type == "INSTANCE")?;
        let size = [node.width, node.height];
        let hug = self.hugged_axes(node)?;
        let is_outdated = self.is_outdated(node);
        let base = self.instance_base(&guid, is_outdated)?.inst;
        let [width, height] = self.settled_size(&base, size, hug)?;
        Some(LayoutEdit::Resize { guid, width, height })
    }

    /// `size` with the axes in `hug` adjusted to the content of `base`, an instance that is up to
    /// date with its component.
    fn settled_size(&mut self, base: &DesignNode, size: [f32; 2], hug: [bool; 2]) -> Option<[f32; 2]> {
        let own = [base.width, base.height];
        let design = Design::now(&self.fig, &self.base);
        let layout = design.layout(base.guid, base);
        let is_settled = |a: usize| match hug[a] {
            true => layout.as_ref().is_some_and(|al| al.hugs(a)),
            false => (own[a] - size[a]).abs() <= EPSILON,
        };
        if (0..2).all(is_settled) {
            return Some(own);
        }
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
        match &mut change.prop {
            Prop::Layers(layers) => self.swap_layers(layers),
            Prop::Deleted => {
                if !self.deleted_themselves.remove(&change.guid) {
                    self.deleted_themselves.insert(change.guid);
                }
            }
            Prop::OwnSize => {
                if !self.own_sizes.remove(&change.guid) {
                    self.own_sizes.insert(change.guid);
                }
            }
            prop => {
                if let Some(node) = self.node_mut(change.guid) {
                    prop.swap(node);
                }
                if matches!(prop, Prop::Parent(_)) {
                    self.rebind(change.guid);
                }
            }
        }
    }

    /// Mutable access to a layer. Remembers the original the first time.
    pub(crate) fn node_mut(&mut self, guid: Guid) -> Option<&mut DesignNode> {
        let idx = *self.fig.guid_to_idx.get(&guid)?;
        if !self.base.contains_key(&guid) {
            self.base.insert(guid, self.fig.nodes[idx].clone());
        }
        // Both parents change on a move. Either may have been edited before entering a
        // component. Keep candidates even after they leave, and resolve ownership at refresh.
        if !self.component_edits.contains(&guid) && self.component_around(guid).is_some() {
            self.component_edits.insert(guid);
        }
        Some(&mut self.fig.nodes[idx])
    }

    /// Outermost layer that contains `guid`.
    pub(crate) fn top_layer(&self, guid: Guid) -> Guid {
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
        self.refresh_layers(step.guids())
    }

    /// Bring everything that follows from the edited properties up to date. Returns the instances
    /// that need another size to hug their content, with that size.
    pub(crate) fn refresh_layers(&mut self, guids: BTreeSet<Guid>) -> Vec<(Guid, [f32; 2])> {
        self.refresh_or_defer(guids, false)
    }

    /// With `defer`, instances outside of components wait in `deferred`. No edit reads what is
    /// refreshed in them, and the next one of a gesture mostly refreshes them anyway.
    fn refresh_or_defer(&mut self, guids: BTreeSet<Guid>, defer: bool) -> Vec<(Guid, [f32; 2])> {
        // The bounds of a page do not depend on its layers, which are there themselves if they changed.
        let layers = guids.iter().filter(|g| self.fig.get_node(g).is_some_and(|n| !n.is_page()));
        let roots: BTreeSet<Guid> = layers.map(|g| self.top_layer(*g)).collect();
        for root in &roots {
            self.fig.refresh_abs_bounds(root);
        }
        for guid in &guids {
            if self.fig.get_node(guid).is_some_and(|n| n.node_type != "INSTANCE") {
                self.refresh_outlines(*guid);
            }
        }
        // A set of variants has the name that all of them are found by.
        let is_set = |g: &Guid| self.fig.get_node(g).is_some_and(|n| n.is_state_group);
        let component_edited = guids.iter().any(|g| self.component_around(*g).is_some() || is_set(g));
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
            let size = self.refresh_instance(guid, outdated.contains(&guid), known.contains(&guid));
            unsettled.extend(size.map(|s| (guid, s)));
        }
        unsettled
    }

    fn is_instance(&self, guid: &Guid) -> bool {
        self.fig.get_node(guid).is_some_and(|n| n.node_type == "INSTANCE")
    }

    pub(crate) fn component_around(&self, guid: Guid) -> Option<Guid> {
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
        node.stroke_geometry = if derive::is_stroke_new(base, node) { Vec::new() } else { stroke };
    }

    /// Bring the content of an instance up to date with its component and its current size. Returns
    /// the size it needs, if an edit of the component gave it another one to hug its content.
    fn refresh_instance(&mut self, guid: Guid, is_outdated: bool, is_reached: bool) -> Option<[f32; 2]> {
        let idx = *self.fig.guid_to_idx.get(&guid)?;
        let Followed { inst: mut base, outlines } = self.instance_base(&guid, is_outdated)?;
        self.node_mut(guid);
        for o in outlines {
            let owner = owner(guid, &o.path);
            let mut scale = |refs: &[_]| self.scaled.scale(&mut self.fig.blobs, &owner, refs, o.ratio);
            let (fill, stroke) = (scale(&o.fill), scale(&o.stroke));
            write_outline(&mut base, &o.path, Some(fill), Some(stroke));
        }
        let node = &self.fig.nodes[idx];
        let size = [node.width, node.height];
        // An edit that brings the component back to what it was reaches a copy that is not outdated.
        let hug = self.hugged_axes(node).filter(|_| is_reached || is_outdated);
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

fn why_too_many(edits: usize) -> Result<()> {
    if edits <= MAX_UNDO_STEPS {
        return Ok(());
    }
    Err(PonteError::LimitExceeded(format!("at most {MAX_UNDO_STEPS} edits at once")))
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
        || derive::is_stroke_new(old, new)
        || old.strokes.is_empty() != new.strokes.is_empty()
        || old.layout_child != new.layout_child
        || old.children != new.children
        || old.boolean_operation != new.boolean_operation
}

/// The instances that may show each component: as their own, or in place of one inside them.
fn shown_by(fig: &FigDocument) -> HashMap<Guid, Vec<Guid>> {
    let mut out: HashMap<Guid, Vec<Guid>> = HashMap::new();
    for inst in fig.nodes.iter().filter(|n| n.node_type == "INSTANCE") {
        for component in components_of(fig, inst) {
            out.entry(component).or_default().push(inst.guid);
        }
    }
    out
}

/// The components that an instance may show, some of which may not be in the design.
pub(crate) fn components_of(fig: &FigDocument, inst: &DesignNode) -> BTreeSet<Guid> {
    ponte_core::component_references(inst, |g| fig.get_node(g))
}
