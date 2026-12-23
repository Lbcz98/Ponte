//! Works out how the source has to change so that it shows other values. Nothing is written here:
//! the result is the new text of the files.
//!
//! Only the value itself is replaced: one class by another of the design system, one option of a
//! prop by another, a CSS value, or a text. Every change is tried out in memory. If anything other
//! than the wanted value looks different then, it is refused.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;

use ponte_core::{DesignNode, Guid, Result};
use serde::Serialize;

use super::classes::{best_step, value_name, Property, Setting, Theme};
use super::eval::{Chosen, DefaultOf, Place, Text};
use super::parts::{is_same, opacity_of, Kind, Parts, Set, Token};
use super::place::{full_values, Answer, Hit, Placed, Places, Refusal, Shared, Source, Value};
use super::syntax::Span;

/// A value that the code should have.
pub struct Wish<'a> {
    pub guid: Guid,
    pub value: Value,
    /// The layer with the value that it should have.
    pub to: &'a DesignNode,
}

/// One value that changes in the code.
#[derive(Debug, Clone, Serialize)]
pub struct Change {
    #[serde(serialize_with = "ponte_core::guid_as_text")]
    pub guid: Guid,
    pub layer: String,
    pub value: Value,
    pub file: String,
    /// From 1, before the change.
    pub line: usize,
    pub before: String,
    pub after: String,
    /// The component with this code, if it is used more than once: all of them change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared: Option<Shared>,
    /// It only counts while some condition holds, such as having the focus.
    pub is_conditional: bool,
    /// The colour that it has in dark mode. That one stays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dark: Option<String>,
    /// Others in the design system with the same value.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub same_value: Vec<String>,
    /// Why this can be the code of something else.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsure: Option<String>,
}

/// A value of the design, by its layer.
#[derive(Debug, Clone, Serialize)]
pub struct Named {
    #[serde(serialize_with = "ponte_core::guid_as_text")]
    pub guid: Guid,
    pub layer: String,
    pub value: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct NotChanged {
    #[serde(flatten)]
    pub what: Named,
    pub why: String,
}

/// The text of a file before and after all changes.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NewFile {
    /// Relative to the project.
    pub path: String,
    #[serde(skip)]
    pub before: String,
    #[serde(skip)]
    pub after: String,
    /// The lines that change, counted from 0: some in the old text, and some in the new one.
    #[serde(skip)]
    lines: Vec<(Range<usize>, Range<usize>)>,
}

/// Lines around a change in a diff.
const CONTEXT: usize = 3;

impl NewFile {
    fn new(path: &str, before: &str, after: String, edits: &[Edit]) -> Self {
        let line_of = |text: &str, at: usize| text[..at].matches('\n').count();
        let mut lines: Vec<(Range<usize>, Range<usize>)> = Vec::new();
        let mut moved = 0isize;
        for edit in edits {
            let start = (edit.start as isize + moved) as usize;
            let old = line_of(before, edit.start)..line_of(before, edit.end) + 1;
            let new = line_of(&after, start)..line_of(&after, start + edit.new.len()) + 1;
            moved += edit.new.len() as isize - (edit.end - edit.start) as isize;
            match lines.last_mut() {
                Some((last_old, last_new)) if old.start < last_old.end => {
                    (last_old.end, last_new.end) = (old.end.max(last_old.end), new.end.max(last_new.end));
                }
                _ => lines.push((old, new)),
            }
        }
        Self { path: path.into(), before: before.into(), after, lines }
    }

    /// A unified diff.
    pub fn diff(&self) -> String {
        let old: Vec<&str> = self.before.split_inclusive('\n').collect();
        let new: Vec<&str> = self.after.split_inclusive('\n').collect();
        let mut out = format!("--- a/{0}\n+++ b/{0}\n", self.path);
        let mut add = |sign: char, line: &str| {
            let end = if line.ends_with('\n') { "" } else { "\n\\ No newline at end of file\n" };
            out.push_str(&format!("{sign}{line}{end}"));
        };
        // Changes close to each other are shown together.
        for near in self.lines.chunk_by(|a, b| b.0.start <= a.0.end + 2 * CONTEXT) {
            let (first, last) = (&near[0], &near[near.len() - 1]);
            let from = first.0.start.saturating_sub(CONTEXT);
            let to = (last.0.end + CONTEXT).min(old.len());
            let new_from = first.1.start - (first.0.start - from);
            let new_len = last.1.end + (to - last.0.end) - new_from;
            add('@', &format!("@ -{},{} +{},{new_len} @@\n", from + 1, to - from, new_from + 1));
            let mut at = from;
            for (was, is) in near {
                old[at..was.start].iter().for_each(|line| add(' ', line));
                old[was.clone()].iter().for_each(|line| add('-', line));
                new[is.clone()].iter().for_each(|line| add('+', line));
                at = was.end;
            }
            old[at..to].iter().for_each(|line| add(' ', line));
        }
        out
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Plan {
    pub changes: Vec<Change>,
    /// The code already has these.
    pub same: Vec<Named>,
    pub refused: Vec<NotChanged>,
    /// Layers that are like the code now, and will not be any more.
    pub no_longer_same: Vec<Named>,
    pub files: Vec<NewFile>,
}

/// A piece of a file that is replaced.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Edit {
    file: usize,
    start: usize,
    end: usize,
    new: String,
}

impl Edit {
    fn clashes(&self, other: &Self) -> bool {
        if self == other || self.file != other.file {
            return false;
        }
        // Two props that are added to the same element.
        let prop = |edit: &Self| edit.new.split('=').next().map(|name| name.trim().to_string());
        if self.start == self.end && other.start == other.end {
            return self.start == other.start && prop(self) == prop(other);
        }
        self.start < other.end.max(other.start + 1) && other.start < self.end.max(self.start + 1)
    }
}

/// What one wish needs.
#[derive(Default)]
struct Rewrite {
    edits: Vec<Edit>,
    changes: Vec<Change>,
}

type Try<T> = std::result::Result<T, String>;

impl Source {
    /// How the code changes for `wishes`. `places` are the answers for the same layers.
    pub fn plan(&self, places: &Places, wishes: &[Wish<'_>]) -> Result<Plan> {
        let mut plan = Plan::default();
        let mut edits: Vec<Edit> = Vec::new();
        // Wishes for the rows of a list are the same edit, which has to be tried only once.
        let mut tried: BTreeMap<(Vec<Edit>, usize, Value), Try<()>> = BTreeMap::new();
        for wish in wishes {
            let Some(placed) = places.values.iter().find(|p| p.guid == wish.guid && p.value == wish.value) else {
                let what = Named { guid: wish.guid, layer: wish.to.name.clone(), value: wish.value };
                plan.refused.push(NotChanged { what, why: "the layer has no such value".into() });
                continue;
            };
            let mut targets = full_values(wish.value, wish.to);
            let is_possible = self.see_through(placed, &mut targets, wish.to);
            let rewrite = is_possible.and_then(|()| self.rewrite(placed, &targets, wish.to)).and_then(|rewrite| {
                let Some(first) = placed.set_by.first() else {
                    return Ok(rewrite);
                };
                let key = (rewrite.edits.clone(), first.component, wish.value);
                let is_ok = match tried.get(&key) {
                    Some(known) => known.clone(),
                    None => {
                        let is_ok = self.try_out(&rewrite.edits, placed, &targets, wish);
                        tried.insert(key, is_ok.clone());
                        is_ok
                    }
                };
                is_ok?;
                let clashes = |new: &Edit| edits.iter().any(|old| old.clashes(new));
                if rewrite.edits.iter().any(clashes) {
                    return Err("another layer wants a different value at the same place of the code".into());
                }
                Ok(rewrite)
            });
            match rewrite {
                Err(why) => plan.refused.push(NotChanged { what: named(placed), why }),
                Ok(rewrite) if rewrite.edits.is_empty() => plan.same.push(named(placed)),
                Ok(rewrite) => {
                    edits.extend(rewrite.edits);
                    plan.changes.extend(rewrite.changes);
                }
            }
        }
        edits.sort();
        edits.dedup();
        if edits.is_empty() {
            return Ok(plan);
        }
        let changed = self.apply(&edits);
        let after = self.with(&changed)?;
        let is_wished = |placed: &Placed| wishes.iter().any(|w| w.guid == placed.guid && w.value == placed.value);
        for placed in &places.values {
            let had_it = !placed.set_by.is_empty() && placed.set_by.iter().all(|hit| hit.agrees);
            if had_it && !is_wished(placed) && !placed.set_by.iter().all(|hit| after.still_sets(hit)) {
                plan.no_longer_same.push(named(placed));
            }
        }
        for (index, text) in changed {
            let file = &self.project.files[index];
            let own: Vec<Edit> = edits.iter().filter(|e| e.file == index).cloned().collect();
            plan.files.push(NewFile::new(&file.path, &file.src, text, &own));
        }
        Ok(plan)
    }

    fn apply(&self, edits: &[Edit]) -> BTreeMap<usize, String> {
        let mut sorted = edits.to_vec();
        sorted.sort();
        sorted.dedup();
        let mut files: BTreeMap<usize, String> = BTreeMap::new();
        for edit in sorted.iter().rev() {
            let text = files.entry(edit.file).or_insert_with(|| self.project.files[edit.file].src.to_string());
            text.replace_range(edit.start..edit.end, &edit.new);
        }
        files
    }

    /// Whether the code still gives a layer the value of the design.
    fn still_sets(&self, hit: &Hit) -> bool {
        let Some(component) = self.components.get(hit.component).filter(|c| hit.part < c.parts.parts.len()) else {
            return false;
        };
        let Some(_) = &hit.set else {
            return component.parts.parts[hit.part].texts.iter().any(|t| matches!(t.as_slice(), [Some(t)] if t.text == hit.text.text));
        };
        if matches!(hit.property, Property::BackgroundOpacity | Property::TextOpacity) {
            return true;
        }
        matches!(self.set(&component.parts, hit.part, hit.property, &hit.wanted), Ok(Some(now)) if now.agrees)
    }

    /// Applies the edits in memory. The value must be there, and nothing else may change.
    fn try_out(&self, edits: &[Edit], placed: &Placed, targets: &[(Property, Setting)], wish: &Wish<'_>) -> Try<()> {
        if edits.is_empty() {
            return Ok(());
        }
        let after = self.with(&self.apply(edits)).map_err(|e| e.to_string())?;
        let broken = || "the code could not be read any more after this change".to_string();
        if after.components.len() != self.components.len() {
            return Err(broken());
        }
        let is_text = wish.value == Value::Text;
        let mut may_change: BTreeSet<Property> = targets.iter().map(|(property, _)| *property).collect();
        may_change.extend(targets.iter().filter_map(|(property, _)| opacity_of(*property)));
        let meant = self.meant(edits, placed);
        for (old, new) in self.components.iter().zip(&after.components) {
            if (&old.name, old.file) != (&new.name, new.file) {
                return Err(broken());
            }
            if Arc::ptr_eq(&old.parts, &new.parts) {
                continue;
            }
            if old.parts.parts.len() != new.parts.parts.len() {
                return Err(format!("it would also change what else {} shows", old.name));
            }
            for part in 0..old.parts.parts.len() {
                let is_meant = meant.iter().any(|meant| meant.holds(&old.parts, part));
                let may_change = if !is_meant { MayChange::Nothing } else if is_text { MayChange::Text } else { MayChange::Only(&may_change) };
                let theme = self.theme_at(old.parts.parts[part].place.file);
                if let Some(other) = difference(&old.parts, &new.parts, part, &may_change, theme) {
                    return Err(format!("it would also change the {other} of {}", old.name));
                }
            }
        }
        let first = &placed.set_by[0];
        let parts = &after.components[first.component].parts;
        let is_there = if is_text {
            let wanted = collapse(wish.to.text.as_deref().unwrap_or(""));
            let is_wanted = |t: &Vec<Option<Text>>| matches!(t.as_slice(), [Some(t)] if collapse(&t.text) == wanted);
            parts.parts[first.part].texts.iter().any(is_wanted)
        } else {
            targets.iter().all(|(property, wanted)| {
                let Some(hit) = placed.set_by.iter().find(|hit| hit.property == *property) else {
                    return *wanted == Setting::Px(0.0);
                };
                match after.set(parts, hit.part, *property, wanted) {
                    Ok(Some(now)) => now.agrees && !now.is_unclear,
                    Ok(None) => *wanted == Setting::Px(0.0),
                    Err(_) => false,
                }
            })
        };
        if is_there { Ok(()) } else { Err("something else in the code overrules this value".into()) }
    }

    /// The elements that edits are made for.
    fn meant(&self, edits: &[Edit], placed: &Placed) -> Vec<Meant> {
        let mut all = Vec::new();
        for edit in edits {
            let at = Span { start: edit.start as u32, end: edit.end as u32 };
            let component = self.project.component_around(edit.file, at).map(|around| (edit.file, around));
            for hit in &placed.set_by {
                let parts = &self.components[hit.component].parts;
                let place = Meant::place(parts, hit.part, component);
                all.extend(place.map(|place| Meant { component, place, element: parts.parts[hit.part].place }));
            }
        }
        all
    }

    /// Colors for an element that is transparent as a whole in the code, but not in the design.
    fn see_through(&self, placed: &Placed, targets: &mut [(Property, Setting)], to: &DesignNode) -> Try<()> {
        for (property, wanted) in targets {
            let Some(hit) = placed.set_by.iter().find(|hit| hit.property == *property) else {
                continue;
            };
            let (Setting::Color(color), Some(set)) = (&*wanted, &hit.set) else {
                continue;
            };
            let parts = &self.components[hit.component].parts;
            if parts.is_set_to(hit.part, set, wanted) {
                continue;
            }
            if parts.has_unclear_opacity(hit.part) {
                return Err("the opacity of the whole element depends on its state".into());
            }
            match parts.seen_through(hit.part, *color, to.opacity).as_slice() {
                [] => {}
                [color] if color.a <= 1.005 => *wanted = Setting::Color(*color),
                _ => return Err("the opacity of the whole element is also different in the code".into()),
            }
        }
        Ok(())
    }

    fn rewrite(&self, placed: &Placed, targets: &[(Property, Setting)], to: &DesignNode) -> Try<Rewrite> {
        match &placed.answer {
            Answer::Refused { why } => return Err(why.reason().into()),
            Answer::NotSet { element } => {
                return Err(format!("nothing sets this in the code, see {}:{}", element.file, element.line));
            }
            Answer::Found { .. } => {}
        }
        if !matches!(placed.value, Value::Text | Value::TextColor | Value::Fill | Value::CornerRadius | Value::Padding) {
            return Err("only texts, colours, corners and padding can be written so far".into());
        }
        if placed.value == Value::Text {
            return self.rewrite_text(placed, to);
        }
        if targets.is_empty() {
            return Err("it is a gradient, a picture, a shader or several fills".into());
        }
        let mut rewrite = Rewrite::default();
        let mut done: Vec<Place> = Vec::new();
        for (property, wanted) in targets {
            let Some(hit) = placed.set_by.iter().find(|hit| hit.property == *property) else {
                // Checked in the end: another side may set this one, too.
                if *wanted == Setting::Px(0.0) || !done.is_empty() {
                    continue;
                }
                return Err("nothing sets one of its sides in the code".into());
            };
            let parts = &self.components[hit.component].parts;
            let set = hit.set.as_ref().ok_or("nothing sets this in the code")?;
            let place = set.text.place.ok_or("it is calculated or loaded while the page runs")?;
            if done.contains(&place) || parts.is_set_to(hit.part, set, wanted) {
                continue;
            }
            let is_shown_dark = |color| parts.is_dark(hit.part, *property, color);
            if is_shown_dark(wanted) || (!hit.agrees && is_shown_dark(&hit.wanted)) {
                return Err("the design shows the colour for dark mode, which stays as it is".into());
            }
            if parts.is_always_dark(hit.part) && !parts.dark(hit.part, *property).is_empty() {
                return Err("it is always shown in dark mode, where it has another colour".into());
            }
            if hit.is_unclear {
                return Err(Refusal::Unclear.reason().into());
            }
            if hit.is_inherited {
                return Err(format!(
                    "it is set on an element around this one, for everything in it, see {}:{}",
                    hit.spot.file, hit.spot.line
                ));
            }
            done.push(place);
            self.rewrite_set(placed, hit, set, targets, &mut rewrite)?;
        }
        Ok(rewrite)
    }

    /// Replaces the class, option or CSS value behind one hit.
    fn rewrite_set(
        &self,
        placed: &Placed,
        hit: &Hit,
        set: &Set,
        targets: &[(Property, Setting)],
        rewrite: &mut Rewrite,
    ) -> Try<()> {
        let parts = &self.components[hit.component].parts;
        // Everything that the same class or value sets.
        let mates: Vec<&Set> =
            parts.parts[hit.part].sets.iter().filter(|s| s.text.place == set.text.place && s.kind == set.kind).collect();
        let mut wanted: Vec<(Property, Setting)> = Vec::new();
        for mate in &mates {
            let target = targets.iter().find(|(property, _)| *property == mate.property);
            let setting = target.map_or(&mate.setting, |(_, setting)| setting);
            if !wanted.iter().any(|(property, _)| *property == mate.property) {
                wanted.push((mate.property, setting.clone()));
            }
        }
        if set.kind == Kind::Class && set.is_important {
            return Err(format!("`{}` is written so that it overrules everything else", set.text.text));
        }
        let theme = self.theme_at(set.text.place.map_or(self.components[hit.component].file, |place| place.file));
        if set.text.chosen.is_some() {
            return self.rewrite_option(placed, hit, set, &wanted, rewrite);
        }
        if set.kind != Kind::Class {
            let sides: Vec<Setting> = wanted.iter().map(|(_, setting)| setting.clone()).collect();
            let (new, same) = if set.text.is_number {
                match sides.as_slice() {
                    [Setting::Px(px)] => (px.to_string(), Vec::new()),
                    _ => return Err("this number cannot be changed".into()),
                }
            } else {
                theme.css_value(&set.text.text, &sides)?
            };
            return self.replace(placed, hit, &set.text, &new, same, rewrite);
        }
        if let [(_, Setting::Color(color))] = wanted.as_slice() {
            let opacity = opacity_of(hit.property)
                .and_then(|opacity| placed.set_by.iter().find(|h| h.property == opacity && h.part == hit.part));
            if opacity.and_then(|opacity| opacity.set.as_ref()).is_some_and(|opacity| opacity.is_sure != set.is_sure) {
                return Err("its opacity depends on something that happens while the page runs".into());
            }
            let (pick, share) = theme.color_classes(&set.text.text, *color, opacity.is_some())?;
            let mut new = pick.classes.join(" ");
            match (opacity, share) {
                (Some(opacity), Some(share)) => {
                    let old = opacity.set.as_ref().ok_or("its opacity is not a class")?;
                    if old.kind != Kind::Class || old.text.chosen.is_some() {
                        return Err("its opacity is not a plain class".into());
                    }
                    if *old.text.text != *share {
                        self.replace(placed, opacity, &old.text, &share, Vec::new(), rewrite)?;
                    }
                }
                (None, Some(share)) => new = format!("{new} {share}"),
                _ => {}
            }
            if *new == *set.text.text {
                return Ok(());
            }
            return self.replace(placed, hit, &set.text, &new, pick.same, rewrite);
        }
        let lengths = wanted.iter().map(|(property, setting)| match setting {
            Setting::Px(px) => Ok((*property, *px)),
            _ => Err(format!("`{}` cannot be changed", set.text.text)),
        });
        let pick = theme.length_classes(&set.text.text, &lengths.collect::<Try<Vec<_>>>()?)?;
        self.replace(placed, hit, &set.text, &pick.classes.join(" "), pick.same, rewrite)
    }

    /// Takes another option of a prop, such as `color="soft"`.
    fn rewrite_option(
        &self,
        placed: &Placed,
        hit: &Hit,
        set: &Set,
        wanted: &[(Property, Setting)],
        rewrite: &mut Rewrite,
    ) -> Try<()> {
        // From the table with the classes to the choice that is written in the code.
        let mut tables: Vec<&Chosen> = Vec::new();
        let mut choice = &set.text;
        while let Some(chosen) = &choice.chosen {
            tables.push(chosen);
            choice = &chosen.key;
        }
        let look_up = |name: &str| {
            let mut name = name.to_string();
            for table in tables.iter().rev() {
                name = table.options.iter().find(|(option, _)| *option == name)?.1.to_string();
            }
            Some(name)
        };
        let old = look_up(&choice.text).ok_or("this option is not in its table")?;
        let is_wanted = |property: Property, setting: &Setting| {
            wanted.iter().find(|(p, _)| *p == property).map(|(_, wanted)| is_same(setting, wanted))
        };
        // Whether an option sets all that is wanted and is like the old one in everything else.
        let theme = self.theme_at(set.text.place.map_or(self.components[hit.component].file, |place| place.file));
        let fits = |text: &str| {
            if set.kind != Kind::Class {
                let single = theme.single(text);
                return single.is_some_and(|setting| wanted.len() == 1 && is_same(&setting, &wanted[0].1));
            }
            let differs = |a: &str, b: &str| {
                let other: Vec<&str> = b.split_whitespace().collect();
                let own = a.split_whitespace().filter(|class| !other.contains(class));
                own.flat_map(|class| {
                    let known = theme.class(class);
                    let is_other = known.sets.is_empty() || !known.is_always || known.is_important;
                    if is_other { vec![None] } else { known.sets.into_iter().map(|(p, _)| is_wanted(p, &Setting::Unknown)).collect() }
                })
                .any(|known| known.is_none())
            };
            let sets: Vec<(Property, Setting)> = 
                text.split_whitespace().map(|class| theme.class(class)).filter(|known| known.is_always).flat_map(|known| known.sets).collect();
            let has_all = wanted.iter().all(|(property, setting)| {
                sets.iter().rev().find(|(p, _)| p == property).is_some_and(|(_, own)| is_same(own, setting))
            });
            has_all && !differs(text, &old) && !differs(&old, text)
        };
        let options = &tables.last().ok_or("this option is not in its table")?.options;
        let fitting = options.iter().filter(|(name, _)| look_up(name).is_some_and(|text| fits(&text)));
        let Some((new, same)) = best_step(fitting.map(|(name, _)| (name, 0.0, true)), &choice.text) else {
            let names: Vec<&str> = options.iter().map(|(name, _)| name.as_str()).collect();
            let mut values: Vec<String> = wanted.iter().map(|(_, setting)| value_name(setting)).collect();
            values.dedup();
            return Err(format!("no option changes only this to {}. There are {}", values.join(", "), names.join(", ")));
        };
        self.replace(placed, hit, choice, &new, same, rewrite)
    }

    /// Replaces a written text, or adds the prop whose default it is.
    fn replace(&self, placed: &Placed, hit: &Hit, old: &Text, new: &str, same: Vec<String>, rewrite: &mut Rewrite) -> Try<()> {
        if new.contains(is_unseen) {
            return Err("it has characters that cannot be seen".into());
        }
        if new.contains(['"', '\'', '`', '\\', '{', '}', '<', '>']) {
            return Err(format!("`{new}` has characters with a meaning of their own in code"));
        }
        let (edit, before, after) = if let Some(default_of) = &old.default_of {
            let all = &default_of.text;
            // Only one class of a default changes, the others stay.
            let words = all.split(' ').map(|word| if *word == *old.text { new } else { word });
            let value = if **all == *old.text { new.to_string() } else { words.collect::<Vec<_>>().join(" ") };
            let (edit, prop) = self.add_prop(default_of, &value, old.is_number)?;
            (edit, format!("`{all}` by default"), prop)
        } else {
            let place = old.place.ok_or("it is calculated or loaded while the page runs")?;
            let (start, end) = (place.at.start as usize, place.at.end as usize);
            let src = &self.project.files[place.file].src;
            if src.get(start..end) != Some(&*old.text) {
                return Err("it is written in another form in the code".into());
            }
            (Edit { file: place.file, start, end, new: new.into() }, old.text.to_string(), new.to_string())
        };
        let mut dark: Vec<&str> = Vec::new();
        for set in self.components[hit.component].parts.dark(hit.part, hit.property) {
            if hit.set.is_some() && !dark.contains(&&*set.text.text) {
                dark.push(&set.text.text);
            }
        }
        let before_edit = &self.project.files[edit.file].src[..edit.start];
        rewrite.changes.push(Change {
            guid: placed.guid,
            layer: placed.layer.clone(),
            value: placed.value,
            file: hit.spot.file.clone(),
            line: before_edit.matches('\n').count() + 1,
            before,
            after,
            shared: hit.spot.shared.clone(),
            is_conditional: hit.set.as_ref().is_some_and(|set| !set.is_sure),
            dark: (!dark.is_empty()).then(|| dark.join(" ")),
            same_value: same,
            unsure: None,
        });
        rewrite.edits.push(edit);
        Ok(())
    }

    /// Writes a prop after the name of an element, on a line of its own if the others are.
    fn add_prop(&self, default_of: &DefaultOf, value: &str, is_number: bool) -> Try<(Edit, String)> {
        let DefaultOf { prop, element, .. } = default_of;
        let src = &self.project.files[element.file].src;
        let (start, end) = (element.at.start as usize, element.at.end as usize);
        let tag = src.get(start..end).and_then(|tag| tag.strip_prefix('<')).ok_or("the element could not be read")?;
        let name = tag.find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '_' | '$' | '-'))).unwrap_or(tag.len());
        let rest = &tag[name..];
        if name == 0 || rest.starts_with('<') {
            return Err("the prop cannot be added to this element".into());
        }
        let prop = if is_number { format!("{prop}={{{value}}}") } else { format!("{prop}=\"{value}\"") };
        let space = &rest[..rest.len() - rest.trim_start().len()];
        let has_props = !rest.trim_start().starts_with(['/', '>']);
        let gap = if space.contains('\n') && has_props { space } else { " " };
        let at = start + 1 + name;
        Ok((Edit { file: element.file, start: at, end: at, new: format!("{gap}{prop}") }, prop))
    }

    fn rewrite_text(&self, placed: &Placed, to: &DesignNode) -> Try<Rewrite> {
        let hit = placed.set_by.first().ok_or("nothing sets this in the code")?;
        let wanted = to.text.as_deref().unwrap_or("").trim();
        let mut rewrite = Rewrite::default();
        // CSS can show a text in capitals, so that alone is no difference.
        if collapse(wanted).to_lowercase() == collapse(&hit.text.text).to_lowercase() {
            return Ok(rewrite);
        }
        if wanted.is_empty() {
            return Err("an empty text cannot be written".into());
        }
        if wanted.contains(['\n', '\u{2028}']) {
            return Err("it has more than one line".into());
        }
        if hit.text.chosen.is_some() {
            return Err("it is one of several fixed options".into());
        }
        let mut old = hit.text.clone();
        if let (Some(place), None) = (old.place, &old.default_of) {
            // Text between tags may go over several lines, which count as one space.
            let src = &self.project.files[place.file].src;
            let written = src.get(place.at.start as usize..place.at.end as usize).unwrap_or("");
            if collapse(written) == collapse(&old.text) {
                old.text = written.into();
            }
        }
        // `&amp;` would become something else.
        if wanted.contains('&') && wanted.contains(';') {
            return Err("it has characters with a meaning of their own in code".into());
        }
        let (lead, tail) = {
            let text = &*old.text;
            let trimmed = text.trim();
            let start = text.len() - text.trim_start().len();
            (text[..start].to_string(), if trimmed.is_empty() { String::new() } else { text[start + trimmed.len()..].to_string() })
        };
        self.replace(placed, hit, &old, &format!("{lead}{wanted}{tail}"), Vec::new(), &mut rewrite)?;
        Ok(rewrite)
    }
}

fn named(placed: &Placed) -> Named {
    Named { guid: placed.guid, layer: placed.layer.clone(), value: placed.value }
}

/// Control characters, and those without a width or that turn the direction of a text around. They
/// make code look like something else than it is.
fn is_unseen(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
                | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}'
        )
}

/// With single spaces.
fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// An element that a change is made for. A component that is used often shows it often.
struct Meant {
    /// The file and range of the component with the edited code. `None` for a stylesheet or a table.
    component: Option<(usize, Span)>,
    /// The element of that component that shows the part, which can be another component in it.
    place: Place,
    /// The element itself. A component can have several that follow the same prop.
    element: Place,
}

impl Meant {
    fn place(parts: &Parts, part: usize, component: Option<(usize, Span)>) -> Option<Place> {
        let Some((file, around)) = component else {
            return Some(parts.parts[part].place);
        };
        let is_in = |place: &Place| place.file == file && around.start <= place.at.start && place.at.end <= around.end;
        parts.around(part).map(|p| parts.parts[p].place).find(is_in)
    }

    fn holds(&self, parts: &Parts, part: usize) -> bool {
        parts.parts[part].place == self.element && Self::place(parts, part, self.component) == Some(self.place)
    }
}

enum MayChange<'a> {
    Nothing,
    Text,
    Only(&'a BTreeSet<Property>),
}

/// The first thing about a part that is not the same in two versions of a component, apart from
/// what may change.
fn difference(old: &Parts, new: &Parts, part: usize, may_change: &MayChange<'_>, theme: &Theme) -> Option<String> {
    let may = |property: &Property| matches!(may_change, MayChange::Only(properties) if properties.contains(property));
    let sets = |parts: &Parts| -> Vec<(Property, Setting, Kind, bool, bool)> {
        let others = parts.parts[part].sets.iter().filter(|s| !may(&s.property));
        others.map(|s| (s.property, s.setting.clone(), s.kind, s.is_sure, s.is_important)).collect()
    };
    let (a, b) = (sets(old), sets(new));
    if a != b {
        let changed = a.iter().chain(&b).find(|set| !(a.contains(set) && b.contains(set)));
        return Some(changed.map_or("layout".into(), |(property, ..)| property.name()));
    }
    let texts = |parts: &Parts| -> Vec<Vec<Option<Arc<str>>>> {
        parts.parts[part].texts.iter().map(|pieces| pieces.iter().map(|t| t.as_ref().map(|t| t.text.clone())).collect()).collect()
    };
    if !matches!(may_change, MayChange::Text) && texts(old) != texts(new) {
        return Some("text".into());
    }
    let (was, is) = (&old.parts[part], &new.parts[part]);
    if (&was.name, was.is_open, was.others, was.shape) != (&is.name, is.is_open, is.others, is.shape) {
        return Some("behaviour".into());
    }
    // Shadows, borders and everything else that has no property of its own here.
    let is_meant = |token: &&Token| {
        let known = match token.kind {
            Kind::Style => {
                let (name, value) = token.text.split_once(": ").unwrap_or((&token.text, ""));
                theme.declaration(name, value)
            }
            _ => Some(theme.class(&token.text)).filter(|known| known.is_always).map(|known| known.sets).unwrap_or_default(),
        };
        !known.is_empty() && known.iter().all(|(property, _)| may(property))
    };
    let is_new = |token: &&Token, others: &[Token]| !others.contains(token);
    let gone = was.tokens.iter().filter(|token| is_new(token, &is.tokens));
    let added = is.tokens.iter().filter(|token| is_new(token, &was.tokens));
    if !gone.chain(added).all(|token| is_meant(&token)) {
        return Some("look".into());
    }
    // The colour of an element is also that of the texts in it.
    let color = |parts: &Parts| -> Vec<(Setting, bool)> {
        parts.sets(part, Property::TextColor).into_iter().map(|s| (s.setting.clone(), s.is_sure)).collect()
    };
    let has_text = !was.texts.is_empty() && matches!(may_change, MayChange::Nothing);
    (has_text && color(old) != color(new)).then(|| Property::TextColor.name())
}
