//! A component as boxes, texts and pictures, with everything that sets how they look.

use ponte_core::Color;

use super::classes::{Property, Setting, Theme};
use super::eval::{Node, Object, Place, Text, Value};
use super::project::Project;
use super::syntax::Span;

/// More parts than this are not compared with a design.
const MAX_PARTS: usize = 6_000;
/// Lists of parts. Each part has one, and each possibility.
const MAX_LISTS: usize = 10 * MAX_PARTS;
/// Classes and what they set, for all parts together.
const MAX_SETS: usize = 200_000;

/// Which of several declarations wins: the later one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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
    /// `false` when it depends on what happens while the page runs.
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
    pub theme: &'a Theme,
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
                    let (sets, is_open) = self.sets(tag, props, &mut parts.sets_seen);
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
                    parts.parts.push(Part {
                        shape,
                        name: tag.to_string(),
                        place: *place,
                        parent,
                        sets,
                        is_certain,
                        is_open,
                        texts: texts.unwrap_or_default(),
                        children: 0,
                    });
                    parts.parts[index].children = self.list(inner, Some(index), true, parts)?;
                    items.push(Item::Part(index));
                }
                Node::Component { name, place, inner } => {
                    parts.parts.push(Part {
                        shape: Shape::Component,
                        name: name.to_string(),
                        place: *place,
                        parent,
                        sets: Vec::new(),
                        is_certain,
                        is_open: false,
                        texts: Vec::new(),
                        children: 0,
                    });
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
                    parts.parts.push(Part {
                        shape: Shape::Text,
                        name: "#text".into(),
                        place,
                        parent,
                        sets: Vec::new(),
                        is_certain,
                        is_open: false,
                        texts: vec![vec![piece]],
                        children: 0,
                    });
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

    fn sets(&self, tag: &str, props: &Object, seen: &mut usize) -> (Vec<Set>, bool) {
        let mut sets = Vec::new();
        let mut is_open = props.is_open;
        for name in ["className", "class"] {
            let mut classes = Vec::new();
            is_open |= !self.classes(&props.get(name), true, &mut classes);
            *seen += classes.len();
            for (text, is_sure) in classes {
                let mut add = |property, setting, kind, text| sets.push(Set { property, setting, kind, text, is_sure });
                for (property, setting) in self.theme.class(&text.text) {
                    add(property, setting, Kind::Class, text.clone());
                }
                for (file, rule) in self.project.css.get(&*text.text).into_iter().flatten() {
                    let at = Span { start: rule.value.start as u32, end: rule.value.end as u32 };
                    let value = self.project.files[*file].src.get(rule.value.clone()).unwrap_or("").into();
                    let place = Some(Place { file: *file, at });
                    let text = Text { text: value, is_number: false, place, chosen: None, default_of: None };
                    add(rule.property, rule.setting.clone(), Kind::Css, text);
                }
            }
        }
        let style = props.get("style");
        for object in style.each() {
            match object {
                Value::Object(object) => {
                    is_open |= object.is_open;
                    let is_only = style.each().len() == 1;
                    for (name, value) in &object.fields {
                        is_open |= !self.declare(name, value, is_only, &mut sets);
                    }
                }
                Value::Nothing | Value::Bool(_) => {}
                _ => is_open = true,
            }
        }
        if matches!(tag, "img" | "svg" | "video" | "canvas" | "iframe") {
            for name in ["width", "height"] {
                let has_own = sets.iter().any(|s| s.kind == Kind::Style && matches!(s.property, Property::Width | Property::Height));
                if !has_own {
                    self.declare(name, &props.get(name), true, &mut sets);
                }
            }
        }
        *seen += sets.len();
        (sets, is_open)
    }

    /// Adds what one style sets. Whether all of it is known.
    fn declare(&self, name: &str, value: &Value, is_sure: bool, sets: &mut Vec<Set>) -> bool {
        let is_sure = is_sure && value.each().len() == 1;
        let mut is_known = true;
        for value in value.each() {
            match value {
                Value::Text(text) => {
                    // React adds `px` to numbers, except where a number has its own meaning.
                    let has_unit = matches!(name, "opacity" | "fontWeight" | "lineHeight" | "flex" | "zIndex");
                    let css = if text.is_number && !has_unit { format!("{}px", text.text) } else { text.text.to_string() };
                    for (property, setting) in self.theme.declaration(name, &css) {
                        sets.push(Set { property, setting, kind: Kind::Style, text: text.clone(), is_sure });
                    }
                }
                Value::Nothing | Value::Bool(_) => {}
                _ => is_known = false,
            }
        }
        is_known
    }

    /// Splits a `className` into classes, each with its own place. Whether all of it is known.
    fn classes(&self, value: &Value, is_sure: bool, classes: &mut Vec<(Text, bool)>) -> bool {
        self.classes_and_edges(value, is_sure, classes).0
    }

    /// The same, and how the value starts and ends.
    fn classes_and_edges(&self, value: &Value, is_sure: bool, classes: &mut Vec<(Text, bool)>) -> (bool, Edges) {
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

    /// Whether something sets a property to a value. Colors with their classes for transparency,
    /// such as `bg-white bg-opacity-10`.
    pub fn is_set_to(&self, part: usize, set: &Set, wanted: &Setting) -> bool {
        let opacity = match set.property {
            Property::Background => Property::BackgroundOpacity,
            Property::TextColor => Property::TextOpacity,
            _ => return is_same(&set.setting, wanted),
        };
        let mut with = self.sets(part, opacity).into_iter().filter_map(|s| match s.setting {
            Setting::Number(opacity) => Some(opacity),
            _ => None,
        });
        match (&set.setting, with.next()) {
            (Setting::Color(color), Some(first)) => std::iter::once(first).chain(with).any(|opacity| {
                is_same(&Setting::Color(Color { a: color.a * opacity, ..*color }), wanted)
            }),
            _ => is_same(&set.setting, wanted),
        }
    }

    /// The colors that look like `wanted` in a layer with `opacity`, because the element of the code
    /// is more or less transparent as a whole. Empty if both are the same, or if the element is only
    /// transparent in some states.
    pub fn seen_through(&self, part: usize, wanted: Color, opacity: f32) -> Vec<Color> {
        let own = self.sets(part, Property::Opacity).into_iter().filter(|s| s.is_sure).filter_map(|s| match s.setting {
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
        let own = self.sets(part, Property::Opacity);
        let is_clear = |s: &&Set| s.is_sure || !matches!(s.setting, Setting::Number(opacity) if opacity < 0.995);
        own.len() > 1 && !own.iter().any(is_clear)
    }

    /// What may set a property of a part. Text properties come from around it if it has none.
    pub fn sets(&self, part: usize, property: Property) -> Vec<&Set> {
        let own = |p: usize| self.parts[p].sets.iter().filter(|s| s.property == property).collect::<Vec<_>>();
        let is_inherited = matches!(
            property,
            Property::TextColor | Property::TextOpacity | Property::FontSize | Property::FontWeight | Property::LineHeight
        );
        if !is_inherited {
            return own(part);
        }
        self.around(part).map(own).find(|sets| !sets.is_empty()).unwrap_or_default()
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
