//! Which story and which props show what the design shows.

use std::collections::BTreeMap;

use ponte_code::normalize_component_key as key;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A prop of the component behind a story.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Prop {
    /// `string`, `boolean`, `number`, `enum` and others, as Storybook names them.
    pub kind: String,
    /// The values that the prop accepts, if it is limited to some.
    #[serde(default)]
    pub options: Vec<Value>,
    /// The value without the prop, as Storybook writes it.
    #[serde(default)]
    pub default: Option<String>,
    /// The type as the code names it, if Storybook does not know its values.
    #[serde(default)]
    pub source: Option<String>,
    /// The story itself gives it an element, a component or another value that is no text, number
    /// or switch.
    #[serde(default)]
    pub is_object: bool,
}

/// Types that hold elements or components, as their libraries and Storybook name them.
const ELEMENTS: [&str; 27] = [
    "ReactNode", "ReactElement", "ReactChild", "ReactPortal", "ReactFragment", "Element", "JSXElement",
    "JSXElementConstructor", "ElementType", "ComponentType", "ComponentClass", "FunctionComponent", "FC",
    "ExoticComponent", "NamedExoticComponent", "ForwardRefExoticComponent", "MemoExoticComponent",
    "LazyExoticComponent", "Component", "VNode", "VNodeChild", "ComponentChild", "ComponentChildren", "Snippet",
    // Without types, `PropTypes` say it.
    "node", "element", "elementType",
];

/// The names in a type: `JSX`, `Element` and `null` in `JSX.Element | null`.
fn names_in(source: &str) -> impl Iterator<Item = &str> {
    // Every second part is a text in quotes.
    let outside = source.split(['"', '\'']).step_by(2);
    outside.flat_map(|part| part.split(|c: char| !c.is_alphanumeric() && c != '_')).filter(|name| !name.is_empty())
}

impl Prop {
    pub fn is_switch(&self, own: Option<&Value>) -> bool {
        self.kind == "boolean" || own.is_some_and(Value::is_boolean)
    }

    /// The component and the prop that this one takes its values from, as `IconProps["name"]`
    /// does. `None` when the values are known, or the type is something else. A name that only the
    /// code can explain, such as `IconName`, says nothing against it.
    pub(crate) fn same_as(&self, name: &str) -> Option<(&str, &str)> {
        if !self.options.is_empty() {
            return None;
        }
        let by_type = self.source.as_deref().and_then(Self::member);
        // Storybook often does not know the type. The name still says what it is.
        let is_text = matches!(self.kind.as_str(), "" | "string" | "other" | "union") && !self.holds_elements();
        by_type.or_else(|| (is_text && is_icon_name(name)).then_some(("Icon", "name")))
    }

    /// Whether it takes an element or a component, maybe next to other values. Text would be shown
    /// as text there.
    fn holds_elements(&self) -> bool {
        self.source.iter().flat_map(|s| names_in(s)).any(|name| ELEMENTS.contains(&name))
    }

    /// `IconProps["name"]` or `ComponentProps<typeof Icon>["name"]` as component and prop.
    fn member(source: &str) -> Option<(&str, &str)> {
        let (owner, prop) = source.trim().strip_suffix(']')?.split_once('[')?;
        let component = match owner.split_once("typeof ") {
            Some((_, component)) => component.strip_suffix('>')?,
            None => owner.strip_suffix("Props")?,
        };
        let is_name = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
        let prop = prop.trim_matches(['"', '\'']);
        (is_name(component) && is_name(prop)).then_some((component, prop))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct StoryDetails {
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// Texts, numbers and switches that the story sets itself.
    pub args: Map<String, Value>,
    pub props: BTreeMap<String, Prop>,
    /// The story draws itself its own way, so it may ignore its props.
    pub own_render: bool,
    /// Whether the story takes props at all.
    pub uses_args: bool,
}

/// What the design says about one copy of a component.
#[derive(Debug, Clone, Default)]
pub struct Wanted {
    /// Variant properties of the design, such as `State` = `Focused`.
    pub variants: BTreeMap<String, String>,
    /// Props that a Code Connect rule sets.
    pub props: BTreeMap<String, String>,
    /// Name and content of each visible text layer.
    pub texts: Vec<(String, String)>,
    /// Names of the components inside, such as `Navigation / Back`.
    pub components: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Choice {
    pub story: String,
    /// Props that differ from the story's own values.
    pub args: Map<String, Value>,
    /// Variant properties without a counterpart in the code.
    pub unmatched: BTreeMap<String, String>,
}

impl Choice {
    /// What the design shows and the code does not have, in one line.
    pub fn missing(&self) -> Option<String> {
        let parts: Vec<String> = self.unmatched.iter().map(|(k, v)| format!("{k}={v}")).collect();
        (!parts.is_empty()).then(|| format!("Not in the code: {}", parts.join(", ")))
    }
}

/// Props that hold the text of a component.
const TEXT_PROPS: [&str; 7] = ["children", "title", "label", "text", "name", "content", "message"];

/// Words for the state of a component, each as the stem that [`stem`] gives.
const STATES: [&str; 9] =
    ["focus", "select", "load", "disabl", "press", "hover", "active", "error", "check"];

/// Words for a component without any special state.
const AT_REST: [&str; 13] = [
    "default", "normal", "idle", "rest", "enabled", "unfocused", "unselected", "none", "regular",
    "base", "padrao", "off", "inicial",
];

/// Different words for the same property.
const SAME_NAME: [&[&str]; 6] = [
    &["size", "tamanho"],
    &["width", "largura"],
    &["height", "altura"],
    &["color", "cor"],
    &["variant", "variante", "type", "tipo", "kind", "style", "estilo"],
    &["text", "texto", "label", "rotulo", "title", "titulo"],
];

const SAME_VALUE: [&[&str]; 9] = [
    &["xs", "xsmall", "extrasmall"],
    &["sm", "s", "small", "pequeno", "pequena"],
    &["md", "m", "medium", "medio", "media"],
    &["lg", "l", "large", "grande"],
    &["xl", "xlarge", "extralarge"],
    &["primary", "primario", "primaria"],
    &["secondary", "secundario", "secundaria"],
    &["left", "esquerda"],
    &["right", "direita"],
];

fn same_group(groups: &[&[&str]], a: &str, b: &str) -> bool {
    a == b || groups.iter().any(|g| g.contains(&a) && g.contains(&b))
}

/// A word for a state without its ending: `isFocused`, `Focus` and `foco` are the same.
fn stem(name: &str) -> String {
    // `isFocused`, but not `island`.
    let bare = ["is", "has", "show", "with"]
        .iter()
        .find_map(|p| name.strip_prefix(p).filter(|r| r.starts_with(char::is_uppercase)))
        .unwrap_or(name);
    let word = key(bare);
    let translated = match word.as_str() {
        "foco" | "focado" | "focada" | "comfoco" | "emfoco" => "focus",
        "selecionado" | "selecionada" => "select",
        "carregando" => "load",
        "desabilitado" | "desabilitada" | "desativado" | "desativada" => "disabl",
        "pressionado" | "pressionada" => "press",
        "ativo" | "ativa" => "active",
        "erro" => "error",
        "marcado" | "marcada" => "check",
        other => other,
    };
    let short = ["ed", "ing"]
        .iter()
        .find_map(|end| translated.strip_suffix(end))
        .filter(|s| s.len() >= 3);
    short.unwrap_or(translated).to_string()
}

fn switch(value: &str) -> Option<bool> {
    match key(value).as_str() {
        "on" | "true" | "yes" | "sim" => Some(true),
        "off" | "false" | "no" | "nao" => Some(false),
        _ => None,
    }
}

/// Whether a prop shows the text that it gets. If the type does not say so, the story's own value
/// may look like one of a few: `home` and `ArrowLeft` do, `Save` and `click me` do not.
fn shows_text(name: &str, prop: Option<&Prop>, own: &str) -> bool {
    if prop.is_some_and(|p| !p.options.is_empty()) {
        return false;
    }
    let is_one_word = !own.is_empty() && own.chars().all(|c| c.is_alphanumeric() || "-_.:/".contains(c));
    let has_hump = || own.chars().zip(own.chars().skip(1)).any(|(a, b)| a.is_lowercase() && b.is_uppercase());
    let is_code = is_one_word && (own.starts_with(char::is_lowercase) || has_hump());
    let takes_any = prop.and_then(|p| p.source.as_deref()).is_none_or(|source| {
        names_in(source).any(|n| ["string", "any", "unknown"].contains(&n) || ELEMENTS.contains(&n))
    });
    // A `name` is as often one of an icon or a field as one of a person.
    match (takes_any, key(name) == "name") {
        (true, false) => true,
        (false, true) => !is_one_word,
        _ => !is_code,
    }
}

/// `value` in the type of the prop, if the prop accepts it.
fn typed(prop: &Prop, own: Option<&Value>, value: &str) -> Option<Value> {
    if !prop.options.is_empty() {
        let wanted = key(value);
        let text = |o: &Value| o.as_str().map_or_else(|| o.to_string(), str::to_string);
        let options = || prop.options.iter().map(|o| (o, key(&text(o))));
        return options()
            .find(|(_, o)| *o == wanted)
            .or_else(|| options().find(|(_, o)| same_group(&SAME_VALUE, o, &wanted)))
            .map(|(o, _)| o.clone());
    }
    match (prop.kind.as_str(), own) {
        ("boolean", _) | ("", Some(Value::Bool(_))) => switch(value).map(Value::Bool),
        ("number", _) | ("", Some(Value::Number(_))) => {
            let number: serde_json::Number = value.trim().parse().ok()?;
            Some(Value::Number(number))
        }
        ("string", _) | ("", Some(Value::String(_))) => Some(value.into()),
        _ => None,
    }
}

/// Whether the story's name says that it shows `value`, as "With Icon" does for `Icon`.
fn is_named_after(story: &StoryDetails, value: &str) -> bool {
    let words = |text: &str| -> Vec<String> {
        let words = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
        words.map(stem).collect()
    };
    let (name, wanted) = (words(&story.name), words(value));
    key(value) == key(&story.name)
        || !wanted.is_empty() && wanted.iter().all(|word| name.contains(word))
}

/// Whether a prop names the icon of a component.
pub(crate) fn is_icon(name: &str, prop: &Prop) -> bool {
    is_icon_name(name) && prop.options.iter().any(Value::is_string)
}

/// Whether the last word is `icon`, before `name` or not: `leftIcon`, `icon_name`, but not `favicon`.
fn is_icon_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let bare = lower.strip_suffix("name").unwrap_or(&lower).trim_end_matches(['-', '_']);
    bare.strip_suffix("icon").is_some_and(|before| {
        before.is_empty() || before.ends_with(['-', '_']) || name[before.len()..].starts_with('I')
    })
}

/// The prop for the icon, among those for icons of a special case.
fn icon_prop(story: &StoryDetails) -> Option<(&String, &Prop)> {
    let icons: Vec<_> = story.props.iter().filter(|(name, prop)| is_icon(name, prop)).collect();
    let only = |keep: &dyn Fn(&str) -> bool| {
        let mut found = icons.iter().filter(|(name, _)| keep(name));
        found.next().filter(|_| found.next().is_none()).copied()
    };
    only(&|name| matches!(key(name).as_str(), "icon" | "iconname"))
        .or_else(|| only(&|name| story.args.contains_key(name)))
        .or_else(|| only(&|_| true))
}

/// The last part of a name: `Back` in `Navigation / Back`.
pub(crate) fn last_part(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name).trim()
}

struct Attempt {
    choice: Choice,
    rank: (bool, usize, bool, usize),
}

fn attempt(wanted: &Wanted, story: &StoryDetails) -> Attempt {
    let mut args = Map::new();
    let mut unmatched = BTreeMap::new();
    let own = |name: &str| story.args.get(name);
    for (name, value) in &wanted.props {
        if let Some(prop) = story.props.get(name)
            && let Some(value) = typed(prop, own(name), value)
        {
            args.insert(name.clone(), value);
        }
    }
    let is_switch = |name: &str| story.props[name].is_switch(own(name));

    let mut state = None;
    for (property, value) in &wanted.variants {
        let (wanted_key, wanted_stem) = (key(property), stem(property));
        let mut shows_or_hides_text = false;
        let by_name = story.props.iter().find_map(|(name, prop)| {
            let same = same_group(&SAME_NAME, &key(name), &wanted_key) || stem(name) == wanted_stem;
            let typed = same.then(|| typed(prop, own(name), value))??;
            // `Label=True` says that there is a label. What it says is in a text layer.
            if typed.is_string() && prop.options.is_empty() && switch(value).is_some() {
                shows_or_hides_text = true;
                return None;
            }
            Some((name.clone(), typed))
        });
        if let Some((name, value)) = by_name {
            args.entry(name).or_insert(value);
            continue;
        }
        if shows_or_hides_text {
            continue;
        }
        let word = stem(value);
        let state_prop = story.props.keys().find(|name| is_switch(name) && stem(name) == word);
        if let Some(name) = state_prop {
            args.entry(name.clone()).or_insert(true.into());
            state = Some(word);
            continue;
        }
        if AT_REST.contains(&key(value).as_str()) {
            state.get_or_insert_default();
            continue;
        }
        let mut accepting = story.props.iter().filter(|(_, p)| !p.options.is_empty()).filter_map(
            |(name, prop)| Some((name.clone(), typed(prop, None, value)?)),
        );
        if let (Some((name, value)), None) = (accepting.next(), accepting.next()) {
            args.entry(name).or_insert(value);
        } else if !is_named_after(story, value) {
            unmatched.insert(property.clone(), value.clone());
        }
    }
    // The design names one state, so the story's other ones are off.
    if let Some(state) = state {
        for (name, value) in &story.args {
            let other = stem(name);
            if value == &Value::Bool(true) && other != state && STATES.contains(&other.as_str()) {
                args.entry(name.clone()).or_insert(false.into());
            }
        }
    }

    let named_for_text = story.args.iter().filter_map(|(name, own)| {
        TEXT_PROPS.contains(&key(name).as_str()).then_some((name, own.as_str()?))
    });
    let (texts, others): (Vec<_>, Vec<_>) =
        named_for_text.partition(|(name, own)| shows_text(name, story.props.get(*name), own));
    let texts: Vec<&String> = texts.into_iter().map(|(name, _)| name).collect();
    // A choice such as `new` or `sale` keeps its value, unless a text of the design is another one.
    for (name, _) in &others {
        let named = wanted.texts.iter().find(|(layer, _)| key(layer) == key(name));
        let only = || match wanted.texts.as_slice() {
            [only] if texts.is_empty() && others.len() == 1 => Some(only),
            _ => None,
        };
        let prop = story.props.get(*name).filter(|p| !p.options.is_empty());
        if let (Some(prop), Some((_, text))) = (prop, named.or_else(only))
            && let Some(value) = typed(prop, own(name), text)
        {
            args.entry((*name).clone()).or_insert(value);
        }
    }
    if let ([(_, text)], [name]) = (wanted.texts.as_slice(), texts.as_slice()) {
        args.entry((*name).clone()).or_insert(text.as_str().into());
    } else if wanted.texts.is_empty() {
        // The story's sample text would show where the design has none.
        for name in texts {
            args.entry(name.clone()).or_insert("".into());
        }
    } else {
        for name in texts {
            let layer = wanted.texts.iter().find(|(layer, _)| key(layer) == key(name));
            if let Some((_, text)) = layer {
                args.entry(name.clone()).or_insert(text.as_str().into());
            }
        }
    }

    args.retain(|name, value| story.args.get(name) != Some(value));
    // Fewer switches than words to set, because every story has other words.
    let changes = args.values().filter(|v| !v.is_string()).count();
    let rank = (!story.uses_args && !args.is_empty(), unmatched.len(), story.own_render, changes);

    // Any story can show any icon, so the icon does not decide which one it is.
    if let Some((name, prop)) = icon_prop(story).filter(|(name, _)| !args.contains_key(*name)) {
        let parts = || wanted.components.iter().map(|c| last_part(c));
        let known = |part: &str| {
            prop.options.iter().find(|o| o.as_str().is_some_and(|o| key(o) == key(part)))
        };
        // Only names in groups are sure to be icons.
        let grouped = wanted.components.iter().rev().find(|c| c.contains('/'));
        if let Some(icon) = parts().find_map(known) {
            if own(name) != Some(icon) {
                args.insert(name.clone(), icon.clone());
            }
        } else if let (Some(icon), true) = (grouped, story.args.contains_key(name)) {
            unmatched.insert("Icon".into(), last_part(icon).into());
        }
    }
    Attempt { rank, choice: Choice { story: story.id.clone(), args, unmatched } }
}

/// The story that needs the fewest changes to show what the design shows. Earlier stories win
/// a tie.
pub fn choose<'a>(
    wanted: &Wanted,
    stories: impl IntoIterator<Item = &'a StoryDetails>,
) -> Option<Choice> {
    let attempts = stories.into_iter().map(|story| attempt(wanted, story));
    attempts.min_by_key(|a| a.rank).map(|a| a.choice)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn story(id: &str, name: &str, args: Value) -> StoryDetails {
        serde_json::from_value(json!({
            "id": id, "name": name, "args": args, "own_render": false, "uses_args": true,
            "props": {
                "title": { "kind": "string" },
                "isFocused": { "kind": "boolean" },
                "isLoading": { "kind": "boolean" },
                "hasIcon": { "kind": "boolean" },
                "size": { "kind": "enum", "options": ["sm", "lg"] },
                "tone": { "kind": "enum", "options": ["primary", "quiet"] },
                "onPress": { "kind": "function" },
            },
        }))
        .unwrap()
    }

    fn wanted(variants: &[(&str, &str)]) -> Wanted {
        let variants = variants.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let texts = vec![("Title".into(), "A".into())];
        Wanted { variants, texts, ..Wanted::default() }
    }

    fn args(choice: &Choice) -> Value {
        Value::Object(choice.args.clone())
    }

    #[test]
    fn variants_become_props_of_the_right_type() {
        let stories = [
            story("b--default", "Default", json!({ "title": "A", "isFocused": false })),
            story("b--focused", "Focused", json!({ "title": "A", "isFocused": true })),
        ];
        let pick = |v: &[(&str, &str)]| choose(&wanted(v), &stories).unwrap();

        let focused = pick(&[("State", "Focused"), ("Size", "Large"), ("Icon", "True")]);
        assert_eq!(focused.story, "b--focused");
        assert_eq!(args(&focused), json!({ "size": "lg", "hasIcon": true }));
        assert!(focused.unmatched.is_empty());

        assert_eq!(pick(&[("Estado", "Foco")]).story, "b--focused");
        assert_eq!(pick(&[("Focus", "On")]).story, "b--focused");
        assert_eq!(pick(&[("Focus", "Off")]).story, "b--default");
        assert_eq!(pick(&[("Property 1", "Default")]).story, "b--default");

        let quiet = pick(&[("Property 1", "Quiet"), ("Shape", "Round")]);
        assert_eq!(args(&quiet), json!({ "tone": "quiet" }));
        assert_eq!(quiet.unmatched, BTreeMap::from([("Shape".into(), "Round".into())]));
    }

    #[test]
    fn a_switch_of_the_design_does_not_become_a_text() {
        let pick = |variant: (&str, &str), props: Value| {
            let story = json!({ "id": "a", "args": { "label": "Go" }, "props": props, "own_render": false, "uses_args": true });
            choose(&wanted(&[variant]), [&serde_json::from_value(story).unwrap()]).unwrap()
        };
        let label = json!({ "label": { "kind": "string" } });
        for value in ["True", "false", "On", "No"] {
            // The text of the design is an A.
            let choice = pick(("Label", value), label.clone());
            assert_eq!((args(&choice), choice.unmatched.len()), (json!({ "label": "A" }), 0), "{value}");
        }
        assert_eq!(args(&pick(("Label", "Buy"), label)), json!({ "label": "Buy" }));
        // The prop for the switch comes after the one for the text.
        let both = json!({ "label": { "kind": "string" }, "showLabel": { "kind": "boolean" } });
        assert_eq!(args(&pick(("Label", "False"), both)), json!({ "label": "A", "showLabel": false }));
        let choice = json!({ "label": { "kind": "enum", "options": ["on", "off"] } });
        assert_eq!(args(&pick(("Label", "On"), choice)), json!({ "label": "on" }));
        // Without a counterpart it is still missing.
        assert_eq!(pick(("Badge", "True"), json!({})).unmatched.len(), 1);
    }

    #[test]
    fn a_story_in_another_state_is_switched_off() {
        let stories = [story("b--busy", "Busy", json!({ "isLoading": true, "hasIcon": true }))];
        let rest = choose(&wanted(&[("State", "Default")]), &stories).unwrap();
        assert_eq!(args(&rest), json!({ "isLoading": false }));
        let focused = choose(&wanted(&[("State", "Focused")]), &stories).unwrap();
        assert_eq!(args(&focused), json!({ "isLoading": false, "isFocused": true }));
    }

    #[test]
    fn stories_that_ignore_props_come_last_and_names_count() {
        let mut blinking = story("b--blinking", "Blinking", json!({ "isFocused": true }));
        blinking.own_render = true;
        let round = story("b--round", "Round", json!({ "isFocused": false }));
        let stories = [blinking, story("b--plain", "Plain", json!({ "isFocused": false })), round];
        let focused = choose(&wanted(&[("State", "Focused")]), &stories).unwrap();
        assert_eq!((focused.story.as_str(), args(&focused)), ("b--plain", json!({ "isFocused": true })));
        let round = choose(&wanted(&[("Shape", "Round")]), &stories).unwrap();
        assert_eq!((round.story.as_str(), round.unmatched.len()), ("b--round", 0));
    }

    #[test]
    fn a_story_is_found_by_a_word_in_its_name() {
        let stories = [
            story("b--default", "Default", json!({ "title": "A", "isFocused": false })),
            story("b--with-picture", "With Picture", json!({ "title": "A", "isFocused": false })),
            story("b--focused-picture", "Focused Picture", json!({ "title": "A", "isFocused": true })),
        ];
        let pick = |v: &[(&str, &str)]| choose(&wanted(v), &stories).unwrap();
        assert_eq!(pick(&[("Style", "Picture"), ("Focus", "off")]).story, "b--with-picture");
        assert_eq!(pick(&[("Style", "Picture"), ("Focus", "on")]).story, "b--focused-picture");
        let other = pick(&[("Style", "Pictures Only"), ("Focus", "off")]);
        assert_eq!((other.story.as_str(), other.unmatched.len()), ("b--default", 1));
    }

    #[test]
    fn the_design_provides_the_icon() {
        let mut stories = [
            story("b--default", "Default", json!({ "title": "A" })),
            story("b--with-icon", "With Icon", json!({ "title": "A", "iconName": "back" })),
        ];
        let icon = |options: Value| -> Prop {
            serde_json::from_value(json!({ "kind": "other", "options": options })).unwrap()
        };
        for story in &mut stories {
            story.props.remove("hasIcon");
            story.props.insert("iconName".into(), icon(json!(["back", "wifi-off"])));
            story.props.insert("fallbackIconName".into(), icon(json!(["back", "wifi-off"])));
        }
        let pick = |components: &[&str]| {
            let components = components.iter().map(|c| c.to_string()).collect();
            choose(&Wanted { components, ..wanted(&[("Style", "Icon")]) }, &stories).unwrap()
        };
        let other = pick(&["Base", "Alert / Wi-fi Off"]);
        assert_eq!((other.story.as_str(), args(&other)), ("b--with-icon", json!({ "iconName": "wifi-off" })));
        assert_eq!(args(&pick(&["Navigation / Back"])), json!({}));
        // The story's own icon stays, and the design's is named.
        let unknown = pick(&["Base", "Basic / Heart"]);
        assert_eq!((unknown.story.as_str(), args(&unknown)), ("b--with-icon", json!({})));
        assert_eq!(unknown.unmatched, BTreeMap::from([("Icon".into(), "Heart".into())]));
        assert!(pick(&["Base"]).unmatched.is_empty());
    }

    #[test]
    fn a_prop_can_take_its_values_from_another_component() {
        let same_as = |source: &str| {
            let prop = Prop { source: Some(source.into()), ..Prop::default() };
            prop.same_as("glyph").map(|(component, prop)| format!("{component}.{prop}"))
        };
        assert_eq!(same_as(r#"IconProps["name"]"#).as_deref(), Some("Icon.name"));
        assert_eq!(same_as("React.ComponentProps<typeof Icon>['name']").as_deref(), Some("Icon.name"));
        for other in ["string", "Props[]", "IconProps[keyof X]", "ReturnType<A[keyof A]>[\"name\"]"] {
            assert_eq!(same_as(other), None, "{other}");
        }
        let untyped = Prop { kind: "string".into(), ..Prop::default() };
        assert_eq!(untyped.same_as("iconName"), Some(("Icon", "name")));
        assert_eq!(untyped.same_as("title"), None);
        assert_eq!(Prop { kind: "boolean".into(), ..untyped }.same_as("hasIcon"), None);
    }

    /// The types are written as Storybook 10 reports them, with either of its two readers of types.
    #[test]
    fn a_prop_for_an_element_takes_no_icon_name() {
        let same_as = |name: &str, kind: &str, source: &str| {
            let prop = Prop { kind: kind.into(), source: Some(source.into()), ..Prop::default() };
            prop.same_as(name).map(|(component, prop)| format!("{component}.{prop}"))
        };
        for source in [
            "ReactNode", "React.ReactNode", "React.ReactNode | null", "ReactNode | undefined", "string | ReactNode",
            "ReactElement", "ReactElement<IconProps>", "ReactElement<any, string | JSXElementConstructor<any>> | null",
            "JSX.Element", "React.JSX.Element", "JSX.Element | null | undefined", "Element | null", "React.ReactPortal",
            "ComponentType<{ size: number }>", "React.ComponentType<any> | React.ReactElement", "ElementType",
            "React.FC", "FunctionComponent<SVGProps<SVGSVGElement>>", "React.ForwardRefExoticComponent<any>",
            "node", "element", "elementType", "string | node", "VNode",
        ] {
            for kind in ["other", "union"] {
                assert_eq!(same_as("icon", kind, source), None, "{source}");
            }
        }
        for source in ["IconName", "IconName | null", "IconName | string", "string", "any", "unknown", "\"node\" | Other"] {
            assert_eq!(same_as("icon", "other", source).as_deref(), Some("Icon.name"), "{source}");
        }
        for name in ["icon", "iconName", "leftIcon", "left-icon", "left_icon_name", "Icon", "iconname"] {
            assert_eq!(same_as(name, "string", "string").as_deref(), Some("Icon.name"), "{name}");
        }
        for name in ["favicon", "faviconName", "lexicon", "icons", "iconSize"] {
            assert_eq!(same_as(name, "string", "string"), None, "{name}");
        }
    }

    #[test]
    fn the_design_provides_the_text() {
        let stories = [story("b--default", "Default", json!({ "title": "A", "isFocused": false }))];
        let mut wanted = wanted(&[]);
        wanted.texts = vec![("Layer 1".into(), "Olá, coração".into())];
        assert_eq!(args(&choose(&wanted, &stories).unwrap()), json!({ "title": "Olá, coração" }));
        // With several texts, only the name tells.
        wanted.texts.push(("Title".into(), "Hoje".into()));
        assert_eq!(args(&choose(&wanted, &stories).unwrap()), json!({ "title": "Hoje" }));
        // Without any, the story's sample text would be wrong.
        wanted.texts.clear();
        assert_eq!(args(&choose(&wanted, &stories).unwrap()), json!({ "title": "" }));
        // A rule wins over a guess.
        wanted.props = BTreeMap::from([("title".into(), "Rule".into()), ("gone".into(), "x".into())]);
        assert_eq!(args(&choose(&wanted, &stories).unwrap()), json!({ "title": "Rule" }));
    }

    /// What the design's texts change in a story with these own values, whose props have these types.
    fn with_texts(texts: &[(&str, &str)], args: Value, props: Value) -> Value {
        let story = json!({ "id": "a", "args": args, "props": props, "own_render": false, "uses_args": true });
        let texts = texts.iter().map(|(layer, text)| (layer.to_string(), text.to_string())).collect();
        let choice = choose(&Wanted { texts, ..Wanted::default() }, [&serde_json::from_value(story).unwrap()]);
        Value::Object(choice.unwrap().args)
    }

    #[test]
    fn a_choice_takes_only_its_own_values_from_a_text() {
        let icon = json!({ "name": { "kind": "enum", "options": ["back", "home"] } });
        let on_icon = |texts: &[(&str, &str)]| with_texts(texts, json!({ "name": "home" }), icon.clone());
        assert_eq!(on_icon(&[]), json!({}));
        assert_eq!(on_icon(&[("Layer 1", "Olá")]), json!({}));
        assert_eq!(on_icon(&[("Layer 1", "Back")]), json!({ "name": "back" }));

        let badge = json!({ "label": { "kind": "enum", "options": ["new", "sale"] }, "title": { "kind": "string" } });
        let own = json!({ "label": "sale", "title": "A" });
        let on_badge = |texts: &[(&str, &str)]| with_texts(texts, own.clone(), badge.clone());
        // The only text belongs where any text can be.
        assert_eq!(on_badge(&[("Layer 1", "New")]), json!({ "title": "New" }));
        assert_eq!(on_badge(&[("Label", "New"), ("Title", "B")]), json!({ "label": "new", "title": "B" }));
        assert_eq!(on_badge(&[]), json!({ "title": "" }));
    }

    #[test]
    fn the_own_value_of_a_story_shows_a_choice_that_storybook_does_not_know() {
        // Whether the design's text is used, and whether the sample goes away without one.
        let takes_text = |name: &str, own: &str, source: Option<&str>| {
            let prop = json!({ name: { "kind": "other", "source": source } });
            let with = |texts: &[(&str, &str)]| with_texts(texts, json!({ name: own }), prop.clone());
            let (text, empty) = (with(&[("Layer 1", "Olá")]), with(&[]));
            assert_eq!(text == json!({ name: "Olá" }), empty == json!({ name: "" }), "{name}={own}: {source:?}");
            text != json!({})
        };
        for (name, own, source) in [
            ("name", "home", Some("IconName")), ("name", "Home", Some("IconName | null")),
            ("name", "wifi-off", Some("IconProps[\"name\"]")), ("name", "arrow.left", None),
            ("name", "home", Some("string")), ("name", "ArrowLeft", Some("string")),
            ("label", "new", Some("BadgeLabel")), ("title", "veryNew", Some("BadgeTitle | undefined")),
        ] {
            assert!(!takes_text(name, own, source), "{name}={own}: {source:?}");
        }
        for (name, own, source) in [
            ("name", "Maria", Some("string")), ("name", "Maria Silva", Some("UserName")), ("name", "Maria", None),
            ("label", "save", Some("string")), ("label", "save", Some("string | null")), ("label", "save", None),
            ("children", "save", Some("ReactNode")), ("children", "save", Some("any")),
            ("label", "Save", Some("Translated")), ("label", "click me", Some("Translated")),
        ] {
            assert!(takes_text(name, own, source), "{name}={own}: {source:?}");
        }
    }
}
