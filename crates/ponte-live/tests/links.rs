//! From a design to stories and props, with what a Storybook would answer, so without a browser.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod common;

use common::design::{write_fig, Node};
use ponte_code::{CodeConnectRule, DesignSystemWorkspace};
use ponte_core::{CodeComponent, Guid, StoryRef};
use ponte_fig::{FigDocument, LibraryIndex};
use ponte_live::{by_component, Catalog, DesignComponent, Link, LinkStatus, Story};
use serde_json::{json, Value};

/// A page with a copy of each component: its name, its texts, and the component inside it.
fn design(name: &str, components: &[(&str, &[&str], Option<&str>)]) -> FigDocument {
    let path = common::temp_fig_path(name);
    let named = |id, parent, kind: &str, name: &str| {
        Node::new(id, Some(parent), kind).raw("name", |o| common::cstr(name, o))
    };
    let mut nodes = vec![Node::new(1, None, "CANVAS")];
    for (id, (name, texts, inside)) in (1u32..).map(|i| i * 100).zip(components) {
        nodes.push(named(id, 1, "SYMBOL", name));
        nodes.extend((id + 1..).zip(*texts).map(|(i, text)| named(i, id, "TEXT", "Layer").text(text)));
        if let Some(inside) = inside {
            nodes.push(named(id + 50, 1, "SYMBOL", inside));
            nodes.push(named(id + 51, id, "INSTANCE", inside).copy_of(id + 50, &[]));
        }
        nodes.push(named(id + 60, 1, "INSTANCE", name).copy_of(id, &[]));
    }
    write_fig(&path, nodes);
    let doc = FigDocument::open(&path);
    let _ = std::fs::remove_file(&path);
    doc.unwrap()
}

fn copies(doc: &FigDocument) -> Vec<DesignComponent> {
    let copies = doc.nodes.iter().filter(|n| n.node_type == "INSTANCE" && n.parent == Some(Guid::new(1, 1)));
    DesignComponent::all(doc, &LibraryIndex::new(), copies.map(|n| n.guid))
}

fn story(id: &str, title: &str) -> Story {
    let file = format!("./src/{title}.stories.tsx");
    Story { id: id.into(), name: "Default".into(), title: title.into(), file, component_file: None }
}

/// The links once everything that they need is known. `stories` has the id, the title, and the
/// values and props of each story.
fn links(doc: &FigDocument, stories: &[(&str, &str, Value, Value)], ws: &mut DesignSystemWorkspace) -> Vec<Link> {
    let mut catalog = Catalog::new(stories.iter().map(|(id, title, ..)| story(id, title)).collect());
    let components = copies(doc);
    loop {
        let unknown = catalog.unknown(doc, &components, ws);
        if unknown.is_empty() {
            return catalog.links(doc, &components, ws);
        }
        let details = |id: &String| {
            let (_, _, args, props) = stories.iter().find(|s| s.0 == id).unwrap();
            let all = json!({ "id": id, "args": args, "props": props, "own_render": false, "uses_args": true });
            serde_json::from_value(all).unwrap()
        };
        catalog.add(unknown.iter().map(details).collect(), Vec::new());
    }
}

/// The story of the first component and the props that differ from the story's own.
fn first(links: &[Link]) -> (&str, Value) {
    let choice = &links[0].picks[0].choice;
    (&choice.story, Value::Object(choice.args.clone()))
}

#[test]
fn an_icon_is_not_written_where_an_element_belongs() {
    let doc = design("live-element", &[("Nav Button", &["Go"], Some("Navigation / Back"))]);
    let icon = ("icon--default", "Atoms/Icon", json!({ "name": "home" }), json!({ "name": { "kind": "enum", "options": ["back", "home"] } }));
    let args = |prop: Value, others: &[Value]| {
        let story = |id, prop: &Value| {
            (id, "Atoms/Nav Button", json!({ "label": "Go" }), json!({ "label": { "kind": "string" }, "icon": prop }))
        };
        let mut stories = vec![icon.clone(), story("nav--default", &prop)];
        stories.extend(["nav--two", "nav--three"].into_iter().zip(others).map(|(id, prop)| story(id, prop)));
        let links = links(&doc, &stories, &mut DesignSystemWorkspace::new());
        let (story, args) = first(&links);
        assert_eq!(story, "nav--default");
        args
    };
    assert_eq!(args(json!({ "kind": "other", "source": "ReactNode" }), &[]), json!({}));
    assert_eq!(args(json!({ "kind": "other", "source": "IconName" }), &[]), json!({ "icon": "back" }));
    // Nothing says what this name stands for, except that a story of the component has an element there.
    let alias = json!({ "kind": "other", "source": "Slot" });
    assert_eq!(args(alias.clone(), &[]), json!({ "icon": "back" }));
    let element = json!({ "kind": "other", "source": "Slot", "is_object": true });
    assert_eq!(args(element.clone(), &[]), json!({}));
    assert_eq!(args(alias.clone(), &[alias, element]), json!({}));
}

#[test]
fn a_choice_of_another_component_gets_no_text() {
    let doc = design("live-borrowed", &[("Round Button", &["Olá"], None)]);
    let icon = ("icon--default", "Atoms/Icon", json!({ "name": "home" }), json!({ "name": { "kind": "enum", "options": ["back", "home"] } }));
    let name = json!({ "name": { "kind": "string", "source": "IconProps[\"name\"]" } });
    for own in ["home", "Unknown"] {
        let button = ("round--default", "Atoms/Round Button", json!({ "name": own }), name.clone());
        let links = links(&doc, &[icon.clone(), button], &mut DesignSystemWorkspace::new());
        assert_eq!(first(&links).1, json!({}), "{own}");
    }
}

/// The component of a link, or why there is none.
fn component(link: &Link) -> String {
    match &link.status {
        LinkStatus::Linked { component, .. } => component.clone(),
        _ => link.problem(),
    }
}

#[test]
fn a_renamed_component_has_only_its_new_name() {
    let doc = design("live-renamed", &[("Alpha", &[], None), ("Omega", &[], None)]);
    let mut ws = DesignSystemWorkspace::new();
    let mut linked = |titles: &[&str]| -> Vec<String> {
        let mut stories: Vec<Story> = titles.iter().map(|title| story(title, title)).collect();
        // Another title in the same file.
        stories.iter_mut().for_each(|s| s.file = "./src/One.stories.tsx".into());
        let mut catalog = Catalog::new(stories);
        let details = |id: &&str| json!({ "id": id, "args": {}, "props": {}, "own_render": false, "uses_args": true });
        catalog.add(titles.iter().map(|id| serde_json::from_value(details(id)).unwrap()).collect(), Vec::new());
        catalog.links(&doc, &copies(&doc), &mut ws).iter().map(component).collect()
    };
    let nothing = "nothing similar in the code";
    assert_eq!(linked(&["C/Alpha"]), ["Alpha", nothing]);
    assert_eq!(linked(&["C/Omega"]), [nothing, "Omega"]);
    assert_eq!(linked(&["C/Other"]), [nothing, nothing]);
}

#[test]
fn components_of_the_code_stay_without_their_stories() {
    let mut ws = DesignSystemWorkspace::new();
    let own = CodeComponent {
        name: "Alpha".into(),
        file: Some("src/Alpha.tsx".into()),
        styles: None,
        summary: None,
        when_to_use: Vec::new(),
        when_not_to_use: Vec::new(),
        props: Vec::new(),
        states: Vec::new(),
        stories: Vec::new(),
        anti_patterns: Vec::new(),
        source: "storybook".into(),
    };
    ws.upsert_component(own);
    for title in ["C/Alpha", "C/Omega", "C/Beta"] {
        by_component(&[story("a", title)], &mut ws);
    }
    let names: Vec<_> = ws.components.iter().map(|(name, c)| (name.as_str(), c.file.as_deref())).collect();
    assert_eq!(names, [("Alpha", Some("src/Alpha.tsx")), ("Beta", None)]);
}

/// A workspace whose links file says that the design's `Button` is `code`.
fn with_rule(code: &str) -> DesignSystemWorkspace {
    let mut ws = DesignSystemWorkspace::new();
    ws.code_connect.rules.push(CodeConnectRule {
        figma_component: "Button".into(),
        code_component: code.into(),
        prop_map: Default::default(),
        default_props: Default::default(),
    });
    ws
}

#[test]
fn components_with_the_same_last_name_are_told_apart() {
    let doc = design("live-same-name", &[("Button", &[], None)]);
    let button = |id, title| (id, title, json!({}), json!({}));
    let both = [button("a--default", "Atoms/Button"), button("m--default", "Molecules/Button")];
    let linked = |stories: &[_], mut ws: DesignSystemWorkspace| {
        let links = links(&doc, stories, &mut ws);
        let story = links[0].picks.first().map(|p| p.choice.story.clone()).unwrap_or_default();
        (component(&links[0]), story)
    };
    let several = "the code has several components called Button. \
                   Write in the links file which one it is: Atoms/Button or Molecules/Button";
    let is = |component: &str, story: &str| (component.to_string(), story.to_string());
    assert_eq!(linked(&both, DesignSystemWorkspace::new()), is(several, ""));
    // Links from before there were two say so too.
    assert_eq!(linked(&both, with_rule("Button")), is(several, ""));
    assert_eq!(linked(&both, with_rule("Molecules/Button")), is("Molecules/Button", "m--default"));
    assert_eq!(linked(&both, with_rule("atoms / button")), is("Atoms/Button", "a--default"));

    // One alone has its short name, and links may use either.
    for name in ["Button", "Molecules/Button"] {
        assert_eq!(linked(&both[1..], with_rule(name)), is("Button", "m--default"), "{name}");
    }
    assert_eq!(linked(&both[1..], DesignSystemWorkspace::new()), is("Button", "m--default"));
    let (gone, _) = linked(&both[1..], with_rule("Atoms/Button"));
    assert_eq!(gone, "Atoms/Button is in the code, but has no story here");

    // A title that is only the name is one of them as well.
    let top = [button("b--default", "Button"), both[0].clone()];
    assert!(linked(&top, DesignSystemWorkspace::new()).0.ends_with(": Button or Atoms/Button"));
    assert_eq!(linked(&top, with_rule("Button")), is("Button", "b--default"));
}

#[test]
fn a_design_link_in_a_story_tells_components_of_one_name_apart() {
    let doc = design("live-story-link", &[("Button", &[], None)]);
    let stories = ["Atoms", "Molecules"].map(|group| {
        let mut story = story(&format!("{group}--default"), &format!("{group}/Button"));
        story.file = format!("./src/{group}/Button.stories.tsx");
        story
    });
    // The code knows both under one name.
    let mut ws = DesignSystemWorkspace::new();
    let refs = stories.each_ref().map(|s| StoryRef {
        name: s.name.clone(),
        title: s.title.clone(),
        file: s.file.replace("./", "packages/ui/"),
        figma_node_ids: Vec::new(),
        figma_file_key: None,
    });
    ws.figma_node_links.insert(Guid::new(1, 100), ("Button".into(), refs[1].clone()));
    ws.upsert_component(CodeComponent {
        name: "Button".into(),
        file: None,
        styles: None,
        summary: None,
        when_to_use: Vec::new(),
        when_not_to_use: Vec::new(),
        props: Vec::new(),
        states: Vec::new(),
        stories: refs.to_vec(),
        anti_patterns: Vec::new(),
        source: "storybook".into(),
    });
    let mut catalog = Catalog::new(stories.to_vec());
    assert_eq!(catalog.unknown(&doc, &copies(&doc), &mut ws), ["Molecules--default"]);
}

#[test]
fn stories_of_one_component_stay_together() {
    let names = |stories: &[(&str, Option<&str>)], ws: &mut DesignSystemWorkspace| -> Vec<(String, usize)> {
        let stories: Vec<Story> = stories
            .iter()
            .map(|(title, file)| Story { component_file: file.map(Into::into), ..story(title, title) })
            .collect();
        by_component(&stories, ws).stories.into_iter().map(|(name, own)| (name, own.len())).collect()
    };
    let is = |names: &[(&str, usize)]| names.iter().map(|(n, c)| (n.to_string(), *c)).collect::<Vec<_>>();
    let mut new = DesignSystemWorkspace::new();
    let (a, b) = (Some("./src/a/Button.tsx"), Some("./src/b/Button.tsx"));
    assert_eq!(names(&[("Atoms/Button", a), ("Docs/Button", a)], &mut new), is(&[("Button", 2)]));
    assert_eq!(names(&[("Atoms/Button", a), ("Atoms/Button", b)], &mut new), is(&[("Button", 2)]));
    assert_eq!(names(&[("Atoms/Button", None), ("atoms/button", None)], &mut new), is(&[("Button", 2)]));
    // The names are compared as links do.
    let other_case = names(&[("Atoms/Button", a), ("Forms/button", b), ("Forms/button", b)], &mut new);
    assert_eq!(other_case, is(&[("Atoms/Button", 1), ("Forms/button", 2)]));
    // Older versions do not name the component's file, but the code knows it by the story's.
    assert_eq!(names(&[("Atoms/Button", None), ("Docs/Button", None)], &mut new).len(), 2);
    let component = new.components["Button"].clone();
    // Nothing of one of them is said about the other.
    assert!(component.file.is_none() && component.stories.is_empty());
    let refs = ["Atoms/Button", "Docs/All buttons"].map(|title| StoryRef {
        title: title.into(),
        file: story("", title).file,
        ..new.components["Atoms/Button"].stories[0].clone()
    });
    let mut code = DesignSystemWorkspace::new();
    code.upsert_component(CodeComponent { stories: refs.to_vec(), source: "test".into(), ..component });
    let one = names(&[("Atoms/Button", None), ("Docs/All buttons", None)], &mut code);
    assert_eq!(one, is(&[("Button", 2)]));
    // Names without letters are not all the same.
    assert_eq!(names(&[("A/🔥", None), ("A/💧", None)], &mut new).len(), 2);
}

#[test]
fn icons_come_from_the_component_whose_names_fit() {
    let doc = design("live-two-icons", &[("Nav Button", &[], Some("Navigation / Back"))]);
    let icon = |id, title, names: Value| (id, title, json!({}), json!({ "name": { "kind": "enum", "options": names } }));
    let args = |old: Value, own: Value| {
        let nav = ("nav--default", "Nav Button", own, json!({ "icon": { "kind": "other", "source": "IconName" } }));
        let icons = [icon("i--new", "Atoms/Icon", json!(["Back", "Home"])), icon("i--old", "Old/Icon", old)];
        let links = links(&doc, &[&icons[..], &[nav]].concat(), &mut DesignSystemWorkspace::new());
        first(&links).1
    };
    let old = json!(["back", "home"]);
    assert_eq!(args(old.clone(), json!({ "icon": "home" })), json!({ "icon": "back" }));
    assert_eq!(args(old.clone(), json!({ "icon": "Home" })), json!({ "icon": "Back" }));
    assert_eq!(args(old, json!({})), json!({}), "either could be meant");
    assert_eq!(args(json!(["Back", "Home"]), json!({})), json!({ "icon": "Back" }), "both are the same");

    // One of them takes longer. Until it is there, nothing is known.
    let mut catalog = Catalog::new(vec![story("i--new", "Atoms/Icon"), story("i--old", "Old/Icon"), story("nav--default", "Nav Button")]);
    let mut ws = DesignSystemWorkspace::new();
    let mut add = |catalog: &mut Catalog, id: &str, props: Value| {
        let details = json!({ "id": id, "args": {}, "props": props, "own_render": false, "uses_args": true });
        catalog.add(vec![serde_json::from_value(details).unwrap()], Vec::new());
        catalog.unknown(&doc, &copies(&doc), &mut ws)
    };
    let names = |names: Value| json!({ "name": { "kind": "enum", "options": names } });
    let nav = json!({ "icon": { "kind": "other", "source": "IconName" } });
    assert_eq!(add(&mut catalog, "nav--default", nav), ["i--new", "i--old"]);
    assert_eq!(add(&mut catalog, "i--new", names(json!(["Back"]))), ["i--old"]);
    assert!(add(&mut catalog, "i--old", names(json!(["back"]))).is_empty());
    assert_eq!(first(&catalog.links(&doc, &copies(&doc), &mut ws)).1, json!({}));
}
