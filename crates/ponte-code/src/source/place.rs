//! For every value of a design that can be edited: the place in the code that sets it, or why
//! there is none.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ponte_core::{AutoLayoutDirection, DesignNode, Guid, Result, TextSizing};
use serde::Serialize;

use super::classes::{color_name, Property, Setting, Theme, Themes};
use super::eval::{Eval, Place, Text};
use super::fit::{fit, plain_fill, plain_text, Layers};
use super::parts::{is_same, opacity_of, Builder, Kind, Parts, Set, Shape};
use super::project::Project;
use crate::box_model::NodeLookup;
use crate::code_connect::normalize_component_key;
use crate::workspace::DesignSystemWorkspace;

/// Components that are compared with one layer.
const MAX_CANDIDATES: usize = 8;
/// A component must fit at least this well.
const MIN_SCORE: f32 = 4.0;

/// The kinds of values that can be edited in a design.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Value {
    Text,
    TextColor,
    Fill,
    CornerRadius,
    Opacity,
    Width,
    Height,
    Padding,
    Spacing,
}

/// A place in the code that sets a value.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Spot {
    /// Relative to the project.
    pub file: String,
    /// From 1.
    pub line: usize,
    pub column: usize,
    /// Bytes in the file.
    pub start: usize,
    pub end: usize,
    /// What stands there.
    pub code: String,
    #[serde(flatten)]
    pub how: How,
    /// The component with this code, if it is used more than once: all of them change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared: Option<Shared>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Shared {
    pub component: String,
    /// Where it is used directly.
    pub uses: usize,
    /// Where it shows up in the end, with everything that uses its users.
    pub places: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "how", rename_all = "snake_case")]
pub enum How {
    /// A text, class or style that is written there.
    Written,
    /// One of these options, each with what it stands for.
    Option { options: BTreeMap<String, String> },
    /// In a CSS file.
    Css,
    /// The element does not have the prop yet, so its default counts.
    NewProp { prop: String, default: String },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Answer {
    Found {
        spots: Vec<Spot>,
        /// The code has the same value as the design.
        agrees: bool,
    },
    /// The element is known, but nothing sets this there.
    NotSet { element: Spot },
    Refused { why: Refusal },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// No component shows this part of the design.
    NoComponent,
    /// The component is known, but not which of its elements is this layer.
    NoElement,
    /// The text or value is calculated or loaded while the page runs.
    Calculated,
    /// Several places could set it.
    Ambiguous,
    /// It follows from the content or the space around it.
    Follows,
    /// Gradients, pictures and several fills.
    NotPlain,
    /// The code also sets it in a way that is not known.
    Unclear,
}

impl Refusal {
    pub fn reason(self) -> &'static str {
        match self {
            Refusal::NoComponent => "no component in the code shows this part of the design",
            Refusal::NoElement => "the component is known, but not which of its elements this is",
            Refusal::Calculated => "it is calculated or loaded while the page runs",
            Refusal::Ambiguous => "more than one place could set it",
            Refusal::Follows => "the code lets it follow from its content or the space around it",
            Refusal::NotPlain => "it is a gradient, a picture, a shader or several fills",
            Refusal::Unclear => "the code also sets it in a way that Ponte cannot read, such as only in some windows or in a stylesheet that no file loads",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Placed {
    #[serde(serialize_with = "ponte_core::guid_as_text")]
    pub guid: Guid,
    pub layer: String,
    pub value: Value,
    pub design: String,
    /// The component that shows the layer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(flatten)]
    pub answer: Answer,
    /// What sets it, to write another value there.
    #[serde(skip)]
    pub(super) set_by: Vec<Hit>,
}

/// What sets one property of a layer.
#[derive(Debug, Clone)]
pub(super) struct Hit {
    /// The component and the part of it that shows the layer.
    pub component: usize,
    pub part: usize,
    pub property: Property,
    /// What the design has.
    pub wanted: Setting,
    pub agrees: bool,
    /// `None` for a text.
    pub set: Option<Set>,
    pub text: Text,
    pub spot: Spot,
    /// Set on an element around the layer, so that others have it too.
    pub is_inherited: bool,
    /// The value is there, but something unknown may overrule it.
    pub is_unclear: bool,
}

/// Which component shows a part of the design.
#[derive(Debug, Clone, Serialize)]
pub struct Match {
    #[serde(serialize_with = "ponte_core::guid_as_text")]
    pub guid: Guid,
    pub layer: String,
    pub component: String,
    pub file: String,
    pub score: f32,
    /// Layers it shows.
    pub layers: usize,
}

#[derive(Debug, Default, Serialize)]
pub struct Places {
    pub matches: Vec<Match>,
    pub values: Vec<Placed>,
}

pub(super) struct Component {
    pub name: String,
    pub file: usize,
    pub parts: Arc<Parts>,
}

/// The components of a project, read once.
pub struct Source {
    pub(super) project: Project,
    pub(super) themes: Themes,
    pub(super) components: Vec<Component>,
    /// Text that is written in the code, and components that others use, to the ones with it.
    by_text: HashMap<String, BTreeSet<usize>>,
    by_name: HashMap<String, BTreeSet<usize>>,
    /// Name in the design to name in the code.
    links: HashMap<String, String>,
}

/// The evaluator calls itself for every element inside another one.
const STACK_BYTES: usize = 256 * 1024 * 1024;

fn unreadable() -> ponte_core::PonteError {
    ponte_core::PonteError::DesignSystem("The source code could not be read".into())
}

/// Runs on a stack that is large enough for deeply nested code.
fn with_stack<R: Send>(work: impl FnOnce() -> R + Send) -> Result<R> {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(STACK_BYTES).spawn_scoped(scope, work);
        thread.map_err(|_| unreadable())?.join().map_err(|_| unreadable())
    })
}

impl Source {
    /// Reads the source files in `root`. Nothing is written.
    pub fn read(root: &Path, ws: &DesignSystemWorkspace) -> Result<Self> {
        let themes = Themes::new(ws);
        let project = Project::read(root, &themes)?;
        let rules = ws.code_connect.rules.iter().map(|r| (&r.figma_component, &r.code_component));
        let links = rules.chain(&ws.code_connect.aliases);
        let links = links.map(|(a, b)| (normalize_component_key(a), normalize_component_key(b))).collect();
        let components = with_stack(|| components(&project, &themes, |_| None))?;
        let mut source =
            Self { project, themes, components, by_text: HashMap::new(), by_name: HashMap::new(), links };
        for (i, component) in source.components.iter().enumerate() {
            source.by_name.entry(normalize_component_key(&component.name)).or_default().insert(i);
            for part in &component.parts.parts {
                for text in part.texts.iter().filter(|t| t.iter().all(Option::is_some)) {
                    let text: String = text.iter().flatten().map(|t| &*t.text).collect();
                    let text = plain_text(&text);
                    if text.len() > 1 {
                        source.by_text.entry(text).or_default().insert(i);
                    }
                }
                if part.shape == Shape::Component {
                    source.by_name.entry(normalize_component_key(&part.name)).or_default().insert(i);
                }
            }
        }
        Ok(source)
    }

    /// The same project with other text in some files. It is only good for looking at its components.
    /// Those that have nothing to do with these files are shared with this one.
    pub(super) fn with(&self, changed: &BTreeMap<usize, String>) -> Result<Self> {
        let project = self.project.with(changed, &self.themes);
        // An import can also be new.
        let mut affected = self.project.affected(changed.keys().copied());
        affected.extend(project.affected(changed.keys().copied()));
        let mut known: BTreeMap<usize, Vec<&Component>> = BTreeMap::new();
        for component in self.components.iter().filter(|c| !affected.contains(&c.file)) {
            known.entry(component.file).or_default().push(component);
        }
        let same = |file: usize| (!affected.contains(&file)).then(|| known.get(&file).cloned().unwrap_or_default());
        let components = with_stack(|| components(&project, &self.themes, same))?;
        let (by_text, by_name, links) = Default::default();
        Ok(Self { project, themes: self.themes.clone(), components, by_text, by_name, links })
    }

    /// The classes at a place of the code.
    pub(super) fn theme_at(&self, file: usize) -> &Theme {
        self.themes.of(&self.project.files[file].path)
    }

    pub fn components(&self) -> usize {
        self.components.len()
    }

    pub fn files(&self) -> usize {
        self.project.files.len()
    }

    /// Finds the places for all values in the layers `roots`.
    pub fn places(&self, roots: &[Guid], get: NodeLookup<'_, '_>) -> Result<Places> {
        self.places_before(roots, get, get)
    }

    /// The same for a design that was edited, which the code does not follow yet. `get` has the
    /// layers as they were, to find them. `now` only adds the values that a layer did not have then.
    pub fn places_before(&self, roots: &[Guid], get: NodeLookup<'_, '_>, now: NodeLookup<'_, '_>) -> Result<Places> {
        let mut layers = Layers::default();
        for root in roots {
            layers.add(root, None, get, &self.links, 0);
        }
        let mut found = keep_tightest(self.fits(&layers)?, &layers);
        let order = |f: &OneFit| (f.layer, !f.is_named, f.component);
        found.sort_by(|a, b| b.score.total_cmp(&a.score).then(order(a).cmp(&order(b))));
        let mut places = Places::default();
        // A layer belongs to the component that fits best as a whole.
        let mut owner: Vec<Option<(usize, Option<usize>)>> = vec![None; layers.all.len()];
        for (index, one) in found.iter().enumerate() {
            let mut shown = 0;
            for (layer, part) in &one.pairs {
                if owner[*layer].is_none_or(|(_, part)| part.is_none()) {
                    owner[*layer] = Some((index, Some(*part)));
                    shown += 1;
                }
            }
            if shown == 0 {
                continue;
            }
            for (i, owner) in owner.iter_mut().enumerate() {
                if owner.is_none() && layers.around(i).any(|l| l == one.layer) {
                    *owner = Some((index, None));
                }
            }
            let (node, component) = (layers.all[one.layer].node, &self.components[one.component]);
            places.matches.push(Match {
                guid: node.guid,
                layer: node.name.clone(),
                component: component.name.clone(),
                file: self.project.files[component.file].path.clone(),
                score: one.score,
                layers: shown,
            });
        }
        let is_tied = self.ties(&found, &owner);
        for (i, layer) in layers.all.iter().enumerate() {
            let values_of = |node| values(node, layer.parent.map(|p| layers.all[p].node), &layer.children, &layers);
            let mut all: Vec<_> = values_of(layer.node).into_iter().map(|(value, wanted)| (layer.node, value, wanted)).collect();
            if let Some(now) = now(&layer.node.guid).filter(|now| !std::ptr::eq(*now, layer.node)) {
                let more = values_of(now).into_iter().filter(|(value, _)| !all.iter().any(|(_, had, _)| had == value));
                let more: Vec<_> = more.map(|(value, wanted)| (now, value, wanted)).collect();
                all.extend(more);
            }
            for (node, value, wanted) in all {
                let mut set_by = Vec::new();
                let answer = match owner[i] {
                    _ if wanted.is_empty() => Answer::Refused { why: Refusal::NotPlain },
                    None => Answer::Refused { why: Refusal::NoComponent },
                    Some((_, None)) => Answer::Refused { why: Refusal::NoElement },
                    Some(_) if is_tied[i] => Answer::Refused { why: Refusal::Ambiguous },
                    Some((index, Some(part))) => {
                        let children = layer.children.iter().map(|c| match owner[*c] {
                            Some((other, Some(part))) if other == index => Some(part),
                            _ => None,
                        });
                        let children: Vec<Option<usize>> = children.collect();
                        let one = &found[index];
                        let parts = &self.components[one.component].parts;
                        let stack = Stack::new(parts, part, i, &one.pairs, &layers);
                        self.answer(parts, &stack, &children, value, node, &wanted, &mut set_by)
                    }
                };
                let component = owner[i].map(|(f, _)| found[f].component);
                set_by.iter_mut().for_each(|hit| hit.component = component.unwrap_or_default());
                places.values.push(Placed {
                    guid: layer.node.guid,
                    layer: layer.node.name.clone(),
                    value,
                    design: describe(value, node, &wanted),
                    component: component.map(|c| self.components[c].name.clone()),
                    answer,
                    set_by,
                });
            }
        }
        Ok(places)
    }

    /// For every layer, whether another component with other elements shows it just as well.
    fn ties(&self, found: &[OneFit], owner: &[Option<(usize, Option<usize>)>]) -> Vec<bool> {
        let mut is_tied = vec![false; owner.len()];
        let place = |fit: &OneFit, part: usize| self.components[fit.component].parts.parts[part].place;
        for (index, one) in found.iter().enumerate() {
            let is_equal = |other: &&OneFit| (other.score - one.score).abs() < 0.001 && other.is_named == one.is_named;
            let rest = found[index + 1..].iter().take_while(is_equal);
            for other in rest.filter(|other| other.layer == one.layer && other.component != one.component) {
                let parts: HashMap<usize, usize> = other.pairs.iter().copied().collect();
                for (layer, part) in &one.pairs {
                    let is_own = matches!(owner[*layer], Some((o, Some(_))) if o == index);
                    let is_other = parts.get(layer).is_some_and(|p| place(other, *p) != place(one, *part));
                    is_tied[*layer] |= is_own && is_other;
                }
            }
        }
        is_tied
    }

    fn fits(&self, layers: &Layers<'_>) -> Result<Vec<OneFit>> {
        // What the texts and names in a layer say about the component that shows it.
        let mut votes: Vec<BTreeMap<usize, f32>> = vec![BTreeMap::new(); layers.all.len()];
        let mut texts: Vec<HashMap<usize, BTreeSet<&str>>> = vec![HashMap::new(); layers.all.len()];
        let plain: Vec<String> = layers.all.iter().map(|l| plain_text(l.node.text.as_deref().unwrap_or(""))).collect();
        for (i, layer) in layers.all.iter().enumerate() {
            if let Some(components) = self.by_text.get(&plain[i]) {
                let weight = 1.0 / components.len() as f32;
                for around in layers.around(i).skip(1) {
                    for component in components {
                        // The same text again says nothing new.
                        if texts[around].entry(*component).or_default().insert(&plain[i]) {
                            *votes[around].entry(*component).or_default() += 0.2 + weight;
                        }
                    }
                }
            }
            for name in &layer.names {
                let Some(components) = self.by_name.get(name) else {
                    continue;
                };
                let weight = 0.1 + 0.3 / components.len() as f32;
                for component in components {
                    let is_own = normalize_component_key(&self.components[*component].name) == *name;
                    if is_own {
                        *votes[i].entry(*component).or_default() += 5.0;
                    }
                    for around in layers.around(i).skip(1) {
                        if texts[around].entry(*component).or_default().insert(name) {
                            *votes[around].entry(*component).or_default() += weight;
                        }
                    }
                }
            }
            let own = normalize_component_key(&layer.node.name);
            for component in self.by_name.get(&own).into_iter().flatten() {
                if normalize_component_key(&self.components[*component].name) == own {
                    *votes[i].entry(*component).or_default() += 0.5;
                }
            }
        }
        let mut jobs = Vec::new();
        for (layer, votes) in votes.into_iter().enumerate() {
            let node = layers.all[layer].node;
            if node.node_type == "TEXT" || node.is_state_group {
                continue;
            }
            let mut votes: Vec<(usize, f32)> = votes.into_iter().filter(|(_, v)| *v >= 0.3).collect();
            votes.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
            jobs.extend(votes.into_iter().take(MAX_CANDIDATES).map(|(component, vote)| (layer, component, vote)));
        }
        self.search(layers, &jobs)
    }

    /// Fits each layer of `jobs` to its component, on all processors.
    fn search(&self, layers: &Layers<'_>, jobs: &[(usize, usize, f32)]) -> Result<Vec<OneFit>> {
        let next = AtomicUsize::new(0);
        let found = Mutex::new(Vec::new());
        let work = || {
            while let Some((layer, component, vote)) = jobs.get(next.fetch_add(1, Ordering::Relaxed)).copied() {
                let Some(fit) = fit(layers, &self.components[component].parts, layer) else {
                    continue;
                };
                // A component that is linked by name is right even if it has few texts.
                let is_linked = vote >= 5.0;
                if is_linked || (fit.has_proof && fit.score >= MIN_SCORE) {
                    let score = if is_linked { fit.score + 5.0 } else { fit.score };
                    let is_named = normalize_component_key(&layers.all[layer].node.name)
                        == normalize_component_key(&self.components[component].name);
                    let one = OneFit { layer, component, score, is_named, own: fit.own, shown: fit.shown, pairs: fit.pairs };
                    found.lock().unwrap_or_else(|e| e.into_inner()).push(one);
                }
            }
        };
        let threads = std::thread::available_parallelism().map_or(1, usize::from).min(jobs.len()).max(1);
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..threads)
                .map(|_| std::thread::Builder::new().stack_size(STACK_BYTES).spawn_scoped(scope, work))
                .collect();
            threads.into_iter().try_for_each(|t| t.map_err(|_| unreadable())?.join().map_err(|_| unreadable()))
        })?;
        Ok(found.into_inner().unwrap_or_else(|e| e.into_inner()))
    }

    #[allow(clippy::too_many_arguments)]
    fn answer(
        &self,
        parts: &Parts,
        stack: &Stack,
        children: &[Option<usize>],
        value: Value,
        node: &DesignNode,
        wanted: &[(Property, Setting)],
        set_by: &mut Vec<Hit>,
    ) -> Answer {
        if value == Value::Text {
            return match self.text(parts, stack.sure[0], node) {
                Ok(hit) => found(vec![hit], set_by),
                Err(why) => Answer::Refused { why },
            };
        }
        let mut hits: Vec<Hit> = Vec::new();
        let is_row = node.auto_layout.as_ref().is_some_and(|al| al.direction == AutoLayoutDirection::Horizontal);
        for (property, setting) in wanted {
            let hit = match self.set_in(parts, stack, *property, setting) {
                Ok(Some(hit)) => hit,
                Ok(None) if value == Value::Spacing => {
                    return match self.margins(parts, stack, children, *property, setting) {
                        Some(hits) => found(hits, set_by),
                        None => self.not_set(parts, stack),
                    };
                }
                Ok(None) => match self.edge(parts, stack, children, is_row, *property, setting) {
                    Some(hit) => hit,
                    None => return self.not_set(parts, stack),
                },
                Err(why) => return Answer::Refused { why },
            };
            // `opacity: 0.7` and white look like white at 70%.
            let through = match setting {
                Setting::Color(color) if !hit.agrees => parts.seen_through(hit.part, *color, node.opacity),
                _ => Vec::new(),
            };
            let same_look = through.into_iter().find_map(|color| {
                let hit = self.set(parts, hit.part, *property, &Setting::Color(color)).ok()??;
                hit.agrees.then_some(hit)
            });
            let hit = same_look.unwrap_or(hit);
            // `bg-white bg-opacity-10` are one color.
            let giver = parts.giver(hit.part, *property);
            let opacity = opacity_of(*property).zip(giver).filter(|(opacity, giver)| parts.giver(*giver, *opacity) == Some(*giver));
            let opacity = match (opacity, setting) {
                (Some((opacity, giver)), Setting::Color(color)) => {
                    let set = self.set(parts, giver, opacity, &Setting::Number(color.a));
                    set.or_else(|_| self.set(parts, giver, opacity, &Setting::Number(1.0))).ok().flatten()
                }
                _ => None,
            };
            // The color already counts with its opacity.
            let opacity = opacity.map(|opacity| Hit { agrees: hit.agrees, part: hit.part, ..opacity });
            hits.push(hit);
            hits.extend(opacity);
        }
        // A side without a value in the design may have one in the code: `p-4` sets all four.
        // What is inside at one edge says nothing about the others.
        let is_all_of_it = |part: &usize| stack.sure.contains(part) || stack.maybe.contains(part);
        let mut places: Vec<usize> = hits.iter().map(|hit| hit.part).filter(is_all_of_it).collect();
        places.dedup();
        let sides = full_values(value, node).into_iter().filter(|(property, _)| !wanted.iter().any(|(p, _)| p == property));
        for (property, setting) in sides {
            for part in &places {
                match self.set(parts, *part, property, &setting) {
                    Ok(Some(hit)) if !hit.agrees => hits.push(hit),
                    Err(why) => return Answer::Refused { why },
                    Ok(_) => {}
                }
            }
        }
        found(hits, set_by)
    }

    /// Like [`Self::set`] for a layer that is several elements inside each other.
    fn set_in(&self, parts: &Parts, stack: &Stack, property: Property, wanted: &Setting) -> SetBy {
        let mut best = Ok(None);
        for part in &stack.sure {
            match self.set(parts, *part, property, wanted) {
                Ok(Some(hit)) if hit.agrees => return Ok(Some(hit)),
                Ok(None) => {}
                // What is not known could be the value of the design.
                Err(Refusal::Unclear) => best = Err(Refusal::Unclear),
                found @ Ok(Some(_)) if !matches!(best, Ok(Some(_)) | Err(Refusal::Unclear)) => best = found,
                Err(why) if matches!(best, Ok(None)) => best = Err(why),
                _ => {}
            }
        }
        let inner = stack.maybe.iter().filter_map(|p| self.set(parts, *p, property, wanted).ok().flatten());
        inner.into_iter().find(|hit| hit.agrees).map_or(best, |hit| Ok(Some(hit)))
    }

    /// Children can keep the distance to the edge instead of their parent: the first or last one,
    /// or across the direction of the layout any of them.
    fn edge(
        &self,
        parts: &Parts,
        stack: &Stack,
        children: &[Option<usize>],
        is_row: bool,
        side: Property,
        wanted: &Setting,
    ) -> Option<Hit> {
        use Property::{MarginBottom, MarginLeft, MarginRight, MarginTop, PaddingBottom, PaddingLeft, PaddingRight, PaddingTop};
        let (is_first, is_along, properties) = match side {
            PaddingTop => (true, !is_row, [PaddingTop, MarginTop]),
            PaddingLeft => (true, is_row, [PaddingLeft, MarginLeft]),
            PaddingBottom => (false, !is_row, [PaddingBottom, MarginBottom]),
            PaddingRight => (false, is_row, [PaddingRight, MarginRight]),
            _ => return None,
        };
        let at_edge = match (is_along, is_first) {
            (false, _) => children,
            (true, true) => children.get(..1)?,
            (true, false) => children.get(children.len().checked_sub(1)?..)?,
        };
        let around = at_edge.iter().flatten().flat_map(|c| parts.around(*c).take_while(|p| !stack.sure.contains(p)));
        let mut found = around.flat_map(|p| properties.map(|property| self.set(parts, p, property, wanted)));
        found.find_map(|found| found.ok().flatten().filter(|hit| hit.agrees))
    }

    fn not_set(&self, parts: &Parts, stack: &Stack) -> Answer {
        let part = stack.element;
        if stack.sure.iter().any(|p| parts.parts[*p].is_open) {
            return Answer::Refused { why: Refusal::Calculated };
        }
        Answer::NotSet { element: self.spot(parts, part, parts.parts[part].place, How::Written) }
    }

    /// The one place that sets a property of a part, and whether it sets it as the design does.
    pub(super) fn set(&self, parts: &Parts, part: usize, property: Property, wanted: &Setting) -> SetBy {
        let sets = parts.strongest(part, property);
        if sets.is_empty() {
            return Ok(None);
        }
        let sure: Vec<&Set> = sets.iter().copied().filter(|s| s.is_sure).collect();
        if sure.iter().any(|s| s.setting == Setting::Unknown) {
            return Err(Refusal::Unclear);
        }
        // `text-white text-black`: which one wins is up to the order of the stylesheet.
        let is_other = |set: &&Set| !is_same(&set.setting, &sure[0].setting) && set.setting != sure[0].setting;
        if sure.iter().any(is_other) {
            return Err(Refusal::Ambiguous);
        }
        let as_wanted: Vec<&Set> = sets.iter().copied().filter(|s| parts.is_set_to(part, s, wanted)).collect();
        let agrees = !as_wanted.is_empty();
        let is_unclear = parts.is_unclear(part, property);
        if is_unclear && !agrees {
            return Err(Refusal::Unclear);
        }
        let mut choice = if agrees { as_wanted } else { sets };
        if choice.len() > 1 && choice.iter().any(|s| s.is_sure) {
            choice.retain(|s| s.is_sure);
        }
        choice.dedup_by_key(|s| s.text.place);
        match choice.as_slice() {
            [one] => match &one.setting {
                Setting::Percent(_) | Setting::Word(_) => Err(Refusal::Follows),
                _ => match self.spot_of(parts, part, one) {
                    Some(spot) => Ok(Some(Hit {
                        component: 0,
                        part,
                        property,
                        wanted: wanted.clone(),
                        agrees,
                        set: Some((*one).clone()),
                        text: one.text.clone(),
                        spot,
                        is_inherited: parts.giver(part, property) != Some(part),
                        is_unclear,
                    })),
                    None => Err(Refusal::Calculated),
                },
            },
            _ => Err(Refusal::Ambiguous),
        }
    }

    /// The space between children, when it is set by their margins or padding.
    fn margins(
        &self,
        parts: &Parts,
        stack: &Stack,
        children: &[Option<usize>],
        gap: Property,
        wanted: &Setting,
    ) -> Option<Vec<Hit>> {
        use Property::{MarginBottom, MarginLeft, MarginRight, MarginTop, PaddingBottom, PaddingLeft, PaddingRight, PaddingTop};
        let (after, before) = if gap == Property::GapY {
            ([MarginBottom, PaddingBottom], [MarginTop, PaddingTop])
        } else {
            ([MarginRight, PaddingRight], [MarginLeft, PaddingLeft])
        };
        let mut hits = Vec::new();
        for pair in children.windows(2) {
            let [Some(first), Some(second)] = pair else {
                return None;
            };
            // The child or a wrapper around it.
            let find = |child: usize, properties: [Property; 2]| {
                let up_to_part = parts.around(child).take_while(|p| !stack.sure.contains(p));
                up_to_part.flat_map(|p| properties.map(|property| (p, property))).find_map(|(p, property)| {
                    self.set(parts, p, property, wanted).ok().flatten()
                })
            };
            hits.push(find(*first, after).or_else(|| find(*second, before))?);
        }
        (!hits.is_empty()).then_some(hits)
    }

    fn text(&self, parts: &Parts, part: usize, node: &DesignNode) -> std::result::Result<Hit, Refusal> {
        let wanted = plain_text(node.text.as_deref().unwrap_or(""));
        let mut written = Vec::new();
        let mut has_other = false;
        for pieces in &parts.parts[part].texts {
            match pieces.as_slice() {
                [Some(text)] => written.push(text),
                _ => has_other = true,
            }
        }
        let is_wanted = |t: &&Text| plain_text(&t.text) == wanted;
        let same: Vec<&Text> = written.iter().copied().filter(is_wanted).collect();
        let (choice, agrees) = if same.is_empty() { (written, false) } else { (same, true) };
        match choice.as_slice() {
            [one] if agrees || !has_other => {
                let spot = self.spot_of_text(parts, part, one, How::Written).ok_or(Refusal::Calculated)?;
                Ok(Hit {
                    component: 0,
                    part,
                    property: Property::Display,
                    wanted: Setting::Word(node.text.clone().unwrap_or_default()),
                    agrees,
                    set: None,
                    text: (*one).clone(),
                    spot,
                    is_inherited: false,
                    is_unclear: false,
                })
            }
            [] | [_] => Err(Refusal::Calculated),
            _ => Err(Refusal::Ambiguous),
        }
    }

    fn spot_of(&self, parts: &Parts, part: usize, set: &Set) -> Option<Spot> {
        self.spot_of_text(parts, part, &set.text, if set.kind == Kind::Css { How::Css } else { How::Written })
    }

    fn spot_of_text(&self, parts: &Parts, part: usize, text: &Text, how: How) -> Option<Spot> {
        // The choice nearest to the design, such as `size="small"`, not the table behind it.
        let (mut text, mut how) = (text, how);
        while let Some(chosen) = &text.chosen {
            let options = chosen.options.iter().map(|(name, text)| (name.clone(), text.to_string()));
            how = How::Option { options: options.collect() };
            text = &chosen.key;
        }
        if let Some(default_of) = &text.default_of {
            let how = How::NewProp { prop: default_of.prop.clone(), default: default_of.text.to_string() };
            return Some(self.spot(parts, part, default_of.element, how));
        }
        Some(self.spot(parts, part, text.place?, how))
    }

    fn spot(&self, parts: &Parts, part: usize, place: Place, how: How) -> Spot {
        let file = &self.project.files[place.file];
        let (start, end) = (place.at.start as usize, place.at.end as usize);
        let before = file.src.get(..start).unwrap_or("");
        // CSS files and tables of values are no components, so the element that uses them counts.
        let is_code = self.project.is_in_component(place.file, place.at);
        let used = if is_code { place } else { parts.parts[part].place };
        let shared = self.project.shared(used.file, used.at);
        Spot {
            file: file.path.clone(),
            line: before.matches('\n').count() + 1,
            column: before.rsplit('\n').next().unwrap_or("").chars().count() + 1,
            start,
            end,
            code: file.src.get(start..end).unwrap_or("").to_string(),
            how,
            shared: shared.map(|(component, uses, places)| Shared { component, uses, places }),
        }
    }
}

/// A frame around a card has everything that the card has. The card is the component, not the frame
/// or the page with notes and further copies of it.
fn keep_tightest(found: Vec<OneFit>, layers: &Layers<'_>) -> Vec<OneFit> {
    let is_in = |layer: usize, outer: usize| layers.around(layer).any(|l| l == outer);
    let is_text = |layer: usize| layers.all[layer].node.node_type == "TEXT";
    let is_page = |outer: &OneFit| {
        let inside: Vec<&OneFit> = found
            .iter()
            .filter(|f| f.component == outer.component && f.layer != outer.layer && is_in(f.layer, outer.layer))
            .collect();
        // Two parts of one card cannot both be more than half of it.
        let copies: Vec<&&OneFit> = inside.iter().filter(|f| f.shown > outer.shown * 0.5).collect();
        let is_apart = |a: &OneFit, b: &OneFit| !is_in(a.layer, b.layer) && !is_in(b.layer, a.layer);
        if copies.iter().any(|a| copies.iter().any(|b| is_apart(a, b))) {
            return true;
        }
        let paired: BTreeSet<usize> = outer.pairs.iter().map(|(layer, _)| *layer).collect();
        inside.iter().any(|inner| {
            let has_more = outer.shown > inner.shown + 1.0;
            // A card can have only one frame in it and differ from the code, so its own looks are
            // not enough: the inner one looks like the card, or there are notes around it.
            let looks_like_it = inner.own > outer.own + 0.25;
            let is_note = |l: usize| is_text(l) && !paired.contains(&l) && is_in(l, outer.layer) && !is_in(l, inner.layer);
            !has_more && looks_like_it && (inner.own >= 0.5 || (0..layers.all.len()).any(is_note))
        })
    };
    let keep: Vec<bool> = found.iter().map(|outer| !is_page(outer)).collect();
    found.into_iter().zip(keep).filter_map(|(fit, keep)| keep.then_some(fit)).collect()
}

/// The elements that together are one layer.
struct Stack {
    /// The one that was found first, then those which wrap only it, and those in it that wrap
    /// everything the layer has inside.
    sure: Vec<usize>,
    /// Further ones inside that count only if they have the value of the design.
    maybe: Vec<usize>,
    /// The HTML element that stands for the layer.
    element: usize,
}

impl Stack {
    fn new(parts: &Parts, part: usize, layer: usize, pairs: &[(usize, usize)], layers: &Layers<'_>) -> Self {
        let holds = |outer: usize, inner: usize| parts.around(inner).any(|p| p == outer);
        let (inside, others): (Vec<&(usize, usize)>, Vec<_>) = pairs
            .iter()
            // The same element again, for another row of a list, says nothing about this one.
            .filter(|(l, other)| *l != layer && (layers.around(*l).any(|l| l == layer) || !holds(part, *other)))
            .partition(|(l, _)| layers.around(*l).any(|l| l == layer));
        let mut sure = vec![part];
        let mut maybe = Vec::new();
        let is_component = |p: usize| parts.parts[p].shape == Shape::Component;
        let wraps_only_it = |p: &usize| others.iter().all(|(_, other)| !holds(*p, *other));
        sure.extend(parts.around(part).skip(1).take_while(wraps_only_it));
        if let Some((_, first)) = inside.first() {
            let between: Vec<usize> = parts.around(*first).skip(1).take_while(|p| *p != part).collect();
            let holds_all = |p: &usize| inside.iter().all(|(_, other)| holds(*p, *other));
            sure.extend(between.into_iter().rev().take_while(holds_all));
        } else {
            // A component that is drawn as a whole: its outer element, and what that wraps.
            let mut last = part;
            while let Some(only) = parts.only_child(last) {
                if is_component(last) { sure.push(only) } else { maybe.push(only) }
                last = only;
            }
        }
        let element = if is_component(part) { sure.iter().copied().find(|p| !is_component(*p) && holds(part, *p)) } else { None };
        Self { element: element.unwrap_or(part), sure, maybe }
    }
}

/// `None` if nothing sets it.
type SetBy = std::result::Result<Option<Hit>, Refusal>;

fn found(hits: Vec<Hit>, set_by: &mut Vec<Hit>) -> Answer {
    let mut spots: Vec<Spot> = Vec::new();
    for hit in &hits {
        if !spots.contains(&hit.spot) {
            spots.push(hit.spot.clone());
        }
    }
    let agrees = hits.iter().all(|hit| hit.agrees);
    *set_by = hits;
    Answer::Found { spots, agrees }
}

struct OneFit {
    layer: usize,
    component: usize,
    score: f32,
    /// The layer has the name of the component.
    is_named: bool,
    own: f32,
    shown: f32,
    pairs: Vec<(usize, usize)>,
}

/// The components in all files. `known` are those of a file that did not change.
fn components<'c>(project: &Project, themes: &Themes, known: impl Fn(usize) -> Option<Vec<&'c Component>>) -> Vec<Component> {
    let eval = Eval::new(project);
    let builder = Builder { project, themes };
    let mut components = Vec::new();
    for (file, source) in project.files.iter().enumerate() {
        let Some(module) = &source.module else {
            continue;
        };
        if let Some(known) = known(file) {
            components.extend(known.into_iter().map(|c| Component { name: c.name.clone(), file, parts: c.parts.clone() }));
            continue;
        }
        let mut names: Vec<&String> = module.values.keys().collect();
        names.sort();
        for name in names {
            // `useQuotes` and `formatPrice` are no components.
            if name != "default" && !name.starts_with(|c: char| c.is_uppercase()) {
                continue;
            }
            let parts = eval.component(file, name).and_then(|nodes| builder.build(&nodes));
            if let Some(parts) = parts.filter(|p| !p.parts.is_empty()) {
                let name = project.shown_name(&(file, name.clone()));
                components.push(Component { name, file, parts: Arc::new(parts) });
            }
        }
    }
    components
}

/// The values of a layer that can be edited, and what the code should have for them. Empty where
/// the design has something that is no plain value.
fn values(
    node: &DesignNode,
    parent: Option<&DesignNode>,
    children: &[usize],
    layers: &Layers<'_>,
) -> Vec<(Value, Vec<(Property, Setting)>)> {
    let mut values = Vec::new();
    let is_text = node.node_type == "TEXT";
    let mut add = |value, wanted: Vec<(Property, Setting)>| values.push((value, wanted));
    if is_text && node.text.as_ref().is_some_and(|t| !t.trim().is_empty()) {
        add(Value::Text, vec![(Property::Display, Setting::Word(String::new()))]);
    }
    let is_drawn = matches!(node.node_type.as_str(), "FRAME" | "SYMBOL" | "INSTANCE" | "TEXT" | "RECTANGLE" | "ROUNDED_RECTANGLE" | "ELLIPSE");
    let has_fill = node.fills.iter().any(|f| !matches!(f, ponte_core::Paint::Solid { visible: false, .. }));
    if is_drawn && has_fill {
        let (value, property) =
            if is_text { (Value::TextColor, Property::TextColor) } else { (Value::Fill, Property::Background) };
        add(value, plain_fill(node).map(|c| (property, Setting::Color(c))).into_iter().collect());
    }
    if !is_text && !node.corner_radii.is_zero() {
        let r = node.corner_radii;
        let half = node.width.min(node.height) * 0.5;
        let corners = [
            (Property::RadiusTopLeft, r.top_left),
            (Property::RadiusTopRight, r.top_right),
            (Property::RadiusBottomRight, r.bottom_right),
            (Property::RadiusBottomLeft, r.bottom_left),
        ];
        // A radius of half the side or more is a full circle.
        let round = |r: f32| Setting::Px(if r >= half - 0.5 { 9999.0 } else { r });
        add(Value::CornerRadius, corners.into_iter().filter(|(_, r)| *r > 0.0).map(|(p, r)| (p, round(r))).collect());
    }
    if node.opacity < 0.999 {
        add(Value::Opacity, vec![(Property::Opacity, Setting::Number(node.opacity))]);
    }
    let around = parent.and_then(|p| p.auto_layout.as_ref()).filter(|_| !node.layout_child.absolute);
    for (axis, value, property, side) in
        [(0, Value::Width, Property::Width, node.width), (1, Value::Height, Property::Height, node.height)]
    {
        let fills = around.is_some_and(|al| {
            if al.main_axis() == axis { node.fills_main_axis() } else { node.fills_cross_axis() }
        });
        let follows = match node.text_sizing() {
            _ if !is_text => node.auto_layout.as_ref().is_some_and(|al| al.hugs(axis)) || node.is_group(),
            TextSizing::AutoWidth => true,
            TextSizing::AutoHeight => axis == 1,
            TextSizing::Fixed => false,
        };
        if side > 0.0 && !fills && !follows {
            add(value, vec![(property, Setting::Px(side))]);
        }
    }
    if let Some(al) = &node.auto_layout {
        let sides = [Property::PaddingTop, Property::PaddingRight, Property::PaddingBottom, Property::PaddingLeft];
        let padding = sides.into_iter().zip(al.padding).filter(|(_, p)| *p > 0.0);
        let padding: Vec<_> = padding.map(|(property, p)| (property, Setting::Px(p))).collect();
        if !padding.is_empty() {
            add(Value::Padding, padding);
        }
        let in_flow = children.iter().filter(|c| !layers.all[**c].node.layout_child.absolute).count();
        let is_automatic = al.primary_align.as_deref().is_some_and(|a| a.starts_with("SPACE_"));
        if in_flow > 1 && al.spacing != 0.0 && !is_automatic && al.direction != AutoLayoutDirection::Grid {
            let gap = if al.direction == AutoLayoutDirection::Horizontal { Property::GapX } else { Property::GapY };
            add(Value::Spacing, vec![(gap, Setting::Px(al.spacing))]);
        }
    }
    values
}

/// Like [`values`] for one value, with the sides that are 0.
pub(super) fn full_values(value: Value, node: &DesignNode) -> Vec<(Property, Setting)> {
    let four = |properties: [Property; 4], sides: [f32; 4]| {
        properties.into_iter().zip(sides).map(|(property, side)| (property, Setting::Px(side))).collect()
    };
    let color = |property| plain_fill(node).map(|c| (property, Setting::Color(c))).into_iter().collect();
    match value {
        Value::Fill => color(Property::Background),
        Value::TextColor => color(Property::TextColor),
        Value::Padding => {
            let sides = [Property::PaddingTop, Property::PaddingRight, Property::PaddingBottom, Property::PaddingLeft];
            four(sides, node.auto_layout.as_ref().map_or([0.0; 4], |al| al.padding))
        }
        Value::CornerRadius => {
            let r = node.corner_radii;
            let half = node.width.min(node.height) * 0.5;
            // A radius of half the side or more is a full circle.
            let radii = [r.top_left, r.top_right, r.bottom_right, r.bottom_left];
            let radii = radii.map(|r| if r > 0.0 && r >= half - 0.5 { 9999.0 } else { r });
            four([Property::RadiusTopLeft, Property::RadiusTopRight, Property::RadiusBottomRight, Property::RadiusBottomLeft], radii)
        }
        _ => Vec::new(),
    }
}

fn describe(value: Value, node: &DesignNode, wanted: &[(Property, Setting)]) -> String {
    if value == Value::Text {
        return node.text.clone().unwrap_or_default();
    }
    let mut texts: Vec<String> = wanted
        .iter()
        .map(|(_, setting)| match setting {
            Setting::Px(px) if *px >= 9999.0 => "round".into(),
            Setting::Px(px) => format!("{} px", (px * 10.0).round() / 10.0),
            Setting::Color(c) => color_name(*c),
            Setting::Number(n) => format!("{:.0}%", n * 100.0),
            _ => String::new(),
        })
        .collect();
    texts.dedup();
    if texts.is_empty() { "not a plain colour".into() } else { texts.join(", ") }
}
