//! Which components of a design have a counterpart in the code, and which do not.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use ponte_code::{
    normalize_component_key, normalize_title, resolve_component_for_file, CodeConnectConfig, CodeConnectRule,
    DesignSystemWorkspace,
};
use ponte_core::{ComponentMatch, DesignNode, Guid, Result};
use ponte_fig::{instance_contents, FigDocument, LibraryIndex};
use ponte_verify::Browser;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::matching::{choose, Choice, StoryDetails, Wanted};
use crate::storybook::{by_component, same_file, BrokenStory, Components, PictureOptions, Story, Storybook};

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
    /// Several components have this name, and nothing says which one it is.
    Ambiguous { component: String, titles: Vec<String> },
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
    /// The stories of the component that load.
    #[serde(skip)]
    pub stories: Vec<String>,
    /// All stories of the component, also those that do not load at the moment.
    #[serde(skip)]
    pub(crate) listed: Vec<String>,
    /// Whether nothing is known of its stories yet, because they are still being loaded.
    #[serde(skip)]
    pub is_loading: bool,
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

impl std::fmt::Display for Sizes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ([dw, dh], [cw, ch]) = (self.design, self.code);
        write!(f, "{dw:.0} × {dh:.0} in the design, {cw:.0} × {ch:.0} in the code")
    }
}

impl Link {
    /// Why the component has no story, or none that fits.
    pub fn problem(&self) -> String {
        match &self.status {
            LinkStatus::Linked { .. } => "no story fits".into(),
            LinkStatus::NoStory { component } => {
                format!("{component} is in the code, but has no story here")
            }
            LinkStatus::Ambiguous { component, titles } => {
                let titles = titles.join(" or ");
                format!(
                    "the code has several components called {component}. Write in the links file which one it is: \
                     {titles}"
                )
            }
            LinkStatus::Broken { component, reason } => {
                format!("the stories of {component} do not load: {reason}")
            }
            LinkStatus::NoCode if self.suggestions.is_empty() => "nothing similar in the code".into(),
            LinkStatus::NoCode => {
                let names: Vec<&str> = self.suggestions.iter().map(|s| s.component.as_str()).collect();
                format!("no component of this name in the code, maybe {}", names.join(" or "))
            }
        }
    }
}

/// What is known of the stories without asking the browser again.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    stories: Vec<Story>,
    details: BTreeMap<String, StoryDetails>,
    /// Stories that do not load, and why.
    broken: BTreeMap<String, String>,
    matches: Matches,
}

/// What was found before, so that an edit only costs the copies that it changes.
#[derive(Debug, Clone, Default)]
struct Matches {
    /// The links between design and code that this belongs to.
    config: Option<CodeConnectConfig>,
    code: Components,
    /// The links of [`Catalog::links`] when it was last called.
    links: HashMap<Asked, Link>,
}

impl Matches {
    /// Starts again if the links between design and code are others.
    fn follow(&mut self, stories: &[Story], ws: &mut DesignSystemWorkspace) {
        if self.config.as_ref() != Some(&ws.code_connect) {
            let code = by_component(stories, ws);
            *self = Self { config: Some(ws.code_connect.clone()), code, links: HashMap::new() };
        }
    }
}

/// Everything about a copy in the design that its [`Link`] depends on.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Asked {
    component: String,
    copy: String,
    variants: BTreeMap<String, String>,
    /// The layers that a story names with a Figma link.
    linked: Vec<Guid>,
    texts: Vec<(String, String)>,
    components: Vec<String>,
}

impl Asked {
    /// `None` for several copies together.
    fn of(doc: &FigDocument, component: &DesignComponent, ws: &DesignSystemWorkspace) -> Option<Self> {
        let [u] = component.uses.as_slice() else {
            return None;
        };
        let contents = doc.get_node(&u.guid).map(|n| instance_contents(doc, n)).unwrap_or_default();
        Some(Self {
            component: component.name.clone(),
            copy: u.name.clone(),
            variants: u.variants.clone(),
            linked: linked_layers(doc, u, ws).collect(),
            texts: contents.texts,
            components: contents.components,
        })
    }
}

impl Catalog {
    pub fn new(stories: Vec<Story>) -> Self {
        Self { stories, ..Self::default() }
    }

    pub fn add(&mut self, details: Vec<StoryDetails>, broken: Vec<BrokenStory>) {
        self.details.extend(details.into_iter().map(|d| (d.id.clone(), d)));
        self.broken.extend(broken.into_iter().map(|b| (b.id, b.reason)));
        self.matches.links.clear();
    }

    /// The stories whose details [`Catalog::links`] needs and does not have yet. Their details may
    /// lead to others, so ask again until there are none.
    pub fn unknown(
        &mut self,
        doc: &FigDocument,
        components: &[DesignComponent],
        ws: &mut DesignSystemWorkspace,
    ) -> Vec<String> {
        self.matches.follow(&self.stories, ws);
        let Matches { code, links, .. } = &self.matches;
        let stories = &code.stories;
        // Nothing was missing for a link that is known.
        let is_known = |c: &&DesignComponent| Asked::of(doc, c, ws).is_some_and(|a| links.contains_key(&a));
        let new = components.iter().filter(|c| links.is_empty() || !is_known(c));
        let found: BTreeSet<String> =
            new.filter_map(|c| find_code(doc, c, ws, code)?.ok()).map(|m| m.component_name).collect();
        let mut ids: BTreeSet<&String> =
            found.iter().filter_map(|name| stories.get(name)).flatten().map(|s| &s.id).collect();
        let is_new = |id: &&String| !self.details.contains_key(*id) && !self.broken.contains_key(*id);

        // Props whose values are a list of another component, such as the names of its icons.
        let mut borrowed: Vec<(String, String, Vec<Value>)> = Vec::new();
        for own in found.iter().filter_map(|name| stories.get(name)) {
            let known: Vec<&StoryDetails> = own.iter().filter_map(|s| self.details.get(&s.id)).collect();
            for (details, (name, prop)) in known.iter().flat_map(|d| d.props.iter().map(move |p| (d, p))) {
                let Some((component, theirs)) = prop.same_as(name) else {
                    continue;
                };
                // Another story of the component may show what the type does not say.
                if known.iter().any(|d| d.props.get(name).is_some_and(|p| p.is_object)) {
                    continue;
                }
                let mut lists: Vec<&Vec<Value>> = Vec::new();
                let mut waits = false;
                for owner in code.called(component) {
                    match owner.iter().find_map(|s| self.details.get(&s.id)?.props.get(theirs)) {
                        Some(found) => lists.push(&found.options),
                        None => {
                            waits |= owner.iter().any(|s| is_new(&&s.id));
                            ids.extend(owner.iter().map(|s| &s.id));
                        }
                    }
                }
                // A story with another value shows that the lists differ.
                lists.retain(|list| !list.is_empty() && details.args.get(name).is_none_or(|own| list.contains(own)));
                lists.dedup();
                if let ([list], false) = (lists.as_slice(), waits) {
                    borrowed.push((details.id.clone(), name.clone(), list.to_vec()));
                }
            }
        }
        let ids = ids.into_iter().filter(is_new).cloned().collect();
        for (id, name, options) in borrowed {
            if let Some(prop) = self.details.get_mut(&id).and_then(|d| d.props.get_mut(&name)) {
                prop.options = options;
            }
        }
        ids
    }

    /// Forgets the values in `args` that a story has no props for any more. While the story does not
    /// load, nothing is known of its props.
    pub(crate) fn drop_unknown(&self, story: &str, args: &mut Map<String, Value>) {
        if let Some(story) = self.details.get(story) {
            args.retain(|name, _| story.props.contains_key(name) || story.args.contains_key(name));
        }
    }

    /// Whether the Storybook lists a story, also if it does not load at the moment.
    pub fn has(&self, story: &str) -> bool {
        self.stories.iter().any(|s| s.id == story)
    }

    /// Everything that is known of a story.
    pub fn details(&self, story: &str) -> Option<&StoryDetails> {
        self.details.get(story)
    }

    /// Asks for everything that [`Catalog::links`] needs.
    pub fn load(
        &mut self,
        doc: &FigDocument,
        components: &[DesignComponent],
        storybook: &Storybook,
        browser: &mut Browser,
        ws: &mut DesignSystemWorkspace,
    ) -> Result<()> {
        loop {
            let unknown = self.unknown(doc, components, ws);
            if unknown.is_empty() {
                return Ok(());
            }
            let (details, broken) = storybook.details(browser, &unknown)?;
            self.add(details, broken);
            // Every story counts as asked, or this would never end.
            for id in unknown.into_iter().filter(|id| !self.details.contains_key(id)) {
                self.broken.entry(id).or_insert_with(|| "Storybook knows nothing about it".into());
            }
        }
    }

    /// The code for every component, in the same order.
    pub fn links(
        &mut self,
        doc: &FigDocument,
        components: &[DesignComponent],
        ws: &mut DesignSystemWorkspace,
    ) -> Vec<Link> {
        self.matches.follow(&self.stories, ws);
        let mut before = std::mem::take(&mut self.matches.links);
        let mut known: HashMap<Asked, Link> = HashMap::with_capacity(before.len());
        let find = |component: &DesignComponent| {
            let new = || self.link(doc, component, &self.matches.code, ws);
            let Some(asked) = Asked::of(doc, component, ws) else {
                return new();
            };
            let last = before.remove(&asked);
            let mut link = known.entry(asked).or_insert_with(|| last.unwrap_or_else(new)).clone();
            // Copies that are alike share the rest.
            link.picks.iter_mut().for_each(|pick| pick.node = component.uses[0].guid);
            link
        };
        let links = components.iter().map(find).collect();
        self.matches.links = known;
        links
    }

    fn link(
        &self,
        doc: &FigDocument,
        component: &DesignComponent,
        code: &Components,
        ws: &DesignSystemWorkspace,
    ) -> Link {
        let (mut ids, mut listed, mut is_loading) = (Vec::new(), Vec::new(), false);
        let (status, picks) = match find_code(doc, component, ws, code) {
            None => (LinkStatus::NoCode, Vec::new()),
            Some(Err(status)) => (status, Vec::new()),
            Some(Ok(m)) => match code.stories.get(&m.component_name) {
                None => (LinkStatus::NoStory { component: m.component_name }, Vec::new()),
                Some(list) => {
                    listed = list.iter().map(|s| s.id.clone()).collect();
                    let loaded: Vec<&StoryDetails> =
                        list.iter().filter_map(|s| self.details.get(&s.id)).collect();
                    if loaded.is_empty() {
                        is_loading = list.iter().any(|s| !self.broken.contains_key(&s.id));
                        let why = list.iter().find_map(|s| self.broken.get(&s.id)).cloned();
                        let reason = why.unwrap_or_else(|| "its stories did not load".into());
                        (LinkStatus::Broken { component: m.component_name, reason }, Vec::new())
                    } else {
                        ids = loaded.iter().map(|d| d.id.clone()).collect();
                        let picks = pick_stories(doc, component, &m, &loaded, ws);
                        (LinkStatus::Linked { component: m.component_name, reason: m.match_reason }, picks)
                    }
                }
            },
        };
        let suggestions = match status {
            LinkStatus::NoCode => suggest(&component.name, code.stories.keys()),
            _ => Vec::new(),
        };
        Link {
            design: component.name.clone(),
            count: component.uses.len(),
            status,
            picks,
            stories: ids,
            listed,
            is_loading,
            sizes: None,
            suggestions,
        }
    }
}

/// Finds the code for every component, most used first.
pub fn link_report(
    doc: &FigDocument,
    components: &[DesignComponent],
    storybook: &Storybook,
    browser: &mut Browser,
    ws: &mut DesignSystemWorkspace,
) -> Result<Vec<Link>> {
    let mut catalog = Catalog::new(storybook.stories.clone());
    catalog.load(doc, components, storybook, browser, ws)?;
    let mut links = catalog.links(doc, components, ws);
    for link in &mut links {
        let first = link.picks.first().and_then(|p| Some((doc.get_node(&p.node)?, &p.choice)));
        let Some((node, choice)) = first else { continue };
        let options = PictureOptions { scale: 1.0, ..design_options(doc, node) };
        // A story that cannot be shown says so when its picture is taken.
        let picture = storybook.picture_or_reason(browser, &choice.story, &choice.args, &options)?.ok();
        link.sizes = picture.map(|p| Sizes {
            design: [node.width, node.height],
            code: [p.component.width, p.component.height],
        });
    }
    links.sort_by_key(|l| std::cmp::Reverse(l.count));
    Ok(links)
}

/// The code for a component, or [`LinkStatus::Ambiguous`].
fn find_code(
    doc: &FigDocument,
    component: &DesignComponent,
    ws: &DesignSystemWorkspace,
    code: &Components,
) -> Option<std::result::Result<ComponentMatch, LinkStatus>> {
    // Figma links in stories name the component itself, or one of its copies.
    let find = |u: &DesignUse, guid: Guid| {
        let names = [component.name.as_str(), u.name.as_str()];
        resolve_component_for_file(guid, doc.origin_file_key.as_deref(), &names, &u.variants, ws)
    };
    let linked = component.uses.iter().find_map(|u| {
        linked_layers(doc, u, ws).find_map(|g| Some((find(u, g)?, Some(&ws.figma_node_links.get(&g)?.1.file))))
    });
    let (mut found, file) = linked.or_else(|| component.uses.first().and_then(|u| Some((find(u, u.guid)?, None))))?;
    let titles = code.sharing(&found.component_name);
    if titles.is_none() && code.stories.contains_key(&found.component_name) {
        return Some(Ok(found));
    }
    // The name alone is not enough. A link in a story is one to its file, and a rule may name the title.
    let title = normalize_title(&found.component_name);
    let meant = match file.filter(|_| found.match_reason.starts_with("storybook-figma-link")) {
        Some(file) => code.only(|s| same_file(&s.file, file)),
        None if found.match_reason.starts_with("code-connect") => code.only(|s| normalize_title(&s.title) == title),
        None => None,
    };
    match (meant, titles) {
        (Some(name), _) => found.component_name = name.clone(),
        (None, Some(titles)) => {
            return Some(Err(LinkStatus::Ambiguous { component: found.component_name, titles: titles.clone() }));
        }
        (None, None) => {}
    }
    Some(Ok(found))
}

/// Of a copy, its component and the set around it, those that a story names with a Figma link.
fn linked_layers(doc: &FigDocument, u: &DesignUse, ws: &DesignSystemWorkspace) -> impl Iterator<Item = Guid> {
    let symbol = doc.get_node(&u.guid).and_then(|n| n.overridden_symbol_id.or(n.symbol_id));
    let set = symbol.and_then(|s| doc.get_node(&s)?.parent);
    let guids = [Some(u.guid), symbol, set].into_iter().flatten();
    guids.filter(|g| ws.figma_node_links.contains_key(g))
}

fn pick_stories(
    doc: &FigDocument,
    component: &DesignComponent,
    found: &ComponentMatch,
    stories: &[&StoryDetails],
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
            let contents = doc.get_node(&first.guid).map(|n| instance_contents(doc, n));
            let contents = contents.unwrap_or_default();
            let mut wanted = Wanted {
                variants: variants.clone(),
                props: BTreeMap::new(),
                texts: contents.texts,
                components: contents.components,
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
                choice: choose(&wanted, stories.iter().copied())?,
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

/// A window as large as the screen around a copy, and the copy's size.
pub fn design_options(doc: &FigDocument, node: &DesignNode) -> PictureOptions {
    let width = design_width(doc, node);
    let height = width.map(|_| node.height).filter(|h| *h > 0.0);
    let mut options = PictureOptions { width, height, ..PictureOptions::default() };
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
