//! From a design to pictures of components, with a small stand-in for a built Storybook.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod common;

use common::design::{write_fig, Node};
use ponte_code::{CodeConnectRule, DesignSystemWorkspace};
use ponte_core::{Guid, Rect};
use ponte_fig::{instance_contents, FigDocument, LibraryIndex};
use ponte_live::{
    design_options, is_shown, link_report, suggested_config, CopyState, DesignComponent, LinkStatus,
    LivePage, Location, PictureOptions, Sizes, Storybook,
};
use ponte_verify::{find_browser, Browser, LaunchOptions};
use serde_json::{json, Map, Value};

/// `None` on a developer's machine without a browser. CI must have one.
fn launch_options() -> Option<LaunchOptions> {
    if find_browser().is_none() && std::env::var_os("CI").is_none() {
        eprintln!("NOT TESTED: no browser found, name one in PONTE_CHROME");
        return None;
    }
    let no_sandbox = std::env::var_os("PONTE_CHROME_NO_SANDBOX").is_some();
    Some(LaunchOptions { no_sandbox, ..LaunchOptions::default() })
}

fn launch() -> Option<(Browser, Storybook)> {
    let options = launch_options()?;
    let mut browser = Browser::launch(&options).unwrap();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/storybook");
    let location: Location = folder.to_str().unwrap().parse().unwrap();
    let storybook = Storybook::open(&mut browser, &location).unwrap();
    Some((browser, storybook))
}

fn design(name: &str) -> FigDocument {
    design_with(name, 11)
}

/// Layer 33 is a copy of `component`.
fn design_with(name: &str, component: u32) -> FigDocument {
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
            named(15, 13, "INSTANCE", "Glyph").copy_of(22, &[]),
            named(20, 1, "SYMBOL", "Lista de Cards"),
            named(21, 1, "SYMBOL", "Avatar"),
            named(22, 1, "SYMBOL", "Basic / Check"),
            named(30, 1, "FRAME", "Screen").pair("size", 1920.0, 1080.0),
            named(31, 30, "INSTANCE", "Button").copy_of(13, &[(14, "Olá, coração")]).pair("size", 300.0, 48.0),
            named(32, 30, "INSTANCE", "Button").copy_of(13, &[]),
            named(33, 30, "INSTANCE", "Go").copy_of(component, &[]),
            named(34, 30, "INSTANCE", "Lista de Cards").copy_of(20, &[]),
            named(35, 30, "INSTANCE", "Avatar").copy_of(21, &[]),
            named(36, 30, "FRAME", "Old").raw("visible", |o| o.push(0)),
            named(37, 36, "INSTANCE", "Button").copy_of(11, &[]),
        ],
    );
    let doc = FigDocument::open(&path);
    let _ = fs::remove_file(&path);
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
    assert_eq!(instance_contents(&doc, copy).texts, [("Label".to_string(), "Olá, coração".to_string())]);
    let options = design_options(&doc, copy);
    assert_eq!((options.window, options.width), ([1920, 1080], Some(300.0)));
    assert!(is_shown(&doc, copy));
    assert!(!is_shown(&doc, doc.get_node(&Guid::new(1, 37)).unwrap()), "in a hidden layer");

    let mut ws = DesignSystemWorkspace::new();
    let links = link_report(&doc, &copies(&doc), &storybook, &mut browser, &mut ws).unwrap();
    let button = &links[0];
    assert_eq!((button.design.as_str(), button.count), ("Button", 3));
    assert!(matches!(&button.status, LinkStatus::Linked { component, .. } if component == "Button"));
    let picks: Vec<_> = button
        .picks
        .iter()
        .map(|p| (p.count, p.choice.story.as_str(), Value::Object(p.choice.args.clone())))
        .collect();
    let focused = json!({
        "iconName": "check", "isFocused": true, "size": "lg", "title": "Olá, coração",
    });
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
    let names = ["Avatar", "Basic / Check", "Lista de Cards"];
    assert_eq!(rest, names.map(|name| (name, &LinkStatus::NoCode)));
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
    let links = link_report(&doc, &copies(&doc), &storybook, &mut browser, &mut ws).unwrap();
    let list = links.iter().find(|l| l.design == "Lista de Cards").unwrap();
    assert!(
        matches!(&list.status, LinkStatus::Broken { reason, .. } if reason.contains("cannot load")),
        "{:?}",
        list.status
    );
    assert_eq!(links[0].picks[0].choice.args["title"], "Round");
    assert!(links[0].picks[0].choice.unmatched.is_empty());
}

/// The size of a picture and the colours at some points of it.
fn pixels(browser: &mut Browser, png: &[u8], points: &[[u32; 2]]) -> Value {
    let script = format!(
        "(async () => {{
            const bitmap = await createImageBitmap(new Blob([new Uint8Array({png:?})]));
            const canvas = new OffscreenCanvas(bitmap.width, bitmap.height).getContext('2d');
            canvas.drawImage(bitmap, 0, 0);
            const pixel = ([x, y]) => [...canvas.getImageData(x, y, 1, 1).data];
            return [[bitmap.width, bitmap.height], ...{points:?}.map(pixel)];
        }})()"
    );
    let tab = browser.open_tab([100, 100], 1.0).unwrap();
    let found = browser.evaluate(&tab, &script).unwrap().unwrap();
    browser.close_tab(tab).unwrap();
    found
}

#[test]
fn pictures_show_the_component_alone_and_at_rest() {
    let Some((mut browser, storybook)) = launch() else { return };
    let args = |v: Value| -> Map<String, Value> { serde_json::from_value(v).unwrap() };
    let options =
        PictureOptions { window: [1920, 1080], scale: 2.0, width: Some(300.0), height: None, margin: 10.0 };
    let focused = args(json!({ "isFocused": true }));
    let picture =
        storybook.picture(&mut browser, "components-button--default", &focused, &options).unwrap();
    // 2rem at this window width.
    assert_eq!(picture.component, Rect::new(10.0, 10.0, 300.0, 48.0));

    // A round button stays round, whatever the size in the design. Others get their width.
    for (height, shown) in [(300.0, [48.0, 48.0]), (48.0, [300.0, 48.0])] {
        let options = PictureOptions { height: Some(height), ..options.clone() };
        let dot = storybook.picture(&mut browser, "components-button--dot", &focused, &options);
        let component = dot.unwrap().component;
        assert_eq!([component.width, component.height], shown);
    }

    // The corner, the focus ring and the button.
    let found = pixels(&mut browser, &picture.png, &[[1, 1], [16, 60], [24, 60]]);
    let (red, blue) = (json!([255, 0, 0, 255]), json!([0, 0, 255, 255]));
    assert_eq!(found, json!([[640, 136], [0, 0, 0, 0], red, blue]));

    // The page ends 32 px left of the button and above it, before the margin does.
    for scale in [1.0, 2.0] {
        let options = PictureOptions { margin: 50.0, scale, ..options.clone() };
        let picture =
            storybook.picture(&mut browser, "components-button--default", &focused, &options).unwrap();
        assert_eq!(picture.component, Rect::new(32.0, 32.0, 300.0, 48.0));
        let at = |x: u32, y: u32| [x, y].map(|v| v * scale as u32);
        let points = [(26, 50), (30, 50), (33, 33), (330, 78), (334, 50), (338, 50)].map(|(x, y)| at(x, y));
        let found = pixels(&mut browser, &picture.png, &points);
        let nothing = json!([0, 0, 0, 0]);
        assert_eq!(found, json!([at(382, 130), nothing, red, blue, blue, red, nothing]), "{scale}");
    }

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

/// A copy of the stand-in that a test may change.
fn own_storybook(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("ponte-{name}-{}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/storybook");
    for file in ["iframe.html", "index.json", "preview.js"] {
        fs::copy(source.join(file), folder.join(file)).unwrap();
    }
    folder
}

/// The types are written as Storybook 10 passes them on.
#[test]
fn the_types_of_props_are_read() {
    let Some(launch) = launch_options() else { return };
    let folder = own_storybook("live-types");
    let types = r#"const types = {
  alias: { type: { name: "union", raw: "Slot | null", value: [{ name: "other", value: "ReactNode" }, { name: "other", value: "null" }] } },
  mixed: { type: { name: "union", value: [{ name: "string" }, { name: "other", value: "node" }] }, table: { type: { summary: "union" } } },
  member: { type: { name: "string" }, table: { type: { summary: "union" } } },
  element: { type: { name: "other", value: "Slot" } },
  named: { type: { name: "union", raw: "IconName | null", value: [{ name: "enum", raw: "keyof typeof paths", value: ["back", "home"] }, { name: "other", value: "null" }] } },
  listed: { type: { name: "union", raw: "'a | b' | \"b\" | -1.5 | true | undefined", value: ["literal", "literal", "literal", "literal", "undefined"].map((value) => ({ name: "other", value })) } },
  odd: { type: { name: "union", raw: "'it\\'s' | 1n | null", value: ["literal", "literal", "null"].map((value) => ({ name: "other", value })) } },
  open: { type: { name: "union", raw: "IconName | string", value: [{ name: "enum", raw: "keyof typeof paths", value: ["back"] }, { name: "string" }] } },
  empty: { type: { name: "other", value: "Slot" } },
};
const component = { __docgenInfo: { props: { member: { tsType: { name: "union", raw: 'IconProps["name"]' } } } } };
const stories = {
  "components-button--dot": { initialArgs: { element: { type: "b" }, empty: null, member: "back" }, argTypes: types, component },"#;
    replace(&folder.join("preview.js"), "const stories = {", types);
    replace(&folder.join("preview.js"), "  \"components-button--dot\": { initialArgs: own, argTypes: props, moduleExport: { render() {} } },\n", "");
    let mut browser = Browser::launch(&launch).unwrap();
    let storybook = Storybook::open(&mut browser, &folder.to_str().unwrap().parse().unwrap()).unwrap();
    let (details, broken) = storybook.details(&mut browser, &["components-button--dot".into()]).unwrap();
    assert!(broken.is_empty(), "{broken:?}");
    let props = &details[0].props;
    let source = |name: &str| props[name].source.as_deref().unwrap();
    assert_eq!(source("alias"), "ReactNode | null");
    assert_eq!(source("mixed"), "string | node");
    assert_eq!(source("member"), "IconProps[\"name\"]");
    let options = |name: &str| Value::Array(props[name].options.clone());
    assert_eq!(options("named"), json!(["back", "home"]));
    assert_eq!(options("listed"), json!(["a | b", "b", -1.5, true]));
    for name in ["odd", "open", "mixed", "alias"] {
        assert_eq!(options(name), json!([]), "{name}");
    }
    let objects: Vec<_> = props.iter().filter(|(_, p)| p.is_object).map(|(name, _)| name.as_str()).collect();
    assert_eq!(objects, ["element"]);
    drop(browser);
    fs::remove_dir_all(&folder).unwrap();
}

/// The page of the design as the app would show it.
struct Shown {
    doc: FigDocument,
    ws: DesignSystemWorkspace,
    page: LivePage,
    /// Screen pixels per pixel of the design.
    zoom: f32,
    /// How often there was something new.
    news: usize,
}

impl Shown {
    fn new(name: &str, location: &str, launch: LaunchOptions) -> Self {
        let page = LivePage::start_with(location.parse().unwrap(), launch, || {});
        Self { doc: design(name), ws: DesignSystemWorkspace::new(), page, zoom: 1.0, news: 0 }
    }

    fn state(&self, id: u32) -> CopyState {
        self.page.copy(Guid::new(1, id)).map_or(CopyState::Loading, |c| self.page.state(c))
    }

    /// Picture pixels per CSS pixel.
    fn scale(&self, id: u32) -> Option<f32> {
        self.page.picture(self.page.copy(Guid::new(1, id))?).map(|(_, scale)| scale)
    }

    fn height(&self, id: u32) -> Option<f32> {
        let (picture, _) = self.page.picture(self.page.copy(Guid::new(1, id))?)?;
        Some(picture.component.height)
    }

    /// Draws frames, each without waiting, until `done`.
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(40);
        while !done(self) {
            assert!(Instant::now() < deadline, "{what}: {:?} {:?}", self.state(31), self.height(31));
            let update = self.page.update();
            assert_eq!(update.stopped, None);
            self.news += usize::from(update.redraw);
            self.page.find_stories(&self.doc, &LibraryIndex::new(), &mut self.ws, Guid::new(1, 1));
            self.page.show(&self.doc, Rect::new(0.0, 0.0, 1920.0, 1080.0), self.zoom);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn replace(file: &Path, from: &str, to: &str) {
    let text = fs::read_to_string(file).unwrap();
    assert!(text.contains(from));
    fs::write(file, text.replace(from, to)).unwrap();
}

/// Adds a story for the component without one. `story` is what Storybook knows about it.
fn add_avatar(folder: &Path, story: &str) {
    replace(&folder.join("index.json"), "\"entries\": {", "\"entries\": {\n    \"components-avatar--default\": { \"type\": \"story\", \
        \"id\": \"components-avatar--default\", \"name\": \"Default\", \"title\": \"Components/Avatar\", \"importPath\": \"./src/Avatar.stories.tsx\" },");
    let stories = "const stories = {";
    replace(&folder.join("preview.js"), stories, &format!("{stories}\n  \"components-avatar--default\": {story},"));
}

#[test]
fn a_page_shows_the_components_of_a_folder_that_is_built_again() {
    let Some(launch) = launch_options() else { return };
    let folder = own_storybook("live-page");
    let mut shown = Shown::new("live-page", folder.to_str().unwrap(), launch);
    shown.until("first pictures", |s| s.state(31) == CopyState::Live && s.state(33) == CopyState::Live);
    let ids: Vec<u32> = shown.page.copies().iter().map(|c| c.guid.local_id).collect();
    assert_eq!(ids, [15, 31, 32, 33, 34, 35], "without the hidden one");
    assert_eq!(shown.height(31), Some(96.0));
    let sizes = shown.page.sizes(&shown.doc, shown.page.copy(Guid::new(1, 31)).unwrap()).unwrap();
    assert!(sizes.differ());
    assert!(matches!(shown.state(34), CopyState::Unlinked(why) if why.contains("CardList")));

    // Building removes everything first. Meanwhile, the old pictures stay.
    fs::remove_file(folder.join("index.json")).unwrap();
    replace(&folder.join("preview.js"), "4rem", "5rem");
    let quiet = Instant::now() + Duration::from_millis(700);
    shown.until("while building", |_| Instant::now() > quiet);
    assert_eq!((shown.state(31), shown.height(31)), (CopyState::Live, Some(96.0)));
    let index = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/storybook/index.json");
    fs::copy(index, folder.join("index.json")).unwrap();
    replace(&folder.join("iframe.html"), "<body>", "<body >");
    shown.until("the new build", |s| s.state(31) == CopyState::Live && s.height(31) == Some(120.0));

    // A mistake in the code says so, next to the last picture that worked.
    replace(&folder.join("preview.js"), "function render(args) {", "function render(args) { oops();");
    replace(&folder.join("preview.js"), "render(own);\n", "document.body.className = 'sb-show-errordisplay';\n");
    replace(&folder.join("iframe.html"), "<body >", "<body>");
    shown.until("the mistake", |s| matches!(s.state(31), CopyState::Failed(_)));
    assert_eq!(shown.height(31), Some(120.0));

    // Closing does not wait for stories that are still loading.
    shown.page.design_changed();
    let start = Instant::now();
    drop(shown);
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn variants_and_props_are_shown_without_changing_the_design() {
    let Some(launch) = launch_options() else { return };
    let folder = own_storybook("live-variants");
    let mut shown = Shown::new("live-variants", folder.to_str().unwrap(), launch);
    let copy = |id| Guid::new(1, id);
    shown.until("first pictures", |s| s.state(33) == CopyState::Live);
    assert_eq!(shown.height(33), Some(48.0));

    // Another prop, and back.
    let large = Map::from_iter([("size".to_string(), json!("lg"))]);
    shown.page.change(copy(33), Some(("components-button--default".into(), large)));
    assert_eq!((shown.state(33), shown.height(33)), (CopyState::Loading, Some(48.0)), "until the next one");
    shown.until("the larger one", |s| s.state(33) == CopyState::Live && s.height(33) == Some(96.0));
    assert!(shown.page.is_changed(shown.page.copy(copy(33)).unwrap()));
    shown.page.design_changed();
    shown.until("the same after edits", |s| s.state(33) == CopyState::Live);
    assert_eq!(shown.height(33), Some(96.0));
    shown.page.change(copy(33), None);
    assert_eq!((shown.state(33), shown.height(33)), (CopyState::Live, Some(48.0)));
    assert!(!shown.page.is_changed(shown.page.copy(copy(33)).unwrap()));

    // Every variant of the component, also those that are not on the page.
    assert!(shown.page.variants().is_none());
    shown.page.show_variants(Some(copy(33)));
    shown.until("all variants", |s| {
        let variants = s.page.variants().map(|v| &v.copies);
        variants.is_some_and(|v| v.iter().all(|c| s.page.state(c) == CopyState::Live))
    });
    let variants = shown.page.variants().unwrap();
    let guids: Vec<_> = variants.copies.iter().map(|c| c.guid).collect();
    assert_eq!((variants.set.name.as_str(), guids), ("Button", vec![copy(11), copy(13)]));
    let lines = variants.differences.lines();
    let lines: Vec<_> = lines.iter().map(|(what, which)| (*what, which.as_str())).collect();
    // The broken story loads, but only draws with another title.
    let stories = "Broken, Dot, Moving";
    assert_eq!(
        lines,
        [("Only in the design", "Shape = Round"), ("Only in the code", "size = sm"), ("Stories like no variant", stories)]
    );
    shown.page.show_variants(None);
    assert!(shown.page.variants().is_none());
    drop(shown);
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn a_choice_by_hand_belongs_to_the_component_of_the_copy() {
    let Some(launch) = launch_options() else { return };
    let folder = own_storybook("live-by-hand");
    let mut shown = Shown::new("live-by-hand", folder.to_str().unwrap(), launch);
    shown.ws.code_connect.rules.push(CodeConnectRule {
        figma_component: "Basic / Check".into(),
        code_component: "Icon".into(),
        prop_map: BTreeMap::new(),
        default_props: BTreeMap::new(),
    });
    let copy = |s: &Shown| -> Option<(String, Value, bool)> {
        let copy = s.page.copy(Guid::new(1, 33)).filter(|c| s.page.state(c) == CopyState::Live)?;
        let (story, args) = copy.choice()?;
        Some((story.into(), Value::Object(args.clone()), s.page.is_changed(copy)))
    };
    let is = |story: &str, args: Value, by_hand: bool| Some((story.to_string(), args, by_hand));
    let (button, dot) = ("components-button--default", "components-button--dot");
    shown.until("first pictures", |s| copy(s) == is(button, json!({ "title": "Label" }), false));

    let by_hand = json!({ "isFocused": true, "size": "lg" });
    shown.page.change(Guid::new(1, 33), Some((dot.into(), serde_json::from_value(by_hand.clone()).unwrap())));
    shown.until("the other story", |s| copy(s) == is(dot, by_hand.clone(), true));

    // For a moment, no story of the component loads. The choice is still there afterwards.
    let build = |from: &str, to: &str| {
        replace(&folder.join("preview.js"), from, to);
        let page = fs::read_to_string(folder.join("iframe.html")).unwrap();
        fs::write(folder.join("iframe.html"), page + "\n").unwrap();
    };
    build("if (!stories[storyId]) throw", "throw");
    shown.until("no story loads", |s| matches!(s.state(33), CopyState::Unlinked(why) if why.contains("do not load")));
    build("throw new Error(`cannot load", "if (!stories[storyId]) throw new Error(`cannot load");
    shown.until("the stories load again", |s| copy(s) == is(dot, by_hand.clone(), true));

    // The component has no sizes any more.
    build("  size: {", "  shape: {");
    shown.until("without the lost prop", |s| copy(s) == is(dot, json!({ "isFocused": true }), true));

    // The copy is exchanged for one of another component, and back.
    shown.doc = design_with("live-by-hand", 22);
    shown.page.design_changed();
    shown.until("the other component", |s| copy(s) == is("components-icon--default", json!({}), false));
    shown.doc = design("live-by-hand");
    shown.page.design_changed();
    shown.until("the first component", |s| copy(s) == is(button, json!({ "title": "Label" }), false));

    // Without the prop that was changed, nothing is left of the choice.
    let args = serde_json::from_value(json!({ "title": "Label", "shape": "lg" })).unwrap();
    shown.page.change(Guid::new(1, 33), Some((button.into(), args)));
    build("  shape: {", "  size: {");
    shown.until("the design again", |s| copy(s) == is(button, json!({ "title": "Label" }), false));
    drop(shown);
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn a_renamed_component_is_not_shown_under_its_old_name() {
    let Some(launch) = launch_options() else { return };
    let folder = own_storybook("live-renamed");
    let mut shown = Shown::new("live-renamed", folder.to_str().unwrap(), launch);
    let build = |from: &str, to: &str| {
        replace(&folder.join("index.json"), from, to);
        let page = fs::read_to_string(folder.join("iframe.html")).unwrap();
        fs::write(folder.join("iframe.html"), page + "\n").unwrap();
    };
    shown.until("first pictures", |s| s.state(31) == CopyState::Live);
    // The design has an avatar too, and the file stays the same.
    build("\"Components/Button\"", "\"Components/Avatar\"");
    let nothing = |s: &Shown, id| matches!(s.state(id), CopyState::Unlinked(why) if why == "nothing similar in the code");
    shown.until("the new name", |s| nothing(s, 31) && s.state(35) == CopyState::Live);
    build("\"Components/Avatar\"", "\"Components/Other\"");
    shown.until("neither of them", |s| nothing(s, 31) && nothing(s, 35));
    build("\"Components/Other\"", "\"Components/Button\"");
    shown.until("the first name again", |s| s.state(31) == CopyState::Live && nothing(s, 35));
    drop(shown);
    fs::remove_dir_all(&folder).unwrap();
}

/// The design has a button and an avatar. Whatever the avatar's story does, the button is shown.
#[test]
fn a_bad_story_does_not_stop_the_others() {
    let Some(launch) = launch_options() else { return };
    // Waiting for the story once would take 30 seconds or more.
    let limit = Duration::from_secs(25);
    let load = "if (storyId === \"components-avatar--default\")";
    let show = "if (id === \"components-avatar--default\")";
    let (loading, showing) = ("preview.loadStory = async ({ storyId }) => {\n", "function render(args) {\n");
    for (name, place, code, avatar) in [
        ("never loads", loading, format!("{load} await new Promise(() => {{}});"), None),
        ("never ends loading", loading, format!("{load} for (;;) {{}}"), None),
        ("never is ready", showing, format!("{show} return (preview.currentRender = null);"), None),
        ("never ends", showing, format!("{show} for (;;) {{}}"), None),
        ("asks", showing, format!("{show} args.title = [alert(\"Hi\"), confirm(\"Sure?\"), prompt(\"Who?\")].join();"), Some(CopyState::Live)),
    ] {
        let folder = own_storybook(&format!("live-bad-{}", name.replace(' ', "-")));
        add_avatar(&folder, "{ initialArgs: own, argTypes: props, moduleExport: {} }");
        let preview = folder.join("preview.js");
        replace(&preview, place, &format!("{place}  {code}\n"));
        let mut shown = Shown::new("live-bad", folder.to_str().unwrap(), launch.clone());
        let start = Instant::now();
        shown.until(name, |s| s.state(31) == CopyState::Live && s.state(33) == CopyState::Live);
        assert!(start.elapsed() < limit, "{name}: {:?}", start.elapsed());
        match avatar {
            None => assert_eq!(shown.state(35), CopyState::Loading, "{name}"),
            Some(state) => shown.until(name, |s| s.state(35) == state),
        }
        if name == "never is ready" {
            // More of them than stories are loaded at a time.
            let mut show = |id: u32, story: &str, title: String| {
                let args = Map::from_iter([("title".to_string(), json!(title))]);
                shown.page.change(Guid::new(1, id), Some((story.into(), args)));
                let quiet = Instant::now() + Duration::from_millis(500);
                shown.until(name, |s| if id == 35 { Instant::now() > quiet } else { s.state(id) == CopyState::Live });
            };
            (0..5).for_each(|i| show(35, "components-avatar--default", format!("Avatar {i}")));
            let start = Instant::now();
            show(33, "components-button--default", "Still here".into());
            assert!(start.elapsed() < limit, "{name}: {:?}", start.elapsed());
        }
        let start = Instant::now();
        drop(shown);
        assert!(start.elapsed() < Duration::from_secs(5), "{name}: {:?}", start.elapsed());
        fs::remove_dir_all(&folder).unwrap();
    }
}

#[test]
fn only_a_story_itself_counts_as_broken() {
    let Some(launch) = launch_options() else { return };
    let folder = own_storybook("live-own-fault");
    let preview = folder.join("preview.js");
    add_avatar(&folder, "{ initialArgs: own, argTypes: { size: { type: { name: 5 } } }, moduleExport: {} }");
    let ids = ["components-avatar--default", "components-button--default"].map(String::from);
    let mut browser = Browser::launch(&launch).unwrap();
    let storybook = Storybook::open(&mut browser, &folder.to_str().unwrap().parse().unwrap()).unwrap();

    // Both are read by the same page.
    let (good, broken) = storybook.details(&mut browser, &ids).unwrap();
    assert_eq!(good.iter().map(|s| &s.id).collect::<Vec<_>>(), [&ids[1]]);
    assert_eq!(broken.iter().map(|b| &b.id).collect::<Vec<_>>(), [&ids[0]]);
    assert!(broken[0].reason.contains("its props cannot be read"), "{}", broken[0].reason);

    // Without the browser, nothing is known about a story.
    let load = "preview.loadStory = async ({ storyId }) => {\n";
    replace(&preview, load, &format!("{load}  await new Promise(() => {{}});\n"));
    let stopper = browser.stopper();
    let end = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(1));
        stopper.stop();
    });
    let result = storybook.details(&mut browser, &ids);
    assert!(result.as_ref().is_err_and(|e| e.to_string().contains("the browser was closed")), "{result:?}");
    end.join().unwrap();
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn components_are_not_reported_without_sizes_when_the_browser_ends() {
    let Some(launch) = launch_options() else { return };
    let folder = own_storybook("live-no-sizes");
    // Its props load at once, but it never gets ready for a picture.
    replace(&folder.join("preview.js"), "phase = \"finished\"", "phase = \"loading\"");
    let mut browser = Browser::launch(&launch).unwrap();
    let storybook = Storybook::open(&mut browser, &folder.to_str().unwrap().parse().unwrap()).unwrap();
    let ids = ["components-button--default", "components-icon--default"].map(String::from);
    assert_eq!(storybook.details(&mut browser, &ids).unwrap().0.len(), 2);

    let stopper = browser.stopper();
    let end = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        stopper.stop();
    });
    let doc = design("live-no-sizes");
    let mut ws = DesignSystemWorkspace::new();
    let result = link_report(&doc, &copies(&doc), &storybook, &mut browser, &mut ws);
    assert!(result.as_ref().is_err_and(|e| e.to_string().contains("the browser was closed")), "{result:?}");
    end.join().unwrap();
    fs::remove_dir_all(&folder).unwrap();
}

/// Serves a folder like a development server, which tells its pages about saved files.
fn development_server(folder: PathBuf) -> (String, Arc<Mutex<Vec<TcpStream>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let pages = Arc::new(Mutex::new(Vec::new()));
    let told = pages.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
            let request = lines.next().unwrap_or_default();
            lines.take_while(|l| !l.is_empty()).for_each(drop);
            let path = request.split(' ').nth(1).unwrap_or("/").split('?').next().unwrap_or("/");
            let file = fs::read(folder.join(path.trim_start_matches('/')));
            let (kind, body) = match (path, file) {
                ("/events", _) => {
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n");
                    told.lock().unwrap().push(stream);
                    continue;
                }
                (p, Ok(body)) if p.ends_with(".js") => ("text/javascript", body),
                (p, Ok(body)) if p.ends_with(".json") => ("application/json", body),
                (_, Ok(body)) => ("text/html", body),
                (_, Err(_)) => ("text/plain", Vec::new()),
            };
            let length = body.len();
            let status = if body.starts_with(b"Unable") { "500 Internal Server Error" } else { "200 OK" };
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(&body);
        }
    });
    (address, pages)
}

#[test]
fn a_page_follows_a_running_storybook() {
    let Some(launch) = launch_options() else { return };
    let folder = own_storybook("live-server");
    let (address, pages) = development_server(folder.clone());
    let tell = |message: &str| {
        for page in &mut *pages.lock().unwrap() {
            let _ = write!(page, "data: {message}\n\n").and_then(|()| page.flush());
        }
    };
    let mut shown = Shown::new("live-server", &address, launch);
    shown.until("first pictures", |s| s.height(31) == Some(96.0) && s.state(33) == CopyState::Live);

    replace(&folder.join("preview.js"), "4rem", "5rem");
    tell(r#"{"type":"ping"}"#);
    let quiet = Instant::now() + Duration::from_millis(700);
    shown.until("nothing saved", |_| Instant::now() > quiet);
    assert_eq!(shown.height(31), Some(96.0));
    tell(r#"{"type":"update","updates":[]}"#);
    shown.until("the saved change", |s| s.height(31) == Some(120.0) && s.state(31) == CopyState::Live);

    // With a mistake in one file of stories, Storybook shows none at all. Only that file is to blame.
    let index = fs::read_to_string(folder.join("index.json")).unwrap();
    let mistake = |file: &str| format!("Unable to index files:\n- ./src/{file}.stories.tsx:\n  SyntaxError: oops (2:7)\n    at Parser");
    fs::write(folder.join("index.json"), mistake("Icon")).unwrap();
    tell(r#"{"type":"update","updates":[]}"#);
    shown.until("a mistake elsewhere", |s| s.page.paused().is_some());
    assert_eq!(shown.page.paused(), Some("./src/Icon.stories.tsx: SyntaxError: oops (2:7)"));
    // Nothing else can be shown meanwhile, so it is not asked for.
    let args = Map::from_iter([("title".to_string(), json!("Later"))]);
    shown.page.change(Guid::new(1, 33), Some(("components-button--default".into(), args)));
    let quiet = Instant::now() + Duration::from_millis(3000);
    shown.until("quiet", |s| {
        assert_eq!((s.state(31), s.height(31)), (CopyState::Live, Some(120.0)));
        assert_eq!(s.state(33), CopyState::Loading);
        Instant::now() > quiet
    });
    fs::write(folder.join("index.json"), mistake("Button")).unwrap();
    tell(r#"{"type":"update","updates":[]}"#);
    let why = "./src/Button.stories.tsx: SyntaxError: oops (2:7)";
    shown.until("a mistake in its own file", |s| s.state(31) == CopyState::Failed(why.into()));
    assert_eq!(shown.height(31), Some(120.0), "the last picture stays");

    // Put right without a word from the server. The stories take a while, and the picture stays.
    replace(&folder.join("preview.js"), "async ({ storyId }) => {", "async ({ storyId }) => {\n  await new Promise((done) => setTimeout(done, 4000));");
    replace(&folder.join("preview.js"), "5rem", "6rem");
    fs::write(folder.join("index.json"), index).unwrap();
    shown.until("put right", |s| {
        assert!(s.height(31).is_some(), "{:?}", s.state(31));
        s.state(31) == CopyState::Live && s.height(31) == Some(144.0) && s.state(33) == CopyState::Live
    });
    assert_eq!(shown.page.paused(), None);
    drop(shown);
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn zooming_in_never_turns_a_picture_into_an_error() {
    let Some(launch) = launch_options() else { return };
    let folder = own_storybook("live-zoom");
    let preview = folder.join("preview.js");
    // Seven times as wide as in the design.
    let text = "button.textContent = args.title;";
    replace(&preview, text, &format!("{text}\n  button.style.minWidth = \"2100px\";"));
    let mut shown = Shown::new("live-zoom", folder.to_str().unwrap(), launch.clone());
    shown.until("the first picture", |s| s.state(31) == CopyState::Live);
    assert_eq!(shown.scale(31), Some(1.0));
    shown.zoom = 4.0;
    shown.until("the largest that fits", |s| {
        assert!(!matches!(s.state(31), CopyState::Failed(_)), "{:?}", s.state(31));
        s.scale(31).is_some_and(|scale| scale > 3.5)
    });
    let (picture, scale) = shown.page.picture(shown.page.copy(Guid::new(1, 31)).unwrap()).unwrap();
    let (picture, scale) = (picture.clone(), scale);
    assert_eq!((picture.component.width, picture.component.height), (2100.0, 96.0));
    // The button is where the picture says, at the scale that it says.
    let mut browser = Browser::launch(&launch).unwrap();
    let c = picture.component;
    let at = |x: f32| [(x * scale) as u32, (c.center_y() * scale) as u32];
    let found = pixels(&mut browser, &picture.png, &[at(c.x - 2.0), at(c.x + 2.0), at(c.right() - 2.0)]);
    let (red, blue) = (json!([255, 0, 0, 255]), json!([0, 0, 255, 255]));
    assert_eq!(found.as_array().unwrap()[1..], [red, blue.clone(), blue]);
    assert!(found[0][0].as_f64().unwrap() <= 8192.0 && found[0][0].as_f64().unwrap() > 8100.0, "{}", found[0]);

    // A story that only fails when it is larger keeps the picture that it has.
    let broken = "if (id.endsWith(\"--broken\") && args.title === \"Example\")";
    replace(&preview, broken, "if (devicePixelRatio > 1)");
    replace(&folder.join("iframe.html"), "<body>", "<body >");
    shown.zoom = 1.0;
    shown.until("the new code", |s| s.state(31) == CopyState::Live && s.scale(31) == Some(1.0));
    shown.zoom = 4.0;
    let before = shown.news;
    // Would never get quiet if it were asked for again and again.
    let last = Cell::new((before, Instant::now()));
    shown.until("the answers for sharper ones", |s| {
        if s.news > last.get().0 {
            last.set((s.news, Instant::now()));
        }
        s.news > before && last.get().1.elapsed() > Duration::from_secs(3)
    });
    assert_eq!((shown.state(31), shown.scale(31)), (CopyState::Live, Some(1.0)));
    // For the next code, nothing is known that works.
    replace(&folder.join("iframe.html"), "<body >", "<body>");
    shown.until("an error of the new code", |s| matches!(s.state(31), CopyState::Failed(_)));
    drop(shown);
    fs::remove_dir_all(&folder).unwrap();
}

/// Serves red pictures: `after-1500` after that many milliseconds, and those named `never` not at all.
fn image_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
                let request = lines.next().unwrap_or_default();
                lines.by_ref().take_while(|l| !l.is_empty()).for_each(drop);
                if request.contains("never") {
                    // Until the browser gives up.
                    lines.for_each(drop);
                    return;
                }
                let after = request.split("after-").nth(1).and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next());
                std::thread::sleep(Duration::from_millis(after.and_then(|ms| ms.parse().ok()).unwrap_or(0)));
                let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='40'><path fill='red' d='M0 0h40v40H0z'/></svg>";
                let head = "HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nConnection: close";
                let _ = write!(stream, "{head}\r\nContent-Length: {}\r\n\r\n{svg}", svg.len());
            });
        }
    });
    address
}

/// Pictures of a story that shows some HTML.
struct Html(PathBuf, Browser, Storybook);

impl Html {
    fn new(name: &str) -> Option<Self> {
        let launch = launch_options()?;
        let folder = own_storybook(name);
        replace(&folder.join("preview.js"), "  root.replaceChildren(button);\n", "  root.innerHTML = args.title;\n");
        let mut browser = Browser::launch(&launch).unwrap();
        let storybook = Storybook::open(&mut browser, &folder.to_str().unwrap().parse().unwrap()).unwrap();
        Some(Self(folder, browser, storybook))
    }

    /// The colours at some points of the component, and how long the picture took.
    fn show(&mut self, html: &str, points: &[[u32; 2]]) -> (Vec<Value>, Duration) {
        let args = Map::from_iter([("title".to_string(), json!(html))]);
        let options = PictureOptions { scale: 1.0, margin: 0.0, ..PictureOptions::default() };
        let start = Instant::now();
        let picture = self.2.picture(&mut self.1, "components-button--default", &args, &options).unwrap();
        let time = start.elapsed();
        (pixels(&mut self.1, &picture.png, points).as_array().unwrap()[1..].to_vec(), time)
    }
}

impl Drop for Html {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn an_image_that_never_loads_costs_little() {
    let Some(mut html) = Html::new("live-silent-images") else { return };
    let server = image_server();
    let of = |inside: &str| {
        let style = "position: relative; width: 40px; height: 40px; background: lime";
        format!("<div style='{style}'>{}</div>", inside.replace("URL", &server))
    };
    let (red, lime) = (json!([255, 0, 0, 255]), json!([0, 255, 0, 255]));
    let mut total = Duration::ZERO;
    for i in 0..4 {
        let (found, time) = html.show(&of(&format!("<img src='URL/never-{i}'>")), &[[39, 39]]);
        println!("never: {time:.1?}");
        assert_eq!(found, std::slice::from_ref(&lime));
        total += time;
    }
    // Waiting ten seconds for each would take 40.
    assert!(total < Duration::from_secs(25), "{total:?}");

    // What the picture does not show is not waited for at all.
    for (what, inside) in [
        ("far away", "<img loading=lazy width=40 height=40 style='position: absolute; left: 20000px' src='URL/never'>"),
        ("hidden", "<img style='display: none' src='URL/never'>"),
        ("a background far away", "<p style='position: absolute; left: 20000px; width: 9px; height: 9px; background: url(URL/never)'></p>"),
    ] {
        let times = (0..5).map(|_| html.show(&of(inside), &[[39, 39]]).1);
        let fastest = times.min().unwrap();
        println!("{what}: {fastest:.1?}");
        assert!(fastest < Duration::from_millis(2500), "{what}: {fastest:?}");
    }

    // Images that come one after the other get more time than one that does not come. Only the
    // last one is at the right.
    let one = |ms: u32| format!("<img style='position: absolute; left: -20px; top: 0' src='URL/after-{ms}'>");
    let last = one(4500).replace("left: -20px", "left: 20px");
    let (found, time) = html.show(&of(&(one(1500) + &one(3000) + &last)), &[[10, 10], [39, 10]]);
    println!("one after the other: {time:.1?}");
    assert_eq!(found, [red.clone(), red]);
}

#[test]
fn a_picture_waits_for_slow_images() {
    let Some(mut html) = Html::new("live-slow-images") else { return };
    let slow = format!("{}/after-1000", image_server());
    let red = json!([255, 0, 0, 255]);
    for (i, (what, style, inside)) in [
        ("an image", "", "<img style='display: block' src='URL'>"),
        ("an image far below the window", "padding-top: 4000px", "<img loading=lazy style='display: block' src='URL'>"),
        ("a background", "background: url(URL)", ""),
        ("one of two backgrounds", "background: linear-gradient(transparent, transparent), url('URL')", ""),
        ("a mask", "background: red; mask-image: url(URL)", ""),
        ("a border", "border: 20px solid; box-sizing: border-box; border-image: url(URL) 20", ""),
        ("a background before", "", "<style>.a::before { content: ''; display: block; height: 40px; background: url(URL) }</style>"),
    ].into_iter().enumerate() {
        // Each has an address of its own, so that none is there already.
        let html_of = format!("<div class=a style=\"width: 40px; height: 40px; {style}\">{inside}</div>").replace("URL", &format!("{slow}?{i}"));
        let y = if style.contains("4000px") { 4010 } else { 10 };
        let (found, time) = html.show(&html_of, &[[10, y]]);
        println!("{what}: {time:.1?}");
        assert_eq!(found, std::slice::from_ref(&red), "{what}");
    }
    // Until it is there, the story has no size at all.
    let (found, _) = html.show(&format!("<img src='{slow}?alone'>"), &[[10, 10]]);
    assert_eq!(found, [red]);
}
