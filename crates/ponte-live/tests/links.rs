//! From a design to stories and props, with what a Storybook would answer, so without a browser.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod common;

use common::design::{write_fig, Node};
use ponte_code::DesignSystemWorkspace;
use ponte_core::{CodeComponent, Guid};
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
