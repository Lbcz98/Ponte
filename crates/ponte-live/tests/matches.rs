//! What is matched again after an edit.

use std::fs;

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod common;

use common::design::{write_fig, Node};
use ponte_code::{CodeConnectRule, DesignSystemWorkspace};
use ponte_core::{Guid, StoryRef};
use ponte_fig::{FigDocument, LibraryIndex};
use ponte_live::{Catalog, DesignComponent, Link, LinkStatus, Story};
use serde_json::json;

const COPIES: [u32; 4] = [31, 32, 33, 34];

fn named(id: u32, parent: u32, kind: &str, name: &str) -> Node {
    Node::new(id, Some(parent), kind).raw("name", |o| common::cstr(name, o))
}

fn open(name: &str, layers: Vec<Node>) -> FigDocument {
    let path = common::temp_fig_path(name);
    write_fig(&path, [Node::new(1, None, "CANVAS")].into_iter().chain(layers).collect());
    let doc = FigDocument::open(&path);
    fs::remove_file(&path).unwrap();
    doc.unwrap()
}

/// Three copies of a button, two of them alike, and one of a tag.
fn design(name: &str) -> FigDocument {
    open(
        name,
        vec![
            named(11, 1, "SYMBOL", "Button"),
            named(12, 11, "TEXT", "Label").text("Label"),
            named(21, 1, "SYMBOL", "Tag"),
            named(22, 21, "TEXT", "Label").text("New"),
            named(31, 1, "INSTANCE", "Go").copy_of(11, &[]),
            named(32, 1, "INSTANCE", "Go").copy_of(11, &[]),
            named(33, 1, "INSTANCE", "Go").copy_of(11, &[(12, "Stop")]),
            named(34, 1, "INSTANCE", "Tag").copy_of(21, &[]),
        ],
    )
}

fn catalog(components: &[&str]) -> Catalog {
    let story = |name: &&str| Story {
        id: name.to_lowercase(),
        name: "Default".into(),
        title: format!("UI/{name}"),
        file: format!("./src/{name}.stories.tsx"),
        component_file: None,
    };
    Catalog::new(components.iter().map(story).collect())
}

/// Tells the catalog of a story with a title, and maybe another prop.
fn load(catalog: &mut Catalog, story: &str, prop: &str) {
    let details = json!({
        "id": story, "args": { "title": "Example" }, "own_render": false, "uses_args": true,
        "props": { "title": { "kind": "string" }, prop: { "kind": "boolean" } },
    });
    catalog.add(vec![serde_json::from_value(details).unwrap()], Vec::new());
}

fn copies(doc: &FigDocument) -> Vec<DesignComponent> {
    let of = |id| DesignComponent::of(doc, &LibraryIndex::new(), Guid::new(1, id)).unwrap();
    COPIES.map(of).into()
}

/// The component of the code and the title for each copy.
fn shown(links: &[Link]) -> Vec<String> {
    let of = |link: &Link| match (&link.status, link.picks.first()) {
        (LinkStatus::Linked { component, .. }, Some(pick)) => {
            format!("{component} {}", pick.choice.args.get("title").and_then(|t| t.as_str()).unwrap_or("-"))
        }
        (status, _) => format!("{status:?}"),
    };
    links.iter().map(of).collect()
}

#[test]
fn an_edit_matches_only_the_copies_that_it_changes() {
    let mut doc = design("matches-edit");
    let mut catalog = catalog(&["Button", "Tag"]);
    load(&mut catalog, "button", "wide");
    let mut ws = DesignSystemWorkspace::new();
    let components = copies(&doc);
    assert_eq!(shown(&catalog.links(&doc, &components[..3], &mut ws)).len(), 3);
    // The tag was hidden before.
    assert_eq!(catalog.unknown(&doc, &components, &mut ws), ["tag"]);
    load(&mut catalog, "tag", "wide");
    assert!(catalog.unknown(&doc, &components, &mut ws).is_empty());
    let links = catalog.links(&doc, &components, &mut ws);
    assert_eq!(shown(&links), ["Button Label", "Button Label", "Button Stop", "Tag New"]);
    let nodes: Vec<u32> = links.iter().map(|l| l.picks[0].node.local_id).collect();
    assert_eq!(nodes, COPIES, "copies that are alike keep their own layer");

    // Without its components, the workspace has no answer for what is matched again.
    ws.components.clear();
    let label = doc.guid_to_idx[&Guid::new(1, 12)];
    doc.nodes[label].opacity = 0.5;
    assert!(catalog.unknown(&doc, &components, &mut ws).is_empty());
    assert_eq!(shown(&catalog.links(&doc, &components, &mut ws)), shown(&links));

    doc.nodes[label].text = Some("Go".into());
    assert!(catalog.unknown(&doc, &components, &mut ws).is_empty());
    let edited = shown(&catalog.links(&doc, &components, &mut ws));
    assert_eq!(edited, ["NoCode", "NoCode", "Button Stop", "Tag New"]);
}

#[test]
fn other_links_and_stories_match_every_copy_again() {
    let mut doc = design("matches-links");
    let mut catalog = catalog(&["Button", "Chip"]);
    load(&mut catalog, "button", "wide");
    let mut ws = DesignSystemWorkspace::new();
    let components = copies(&doc);
    let now = |catalog: &mut Catalog, doc: &FigDocument, ws: &mut DesignSystemWorkspace| {
        let unknown = catalog.unknown(doc, &components, ws);
        (unknown.join(" "), shown(&catalog.links(doc, &components, ws)))
    };
    let buttons = ["Button Label", "Button Label", "Button Stop"].map(String::from);
    let with = |tag: &str| [&buttons[..], &[tag.to_string()]].concat();
    assert_eq!(now(&mut catalog, &doc, &mut ws), (String::new(), with("NoCode")));

    // The links file was saved.
    ws.code_connect.rules.push(CodeConnectRule {
        figma_component: "Tag".into(),
        code_component: "Chip".into(),
        prop_map: Default::default(),
        default_props: Default::default(),
    });
    let (unknown, links) = now(&mut catalog, &doc, &mut ws);
    assert_eq!(unknown, "chip");
    assert!(links[3].contains("Broken"), "its story is not loaded yet: {}", links[3]);

    // The story was loaded.
    load(&mut catalog, "chip", "wide");
    assert_eq!(now(&mut catalog, &doc, &mut ws), (String::new(), with("Chip New")));

    // Edits count also when the same text comes back.
    let label = doc.guid_to_idx[&Guid::new(1, 22)];
    for text in ["Old", "New"] {
        doc.nodes[label].text = Some(text.into());
        assert_eq!(now(&mut catalog, &doc, &mut ws).1[3], format!("Chip {text}"));
    }
    doc.nodes[label].visible = false;
    assert_eq!(now(&mut catalog, &doc, &mut ws).1[3], "Chip ", "a hidden text is no text");
}

#[test]
fn copies_that_differ_in_one_thing_are_not_confused() {
    let doc = open(
        "matches-differ",
        vec![
            named(5, 1, "SYMBOL", "Basic / Back"),
            named(6, 1, "SYMBOL", "Basic / Check"),
            named(10, 1, "FRAME", "Button").state_group(),
            named(11, 10, "SYMBOL", "State=Default"),
            named(12, 11, "INSTANCE", "Glyph").copy_of(5, &[]),
            named(13, 10, "SYMBOL", "State=Focused"),
            named(14, 13, "INSTANCE", "Glyph").copy_of(5, &[]),
            // The same properties by mistake, with another icon.
            named(15, 10, "SYMBOL", "State=Default"),
            named(16, 15, "INSTANCE", "Glyph").copy_of(6, &[]),
            named(31, 1, "INSTANCE", "Go").copy_of(11, &[]),
            named(32, 1, "INSTANCE", "Go").copy_of(13, &[]),
            named(33, 1, "INSTANCE", "Go").copy_of(15, &[]),
            named(34, 1, "INSTANCE", "Go").copy_of(11, &[]),
        ],
    );
    let mut catalog = catalog(&["Button", "Tag"]);
    let props = json!({
        "iconName": { "kind": "enum", "options": ["back", "check"] }, "isFocused": { "kind": "boolean" },
    });
    for id in ["button", "tag"] {
        let details = json!({ "id": id, "args": {}, "own_render": false, "uses_args": true, "props": props });
        catalog.add(vec![serde_json::from_value(details).unwrap()], Vec::new());
    }
    let mut ws = DesignSystemWorkspace::new();
    // A story names the last copy with a Figma link.
    let story = StoryRef {
        name: "Default".into(),
        title: "UI/Tag".into(),
        file: "./src/Tag.stories.tsx".into(),
        figma_node_ids: vec![Guid::new(1, 34)],
        figma_file_key: None,
    };
    ws.figma_node_links.insert(Guid::new(1, 34), ("Tag".into(), story));
    let picks: Vec<String> = catalog
        .links(&doc, &copies(&doc), &mut ws)
        .iter()
        .map(|l| format!("{} {}", l.picks[0].choice.story, json!(l.picks[0].choice.args)))
        .collect();
    let focused = r#"button {"iconName":"back","isFocused":true}"#;
    let [back, check] = ["back", "check"].map(|icon| format!(r#"button {{"iconName":"{icon}"}}"#));
    assert_eq!(picks, [&back, focused, &check, r#"tag {"iconName":"back"}"#]);
}
