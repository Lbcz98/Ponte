//! Takes values of a design to the source code in one folder: what `ponte code change`, the tools
//! for agents and the app have in common.
//!
//! [`Folder::plan`] only reads. [`Folder::write`] writes nothing outside the folder, and
//! [`Folder::undo_write`] takes it back.

mod memory;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use ponte_code::source::{Answer, Named, NewFile, NotChanged, Placed, Places, Plan, Refusal, Shared, Source, Spot, Value, Wish};
use ponte_code::{load_code_connect, load_generic_repo, DesignSystemWorkspace, NodeLookup};
use ponte_core::{AutoLayout, DesignNode, Guid, PonteError, Result};
use ponte_git::{Checkpoint, Checkpoints, NewText, Undone};

pub use memory::DesignId;
use memory::{Known, Written};

/// What to say with every change.
pub const CHECK_IT: &str = "Check this change: the code was read, not run, so what a script or another package does to the \
    page is not known, and a text can be matched with an unrelated one.";

/// The values that can be written.
pub const WRITABLE: [Value; 5] = [Value::Text, Value::TextColor, Value::Fill, Value::CornerRadius, Value::Padding];

/// The layers of a design.
#[derive(Clone, Copy)]
pub struct Design<'g, 'a> {
    pub id: &'g DesignId,
    /// Those that the user can see.
    pub pages: &'g [Guid],
    pub get: NodeLookup<'g, 'a>,
    /// The layers that were edited, each as it was and as it is.
    pub edited: &'g [(&'a DesignNode, &'a DesignNode)],
    /// Those that were created in Ponte. The code has no place for them, also if they look like a
    /// layer that has one.
    pub created: &'g HashSet<Guid>,
}

/// Which values the code should get from the design.
#[derive(Debug, Clone, PartialEq)]
pub enum Scope {
    Layers {
        nodes: Vec<Guid>,
        /// Leave out what is in these layers.
        only: bool,
        values: Vec<Value>,
    },
    /// Exactly these, such as those that were edited.
    Values(Vec<(Guid, Value)>),
}

/// A plan that can be written.
#[derive(Default)]
pub struct Planned {
    pub plan: Plan,
    design: DesignId,
    /// What the code has of the design once this is written.
    written: Vec<Written>,
}

/// A folder with source code that the user named.
pub struct Folder {
    root: PathBuf,
    code_connect: Option<PathBuf>,
    store: Option<PathBuf>,
}

impl Folder {
    /// `store` is where the text before a change is kept, by default in the user's folder for app data.
    pub fn open(root: &Path, code_connect: Option<&Path>, store: Option<&Path>) -> Result<Self> {
        let root = root.canonicalize().map_err(|e| PonteError::InvalidArgument(format!("{}: {e}", root.display())))?;
        if !root.is_dir() {
            return Err(PonteError::InvalidArgument(format!("{} is not a folder", root.display())));
        }
        Ok(Self { root, code_connect: code_connect.map(Path::to_path_buf), store: store.map(Path::to_path_buf) })
    }

    /// Where the text before a change is kept. Only needed to write, and to take that back.
    pub fn checkpoints(&self) -> Result<Checkpoints> {
        Checkpoints::open(&self.root, &self.store.clone().map_or_else(Checkpoints::default_store, Ok)?)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Reads the code as it is now.
    pub fn read(&self) -> Result<Source> {
        read(&self.root, self.code_connect.as_deref())
    }

    /// How the code changes to have the values of the design. Nothing is written.
    pub fn plan(&self, design: Design<'_, '_>, scope: &Scope) -> Result<Planned> {
        let known = self.known(design.id)?;
        let layers = as_written(&known, &design, true);
        let edited: Vec<_> = layers.iter().filter_map(|before| Some((before, (design.get)(&before.guid)?))).collect();
        let (id, pages, get) = (design.id, design.pages, |guid: &Guid| (design.get)(guid));
        let (plan, written) = plan(&self.read()?, Design { id, pages, get: &get, edited: &edited, created: design.created }, scope, &known)?;
        Ok(Planned { plan, design: id.clone(), written })
    }

    /// The values that were edited, and those that the code has from an earlier write and that are
    /// others in the design now, such as one that was set back.
    pub fn edited(&self, design: Design<'_, '_>) -> Result<Vec<(Guid, Value)>> {
        let mut values: BTreeSet<_> = Edited::of(design.edited.iter().copied()).values.into_iter().collect();
        for before in as_written(&self.known(design.id)?, &design, false) {
            let now = (design.get)(&before.guid).into_iter().flat_map(|now| edited_values(&before, now));
            values.extend(now.map(|value| (before.guid, value)));
        }
        Ok(values.into_iter().collect())
    }

    fn known(&self, id: &DesignId) -> Result<Known> {
        // Without a place for checkpoints, nothing was written.
        let notes = self.checkpoints().map_or(Ok(Vec::new()), |checkpoints| checkpoints.notes())?;
        Known::read(&notes, id, &self.root)
    }

    /// Writes a plan. Nothing is written if one of its files is no longer as it was read. `name` says
    /// in the list of checkpoints what it was for.
    pub fn write(&self, planned: &Planned, name: &str) -> Result<Checkpoint> {
        let plan = &planned.plan;
        let texts: Vec<NewText> =
            plan.files.iter().map(|f| NewText { path: &f.path, before: &f.before, after: &f.after }).collect();
        let note = memory::note(&planned.design, &plan.files, &planned.written)?;
        let message = format!("{} of {name}", count(plan.changes.len(), "value"));
        self.checkpoints()?.write_with_note(&texts, &message, Some(&note))
    }

    /// Takes the latest write back, whoever made it.
    pub fn undo(&self) -> Result<Undone> {
        self.checkpoints()?.undo()
    }

    /// Takes one write back. `None` if that was done before.
    pub fn undo_write(&self, id: &str) -> Result<Option<Undone>> {
        self.checkpoints()?.undo_write(id)
    }
}

/// The layers that the code does not have as they are in the design, each as the code has it.
fn as_written(known: &Known, design: &Design<'_, '_>, with_others: bool) -> Vec<DesignNode> {
    let mut layers: Vec<DesignNode> =
        design.edited.iter().map(|(before, now)| known.as_written(before, now, with_others)).collect();
    let edited: HashSet<Guid> = layers.iter().map(|n| n.guid).collect();
    let others = known.layers().filter(|guid| !edited.contains(guid)).filter_map(|guid| (design.get)(guid));
    let others = others.map(|now| (known.as_written(now, now, with_others), now));
    layers.extend(others.filter(|(before, now)| !edited_values(before, now).is_empty()).map(|(before, _)| before));
    layers.sort_by_key(|n| n.guid);
    layers
}

/// What to say if [`Folder::edited`] has `all` values and only `edited` of them were edited in the
/// design. Another copy of the design may have written the others.
pub fn written_earlier(all: usize, edited: usize) -> Option<String> {
    let more = all.checked_sub(edited).filter(|more| *more > 0)?;
    let were = if more == 1 { "was" } else { "were" };
    Some(format!(
        "{} {were} not edited in this design. The code has other values there from an earlier write, and would get those of the design back.",
        count(more, "value")
    ))
}

/// What to say about the new layers that a scope would have, or the whole design without one.
pub fn left_out(get: NodeLookup<'_, '_>, created: &HashSet<Guid>, scope: Option<&Scope>) -> Option<String> {
    let new = match scope {
        Some(Scope::Layers { only: true, .. }) => 0,
        Some(Scope::Layers { nodes, .. }) => {
            created.iter().filter(|guid| around(get, **guid).any(|n| nodes.contains(&n.guid))).count()
        }
        Some(Scope::Values(_)) | None => created.len(),
    };
    let are = if new == 1 { "is" } else { "are" };
    (new > 0).then(|| format!("{} {are} not sent, because the code has no place for {}.", count(new, "new layer"), if new == 1 { "it" } else { "them" }))
}

/// A layer and those around it, from the inside out.
fn around<'a>(get: NodeLookup<'_, 'a>, guid: Guid) -> impl Iterator<Item = &'a DesignNode> {
    std::iter::successors(get(&guid), move |n| n.parent.and_then(|p| get(&p))).take(MAX_DEPTH)
}

pub fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// Reads the source code in a folder, with the links between components of the design and of the code.
pub fn read(root: &Path, code_connect: Option<&Path>) -> Result<Source> {
    let mut ws = DesignSystemWorkspace::new();
    load_generic_repo(root, &mut ws)?;
    if let Some(path) = code_connect {
        load_code_connect(path, &mut ws)?;
    }
    Source::read(root, &ws)
}

/// `design.edited` has the layers from before as the code has them.
fn plan(source: &Source, design: Design<'_, '_>, scope: &Scope, known: &Known) -> Result<(Plan, Vec<Written>)> {
    // The whole design is compared, to tell what else would no longer be like it.
    let (mut roots, components) = design.roots();
    roots.extend(components);
    let chosen: Vec<Guid> = match scope {
        Scope::Layers { nodes, .. } => nodes.clone(),
        Scope::Values(values) => values.iter().map(|(guid, _)| *guid).collect(),
    };
    if let Some(missing) = chosen.iter().find(|guid| (design.get)(guid).is_none()) {
        return Err(PonteError::NodeNotFound(missing.to_string()));
    }
    if matches!(scope, Scope::Layers { .. }) {
        design.why_new(&chosen)?;
    }
    // A layer can be in another one now, but it is searched where it was.
    let before: HashMap<Guid, &DesignNode> = design.edited.iter().map(|(before, now)| (now.guid, *before)).collect();
    let get_before = |guid: &Guid| before.get(guid).copied().or_else(|| (design.get)(guid));
    for guid in chosen {
        let is_in_root = design.around(guid).chain(around(&get_before, guid)).any(|n| roots.contains(&n.guid));
        let root = match scope {
            Scope::Layers { .. } => guid,
            // Only the component around a layer tells what it is.
            Scope::Values(_) => design.outermost(guid),
        };
        if !is_in_root && !design.created.contains(&root) {
            roots.push(root);
        }
    }
    let Found { places, by_new_text, has_new_text } = find(source, design, &roots)?;
    let mut hidden = Vec::new();
    let wishes: Vec<Wish> = match scope {
        Scope::Layers { nodes, only, values } => {
            let is_chosen = |placed: &&Placed| {
                let is_in = |n: &DesignNode| nodes.contains(&n.guid);
                let depth = if *only { 1 } else { MAX_DEPTH };
                values.contains(&placed.value) && design.around(placed.guid).take(depth).any(is_in)
            };
            let wish = |p: &Placed| Some(Wish { guid: p.guid, value: p.value, to: (design.get)(&p.guid)? });
            places.values.iter().filter(is_chosen).filter_map(wish).collect()
        }
        Scope::Values(values) => {
            let all = values.iter().filter_map(|(guid, value)| Some(Wish { guid: *guid, value: *value, to: (design.get)(guid)? }));
            all.filter(|wish| {
                let is_hidden = design.around(wish.guid).any(|n| !n.visible)
                    && !places.values.iter().any(|p| (p.guid, p.value) == (wish.guid, wish.value));
                if is_hidden {
                    let what = Named { guid: wish.guid, layer: wish.to.name.clone(), value: wish.value };
                    hidden.push(NotChanged { what, why: "the layer is hidden in the design".into() });
                }
                !is_hidden
            })
            .collect()
        }
    };
    let mut plan = source.plan(&places, &wishes)?;
    plan.refused.append(&mut hidden);
    let written = written(&plan, &places, &wishes);
    // Those were compared as they were before, and are not like the code any more.
    let edited = Edited::of(design.edited.iter().copied()).values;
    plan.no_longer_same.retain(|n| !edited.contains(&(n.guid, n.value)));
    for change in &mut plan.changes {
        let key = (change.guid, change.value);
        change.unsure = if by_new_text.contains(&key) {
            Some("found only by the design after the edits, which can be like another component".into())
        } else {
            has_new_text.get(&key).map(|name| format!("{name} already has the new text, so this can be the wrong place"))
        };
    }
    mark_moved(&mut plan, &places, known);
    Ok((plan, written))
}

/// Marks what would go to another file than an earlier write. What is known of the code can be
/// outdated, such as after someone brought a file back and worked on it. Then a layer can be like
/// another component.
fn mark_moved(plan: &mut Plan, places: &Places, known: &Known) {
    // Where each component was written before, or `None` if it is still there. The write that tells the
    // most comes first: one that is still in the place that was found, then any other that is not
    // taken back, then the earliest. A later one that was taken back can have been a mistake.
    type Rank = (u8, usize, bool);
    let mut components: BTreeMap<&str, (Rank, Option<&[String]>)> = BTreeMap::new();
    let mut component_of: BTreeMap<(Guid, Value), &str> = BTreeMap::new();
    for placed in &places.values {
        let Some(name) = placed.component.as_deref() else {
            continue;
        };
        component_of.insert((placed.guid, placed.value), name);
        let (Answer::Found { spots, .. }, Some(to)) = (&placed.answer, known.written_to(placed.guid, placed.value)) else {
            continue;
        };
        let is_elsewhere = !spots.iter().any(|spot| to.files.contains(&spot.file));
        let rank: Rank = match to.taken_back {
            None => (u8::from(is_elsewhere), 0, false),
            Some(index) => (2, index, is_elsewhere),
        };
        let new = (rank, is_elsewhere.then_some(to.files));
        let best = components.entry(name).or_insert(new);
        if rank < best.0 {
            *best = new;
        }
    }
    for change in plan.changes.iter_mut().filter(|change| change.unsure.is_none()) {
        let key = (change.guid, change.value);
        let own = known.written_to(change.guid, change.value).filter(|to| !to.files.contains(&change.file));
        let component = component_of.get(&key).and_then(|name| components.get(name)?.1);
        let (what, files) = match (own, component) {
            (Some(own), _) if own.taken_back.is_none() => ("this value was", own.files),
            (Some(own), Some(files)) if own.files == files => ("this value was", files),
            (_, Some(files)) => ("other values of this component were", files),
            _ => continue,
        };
        change.unsure = Some(format!("{what} written to {} before, so this can be the wrong place", files.join(" and ")));
    }
}

/// What the code has of the design after a plan was written.
fn written(plan: &Plan, places: &Places, wishes: &[Wish<'_>]) -> Vec<Written> {
    let nodes: BTreeMap<(Guid, Value), &DesignNode> = wishes.iter().map(|w| ((w.guid, w.value), w.to)).collect();
    let mut files: BTreeMap<(Guid, Value), BTreeSet<&str>> = BTreeMap::new();
    for change in &plan.changes {
        files.entry((change.guid, change.value)).or_default().insert(&change.file);
    }
    let new = |(guid, value): (Guid, Value), from: (Guid, Value), is_asked, files: &BTreeSet<&str>| {
        Some(Written::new(guid, value, nodes.get(&from)?, is_asked, files.iter().map(|f| f.to_string()).collect()))
    };
    let mut all: Vec<Written> = files.iter().filter_map(|(key, files)| new(*key, *key, true, files)).collect();
    all.extend(plan.same.iter().filter_map(|one| new((one.guid, one.value), (one.guid, one.value), true, &BTreeSet::new())));
    // Other layers with the same place in the code get the new value, too.
    let mut spots: BTreeMap<(Guid, Value), &Vec<Spot>> = BTreeMap::new();
    for placed in &places.values {
        if let Answer::Found { spots: found, .. } = &placed.answer {
            spots.insert((placed.guid, placed.value), found);
        }
    }
    let at = |key: &(Guid, Value)| -> Vec<(&str, usize, Value)> {
        let spots = spots.get(key).into_iter().flat_map(|spots| spots.iter());
        spots.map(|spot| (spot.file.as_str(), spot.start, key.1)).collect()
    };
    let changed: BTreeMap<_, _> = files.keys().flat_map(|key| at(key).into_iter().map(move |at| (at, *key))).collect();
    for other in &plan.no_longer_same {
        let key = (other.guid, other.value);
        if let Some(from) = at(&key).iter().find_map(|at| changed.get(at)) {
            all.extend(new(key, *from, false, &files[from]));
        }
    }
    all
}

/// Where the values of a design are in the code.
struct Found {
    places: Places,
    /// Those that only the design after the edits shows.
    by_new_text: BTreeSet<(Guid, Value)>,
    /// Edited texts that the code already has somewhere else, by the component there.
    has_new_text: BTreeMap<(Guid, Value), String>,
}

/// Where the code sets the values of these layers and of all layers in them. Also finds those that
/// were edited and that the code does not have yet.
pub fn places(source: &Source, design: Design<'_, '_>, roots: &[Guid]) -> Result<Places> {
    design.why_new(roots)?;
    find(source, design, roots).map(|found| found.places)
}

/// The code has the design as it was before the edits, or as it was last written, so the layers are
/// searched like that. An edited one can look like another component. It is only used where nothing
/// is like the layer from before, such as after someone else took its new texts to the code.
fn find(source: &Source, design: Design<'_, '_>, roots: &[Guid]) -> Result<Found> {
    let mut found = Found { places: Places::default(), by_new_text: BTreeSet::new(), has_new_text: BTreeMap::new() };
    let now = |guid: &Guid| (design.get)(guid).filter(|_| !design.created.contains(guid));
    if design.edited.is_empty() {
        found.places = source.places(roots, &now)?;
        return Ok(found);
    }
    let old: HashMap<Guid, &DesignNode> = design.edited.iter().map(|(before, now)| (now.guid, *before)).collect();
    found.places = source.places_before(roots, &|guid| old.get(guid).copied().or_else(|| now(guid)), &now)?;
    // Those that were hidden since.
    let is_hidden = |n: &DesignNode| !n.visible && old.get(&n.guid).is_some_and(|before| before.visible);
    found.places.values.retain(|placed| !design.around(placed.guid).any(is_hidden));
    let new = source.places(roots, &now)?;
    let mut known: BTreeMap<_, _> = found.places.values.iter_mut().map(|p| ((p.guid, p.value), p)).collect();
    let mut shown = Vec::new();
    for new in new.values {
        let key = (new.guid, new.value);
        let Some(old) = known.get_mut(&key) else {
            found.by_new_text.insert(key);
            shown.push(new);
            continue;
        };
        let is_unknown = match old.answer {
            Answer::Refused { why: Refusal::NoComponent } => true,
            Answer::Refused { why: Refusal::NoElement } => old.component == new.component,
            _ => false,
        };
        let has_it = matches!(new.answer, Answer::Found { agrees: true, .. });
        if is_unknown {
            found.by_new_text.insert(key);
            **old = new;
        } else if key.1 == Value::Text && has_it {
            found.has_new_text.extend(new.component.map(|name| (key, name)));
        }
    }
    found.places.values.extend(shown);
    Ok(found)
}

/// Changes in the same place, in words.
pub struct Told {
    pub what: String,
    /// What to look out for.
    pub warnings: Vec<String>,
    pub layers: String,
}

/// The changes of a plan. Rows of a list are the same change.
pub fn told(plan: &Plan) -> Vec<Told> {
    let mut all: BTreeMap<(String, Vec<String>), Vec<String>> = BTreeMap::new();
    for change in &plan.changes {
        let what = format!("{}:{} `{}` -> `{}`", change.file, change.line, change.before, change.after);
        let mut warnings = Vec::new();
        warnings.extend(change.shared.as_ref().map(|shared| format!("changes {}", all_uses(shared))));
        if change.is_conditional {
            warnings.push("only counts in some states of the component".into());
        }
        let dark = change.dark.as_ref();
        warnings.extend(dark.map(|dark| format!("only the light colour changes: `{dark}` stays for dark mode")));
        if !change.same_value.is_empty() {
            warnings.push(format!("the same value: {}", change.same_value.join(", ")));
        }
        warnings.extend(change.unsure.clone());
        let layer = format!("{} {} ({:?})", change.guid, change.layer, change.value);
        all.entry((what, warnings)).or_default().push(layer);
    }
    all.into_iter().map(|((what, warnings), layers)| Told { what, warnings, layers: layers.join(", ") }).collect()
}

pub fn named(value: &Named) -> String {
    format!("{} {} ({:?})", value.guid, value.layer, value.value)
}

pub fn all_uses(shared: &Shared) -> String {
    let is_nested = shared.places > shared.uses;
    let places = if is_nested { format!(", {} places in all", shared.places) } else { String::new() };
    format!("all {} uses of {}{places}", shared.uses, shared.component)
}

/// Whether two plans write the same.
pub fn is_same(a: &[NewFile], b: &[NewFile]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (&a.path, &a.before, &a.after) == (&b.path, &b.before, &b.after))
}

/// What [`Edited::not_sent`] counts, in words.
pub const NOT_SENT: &str = "size, place, layout, strokes, clipping, text style, visibility or how shapes are combined";

/// What was edited in a design.
#[derive(Debug, Default, PartialEq)]
pub struct Edited {
    pub values: Vec<(Guid, Value)>,
    /// How many layers changed in a way that is never sent to code. They also count if they only
    /// moved because of an edit next to them.
    pub not_sent: usize,
}

impl Edited {
    /// From layers as they were and as they are.
    pub fn of<'a>(layers: impl IntoIterator<Item = (&'a DesignNode, &'a DesignNode)>) -> Self {
        let mut all = Self::default();
        for (before, now) in layers {
            all.values.extend(edited_values(before, now).into_iter().map(|value| (now.guid, value)));
            all.not_sent += usize::from(is_more_edited(before, now));
        }
        all
    }
}

/// Whether anything changed that [`edited_values`] does not list. Code does not have the names of
/// layers, so those do not count.
fn is_more_edited(before: &DesignNode, now: &DesignNode) -> bool {
    let place = |n: &DesignNode| (n.width, n.height, n.transform.m02, n.transform.m12, n.visible, n.boolean_operation);
    let layout = |n: &DesignNode| n.auto_layout.clone().map(|al| AutoLayout { padding: [0.0; 4], spacing: 0.0, ..al });
    place(before) != place(now)
        || layout(before) != layout(now)
        || before.layout_child != now.layout_child
        || before.text_style != now.text_style
        || before.clips_content != now.clips_content
        || (&before.strokes, before.stroke_weight, &before.stroke_align) != (&now.strokes, now.stroke_weight, &now.stroke_align)
}

fn edited_values(before: &DesignNode, now: &DesignNode) -> Vec<Value> {
    // Turning auto-layout on or off is more than another padding.
    let layouts = before.auto_layout.as_ref().zip(now.auto_layout.as_ref());
    let fill = if now.node_type == "TEXT" { Value::TextColor } else { Value::Fill };
    let all = [
        (Value::Text, before.text != now.text),
        (fill, before.fills != now.fills),
        (Value::CornerRadius, before.corner_radii != now.corner_radii),
        (Value::Padding, layouts.is_some_and(|(before, now)| before.padding != now.padding)),
        // These cannot be written so far, which the plan says.
        (Value::Spacing, layouts.is_some_and(|(before, now)| before.spacing != now.spacing)),
        (Value::Opacity, before.opacity != now.opacity),
    ];
    all.into_iter().filter(|(_, is_edited)| *is_edited).map(|(value, _)| value).collect()
}

/// How far up layers are followed.
const MAX_DEPTH: usize = 1000;

impl<'a> Design<'_, 'a> {
    /// A layer and those around it, from the inside out.
    pub fn around(&self, guid: Guid) -> impl Iterator<Item = &'a DesignNode> + '_ {
        around(self.get, guid)
    }

    /// An error if one of these layers is new.
    fn why_new(&self, layers: &[Guid]) -> Result<()> {
        match layers.iter().find(|guid| self.created.contains(guid)) {
            Some(new) => Err(PonteError::InvalidArgument(format!("{new} is a new layer, so the code has no place for it"))),
            None => Ok(()),
        }
    }

    /// All frames of the design, and the components used in them. New layers are left out, but not
    /// what was there before and is in one now.
    pub fn roots(&self) -> (Vec<Guid>, Vec<Guid>) {
        let frames: Vec<Guid> = self.pages.iter().filter_map(|page| (self.get)(page)).flat_map(|page| self.frames(page)).collect();
        let components = self.used_components(&frames);
        (frames, components)
    }

    /// The frames of a page. Sections only group them.
    fn frames(&self, page: &DesignNode) -> Vec<Guid> {
        let children = page.children.iter().filter_map(|c| (self.get)(c)).filter(|c| c.visible);
        let only_groups = |c: &DesignNode| c.node_type == "SECTION" || self.created.contains(&c.guid);
        children.flat_map(|c| if only_groups(c) { self.frames(c) } else { vec![c.guid] }).collect()
    }

    /// The components of all copies in these layers, and of copies in those components.
    fn used_components(&self, frames: &[Guid]) -> Vec<Guid> {
        let (mut open, mut seen, mut used) = (frames.to_vec(), HashSet::new(), BTreeSet::new());
        while let Some(node) = open.pop().and_then(|g| (self.get)(&g)) {
            if !node.visible || !seen.insert(node.guid) {
                continue;
            }
            open.extend(&node.children);
            if self.created.contains(&node.guid) {
                continue;
            }
            if let Some(component) = node.overridden_symbol_id.or(node.symbol_id).filter(|c| (self.get)(c).is_some()) {
                used.insert(component);
                open.push(component);
            }
        }
        let is_in_frame = |guid: &Guid| self.around(*guid).any(|n| frames.contains(&n.guid));
        used.into_iter().filter(|c| !is_in_frame(c)).collect()
    }

    /// The component or frame that a layer belongs to.
    fn outermost(&self, guid: Guid) -> Guid {
        let is_group = |n: &DesignNode| n.is_state_group || ["DOCUMENT", "CANVAS", "SECTION"].contains(&n.node_type.as_str());
        let old = self.around(guid).take_while(|n| !is_group(n)).filter(|n| !self.created.contains(&n.guid));
        old.last().map_or(guid, |n| n.guid)
    }
}
