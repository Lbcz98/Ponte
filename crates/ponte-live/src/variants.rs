//! Every variant of a component, and what only the design or only the code has.

use std::collections::{BTreeMap, BTreeSet};

use ponte_core::Guid;
use ponte_fig::{FigDocument, LibraryIndex};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::links::{design_options, Catalog, DesignComponent, DesignUse, Link};
use crate::matching::{is_icon, StoryDetails};
use crate::storybook::PictureOptions;

/// Variants that are shown of one component.
const MAX_VARIANTS: usize = 200;

/// A component of the design with all its variants, seen from one of its copies.
#[derive(Debug, Clone)]
pub struct VariantSet {
    pub copy: Guid,
    pub name: String,
    /// One for each variant, in the order of the design. Their `guid` is the variant itself.
    pub variants: Vec<DesignComponent>,
    /// How large the copy is next to its component. Libraries are often drawn at another size
    /// than the screens.
    pub scale: f32,
}

impl VariantSet {
    pub fn of(doc: &FigDocument, libs: &LibraryIndex, copy: Guid) -> Option<Self> {
        let component = DesignComponent::of(doc, libs, copy)?;
        let node = doc.get_node(&copy)?;
        let own = doc.get_node(&node.overridden_symbol_id.or(node.symbol_id)?)?;
        let set = own.parent.and_then(|p| doc.get_node(&p)).filter(|p| p.is_state_group);
        let in_order = |a: &Guid, b: &Guid| {
            let place = |g: &Guid| doc.get_node(g).map_or((0.0, 0.0), |n| (n.transform.m12, n.transform.m02));
            let (a, b) = (place(a), place(b));
            a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
        };
        let mut guids = set.map_or_else(|| vec![own.guid], |set| set.children.clone());
        guids.sort_by(in_order);

        let mut seen = BTreeSet::new();
        let symbols = guids.iter().filter_map(|g| doc.get_node(g)).filter(|n| n.node_type == "SYMBOL");
        let variants = symbols
            .map(|symbol| (symbol, FigDocument::parse_variant_props(&symbol.name)))
            // Several may have the same name by mistake.
            .filter(|(_, variants)| seen.insert(variants.clone()))
            .take(MAX_VARIANTS)
            .map(|(symbol, variants)| DesignComponent {
                name: component.name.clone(),
                uses: vec![DesignUse { guid: symbol.guid, name: node.name.clone(), variants }],
            })
            .collect();

        let [x, y] = [node.width / own.width, node.height / own.height];
        let is_scaled = x.is_finite() && x > 0.0 && (x - y).abs() < 0.02 * x;
        let scale = if is_scaled { x } else { 1.0 };
        Some(Self { copy, name: component.name, variants, scale })
    }

    /// The options for a picture of a variant as the screen around the copy would show it.
    pub fn options(&self, doc: &FigDocument, variant: Guid) -> Option<PictureOptions> {
        let own = design_options(doc, doc.get_node(&variant)?);
        let [width, height] = [own.width, own.height].map(|side| side.map(|s| s * self.scale));
        Some(PictureOptions { width, height, ..design_options(doc, doc.get_node(&self.copy)?) })
    }
}

/// What one side has and the other does not.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Differences {
    /// Variant properties, and those of their values that no story shows.
    pub only_in_design: BTreeMap<String, Vec<String>>,
    /// Props, and those of their values that no variant uses.
    pub only_in_code: BTreeMap<String, Vec<Value>>,
    /// Names of stories that no variant looks like.
    pub other_stories: Vec<String>,
}

/// The variant properties of a component in one line, such as `Focus=on, Style=Icon`.
pub fn variant_title(variants: &BTreeMap<String, String>) -> String {
    if variants.is_empty() {
        return "Only variant".into();
    }
    variants.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", ")
}

impl Differences {
    /// One line for each kind of difference: what it is, and which.
    pub fn lines(&self) -> Vec<(&'static str, String)> {
        let short = |values: Vec<String>| {
            const SHOWN: usize = 12;
            let more = values.len().saturating_sub(SHOWN);
            let text = values.into_iter().take(SHOWN).collect::<Vec<_>>().join(", ");
            if more > 0 { format!("{text} and {more} more") } else { text }
        };
        let design = self.only_in_design.iter().map(|(k, v)| format!("{k} = {}", short(v.clone())));
        let plain = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
        let code = self.only_in_code.iter();
        let code = code.map(|(k, v)| format!("{k} = {}", short(v.iter().map(plain).collect())));
        let kinds = [
            ("Only in the design", design.collect::<Vec<_>>().join("; ")),
            ("Only in the code", code.collect::<Vec<_>>().join("; ")),
            ("Stories like no variant", short(self.other_stories.clone())),
        ];
        kinds.into_iter().filter(|(_, text)| !text.is_empty()).collect()
    }

    /// `links` has one link for each variant.
    pub fn new(links: &[Link], catalog: &Catalog) -> Self {
        let picks: Vec<_> = links.iter().filter_map(|l| l.picks.first()).collect();
        let mut only_in_design: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for pick in &picks {
            for (property, value) in &pick.choice.unmatched {
                let is_shown = picks.iter().any(|p| {
                    p.variants.get(property) == Some(value) && !p.choice.unmatched.contains_key(property)
                });
                let values = only_in_design.entry(property.clone()).or_default();
                if !is_shown && !values.contains(value) {
                    values.push(value.clone());
                }
            }
        }
        only_in_design.retain(|_, values| !values.is_empty());

        let shown: Vec<(&StoryDetails, &Map<String, Value>)> = picks
            .iter()
            .filter_map(|p| Some((catalog.details(&p.choice.story)?, &p.choice.args)))
            .collect();
        let ids = links.iter().find(|l| !l.stories.is_empty()).map_or(&[][..], |l| &l.stories);
        let stories: Vec<&StoryDetails> = ids.iter().filter_map(|id| catalog.details(id)).collect();

        let mut only_in_code: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for (name, _) in stories.iter().flat_map(|s| &s.props) {
            let Some(values) = stories.iter().find_map(|s| choices(s, name)).filter(|_| !shown.is_empty())
            else {
                continue;
            };
            let used: Vec<Option<Value>> =
                shown.iter().map(|(story, args)| value_of(story, args, name)).collect();
            let unused = values.into_iter().filter(|v| !used.contains(&Some(v.clone()))).collect();
            only_in_code.insert(name.clone(), unused);
        }
        only_in_code.retain(|_, values| !values.is_empty());

        let looks: Vec<Look> = shown.iter().map(|(story, args)| look(story, args)).collect();
        let none = Map::new();
        let other_stories = stories
            .iter()
            .filter(|s| shown.iter().all(|(used, _)| used.id != s.id))
            .filter(|s| s.own_render || !looks.contains(&look(s, &none)))
            .map(|s| s.name.clone())
            .collect();
        Self { only_in_design, only_in_code, other_stories }
    }
}

/// The values of a prop that is a choice. Icons are content.
fn choices(story: &StoryDetails, name: &str) -> Option<Vec<Value>> {
    let prop = story.props.get(name)?;
    if prop.is_switch(story.args.get(name)) {
        return Some(vec![false.into(), true.into()]);
    }
    (prop.options.len() > 1 && !is_icon(name, prop)).then(|| prop.options.clone())
}

/// The value that a component gets, as far as it is known.
fn value_of(story: &StoryDetails, args: &Map<String, Value>, name: &str) -> Option<Value> {
    if let Some(value) = args.get(name).or_else(|| story.args.get(name)) {
        return Some(value.clone());
    }
    let prop = story.props.get(name)?;
    let default = prop.default.as_deref().map(|d| d.trim().trim_matches(['"', '\'']));
    if prop.is_switch(None) {
        return Some((default == Some("true")).into());
    }
    let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
    prop.options.iter().find(|o| Some(text(o).as_str()) == default).cloned()
}

type Look = BTreeMap<String, Value>;

/// What makes a story look different: its choices, and which of its texts are set at all.
fn look(story: &StoryDetails, args: &Map<String, Value>) -> Look {
    let names = story.props.keys().chain(story.args.keys()).chain(args.keys());
    let mut look = Look::new();
    for name in names {
        let value = match choices(story, name) {
            Some(_) => value_of(story, args, name),
            None => args.get(name).or_else(|| story.args.get(name)).and_then(|v| match v {
                Value::String(text) => (!text.is_empty()).then_some(true.into()),
                other => Some(other.clone()),
            }),
        };
        if let Some(value) = value {
            look.insert(name.clone(), value);
        }
    }
    look
}
