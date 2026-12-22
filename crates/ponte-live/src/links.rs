//! Which components of a design have a counterpart in the code, and which do not.

use std::collections::{BTreeMap, BTreeSet};

use ponte_code::{
    normalize_component_key, resolve_component_for_file, CodeConnectConfig, CodeConnectRule,
    DesignSystemWorkspace,
};
use ponte_core::{ComponentMatch, DesignNode, Guid, Result};
use ponte_fig::{instance_texts, FigDocument, LibraryIndex};
use ponte_verify::Browser;
use serde::Serialize;

use crate::matching::{choose, Choice, StoryDetails, Wanted};
use crate::storybook::{BrokenStory, PictureOptions, Story, Storybook};

/// Suggestions per component.
const MAX_SUGGESTIONS: usize = 3;

/// A copy of a component in the design.
#[derive(Debug, Clone)]
pub struct DesignUse {
    pub guid: Guid,
    /// The copy's own name.
    pub name: String,
    pub variants: BTreeMap<String, String>,
}

/// A component as the design names it, with every copy of it.
#[derive(Debug, Clone)]
pub struct DesignComponent {
    pub name: String,
    pub uses: Vec<DesignUse>,
}

impl DesignComponent {
    /// The component that `instance` is a copy of, with this copy only.
    pub fn of(doc: &FigDocument, libs: &LibraryIndex, instance: Guid) -> Option<Self> {
        let found = libs.resolve_instance(doc, &instance)?;
        // A variant without its set is named after its properties.
        let own_name = found.symbol_name.filter(|n| !n.contains('='));
        let name = found.component_set_name.or(own_name);
        Some(Self {
            name: name.unwrap_or_else(|| found.instance_name.clone()),
            uses: vec![DesignUse {
                guid: instance,
                name: found.instance_name,
                variants: found.variant_props,
            }],
        })
    }

    /// Every component with copies among `instances`, by name.
    pub fn all(
        doc: &FigDocument,
        libs: &LibraryIndex,
        instances: impl IntoIterator<Item = Guid>,
    ) -> Vec<Self> {
        let mut found: BTreeMap<String, Self> = BTreeMap::new();
        for component in instances.into_iter().filter_map(|i| Self::of(doc, libs, i)) {
            match found.get_mut(&component.name) {
                Some(known) => known.uses.extend(component.uses),
                None => {
                    found.insert(component.name.clone(), component);
                }
            }
        }
        found.into_values().collect()
    }
}

/// A component of the code with a similar name.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Suggestion {
    pub component: String,
    /// From 0 to 1.
    pub likeness: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum LinkStatus {
    /// The component has stories. `reason` says how it was recognized.
    Linked { component: String, reason: String },
    /// The code has the component, but this Storybook shows no story of it.
    NoStory { component: String },
    /// Nothing in the code has this name.
    NoCode,
    /// None of its stories could be loaded.
    Broken { component: String, reason: String },
}

/// The story for one combination of variant properties.
#[derive(Debug, Clone, Serialize)]
pub struct Pick {
    /// The first copy with these properties.
    pub node: Guid,
    pub variants: BTreeMap<String, String>,
    pub count: usize,
    #[serde(flatten)]
    pub choice: Choice,
}

#[derive(Debug, Clone, Serialize)]
pub struct Link {
    pub design: String,
    pub count: usize,
    #[serde(flatten)]
    pub status: LinkStatus,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub picks: Vec<Pick>,
    /// How large the first pick is in the design and in the browser.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sizes: Option<Sizes>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<Suggestion>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Sizes {
    pub design: [f32; 2],
    pub code: [f32; 2],
}

impl Sizes {
    /// Whether the two can hardly be the same component, although their names match.
    pub fn differ(&self) -> bool {
        self.design.iter().zip(self.code).any(|(&design, code)| {
            let [small, large] = [design.min(code), design.max(code)];
            large - small > 8.0 && large > small * 1.5
        })
    }
}

/// Finds the code for every component, most used first.
pub fn link_report(
    doc: &FigDocument,
    components: Vec<DesignComponent>,
    storybook: &Storybook,
    browser: &mut Browser,
    ws: &mut DesignSystemWorkspace,
) -> Result<Vec<Link>> {
    let stories = storybook.by_component(ws);
    let matches: Vec<Option<ComponentMatch>> =
        components.iter().map(|c| find_code(doc, c, ws)).collect();
    let ids: BTreeSet<String> = matches
        .iter()
        .flatten()
        .filter_map(|m| stories.get(&m.component_name))
        .flat_map(|list| list.iter().map(|s| s.id.clone()))
        .collect();
    let (details, broken) = storybook.details(browser, &Vec::from_iter(ids))?;
    let details: BTreeMap<&str, &StoryDetails> = details.iter().map(|d| (d.id.as_str(), d)).collect();

    let mut links = Vec::new();
    for (component, found) in components.into_iter().zip(matches) {
        let count = component.uses.len();
        let (status, picks) = match found {
            None => (LinkStatus::NoCode, Vec::new()),
            Some(m) => match stories.get(&m.component_name) {
                None => (LinkStatus::NoStory { component: m.component_name }, Vec::new()),
                Some(list) => {
                    let loaded: Vec<StoryDetails> =
                        list.iter().filter_map(|s| details.get(s.id.as_str())).map(|d| (*d).clone()).collect();
                    if loaded.is_empty() {
                        (LinkStatus::Broken { reason: why_broken(list, &broken), component: m.component_name }, Vec::new())
                    } else {
                        let picks = pick_stories(doc, &component, &m, &loaded, ws);
                        (LinkStatus::Linked { component: m.component_name, reason: m.match_reason }, picks)
                    }
                }
            },
        };
        let suggestions = match status {
            LinkStatus::NoCode => suggest(&component.name, stories.keys()),
            _ => Vec::new(),
        };
        let first = picks.first().and_then(|p: &Pick| Some((doc.get_node(&p.node)?, &p.choice)));
        // A story that cannot be shown says so when its picture is taken.
        let sizes = first.and_then(|(node, choice)| {
            let options = PictureOptions { scale: 1.0, ..design_options(doc, node) };
            let picture = storybook.picture(browser, &choice.story, &choice.args, &options).ok()?;
            let code = [picture.component.width, picture.component.height];
            Some(Sizes { design: [node.width, node.height], code })
        });
        links.push(Link { design: component.name, count, status, picks, sizes, suggestions });
    }
    links.sort_by_key(|l| std::cmp::Reverse(l.count));
    Ok(links)
}

fn why_broken(stories: &[&Story], broken: &[BrokenStory]) -> String {
    let of_this = broken.iter().find(|b| stories.iter().any(|s| s.id == b.id));
    of_this.map_or_else(|| "its stories did not load".into(), |b| b.reason.clone())
}

fn find_code(
    doc: &FigDocument,
    component: &DesignComponent,
    ws: &DesignSystemWorkspace,
) -> Option<ComponentMatch> {
    // Figma links in stories name the component itself, or one of its copies.
    let find = |u: &DesignUse, guid: Guid| {
        let names = [component.name.as_str(), u.name.as_str()];
        resolve_component_for_file(guid, doc.origin_file_key.as_deref(), &names, &u.variants, ws)
    };
    let linked = component.uses.iter().find_map(|u| {
        let symbol = doc.get_node(&u.guid).and_then(|n| n.overridden_symbol_id.or(n.symbol_id));
        let set = symbol.and_then(|s| doc.get_node(&s)?.parent);
        let guids = [Some(u.guid), symbol, set].into_iter().flatten();
        guids.filter(|g| ws.figma_node_links.contains_key(g)).find_map(|g| find(u, g))
    });
    linked.or_else(|| component.uses.first().and_then(|u| find(u, u.guid)))
}

fn pick_stories(
    doc: &FigDocument,
    component: &DesignComponent,
    found: &ComponentMatch,
    stories: &[StoryDetails],
    ws: &DesignSystemWorkspace,
) -> Vec<Pick> {
    let mut groups: BTreeMap<&BTreeMap<String, String>, Vec<&DesignUse>> = BTreeMap::new();
    for u in &component.uses {
        groups.entry(&u.variants).or_default().push(u);
    }
    let name = normalize_component_key(&component.name);
    let rule = ws
        .code_connect
        .rules
        .iter()
        .find(|r| normalize_component_key(&r.figma_component) == name);
    let mut picks: Vec<Pick> = groups
        .into_iter()
        .filter_map(|(variants, uses)| {
            let first = uses[0];
            let mut wanted = Wanted {
                variants: variants.clone(),
                props: BTreeMap::new(),
                texts: doc.get_node(&first.guid).map(|n| instance_texts(doc, n)).unwrap_or_default(),
            };
            if let Some(rule) = rule {
                let mapped: Vec<String> =
                    rule.prop_map.keys().map(|k| normalize_component_key(k)).collect();
                wanted.variants.retain(|k, _| !mapped.contains(&normalize_component_key(k)));
                let names = [component.name.as_str()];
                // The rule's props for these variants.
                let props = resolve_component_for_file(first.guid, None, &names, variants, ws);
                wanted.props = props.map_or_else(|| found.suggested_props.clone(), |m| m.suggested_props);
            }
            Some(Pick {
                node: first.guid,
                variants: variants.clone(),
                count: uses.len(),
                choice: choose(&wanted, stories)?,
            })
        })
        .collect();
    picks.sort_by_key(|p| std::cmp::Reverse(p.count));
    picks
}

fn parents<'a>(doc: &'a FigDocument, node: &'a DesignNode) -> impl Iterator<Item = &'a DesignNode> {
    std::iter::successors(Some(node), |n| n.parent.and_then(|p| doc.get_node(&p))).take(1000)
}

/// Whether the design shows a layer: neither it nor a layer around it is hidden.
pub fn is_shown(doc: &FigDocument, node: &DesignNode) -> bool {
    parents(doc, node).all(|n| n.visible)
}

/// A window as large as the screen around a copy, and the copy's width.
pub fn design_options(doc: &FigDocument, node: &DesignNode) -> PictureOptions {
    let mut options = PictureOptions { width: design_width(doc, node), ..PictureOptions::default() };
    let screen = parents(doc, node)
        .skip(1)
        .take_while(|n| !matches!(n.node_type.as_str(), "CANVAS" | "SECTION" | "DOCUMENT"))
        .last();
    if let Some(screen) = screen {
        let sides = [screen.width, screen.height].map(f32::round);
        // Anything smaller is no screen.
        if sides[0] >= 320.0 && sides[1] >= 240.0 && sides[0].max(sides[1]) <= 8192.0 {
            options.window = sides.map(|side| side as u32);
        }
    }
    options
}

/// The width that the design gives a copy. `None` when it follows the content.
fn design_width(doc: &FigDocument, node: &DesignNode) -> Option<f32> {
    let component = node.overridden_symbol_id.or(node.symbol_id).and_then(|s| doc.get_node(&s));
    let layout = node.auto_layout.as_ref().or_else(|| component?.auto_layout.as_ref());
    let parent = node.parent.and_then(|p| doc.get_node(&p)).and_then(|p| p.auto_layout.as_ref());
    let fills = parent.is_some_and(|al| {
        if al.main_axis() == 0 { node.fills_main_axis() } else { node.fills_cross_axis() }
    });
    let hugs = layout.is_some_and(|al| al.hugs(0)) && !fills;
    (!hugs && node.width > 0.0).then_some(node.width)
}

/// The words of a name: `Primary Button/Large` and `PrimaryButtonLarge` have the same.
fn words(name: &str) -> BTreeSet<String> {
    let mut words = vec![String::new()];
    let mut was_lower = false;
    for c in name.chars() {
        if !c.is_alphanumeric() || (c.is_uppercase() && was_lower) {
            words.push(String::new());
        }
        was_lower = c.is_lowercase() || c.is_numeric();
        if c.is_alphanumeric()
            && let Some(word) = words.last_mut()
        {
            word.push(c);
        }
    }
    let plain = words.iter().map(|w| normalize_component_key(w)).map(|w| {
        let english = match w.as_str() {
            "botao" => "button",
            "cartao" => "card",
            "icone" => "icon",
            "texto" => "text",
            "imagem" => "image",
            "lista" => "list",
            "menu" => "menu",
            "cabecalho" => "header",
            "aba" | "abas" => "tab",
            "etiqueta" | "selo" => "tag",
            "campo" => "input",
            "carrossel" => "carousel",
            other => other,
        };
        let singular = english.strip_suffix('s').filter(|w| w.len() > 2 && !w.ends_with('s'));
        singular.unwrap_or(english).to_string()
    });
    // Says nothing about which component it is.
    plain.filter(|w| !w.is_empty() && w != "component" && w != "componente").collect()
}

fn suggest<'a>(design: &str, code: impl Iterator<Item = &'a String>) -> Vec<Suggestion> {
    let wanted = words(design);
    let mut found: Vec<Suggestion> = code
        .filter_map(|name| {
            let own = words(name);
            let shared = own.intersection(&wanted).count() as f32;
            let all = own.union(&wanted).count() as f32;
            // One name says all that the other says, and maybe more.
            let contained = shared > 0.0 && (own.is_subset(&wanted) || wanted.is_subset(&own));
            contained.then(|| Suggestion { component: name.clone(), likeness: shared / all })
        })
        .collect();
    found.sort_by(|a, b| b.likeness.total_cmp(&a.likeness).then_with(|| a.component.cmp(&b.component)));
    found.truncate(MAX_SUGGESTIONS);
    found
}

/// The best suggestion for each component without a link, as a Code Connect file to correct and
/// confirm.
pub fn suggested_config(links: &[Link]) -> CodeConnectConfig {
    let rules = links.iter().filter_map(|link| {
        Some(CodeConnectRule {
            figma_component: link.design.clone(),
            code_component: link.suggestions.first()?.component.clone(),
            prop_map: BTreeMap::new(),
            default_props: BTreeMap::new(),
        })
    });
    CodeConnectConfig { rules: rules.collect(), ..CodeConnectConfig::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similar_names_are_suggested() {
        let code = ["ButtonComponent", "IconButton", "CardList", "Grid", "Thumbnail"].map(String::from);
        let names = |design: &str| -> Vec<String> {
            suggest(design, code.iter()).into_iter().map(|s| s.component).collect()
        };
        assert_eq!(names("Botão Primário"), ["ButtonComponent"]);
        assert_eq!(names("icon-button / large"), ["IconButton", "ButtonComponent"]);
        assert_eq!(names("Lista de Cards"), ["CardList"]);
        assert!(names("Avatar").is_empty() && names("🔥").is_empty());
    }
}
