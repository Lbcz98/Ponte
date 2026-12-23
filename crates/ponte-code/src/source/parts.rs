//! A component as boxes, texts and pictures, with everything that sets how they look.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use ponte_core::Color;

use super::classes::{names_without_class, Property, Setting, Themes};
use super::eval::{Node, Object, Place, Text, Value};
use super::project::Project;
use super::syntax::Span;

/// More parts than this are not compared with a design.
const MAX_PARTS: usize = 6_000;
/// Lists of parts. Each part has one, and each possibility.
const MAX_LISTS: usize = 10 * MAX_PARTS;
/// Values looked at in the classes or props of one element.
const MAX_VALUES: usize = 5_000;
/// Classes and what they set, for all parts together.
const MAX_SETS: usize = 200_000;

/// Where a value stands. A style wins over the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Css,
    Class,
    Style,
}

/// One value that the code gives to a property.
#[derive(Debug, Clone)]
pub struct Set {
    pub property: Property,
    pub setting: Setting,
    pub kind: Kind,
    /// The class or value, with the choice that led to it.
    pub text: Text,
    /// `false` when it depends on what happens while the page runs, or on the window.
    pub is_sure: bool,
    pub is_important: bool,
    /// How many properties the same class sets. `px-2` wins over `p-4`.
    pub breadth: usize,
}

impl Set {
    /// The higher one wins.
    fn level(&self) -> u8 {
        if self.is_important { 2 } else { u8::from(self.kind == Kind::Style) }
    }

    /// Whether this one never counts next to `other`, which always does.
    fn loses_to(&self, other: &Self) -> bool {
        let both_classes = self.kind == Kind::Class && other.kind == Kind::Class;
        (self.level(), if both_classes { other.breadth } else { 0 }) < (other.level(), if both_classes { self.breadth } else { 0 })
    }
}

/// A class or a style as it is written, whether or not it is known.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub text: Box<str>,
    pub kind: Kind,
    pub is_sure: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// An element with others in it, or none.
    Box,
    Text,
    /// An image, icon, or something else that is drawn as a whole.
    Picture,
    /// All that a component shows.
    Component,
}

#[derive(Debug)]
pub struct Part {
    pub shape: Shape,
    /// The tag or component.
    pub name: String,
    /// The opening tag. For text next to elements: of the element around it.
    pub place: Place,
    pub parent: Option<usize>,
    pub sets: Vec<Set>,
    /// Colours that only count in dark mode.
    pub dark: Vec<Set>,
    pub tokens: Vec<Token>,
    /// Stands for all its other props.
    pub others: u64,
    /// It is always there once, as far as the element around it is.
    pub is_certain: bool,
    /// Some of its classes or styles are calculated.
    pub is_open: bool,
    /// For texts: what it may say. A missing piece is calculated or loaded.
    pub texts: Vec<Vec<Option<Text>>>,
    /// Its list of children.
    pub children: usize,
}

#[derive(Debug)]
pub enum Item {
    Part(usize),
    /// One of these lists.
    OneOf(Vec<usize>),
    /// This list any number of times.
    Repeat(usize),
}

#[derive(Debug, Default)]
pub struct Parts {
    pub parts: Vec<Part>,
    pub lists: Vec<Vec<Item>>,
    /// How many classes and values there are in all of them.
    sets_seen: usize,
    /// How often an element was compared with what those around it set for it.
    compared: usize,
    /// While it is built: the classes of the elements around, and how many of these have each.
    classes_around: HashMap<Box<str>, usize>,
}

/// The pieces of a text, or `None` if there is something else in it, or more than are `left`.
fn text_pieces(nodes: &[Node], left: &mut usize) -> Option<Vec<Option<Text>>> {
    let mut pieces = Vec::new();
    for node in nodes {
        *left = left.checked_sub(1)?;
        match node {
            Node::Text(text) => pieces.push(Some(text.clone())),
            Node::Data => pieces.push(None),
            Node::OneOf(choices) => {
                choices.iter().try_for_each(|c| text_pieces(c, left).map(|_| ()))?;
                pieces.push(None);
            }
            Node::Element { .. } | Node::Component { .. } | Node::Repeat(_) => return None,
        }
    }
    Some(pieces)
}

/// The possible texts of an element that has nothing else in it.
fn texts(nodes: &[Node]) -> Option<Vec<Vec<Option<Text>>>> {
    let mut left = MAX_PARTS;
    let left = &mut left;
    match nodes {
        [] => None,
        [Node::OneOf(choices)] => {
            let mut texts = Vec::new();
            for choice in choices.iter().filter(|c| !c.is_empty()) {
                texts.push(text_pieces(choice, left)?);
            }
            (!texts.is_empty()).then_some(texts)
        }
        nodes => Some(vec![text_pieces(nodes, left)?]),
    }
}

pub struct Builder<'a> {
    pub project: &'a Project,
    pub themes: &'a Themes,
}

/// What the props of an element set.
#[derive(Default)]
struct Looks {
    sets: Vec<Set>,
    dark: Vec<Set>,
    tokens: Vec<Token>,
    is_open: bool,
    /// What it sets for elements in it, by their tag: `[&>p]:p-4`. The last one says if it is important.
    inside: Vec<(String, Property, bool)>,
}

/// Comparisons of elements with what those around them set, for one component.
const MAX_COMPARED: usize = 5_000_000;

/// Colours for dark mode that are remembered for one property of an element.
const MAX_DARK: usize = 8;

impl Looks {
    /// Where something that is set belongs.
    fn sets_for(&mut self, property: Property, is_dark: bool) -> &mut Vec<Set> {
        if !is_dark {
            return &mut self.sets;
        }
        // Many stylesheets can have one. The last one is most likely to count.
        let known = self.dark.iter().filter(|set| set.property == property).count();
        if known >= MAX_DARK
            && let Some(first) = self.dark.iter().position(|set| set.property == property)
        {
            self.dark.remove(first);
        }
        &mut self.dark
    }
}

impl Part {
    fn new(shape: Shape, name: &str, place: Place, parent: Option<usize>, is_certain: bool) -> Self {
        let (sets, dark, tokens, texts) = Default::default();
        Self { shape, name: name.into(), place, parent, sets, dark, tokens, others: 0, is_certain, is_open: false, texts, children: 0 }
    }
}

impl Builder<'_> {
    /// `None` if it is too large.
    pub fn build(&self, nodes: &[Node]) -> Option<Parts> {
        let mut parts = Parts::default();
        parts.lists.push(Vec::new());
        let items = self.items(nodes, None, true, &mut parts)?;
        parts.lists[0] = items;
        Some(parts)
    }

    fn list(&self, nodes: &[Node], parent: Option<usize>, is_certain: bool, parts: &mut Parts) -> Option<usize> {
        let items = self.items(nodes, parent, is_certain, parts)?;
        parts.lists.push(items);
        Some(parts.lists.len() - 1)
    }

    fn items(&self, nodes: &[Node], parent: Option<usize>, is_certain: bool, parts: &mut Parts) -> Option<Vec<Item>> {
        let mut items = Vec::new();
        for node in nodes {
            if parts.parts.len() >= MAX_PARTS || parts.lists.len() >= MAX_LISTS || parts.sets_seen >= MAX_SETS {
                return None;
            }
            let index = parts.parts.len();
            match node {
                Node::Element { tag, place, props, children } => {
                    if matches!(&**tag, "script" | "style" | "br" | "link" | "meta") {
                        continue;
                    }
                    let is_picture = matches!(&**tag, "svg" | "img" | "video" | "canvas" | "iframe" | "picture");
                    let Looks { sets, dark, tokens, is_open, inside } = self.looks(tag, *place, props, &parts.classes_around);
                    parts.sets_seen += sets.len() + dark.len() + tokens.len();
                    // `<span style={{ width, height }}>{svg}</span>` is an icon, not a text.
                    let has = |property| sets.iter().any(|s| s.property == property);
                    let is_loaded = !children.is_empty() && children.iter().all(|c| matches!(c, Node::Data));
                    let is_picture = is_picture
                        || (is_loaded && has(Property::Width) && has(Property::Height) && !has(Property::FontSize));
                    let texts = texts(children).filter(|_| !is_picture);
                    let shape = match (&texts, is_picture) {
                        (_, true) => Shape::Picture,
                        (Some(_), _) => Shape::Text,
                        _ => Shape::Box,
                    };
                    let inner: &[Node] = if shape == Shape::Box { children } else { &[] };
                    let (texts, others) = (texts.unwrap_or_default(), hash_props(props));
                    let part = Part::new(shape, tag, *place, parent, is_certain);
                    let classes = tokens.iter().filter(|token| token.kind == Kind::Class && !inner.is_empty());
                    let classes: Vec<Box<str>> = classes.map(|token| token.text.clone()).collect();
                    for class in &classes {
                        *parts.classes_around.entry(class.clone()).or_default() += 1;
                    }
                    parts.parts.push(Part { sets, dark, tokens, others, is_open, texts, ..part });
                    parts.parts[index].children = self.list(inner, Some(index), true, parts)?;
                    for class in classes {
                        if let Entry::Occupied(mut count) = parts.classes_around.entry(class) {
                            *count.get_mut() -= 1;
                            if *count.get() == 0 {
                                count.remove();
                            }
                        }
                    }
                    parts.set_inside(index, &inside)?;
                    items.push(Item::Part(index));
                }
                Node::Component { name, place, inner } => {
                    parts.parts.push(Part::new(Shape::Component, name, *place, parent, is_certain));
                    parts.parts[index].children = self.list(inner, Some(index), true, parts)?;
                    items.push(Item::Part(index));
                }
                // Text next to elements.
                Node::Text(_) | Node::Data => {
                    let piece = if let Node::Text(text) = node { Some(text.clone()) } else { None };
                    let place = parent.map(|p| parts.parts[p].place).or(piece.as_ref().and_then(|t| t.place));
                    let Some(place) = place else {
                        continue;
                    };
                    let part = Part::new(Shape::Text, "#text", place, parent, is_certain);
                    parts.parts.push(Part { texts: vec![vec![piece]], ..part });
                    parts.parts[index].children = self.list(&[], Some(index), true, parts)?;
                    items.push(Item::Part(index));
                }
                Node::OneOf(choices) => {
                    let lists = choices.iter().filter(|c| !c.is_empty()).map(|c| self.list(c, parent, false, parts));
                    items.push(Item::OneOf(lists.collect::<Option<_>>()?));
                }
                Node::Repeat(nodes) => items.push(Item::Repeat(self.list(nodes, parent, false, parts)?)),
            }
        }
        Some(items)
    }

    fn looks(&self, tag: &str, element: Place, props: &Object, around: &HashMap<Box<str>, usize>) -> Looks {
        let mut looks = Looks { is_open: props.is_open, ..Looks::default() };
        let theme = self.themes.of(&self.project.files[element.file].path);
        for name in ["className", "class"] {
            let mut classes = Vec::new();
            looks.is_open |= !self.classes(&props.get(name), true, &mut classes);
            for (text, is_sure) in classes {
                let mut known = theme.class(&text.text);
                if known.is_guess && self.project.is_own_class(element.file, &text.text) {
                    known.sets.clear();
                }
                for (tag, (property, _)) in known.inside.iter().flat_map(|tag| known.sets.iter().map(move |set| (tag, set))) {
                    let set = (tag.clone(), *property, known.is_important);
                    if !looks.inside.contains(&set) {
                        looks.inside.push(set);
                    }
                }
                for (property, setting) in known.sets.iter().filter(|_| known.is_for_itself) {
                    let is_dark = known.is_dark && property.is_color();
                    let to = looks.sets_for(*property, is_dark);
                    to.push(Set {
                        property: *property,
                        setting: if known.is_always || is_dark { setting.clone() } else { Setting::Unknown },
                        kind: Kind::Class,
                        text: text.clone(),
                        is_sure: is_sure && known.is_always,
                        is_important: known.is_important,
                        // A size and a colour both start with `text-`, and neither wins over the other.
                        breadth: if matches!(property, Property::FontSize | Property::TextColor) { 1 } else { known.sets.len() },
                    });
                }
                for (file, rule, is_loaded) in self.project.css_of(element.file, &text.text) {
                    let at = Span { start: rule.value.start as u32, end: rule.value.end as u32 };
                    let value = self.project.files[file].src.get(rule.value.clone()).unwrap_or("").into();
                    let place = Some(Place { file, at });
                    let to = looks.sets_for(rule.property, rule.is_dark && is_loaded);
                    to.push(Set {
                        property: rule.property,
                        setting: if is_loaded { rule.setting.clone() } else { Setting::Unknown },
                        kind: Kind::Css,
                        text: Text { text: value, is_number: false, place, chosen: None, default_of: None },
                        is_sure: is_sure && rule.is_always && is_loaded,
                        is_important: rule.is_important,
                        breadth: 1,
                    });
                }
                looks.tokens.push(Token { text: (&*text.text).into(), kind: Kind::Class, is_sure });
            }
        }
        let id = match props.get("id") {
            Value::Text(id) => Some(id.text),
            _ => None,
        };
        let names = names_without_class(tag, id.as_deref(), props.fields.iter().map(|(name, _)| name.as_str()));
        let mut seen = HashSet::new();
        for (file, rule, is_loaded) in self.project.css_without_class(element.file, &names, around) {
            let is_dark = rule.is_dark && is_loaded;
            // Many stylesheets can say the same: that it is not known.
            if !is_dark && !seen.insert((rule.property, rule.is_important)) {
                continue;
            }
            let place = Some(Place { file, at: Span { start: rule.value.start as u32, end: rule.value.end as u32 } });
            let value = self.project.files[file].src.get(rule.value.clone()).filter(|_| is_dark).unwrap_or("").into();
            let to = looks.sets_for(rule.property, is_dark);
            to.push(Set {
                property: rule.property,
                setting: if is_dark { rule.setting.clone() } else { Setting::Unknown },
                kind: Kind::Css,
                text: Text { text: value, is_number: false, place, chosen: None, default_of: None },
                is_sure: false,
                is_important: rule.is_important,
                breadth: 1,
            });
        }
        let style = props.get("style");
        for object in style.each() {
            match object {
                Value::Object(object) => {
                    looks.is_open |= object.is_open;
                    let is_only = style.each().len() == 1;
                    for (i, (name, value)) in object.fields.iter().enumerate() {
                        // The last one of the same name counts.
                        if object.fields[i + 1..].iter().all(|(other, _)| other != name) {
                            self.declare(name, value, element, is_only, &mut looks);
                        }
                    }
                }
                Value::Nothing | Value::Bool(_) => {}
                _ => looks.is_open = true,
            }
        }
        if matches!(tag, "img" | "svg" | "video" | "canvas" | "iframe") {
            for name in ["width", "height"] {
                let is_size = |s: &Set| s.kind == Kind::Style && matches!(s.property, Property::Width | Property::Height);
                if !looks.sets.iter().any(is_size) {
                    let is_open = looks.is_open;
                    self.declare(name, &props.get(name), element, true, &mut looks);
                    looks.is_open = is_open;
                }
            }
        }
        looks
    }

    /// Adds what one style sets.
    fn declare(&self, name: &str, value: &Value, element: Place, is_sure: bool, looks: &mut Looks) {
        let theme = self.themes.of(&self.project.files[element.file].path);
        let is_sure = is_sure && value.each().len() == 1;
        for value in value.each() {
            let (css, text) = match value {
                Value::Text(text) => {
                    // React adds `px` to numbers, except where a number has its own meaning.
                    let has_unit = matches!(name, "opacity" | "fontWeight" | "lineHeight" | "flex" | "zIndex");
                    let css = if text.is_number && !has_unit { format!("{}px", text.text) } else { text.text.to_string() };
                    (css, text.clone())
                }
                Value::Nothing | Value::Bool(_) => continue,
                // It is set to something, so that it overrules the classes.
                _ => {
                    looks.is_open = true;
                    let text = Text { text: "".into(), is_number: false, place: None, chosen: None, default_of: None };
                    ("calc()".into(), text)
                }
            };
            looks.sets.extend(theme.declaration(name, &css).into_iter().map(|(property, setting)| {
                Set { property, setting, kind: Kind::Style, text: text.clone(), is_sure, is_important: false, breadth: 1 }
            }));
            looks.tokens.push(Token { text: format!("{name}: {css}").into(), kind: Kind::Style, is_sure });
        }
    }

    /// Splits a `className` into classes, each with its own place. Whether all of it is known.
    fn classes(&self, value: &Value, is_sure: bool, classes: &mut Vec<(Text, bool)>) -> bool {
        self.classes_and_edges(value, is_sure, classes).0
    }

    /// The same, and how the value starts and ends.
    fn classes_and_edges(&self, value: &Value, is_sure: bool, classes: &mut Vec<(Text, bool)>) -> (bool, Edges) {
        if classes.len() > MAX_VALUES {
            return (false, Edges { starts: true, ends: true, is_empty: false });
        }
        match value {
            Value::Text(text) => {
                self.split(text, is_sure, classes);
                let is_part = |c: Option<char>| c.is_some_and(|c| !c.is_whitespace());
                let edges = Edges {
                    starts: is_part(text.text.chars().next()),
                    ends: is_part(text.text.chars().next_back()),
                    is_empty: text.text.is_empty(),
                };
                (true, edges)
            }
            Value::OneOf(values) => {
                let mut is_known = true;
                let mut edges = Edges::default();
                for value in values.iter() {
                    let (is_this_known, these) = self.classes_and_edges(value, false, classes);
                    is_known &= is_this_known;
                    edges.starts |= these.starts;
                    edges.ends |= these.ends;
                }
                (is_known, edges)
            }
            Value::Join(parts) => {
                let mut is_known = true;
                let mut edges = Edges { is_empty: true, ..Edges::default() };
                for part in parts.iter() {
                    let before = classes.len();
                    let (is_this_known, these) = self.classes_and_edges(part, is_sure, classes);
                    is_known &= is_this_known;
                    if these.is_empty {
                        continue;
                    }
                    // `w-${size}` is one class made of two pieces: neither of them says which.
                    if edges.ends && these.starts && before > 0 {
                        classes.drain(before..classes.len().min(before + 1));
                        classes.remove(before - 1);
                        is_known = false;
                    }
                    let starts = if edges.is_empty { these.starts } else { edges.starts };
                    edges = Edges { starts, ..these };
                }
                (is_known, edges)
            }
            Value::Nothing | Value::Bool(_) => (true, Edges { is_empty: true, ..Edges::default() }),
            _ => (false, Edges { starts: true, ends: true, is_empty: false }),
        }
    }

    fn split(&self, text: &Text, is_sure: bool, classes: &mut Vec<(Text, bool)>) {
        let written = text.place.and_then(|p| {
            self.project.files[p.file].src.get(p.at.start as usize..p.at.end as usize)
        });
        let is_as_written = written == Some(&*text.text);
        for class in text.text.split_whitespace() {
            let place = text.place.map(|place| {
                if !is_as_written {
                    return place;
                }
                let start = place.at.start + (class.as_ptr() as usize - text.text.as_ptr() as usize) as u32;
                Place { at: Span { start, end: start + class.len() as u32 }, ..place }
            });
            classes.push((Text { text: class.into(), place, ..text.clone() }, is_sure));
        }
    }
}

/// Everything about an element apart from its classes, its style and what is in it.
fn hash_props(props: &Object) -> u64 {
    let mut hasher = DefaultHasher::new();
    let mut left = MAX_VALUES;
    for (name, value) in &props.fields {
        if !matches!(name.as_str(), "className" | "class" | "style" | "children" | "key" | "ref") {
            name.hash(&mut hasher);
            hash_value(value, &mut hasher, &mut left, 0);
        }
    }
    hasher.finish()
}

fn hash_value(value: &Value, hasher: &mut DefaultHasher, left: &mut usize, depth: usize) {
    if *left == 0 || depth > 32 {
        return;
    }
    *left -= 1;
    std::mem::discriminant(value).hash(hasher);
    match value {
        Value::Text(text) => text.text.hash(hasher),
        Value::Bool(value) => value.hash(hasher),
        Value::Outside(name) => name.hash(hasher),
        Value::Join(values) | Value::OneOf(values) | Value::List(values) => {
            values.iter().for_each(|value| hash_value(value, hasher, left, depth + 1));
        }
        Value::Repeat(value) => hash_value(value, hasher, left, depth + 1),
        Value::Object(object) => {
            for (name, value) in &object.fields {
                name.hash(hasher);
                hash_value(value, hasher, left, depth + 1);
            }
        }
        Value::Module(_) | Value::Function(_) | Value::Nodes(_) | Value::Nothing | Value::Unknown => {}
    }
}

/// Whether a value starts and ends with something other than a space.
#[derive(Clone, Copy, Default)]
struct Edges {
    starts: bool,
    ends: bool,
    is_empty: bool,
}

impl Parts {
    /// A part and everything around it, from the inside out.
    pub fn around(&self, part: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(part), |p| self.parts[*p].parent)
    }

    /// The one part in a list, if that is all there ever is.
    pub fn only_child(&self, part: usize) -> Option<usize> {
        match self.lists[self.parts[part].children].as_slice() {
            [Item::Part(only)] => Some(*only),
            _ => None,
        }
    }

    /// The part that gives a property to a part: itself, or for text properties one around it.
    pub fn giver(&self, part: usize, property: Property) -> Option<usize> {
        let has = |p: &usize| self.parts[*p].sets.iter().any(|s| s.property == property);
        let is_inherited = matches!(
            property,
            Property::TextColor | Property::TextOpacity | Property::FontSize | Property::FontWeight | Property::LineHeight
        );
        if is_inherited { self.around(part).find(has) } else { Some(part).filter(has) }
    }

    /// What may set a property of a part.
    pub fn sets(&self, part: usize, property: Property) -> Vec<&Set> {
        let giver = self.giver(part, property);
        giver.into_iter().flat_map(|p| &self.parts[p].sets).filter(|s| s.property == property).collect()
    }

    /// What may set a property and is not always overruled by something else.
    pub fn strongest(&self, part: usize, property: Property) -> Vec<&Set> {
        let sets = self.sets(part, property);
        let is_weaker = |set: &Set| sets.iter().any(|other| other.is_sure && set.loses_to(other));
        sets.iter().copied().filter(|set| !is_weaker(set)).collect()
    }

    /// The classes for the opacity of a colour, on the same element.
    fn opacities(&self, part: usize, color: Property) -> Vec<&Set> {
        let (Some(opacity), Some(giver)) = (opacity_of(color), self.giver(part, color)) else {
            return Vec::new();
        };
        let has_it = self.parts[giver].sets.iter().any(|s| s.property == opacity);
        if has_it { self.strongest(giver, opacity) } else { Vec::new() }
    }

    /// Whether nothing is known about something that may set a property.
    pub fn is_unclear(&self, part: usize, property: Property) -> bool {
        let sets = self.strongest(part, property).into_iter().chain(self.opacities(part, property));
        sets.into_iter().any(|s| s.setting == Setting::Unknown)
    }

    /// Whether something sets a property to a value. Colors with their classes for transparency,
    /// such as `bg-white bg-opacity-10`.
    pub fn is_set_to(&self, part: usize, set: &Set, wanted: &Setting) -> bool {
        let opacities = self.opacities(part, set.property);
        let Setting::Color(color) = &set.setting else {
            return is_same(&set.setting, wanted);
        };
        // Without a class that always counts, the colour can be as it is.
        let is_free = !opacities.iter().any(|s| s.is_sure);
        let known = opacities.iter().filter_map(|s| match s.setting {
            Setting::Number(opacity) => Some(opacity),
            _ => None,
        });
        known.chain(is_free.then_some(1.0)).any(|opacity| {
            is_same(&Setting::Color(Color { a: color.a * opacity, ..*color }), wanted)
        })
    }

    /// What a part has in dark mode instead of the colour that it has otherwise.
    pub fn dark(&self, part: usize, color: Property) -> Vec<&Set> {
        let is_it = |set: &&Set| set.property == color || Some(set.property) == opacity_of(color);
        self.giver(part, color).into_iter().flat_map(|p| &self.parts[p].dark).filter(is_it).collect()
    }

    /// Whether it is in an element that turns on dark mode for all in it.
    pub fn is_always_dark(&self, part: usize) -> bool {
        self.around(part).any(|p| self.parts[p].tokens.iter().any(|token| token.kind == Kind::Class && &*token.text == "dark"))
    }

    /// Notes for all elements in a part that it sets something for them. `None` if they are too many.
    fn set_inside(&mut self, part: usize, inside: &[(String, Property, bool)]) -> Option<()> {
        if inside.is_empty() {
            return Some(());
        }
        self.compared += (self.parts.len() - part) * inside.len();
        if self.compared > MAX_COMPARED {
            return None;
        }
        for inner in &mut self.parts[part + 1..] {
            for (_, property, is_important) in inside.iter().filter(|(tag, ..)| tag == "*" || *tag == inner.name) {
                let is_there = |s: &Set| {
                    (s.property, s.is_important, s.breadth) == (*property, *is_important, 0) && s.setting == Setting::Unknown
                };
                if inner.sets.iter().any(is_there) {
                    continue;
                }
                inner.sets.push(Set {
                    property: *property,
                    setting: Setting::Unknown,
                    kind: Kind::Class,
                    text: Text { text: "".into(), is_number: false, place: None, chosen: None, default_of: None },
                    is_sure: false,
                    is_important: *is_important,
                    breadth: 0,
                });
                self.sets_seen += 1;
            }
        }
        Some(())
    }

    /// Whether a part has this colour in dark mode.
    pub fn is_dark(&self, part: usize, property: Property, wanted: &Setting) -> bool {
        let dark = self.dark(part, property);
        let opacities = dark.iter().copied().chain(self.opacities(part, property)).filter_map(|s| match s.setting {
            Setting::Number(opacity) => Some(opacity),
            _ => None,
        });
        let opacities: Vec<f32> = opacities.chain([1.0]).collect();
        dark.iter().any(|set| match &set.setting {
            Setting::Color(own) => opacities.iter().any(|o| is_same(&Setting::Color(Color { a: own.a * o, ..*own }), wanted)),
            _ => false,
        })
    }

    /// The colors that look like `wanted` in a layer with `opacity`, because the element of the code
    /// is always more or less transparent as a whole. Empty if both are the same.
    pub fn seen_through(&self, part: usize, wanted: Color, opacity: f32) -> Vec<Color> {
        let own = self.strongest(part, Property::Opacity).into_iter().filter(|s| s.is_sure);
        let own = own.filter_map(|s| match s.setting {
            Setting::Number(own) => Some(own),
            _ => None,
        });
        let mut own: Vec<f32> = own.collect();
        own.dedup();
        if own.iter().any(|own| (own - opacity).abs() <= 0.011) {
            return Vec::new();
        }
        own.into_iter().filter(|own| *own > 0.01).map(|own| Color { a: wanted.a * opacity / own, ..wanted }).collect()
    }

    /// Whether an element is transparent in every state, but not equally.
    pub fn has_unclear_opacity(&self, part: usize) -> bool {
        let own = self.strongest(part, Property::Opacity);
        let is_clear = |s: &&Set| s.is_sure || !matches!(s.setting, Setting::Number(opacity) if opacity < 0.995);
        own.len() > 1 && !own.iter().any(is_clear)
    }
}

/// The class that makes a color transparent, such as `bg-opacity-10`.
pub fn opacity_of(color: Property) -> Option<Property> {
    match color {
        Property::Background => Some(Property::BackgroundOpacity),
        Property::TextColor => Some(Property::TextOpacity),
        _ => None,
    }
}

pub fn is_same(a: &Setting, b: &Setting) -> bool {
    match (a, b) {
        // `rounded-full` is as round as it gets.
        (Setting::Px(a), Setting::Px(b)) => (a - b).abs() <= 0.5 || (*a >= 999.0 && *b >= 999.0),
        (Setting::Number(a), Setting::Number(b)) => (a - b).abs() <= 0.011,
        (Setting::Color(a), Setting::Color(b)) => {
            [(a.r, b.r), (a.g, b.g), (a.b, b.b), (a.a, b.a)].iter().all(|(a, b)| (a - b).abs() <= 0.02)
        }
        _ => false,
    }
}
