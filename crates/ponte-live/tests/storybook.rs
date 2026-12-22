//! From a design to pictures of components, with a small stand-in for a built Storybook.

use std::collections::BTreeMap;
use std::path::Path;

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod common;

use common::design::{write_fig, Node};
use ponte_code::{CodeConnectRule, DesignSystemWorkspace};
use ponte_core::{Guid, Rect};
use ponte_fig::{instance_texts, FigDocument, LibraryIndex};
use ponte_live::{
    design_options, is_shown, link_report, suggested_config, DesignComponent, LinkStatus, Location,
    PictureOptions, Sizes, Storybook,
};
use ponte_verify::{find_browser, Browser, LaunchOptions};
use serde_json::{json, Map, Value};

/// `None` on a developer's machine without a browser. CI must have one.
fn launch() -> Option<(Browser, Storybook)> {
    if find_browser().is_none() && std::env::var_os("CI").is_none() {
        eprintln!("NOT TESTED: no browser found, name one in PONTE_CHROME");
        return None;
    }
    let options = LaunchOptions {
        no_sandbox: std::env::var_os("PONTE_CHROME_NO_SANDBOX").is_some(),
        ..LaunchOptions::default()
    };
    let mut browser = Browser::launch(&options).unwrap();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/storybook");
    let location: Location = folder.to_str().unwrap().parse().unwrap();
    let storybook = Storybook::open(&mut browser, &location).unwrap();
    Some((browser, storybook))
}

fn design(name: &str) -> FigDocument {
    let path = common::temp_fig_path(name);
    let named = |id, parent, kind: &str, name: &str| {
        Node::new(id, Some(parent), kind).raw("name", |o| common::cstr(name, o))
    };
    write_fig(
        &path,
        vec![
            Node::new(1, None, "CANVAS"),
            named(10, 1, "FRAME", "Button").state_group(),
            named(11, 10, "SYMBOL", "State=Default"),
            named(12, 11, "TEXT", "Label").text("Label"),
            named(13, 10, "SYMBOL", "State=Focused, Size=Large, Shape=Round"),
            named(14, 13, "TEXT", "Label").text("Label"),
            named(20, 1, "SYMBOL", "Lista de Cards"),
            named(21, 1, "SYMBOL", "Avatar"),
            named(30, 1, "FRAME", "Screen").pair("size", 1920.0, 1080.0),
            named(31, 30, "INSTANCE", "Button").copy_of(13, &[(14, "Olá, coração")]).pair("size", 300.0, 48.0),
            named(32, 30, "INSTANCE", "Button").copy_of(13, &[]),
            named(33, 30, "INSTANCE", "Go").copy_of(11, &[]),
            named(34, 30, "INSTANCE", "Lista de Cards").copy_of(20, &[]),
            named(35, 30, "INSTANCE", "Avatar").copy_of(21, &[]),
            named(36, 30, "FRAME", "Old").raw("visible", |o| o.push(0)),
            named(37, 36, "INSTANCE", "Button").copy_of(11, &[]),
        ],
    );
    let doc = FigDocument::open(&path);
    let _ = std::fs::remove_file(&path);
    doc.unwrap()
}

fn copies(doc: &FigDocument) -> Vec<DesignComponent> {
    let copies = doc.nodes.iter().filter(|n| n.node_type == "INSTANCE" && is_shown(doc, n));
    let copies = copies.map(|n| n.guid);
    DesignComponent::all(doc, &LibraryIndex::new(), copies)
}

#[test]
fn every_copy_gets_a_story_or_a_reason() {
    let Some((mut browser, storybook)) = launch() else { return };
    let doc = design("live-links");
    let copy = doc.get_node(&Guid::new(1, 31)).unwrap();
    assert_eq!(instance_texts(&doc, copy), [("Label".to_string(), "Olá, coração".to_string())]);
    let options = design_options(&doc, copy);
    assert_eq!((options.window, options.width), ([1920, 1080], Some(300.0)));
    assert!(is_shown(&doc, copy));
    assert!(!is_shown(&doc, doc.get_node(&Guid::new(1, 37)).unwrap()), "in a hidden layer");

    let mut ws = DesignSystemWorkspace::new();
    let links = link_report(&doc, copies(&doc), &storybook, &mut browser, &mut ws).unwrap();
    let button = &links[0];
    assert_eq!((button.design.as_str(), button.count), ("Button", 3));
    assert!(matches!(&button.status, LinkStatus::Linked { component, .. } if component == "Button"));
    let picks: Vec<_> = button
        .picks
        .iter()
        .map(|p| (p.count, p.choice.story.as_str(), Value::Object(p.choice.args.clone())))
        .collect();
    let focused = json!({ "isFocused": true, "size": "lg", "title": "Olá, coração" });
    assert_eq!(
        picks,
        [
            (2, "components-button--default", focused),
            (1, "components-button--default", json!({ "title": "Label" })),
        ]
    );
    // Size=Large is 4rem, twice the height in the design.
    let sizes = Sizes { design: [300.0, 48.0], code: [300.0, 96.0] };
    assert_eq!(button.sizes, Some(sizes));
    assert!(sizes.differ() && !Sizes { code: [300.0, 60.0], ..sizes }.differ());
    let missing = BTreeMap::from([("Shape".to_string(), "Round".to_string())]);
    assert_eq!(button.picks[0].choice.unmatched, missing);

    let rest: Vec<_> = links[1..].iter().map(|l| (l.design.as_str(), &l.status)).collect();
    assert_eq!(rest, [("Avatar", &LinkStatus::NoCode), ("Lista de Cards", &LinkStatus::NoCode)]);
    let config = suggested_config(&links);
    assert_eq!(config.rules.len(), 1);
    assert_eq!(config.rules[0].code_component, "CardList");

    // Once confirmed, the link is used. This component's story does not load.
    ws.code_connect = config;
    ws.code_connect.rules.push(CodeConnectRule {
        figma_component: "Button".into(),
        code_component: "Button".into(),
        prop_map: BTreeMap::from([("Shape".into(), "title".into())]),
        default_props: BTreeMap::new(),
    });
    let links = link_report(&doc, copies(&doc), &storybook, &mut browser, &mut ws).unwrap();
    let list = links.iter().find(|l| l.design == "Lista de Cards").unwrap();
    assert!(
        matches!(&list.status, LinkStatus::Broken { reason, .. } if reason.contains("cannot load")),
        "{:?}",
        list.status
    );
    assert_eq!(links[0].picks[0].choice.args["title"], "Round");
    assert!(links[0].picks[0].choice.unmatched.is_empty());
}

#[test]
fn pictures_show_the_component_alone_and_at_rest() {
    let Some((mut browser, storybook)) = launch() else { return };
    let args = |v: Value| -> Map<String, Value> { serde_json::from_value(v).unwrap() };
    let options =
        PictureOptions { window: [1920, 1080], scale: 2.0, width: Some(300.0), margin: 10.0 };
    let focused = args(json!({ "isFocused": true }));
    let picture =
        storybook.picture(&mut browser, "components-button--default", &focused, &options).unwrap();
    // 2rem at this window width.
    assert_eq!(picture.component, Rect::new(10.0, 10.0, 300.0, 48.0));

    // The corner, the focus ring and the button.
    let script = format!(
        "(async () => {{
            const bitmap = await createImageBitmap(new Blob([new Uint8Array({:?})]));
            const canvas = new OffscreenCanvas(bitmap.width, bitmap.height).getContext('2d');
            canvas.drawImage(bitmap, 0, 0);
            const pixel = (x, y) => [...canvas.getImageData(x, y, 1, 1).data];
            return [bitmap.width, bitmap.height, pixel(1, 1), pixel(16, 60), pixel(24, 60)];
        }})()",
        picture.png
    );
    let tab = browser.open_tab([100, 100], 1.0).unwrap();
    let found = browser.evaluate(&tab, &script).unwrap().unwrap();
    browser.close_tab(tab).unwrap();
    assert_eq!(found, json!([640, 136, [0, 0, 0, 0], [255, 0, 0, 255], [0, 0, 255, 255]]));

    // Endless animations are shown at their start, and slow intervals never run.
    let options = PictureOptions { window: [800, 600], width: None, ..options };
    let moving = |browser: &mut Browser| {
        storybook.picture(browser, "components-button--moving", &Map::new(), &options).unwrap()
    };
    let first = moving(&mut browser);
    assert_eq!((first.component.width, first.component.height), (40.0, 32.0));
    assert_eq!(first.png, moving(&mut browser).png);

    let broken = |browser: &mut Browser, title: &str| {
        let props = if title.is_empty() { Map::new() } else { args(json!({ "title": title })) };
        storybook.picture(browser, "components-button--broken", &props, &options)
    };
    let error = broken(&mut browser, "").err().unwrap().to_string();
    assert!(error.ends_with("components-button--broken: broken on purpose"), "{error}");
    assert!(broken(&mut browser, "Now it works").is_ok());
    assert!(storybook.picture(&mut browser, "gone--default", &Map::new(), &options).is_err());
}
