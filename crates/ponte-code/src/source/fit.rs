//! Fits layers of a design onto the parts of a component.
//!
//! Both are trees that differ in how they wrap things. The best way to lay one over the other, in
//! the same order, is searched with a score: equal texts, sizes, colours and names speak for a
//! pair, different ones against it.

use std::collections::HashMap;

use ponte_core::{AutoLayoutDirection, Color, DesignNode, Guid, Paint};

use super::classes::{Property, Setting};
use super::parts::{Item, Part, Parts, Shape};
use crate::box_model::NodeLookup;
use crate::code_connect::normalize_component_key;

/// Steps of one search. A page of a design with a few hundred layers needs a tenth of it.
const MAX_STATES: usize = 1_500_000;
/// Lists longer than this are only compared one by one, not in groups.
const MAX_GROUP: usize = 12;

/// A layer of the design with the ones in it, in reading order.
pub struct Layer<'a> {
    pub node: &'a DesignNode,
    /// The component of an instance, or of a component's own layer: normalized names.
    pub names: Vec<String>,
    pub children: Vec<usize>,
    pub parent: Option<usize>,
}

#[derive(Default)]
pub struct Layers<'a> {
    pub all: Vec<Layer<'a>>,
    pub by_guid: HashMap<Guid, usize>,
}

impl<'a> Layers<'a> {
    /// Adds a layer with everything visible in it.
    pub fn add(
        &mut self,
        guid: &Guid,
        parent: Option<usize>,
        get: NodeLookup<'_, 'a>,
        links: &HashMap<String, String>,
        depth: usize,
    ) -> Option<usize> {
        let node = get(guid).filter(|n| n.visible && depth < 200)?;
        if let Some(known) = self.by_guid.get(guid) {
            return Some(*known);
        }
        let index = self.all.len();
        let names = component_names(node, get, links);
        self.all.push(Layer { node, names, children: Vec::new(), parent });
        self.by_guid.insert(*guid, index);
        let mut inside: Vec<&DesignNode> = node.children.iter().filter_map(get).collect();
        let is_flow = node.auto_layout.as_ref().is_some_and(|al| al.direction != AutoLayoutDirection::Grid);
        if !is_flow {
            // Rows from top to bottom. Layers whose middles are within a few pixels are in a row.
            inside.sort_by(|a, b| {
                let row = |n: &DesignNode| ((n.transform.m12 + n.height * 0.5) / 8.0).round();
                row(a).total_cmp(&row(b)).then(a.transform.m02.total_cmp(&b.transform.m02))
            });
        }
        let children = inside.iter().filter_map(|c| self.add(&c.guid, Some(index), get, links, depth + 1));
        let children: Vec<usize> = children.collect();
        self.all[index].children = children;
        Some(index)
    }

    pub fn around(&self, layer: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(layer), |l| self.all[*l].parent)
    }
}

/// The names under which the component of a layer may be known in the code.
fn component_names(node: &DesignNode, get: NodeLookup<'_, '_>, links: &HashMap<String, String>) -> Vec<String> {
    let component = match node.node_type.as_str() {
        "INSTANCE" => node.overridden_symbol_id.or(node.symbol_id).and_then(|id| get(&id)),
        "SYMBOL" => Some(node),
        _ => None,
    };
    let Some(component) = component else {
        return links.get(&normalize_component_key(&node.name)).cloned().into_iter().collect();
    };
    let set = component.parent.and_then(|p| get(&p)).filter(|p| p.is_state_group);
    let own = normalize_component_key(&set.unwrap_or(component).name);
    links.get(&own).cloned().into_iter().chain([own]).filter(|n| !n.is_empty()).collect()
}

/// What to do with the first layers and parts of two lists.
#[derive(Clone, Copy)]
enum Step {
    End,
    SkipLayer,
    SkipItem,
    /// The next layers, this many, belong to the next item.
    Cover(u16),
    /// The next layer only groups what the next items, this many, show.
    Unwrap(u16),
}

/// How an item covers layers.
#[derive(Clone, Copy)]
enum Cover {
    None,
    /// The one layer is this part.
    Pair,
    /// The part only wraps others.
    Through,
    Choice(u16),
    /// This many layers for the first time, then again.
    Again(u16),
}

/// A list and a range in it.
type Range = (u32, u16, u16);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    layers: Range,
    items: Range,
}

struct Fit<'f> {
    layers: &'f Layers<'f>,
    parts: &'f Parts,
    /// The children of every layer, and last a list with only the layer itself.
    lists: Vec<&'f [usize]>,
    /// What it costs to leave a layer out.
    costs: Vec<f32>,
    steps: HashMap<Key, (f32, Step)>,
    covers: HashMap<(Range, u32, u16), (f32, Cover)>,
}

/// The layers of a design with the parts of a component that show them.
pub struct Found {
    pub score: f32,
    pub pairs: Vec<(usize, usize)>,
}

/// `None` if nothing fits, or if it takes too long.
pub fn fit(layers: &Layers<'_>, parts: &Parts, layer: usize) -> Option<Found> {
    let own = [layer];
    let children = layers.all.iter().map(|l| l.children.as_slice());
    let mut costs = vec![0.0; layers.all.len()];
    // A layer is added before the ones in it.
    for (i, layer) in layers.all.iter().enumerate().rev() {
        costs[i] = if layer.node.node_type == "TEXT" {
            1.0
        } else if layer.children.is_empty() {
            0.3
        } else {
            0.1 + layer.children.iter().map(|c| costs[*c]).sum::<f32>()
        };
    }
    let lists = children.chain([own.as_slice()]).collect();
    let mut fit = Fit { layers, parts, lists, costs, steps: HashMap::new(), covers: HashMap::new() };
    let layers = (fit.lists.len() as u32 - 1, 0, 1);
    let start = Key { layers, items: fit.whole(0) };
    let score = fit.best(start);
    if fit.steps.len() + fit.covers.len() >= MAX_STATES || score <= 0.0 {
        return None;
    }
    let mut pairs = Vec::new();
    fit.collect(start, &mut pairs);
    Some(Found { score, pairs })
}

impl Fit<'_> {
    fn best(&mut self, key: Key) -> f32 {
        let ((list, from, to), (item_list, item, end)) = (key.layers, key.items);
        if from == to {
            return 0.0;
        }
        if let Some((score, _)) = self.steps.get(&key) {
            return *score;
        }
        if self.steps.len() + self.covers.len() >= MAX_STATES {
            return f32::MIN / 4.0;
        }
        let first = self.lists[list as usize][from as usize];
        let rest = Key { layers: (list, from + 1, to), ..key };
        let mut best = (self.best(rest) - self.costs[first], Step::SkipLayer);
        let mut try_step = |score: f32, step: Step| {
            if score > best.0 {
                best = (score, step);
            }
        };
        if item < end {
            let after = Key { items: (item_list, item + 1, end), ..key };
            try_step(self.best(after) - self.item_cost(item_list, item), Step::SkipItem);
            let is_long = usize::from(to - from) > MAX_GROUP && self.is_single(item_list, item);
            let most = if is_long { 1 } else { to - from };
            for count in 1..=most {
                let layers = (list, from, from + count);
                let score = self.cover(layers, item_list, item);
                let after = Key { layers: (list, from + count, to), items: (item_list, item + 1, end) };
                try_step(score + self.best(after), Step::Cover(count));
            }
            let inside = self.layers.all[first].children.len() as u16;
            if inside > 0 {
                for count in 2..=(end - item).min(MAX_GROUP as u16) {
                    let inner = Key { layers: (first as u32, 0, inside), items: (item_list, item, item + count) };
                    let after = Key { layers: (list, from + 1, to), items: (item_list, item + count, end) };
                    try_step(self.best(inner) + self.best(after) - 0.1, Step::Unwrap(count));
                }
            }
        }
        self.steps.insert(key, best);
        best.0
    }

    /// Whether an item cannot stand for a long list of layers.
    fn is_single(&self, list: u32, item: u16) -> bool {
        !matches!(self.parts.lists[list as usize][item as usize], Item::Repeat(_))
    }

    fn whole(&self, list: usize) -> Range {
        (list as u32, 0, self.parts.lists[list].len() as u16)
    }

    fn cover(&mut self, layers: Range, item_list: u32, item: u16) -> f32 {
        let key = (layers, item_list, item);
        if let Some((score, _)) = self.covers.get(&key) {
            return *score;
        }
        // In case a list repeats itself without showing anything.
        self.covers.insert(key, (-1.0, Cover::None));
        let (list, from, to) = layers;
        let parts = self.parts;
        let mut best = (f32::MIN / 4.0, Cover::None);
        let mut try_cover = |score: f32, cover: Cover| {
            if score > best.0 {
                best = (score, cover);
            }
        };
        match &parts.lists[item_list as usize][item as usize] {
            Item::Part(part) => {
                let inner = &parts.parts[*part];
                let items = self.whole(inner.children);
                let through = self.best(Key { layers, items }) - 0.05;
                let layer = self.lists[list as usize][from as usize];
                let names_it = to - from == 1 && inner.shape == Shape::Component && {
                    let name = normalize_component_key(&inner.name);
                    let layer = &self.layers.all[layer];
                    layer.names.contains(&name) || normalize_component_key(&layer.node.name) == name
                };
                if items.2 > 0 {
                    // The same name leads to the component even if it is built in another way.
                    let score = if names_it { through.max(0.0) + 4.0 } else { through };
                    try_cover(score, Cover::Through);
                }
                if to - from == 1 {
                    let children = self.layers.all[layer].children.len() as u16;
                    let own = pair_score(&self.layers.all[layer], inner, parts, *part);
                    if let Some(own) = own {
                        let inside = self.best(Key { layers: (layer as u32, 0, children), items });
                        try_cover(own + inside + if names_it { 4.0 } else { 0.0 }, Cover::Pair);
                    }
                }
            }
            Item::OneOf(lists) => {
                for (i, list) in lists.iter().enumerate() {
                    try_cover(self.best(Key { layers, items: self.whole(*list) }), Cover::Choice(i as u16));
                }
            }
            Item::Repeat(list) => {
                let items = self.whole(*list);
                for count in 1..=(to - from) {
                    let once = self.best(Key { layers: (layers.0, from, from + count), items });
                    let again = if from + count == to { 0.0 } else { self.cover((layers.0, from + count, to), item_list, item) };
                    try_cover(once + again, Cover::Again(count));
                }
            }
        }
        self.covers.insert(key, best);
        best.0
    }

    /// What it costs that an item of the code is not in the design: only texts that are always there.
    fn item_cost(&self, list: u32, item: u16) -> f32 {
        match &self.parts.lists[list as usize][item as usize] {
            Item::Part(part) => {
                let part = &self.parts.parts[*part];
                let is_fixed = part.shape == Shape::Text && part.texts.iter().flatten().all(Option::is_some);
                if is_fixed { 0.4 } else { 0.05 }
            }
            _ => 0.0,
        }
    }

    fn collect(&self, key: Key, pairs: &mut Vec<(usize, usize)>) {
        let ((list, from, to), (item_list, item, end)) = (key.layers, key.items);
        let step = self.steps.get(&key).map_or(Step::End, |s| s.1);
        match step {
            Step::End => {}
            Step::SkipLayer => self.collect(Key { layers: (list, from + 1, to), ..key }, pairs),
            Step::SkipItem => self.collect(Key { items: (item_list, item + 1, end), ..key }, pairs),
            Step::Cover(count) => {
                self.collect_cover((list, from, from + count), item_list, item, pairs);
                self.collect(Key { layers: (list, from + count, to), items: (item_list, item + 1, end) }, pairs);
            }
            Step::Unwrap(count) => {
                let first = self.lists[list as usize][from as usize];
                let inside = self.layers.all[first].children.len() as u16;
                let inner = Key { layers: (first as u32, 0, inside), items: (item_list, item, item + count) };
                self.collect(inner, pairs);
                self.collect(Key { layers: (list, from + 1, to), items: (item_list, item + count, end) }, pairs);
            }
        }
    }

    fn collect_cover(&self, layers: Range, item_list: u32, item: u16, pairs: &mut Vec<(usize, usize)>) {
        let cover = self.covers.get(&(layers, item_list, item)).map_or(Cover::None, |c| c.1);
        let layer = self.lists[layers.0 as usize][layers.1 as usize];
        match (cover, &self.parts.lists[item_list as usize][item as usize]) {
            (Cover::Pair, Item::Part(part)) => {
                pairs.push((layer, *part));
                let children = self.layers.all[layer].children.len() as u16;
                let items = self.whole(self.parts.parts[*part].children);
                self.collect(Key { layers: (layer as u32, 0, children), items }, pairs);
            }
            (Cover::Through, Item::Part(part)) => {
                self.collect(Key { layers, items: self.whole(self.parts.parts[*part].children) }, pairs);
            }
            (Cover::Choice(i), Item::OneOf(lists)) => {
                self.collect(Key { layers, items: self.whole(lists[i as usize]) }, pairs);
            }
            (Cover::Again(count), Item::Repeat(list)) => {
                let middle = layers.1 + count;
                self.collect(Key { layers: (layers.0, layers.1, middle), items: self.whole(*list) }, pairs);
                if middle < layers.2 {
                    self.collect_cover((layers.0, middle, layers.2), item_list, item, pairs);
                }
            }
            _ => {}
        }
    }
}

/// How well a layer and a part go together, without what is in them. `None` if they cannot.
fn pair_score(layer: &Layer<'_>, part: &Part, parts: &Parts, index: usize) -> Option<f32> {
    let node = layer.node;
    let is_text = node.node_type == "TEXT";
    let style = |property, wanted: Setting, weight: f32| compare(parts, index, property, &wanted, weight);
    match part.shape {
        Shape::Text if is_text => {
            let mut score = text_score(node.text.as_deref().unwrap_or(""), part);
            if let Some(size) = node.text_style.as_ref().and_then(|s| s.font_size) {
                score += style(Property::FontSize, Setting::Px(size), 1.0);
            }
            if let Some(weight) = node.text_style.as_ref().and_then(|s| s.font_weight) {
                score += style(Property::FontWeight, Setting::Number(f32::from(weight)), 0.6);
            }
            if let Some(color) = plain_fill(node) {
                score += style(Property::TextColor, Setting::Color(color), 0.4);
            }
            Some(score)
        }
        // A text next to elements has no box, and one in a box can stand for a frame around it.
        Shape::Text if part.name == "#text" || layer.children.is_empty() => None,
        Shape::Component if is_text => None,
        Shape::Picture if is_text || layer.children.len() > 1 => None,
        Shape::Box if is_text => None,
        Shape::Component => (node.node_type == "INSTANCE").then_some(0.2),
        Shape::Text | Shape::Box | Shape::Picture => {
            let mut score = if part.shape == Shape::Picture && layer.children.is_empty() { 0.6 } else { 0.1 };
            score += style(Property::Width, Setting::Px(node.width), 1.5);
            score += style(Property::Height, Setting::Px(node.height), 1.0);
            let radius = Setting::Px(node.corner_radii.top_left);
            if !node.corner_radii.is_zero() {
                score += style(Property::RadiusTopLeft, radius, 0.5);
            }
            if let Some(color) = plain_fill(node) {
                score += style(Property::Background, Setting::Color(color), 0.7);
            }
            if let Some(al) = &node.auto_layout {
                let sides =
                    [Property::PaddingTop, Property::PaddingRight, Property::PaddingBottom, Property::PaddingLeft];
                for (property, side) in sides.into_iter().zip(al.padding) {
                    if side > 0.0 {
                        score += style(property, Setting::Px(side), 0.3);
                    }
                }
                let is_row = al.direction == AutoLayoutDirection::Horizontal;
                if layer.children.len() > 1 {
                    let gap = if is_row { Property::GapX } else { Property::GapY };
                    score += style(gap, Setting::Px(al.spacing), 0.5);
                    let flows = |word: &str| {
                        parts.parts[index].sets.iter().any(|s| s.setting == Setting::Word(word.into()))
                    };
                    let runs_in_row = flows("flex") && !flows("column");
                    score += if runs_in_row == is_row { 0.3 } else { -0.6 };
                }
            }
            Some(score)
        }
    }
}

/// A plain colour that a layer is filled with.
pub fn plain_fill(node: &DesignNode) -> Option<Color> {
    let visible = |p: &&Paint| !matches!(p, Paint::Solid { visible: false, .. });
    let mut fills = node.fills.iter().filter(visible);
    match (fills.next(), fills.next()) {
        (Some(Paint::Solid { color, opacity, .. }), None) => Some(Color::new(color.r, color.g, color.b, color.a * opacity)),
        _ => None,
    }
}

fn compare(parts: &Parts, part: usize, property: Property, wanted: &Setting, weight: f32) -> f32 {
    let sets = parts.sets(part, property);
    if sets.is_empty() {
        0.0
    } else if sets.iter().any(|s| is_same(&s.setting, wanted)) {
        weight
    } else {
        -0.5 * weight
    }
}

pub fn is_same(a: &Setting, b: &Setting) -> bool {
    match (a, b) {
        // `rounded-full` is as round as it gets.
        (Setting::Px(a), Setting::Px(b)) => (a - b).abs() <= 0.5 || (*a >= 999.0 && *b >= 999.0),
        (Setting::Number(a), Setting::Number(b)) => (a - b).abs() <= 0.011,
        (Setting::Color(a), Setting::Color(b)) => {
            // How strong it is may be set by a class of its own.
            [(a.r, b.r), (a.g, b.g), (a.b, b.b)].iter().all(|(a, b)| (a - b).abs() <= 0.02)
        }
        _ => false,
    }
}

/// Text as it is compared: without case, accents and extra spaces.
pub fn plain_text(text: &str) -> String {
    let words = text.split_whitespace().map(normalize_component_key).filter(|w| !w.is_empty());
    words.collect::<Vec<_>>().join(" ")
}

fn text_score(text: &str, part: &Part) -> f32 {
    let wanted = plain_text(text);
    let score = |pieces: &Vec<Option<super::eval::Text>>| {
        let known: String = pieces.iter().flatten().map(|t| &*t.text).collect();
        let known = plain_text(&known);
        if pieces.iter().any(Option::is_none) {
            // Something loaded, maybe with a fixed word next to it.
            if !known.is_empty() && wanted.contains(&known) { 1.0 } else { 0.4 }
        } else if known == wanted {
            // A long text says more than a short one.
            if wanted.is_empty() { 0.5 } else { 4.0 + (wanted.len() as f32 / 10.0).min(2.0) }
        } else if is_alike(&known, &wanted) {
            2.0
        } else {
            -3.0
        }
    };
    part.texts.iter().map(score).fold(-3.0, f32::max)
}

/// Whether most words of two texts are the same.
fn is_alike(a: &str, b: &str) -> bool {
    let (a, b): (Vec<&str>, Vec<&str>) = (a.split(' ').collect(), b.split(' ').collect());
    let same = a.iter().filter(|w| b.contains(w)).count();
    same >= 2 && same * 10 >= a.len().max(b.len()) * 6
}
