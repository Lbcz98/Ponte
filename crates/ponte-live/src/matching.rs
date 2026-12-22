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
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Choice {
    pub story: String,
    /// Props that differ from the story's own values.
    pub args: Map<String, Value>,
    /// Variant properties without a counterpart in the code.
    pub unmatched: BTreeMap<String, String>,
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
    let is_switch = |name: &str| {
        story.props[name].kind == "boolean" || own(name).is_some_and(Value::is_boolean)
    };

    let mut state = None;
    for (property, value) in &wanted.variants {
        let (wanted_key, wanted_stem) = (key(property), stem(property));
        let by_name = story.props.iter().find_map(|(name, prop)| {
            let same = same_group(&SAME_NAME, &key(name), &wanted_key) || stem(name) == wanted_stem;
            let value = same.then(|| typed(prop, own(name), value))??;
            Some((name.clone(), value))
        });
        if let Some((name, value)) = by_name {
            args.entry(name).or_insert(value);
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

    let texts: Vec<&String> = story
        .args
        .iter()
        .filter(|(name, value)| value.is_string() && TEXT_PROPS.contains(&key(name).as_str()))
        .map(|(name, _)| name)
        .collect();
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
    Attempt {
        rank: (!story.uses_args && !args.is_empty(), unmatched.len(), story.own_render, changes),
        choice: Choice { story: story.id.clone(), args, unmatched },
    }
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
}
