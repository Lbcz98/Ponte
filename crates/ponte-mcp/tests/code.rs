//! Taking values of a design to source code over JSON-RPC, with a synthetic design and project.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fig::design::{write_fig, Node};
use ponte_code::DesignSystemWorkspace;
use ponte_fig::LibraryIndex;
use ponte_mcp::{handle_jsonrpc, CodeOptions, McpOptions, McpState};
use serde_json::{json, Value};

const CARD: &str = r#"export const Card = ({ children }) => (
  <section className="rounded-lg p-4 flex flex-col">{children}</section>
);
"#;
const PAGE: &str = r#"import { Card } from "./Card";

export const Welcome = () => (
  <Card>
    <h1>Welcome to the demo</h1>
    <p>Old words here</p>
  </Card>
);
"#;
const PROPOSE: &str = "ponte_propose_code_change";
const WRITE: &str = "ponte_write_code_change";
const UNDO: &str = "ponte_undo_code_change";

struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Self {
        Self::on_page(name, "Page")
    }

    fn on_page(name: &str, page: &str) -> Self {
        Self::with(name, page, Vec::new())
    }

    fn with(name: &str, page: &str, more: Vec<Node>) -> Self {
        let dir = std::env::temp_dir().join(format!("ponte-mcp-code-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("repo/src")).unwrap();
        fs::write(dir.join("repo/package.json"), r#"{"name":"demo","devDependencies":{"tailwindcss":"2.2.16"}}"#).unwrap();
        fs::write(dir.join("repo/src/Card.jsx"), CARD).unwrap();
        fs::write(dir.join("repo/src/Welcome.jsx"), PAGE).unwrap();
        let text = |id, words: &str| {
            let text = Node::new(id, Some(3), "TEXT").name("textAutoResize", "WIDTH_AND_HEIGHT").pair("size", 150.0, 20.0);
            text.raw("name", |o| fig::cstr("Words", o)).text(words)
        };
        let card = Node::new(3, Some(2), "FRAME").pair("size", 300.0, 120.0).name("stackMode", "VERTICAL").grey(0.0);
        let card = card.float("cornerRadius", 8.0).padding(16.0, 16.0, 16.0, 16.0);
        let mut nodes = vec![
            Node::new(1, None, "DOCUMENT"),
            Node::new(2, Some(1), "CANVAS").raw("name", |o| fig::cstr(page, o)),
            card,
            text(4, "Welcome to the demo"),
            text(5, "Old words here"),
        ];
        nodes.extend(more);
        write_fig(&dir.join("design.fig"), nodes);
        Self(dir)
    }

    fn serve(&self, can_edit: bool, can_write_code: bool) -> Arc<McpState> {
        let store = Some(self.0.join("store"));
        McpState::open(McpOptions {
            fig: self.0.join("design.fig"),
            edits: can_edit.then(|| self.0.join("design.ponte")),
            accept_new_export: false,
            code: can_write_code.then(|| CodeOptions {
                folder: self.0.join("repo"),
                code_connect: None,
                checkpoint_store: store.clone(),
            }),
            libs: LibraryIndex::new(),
            ds: DesignSystemWorkspace::new(),
            export_dir: Some(self.0.join("exports")),
            checkpoint_store: store,
        })
        .unwrap()
    }

    fn code(&self) -> [String; 2] {
        ["Card", "Welcome"].map(|name| fs::read_to_string(self.0.join(format!("repo/src/{name}.jsx"))).unwrap())
    }

    /// Everything outside the folder with the code, except what Ponte keeps for itself.
    fn others(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let files = fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_file());
        let mut files: Vec<_> = files.map(|p| (p.clone(), fs::read(p).unwrap())).collect();
        files.sort();
        files
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn request(state: &McpState, method: &str, params: Value) -> Value {
    handle_jsonrpc(state, &json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })).unwrap()
}

fn call(state: &McpState, tool: &str, args: Value) -> Result<Value, String> {
    let r = request(state, "tools/call", json!({ "name": tool, "arguments": args }));
    let text = r["result"]["content"][0]["text"].as_str().unwrap_or_default();
    if r["result"]["isError"] == false { Ok(serde_json::from_str(text).unwrap()) } else { Err(r.to_string()) }
}

fn edit(state: &McpState, edits: Value) {
    let review = call(state, "ponte_propose_edits", json!({ "reason": "test", "edits": edits })).unwrap();
    call(state, "ponte_apply_edits", json!({ "proposal_id": review["proposal_id"] })).unwrap();
}

fn tools(state: &McpState) -> Vec<String> {
    let list = request(state, "tools/list", json!({}));
    list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
}

#[test]
fn source_code_is_only_reachable_when_the_user_named_a_folder() {
    let project = Project::new("off");
    for can_edit in [false, true] {
        let state = project.serve(can_edit, false);
        assert!(!tools(&state).iter().any(|t| t.contains("code_change")));
        let init = request(&state, "initialize", json!({}));
        assert!(!init["result"]["instructions"].as_str().unwrap().contains("code_change"));
        for tool in [PROPOSE, WRITE, UNDO] {
            let refused = request(&state, "tools/call", json!({ "name": tool, "arguments": { "node_ids": ["1:3"] } }));
            assert_eq!(refused["error"]["code"], -32602);
        }
    }
    let state = project.serve(false, true);
    let names = tools(&state);
    assert!([PROPOSE, WRITE, UNDO].iter().all(|t| names.iter().any(|n| n == t)));
    assert!(!names.iter().any(|n| n == "ponte_apply_edits"), "the design stays as it is");
    assert!(request(&state, "initialize", json!({}))["result"]["instructions"].as_str().unwrap().contains(PROPOSE));
}

#[test]
fn edits_of_the_design_are_proposed_written_and_taken_back() {
    let project = Project::new("edits");
    let state = project.serve(true, true);
    let old = [CARD.to_string(), PAGE.to_string()];
    assert!(call(&state, PROPOSE, json!({})).unwrap_err().contains("no value of the design was edited"));

    edit(&state, json!([
        { "op": "text", "guid": "1:5", "text": "New sentence" },
        { "op": "corner_radius", "guid": "1:3", "radius": 16 },
        { "op": "opacity", "guid": "1:4", "opacity": 0.5 },
    ]));
    let others = project.others();
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    let diff = proposal["diff"].as_str().unwrap();
    assert!(diff.contains("+    <p>New sentence</p>") && diff.contains("rounded-2xl"), "{diff}");
    assert_eq!(proposal["changes"].as_array().unwrap().len(), 2, "{proposal}");
    let refused = &proposal["refused"][0];
    assert_eq!((&refused["guid"], &refused["value"]), (&json!("1:4"), &json!("opacity")), "{proposal}");
    assert!(!refused["why"].as_str().unwrap().is_empty());
    assert!(proposal["not_sent"].as_str().unwrap().contains("size"), "the new text has another width");
    assert_eq!(project.code(), old, "nothing is written yet");

    let id = json!({ "proposal_id": proposal["proposal_id"] });
    let written = call(&state, WRITE, id.clone()).unwrap();
    assert_eq!(written["written"], json!(["src/Card.jsx", "src/Welcome.jsx"]));
    let new = [CARD.replace("rounded-lg", "rounded-2xl"), PAGE.replace("Old words here", "New sentence")];
    assert_eq!(project.code(), new);
    assert!(call(&state, WRITE, id).unwrap_err().contains("there is no proposal"), "only once");

    call(&state, UNDO, json!({})).unwrap();
    assert_eq!(project.code(), old);
    assert!(call(&state, UNDO, json!({})).unwrap_err().contains("nothing that is still there"));
    assert_eq!(project.others(), others, "nothing outside the folder has changed");
}

#[test]
fn only_what_was_proposed_is_written() {
    let project = Project::new("stale");
    let state = project.serve(true, true);
    let radius = |radius: u32| json!([{ "op": "corner_radius", "guid": "1:3", "radius": radius }]);
    let propose = || call(&state, PROPOSE, json!({ "node_ids": ["1:3"], "only": true })).unwrap()["proposal_id"].clone();
    let write = |id: &Value| call(&state, WRITE, json!({ "proposal_id": id }));

    edit(&state, radius(16));
    let id = propose();
    edit(&state, radius(12));
    assert!(write(&id).unwrap_err().contains("propose it again"), "another design");
    assert_eq!(project.code()[0], CARD);

    let id = propose();
    let theirs = format!("// Someone else\n{CARD}");
    fs::write(project.0.join("repo/src/Card.jsx"), &theirs).unwrap();
    assert!(write(&id).unwrap_err().contains("propose it again"), "other code");
    assert_eq!(project.code()[0], theirs);

    // An edit elsewhere, in the design or in the code, does not matter.
    let id = propose();
    edit(&state, json!([{ "op": "text", "guid": "1:5", "text": "New sentence" }]));
    fs::write(project.0.join("repo/README.md"), "Hello").unwrap();
    write(&id).unwrap();
    assert_eq!(project.code(), [theirs.replace("rounded-lg", "rounded-xl"), PAGE.to_string()]);

    // Work on the file since then is not lost.
    let newer = format!("{}\n// More\n", project.code()[0]);
    fs::write(project.0.join("repo/src/Card.jsx"), &newer).unwrap();
    assert!(call(&state, UNDO, json!({})).unwrap_err().contains("changed since"));
    assert_eq!(project.code()[0], newer);
}

#[test]
fn undo_only_takes_back_what_this_server_wrote() {
    let project = Project::new("undo");
    let store = project.0.join("store");
    let by_user = ponte_sync::Folder::open(&project.0.join("repo"), None, Some(&store)).unwrap();
    let state = project.serve(true, true);
    edit(&state, json!([{ "op": "corner_radius", "guid": "1:3", "radius": 16 }]));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    call(&state, WRITE, json!({ "proposal_id": proposal["proposal_id"] })).unwrap();
    by_user.undo().unwrap();
    assert_eq!(project.code()[0], CARD);
    assert!(call(&state, UNDO, json!({})).unwrap_err().contains("nothing that is still there"));
    // A new server does not take back what an earlier one wrote.
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    call(&state, WRITE, json!({ "proposal_id": proposal["proposal_id"] })).unwrap();
    assert!(call(&project.serve(true, true), UNDO, json!({})).is_err());
    assert_ne!(project.code()[0], CARD);
}

#[test]
fn a_diff_that_cannot_be_shown_whole_is_not_written() {
    let project = Project::new("long");
    let long = format!("// {}\n{CARD}", "x".repeat(40_000));
    fs::write(project.0.join("repo/src/Card.jsx"), long).unwrap();
    let state = project.serve(true, true);
    edit(&state, json!([{ "op": "corner_radius", "guid": "1:3", "radius": 16 }]));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert_eq!(proposal["changes"].as_array().unwrap().len(), 1);
    assert!(proposal["too_long"].as_str().unwrap().contains("fewer layers"));
    assert!(proposal.get("proposal_id").is_none() && proposal.get("diff").is_none());
}

#[test]
fn edits_of_components_that_no_page_shows_are_found() {
    let project = Project::on_page("internal", "Internal Only Canvas");
    let state = project.serve(true, true);
    edit(&state, json!([{ "op": "text", "guid": "1:5", "text": "New sentence" }]));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert!(proposal["diff"].as_str().unwrap().contains("+    <p>New sentence</p>"), "{proposal}");
}

#[test]
fn another_boolean_operation_is_counted_as_not_sent() {
    let before = ponte_core::DesignNode::empty(ponte_core::Guid::new(1, 9), "BOOLEAN_OPERATION");
    let now = ponte_core::DesignNode { boolean_operation: Some(ponte_core::BooleanOperation::Exclude), ..before.clone() };
    let edited = ponte_sync::Edited::of([(&before, &now)]);
    assert!(edited.not_sent == 1 && edited.values.is_empty(), "{edited:?}");
    assert_eq!(ponte_sync::Edited::of([(&now, &now)]), Default::default());
}

#[test]
fn edits_of_hidden_layers_are_not_sent() {
    let project = Project::new("hidden");
    let state = project.serve(true, true);
    edit(&state, json!([
        { "op": "corner_radius", "guid": "1:3", "radius": 16 },
        { "op": "visible", "guid": "1:3", "visible": false },
    ]));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert!(proposal.get("diff").is_none());
    assert_eq!(proposal["refused"][0]["why"], "the layer is hidden in the design", "{proposal}");
    assert!(proposal["not_sent"].as_str().unwrap().starts_with("1 edited"), "{proposal}");
}

/// They come from the app, which saves them in the same file.
#[test]
fn new_layers_have_no_place_in_the_code() {
    let project = Project::new("new-layers");
    let measurer = Box::new(ponte_render::SkiaTextMeasurer);
    let mut doc = ponte_doc::Document::open(&project.0.join("design.fig"), None, measurer).unwrap().document;
    let copy = doc.duplicate(&[ponte_core::Guid::new(1, 3)]).unwrap()[0];
    let words = doc.get_node(&copy).unwrap().children[1];
    doc.edit(&ponte_core::Edit::Text { guid: words, text: "New sentence".into() }).unwrap();
    doc.save(&project.0.join("design.ponte")).unwrap();
    let state = project.serve(true, true);
    let refused = call(&state, PROPOSE, json!({})).unwrap_err();
    assert!(refused.contains("no value of the design was edited") && refused.contains("3 new layers are not sent"), "{refused}");
    for new in [copy, words] {
        let refused = call(&state, PROPOSE, json!({ "node_ids": [new.to_string()] })).unwrap_err();
        assert!(refused.contains("is a new layer"), "{refused}");
    }
    // The original is found as before, and only its own value is written.
    edit(&state, json!([{ "op": "text", "guid": "1:5", "text": "Other words" }]));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert!(proposal["left_out"].as_str().unwrap().starts_with("3 new layers"), "{proposal}");
    let diff = proposal["diff"].as_str().unwrap();
    assert!(diff.contains("+    <p>Other words</p>") && !diff.contains("New sentence"), "{proposal}");
    assert!(!proposal["no_longer_same"].to_string().contains(&words.to_string()), "{proposal}");
}

#[test]
fn wrong_arguments_are_told() {
    let project = Project::new("arguments");
    let state = project.serve(false, true);
    for (args, why) in [
        (json!({ "node_ids": [] }), "1 to 100"),
        (json!({ "node_ids": "1:3" }), "1 to 100"),
        (json!({ "node_ids": ["9:9"] }), "9:9"),
        (json!({ "node_ids": ["1:3"], "values": ["opacity"] }), "corner_radius"),
        (json!({ "node_ids": ["1:3"], "only": "yes" }), "true or false"),
        (json!({ "values": ["text"] }), "need 'node_ids'"),
    ] {
        let refused = call(&state, PROPOSE, args.clone()).unwrap_err();
        assert!(refused.contains(why), "{args}: {refused}");
    }
    assert!(call(&state, WRITE, json!({})).unwrap_err().contains("Missing 'proposal_id'"));
    let same = call(&state, PROPOSE, json!({ "node_ids": ["1:3"] })).unwrap();
    assert!(same.get("proposal_id").is_none() && same["same_already"].as_u64() > Some(2), "{same}");
    assert!(!Path::new(&project.0.join("repo/.git")).exists());
}

const LOGIN: &str = r#"export const Login = () => (
  <main className="rounded-lg p-4 flex flex-col">
    <h1>Sign in</h1>
    <p>Type your name here</p>
  </main>
);
"#;

fn texts(heading: &str, sentence: &str) -> Value {
    json!([{ "op": "text", "guid": "1:4", "text": heading }, { "op": "text", "guid": "1:5", "text": sentence }])
}

/// The files that a proposal changes, and why its changes may be for another component.
fn changed(proposal: &Value) -> (Vec<&str>, Vec<&str>) {
    let changes = proposal["changes"].as_array().unwrap();
    let mut files: Vec<&str> = changes.iter().map(|c| c["file"].as_str().unwrap()).collect();
    files.dedup();
    (files, changes.iter().filter_map(|c| c["unsure"].as_str()).collect())
}

#[test]
fn all_texts_of_a_component_can_be_edited_at_once() {
    let project = Project::new("all-texts");
    let state = project.serve(true, true);
    edit(&state, texts("Hello again", "New sentence"));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert_eq!(changed(&proposal), (vec!["src/Welcome.jsx"], vec![]), "{proposal}");
    call(&state, WRITE, json!({ "proposal_id": proposal["proposal_id"] })).unwrap();
    let new = PAGE.replace("Welcome to the demo", "Hello again").replace("Old words here", "New sentence");
    assert_eq!(project.code()[1], new);

    assert_eq!(call(&state, PROPOSE, json!({})).unwrap()["same_already"], 2);
    edit(&state, json!([{ "op": "corner_radius", "guid": "1:3", "radius": 16 }]));
    assert_eq!(changed(&call(&state, PROPOSE, json!({})).unwrap()), (vec!["src/Card.jsx"], vec![]));

    // Someone else wrote the texts. Those from before are nowhere now, so only the new ones tell what
    // the layers are.
    call(&state, UNDO, json!({})).unwrap();
    fs::write(project.0.join("repo/src/Welcome.jsx"), format!("// By hand\n{new}")).unwrap();
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    let (files, unsure) = changed(&proposal);
    assert_eq!((files, unsure.len()), (vec!["src/Card.jsx"], 1), "{proposal}");
    assert!(unsure[0].contains("only by the design after the edits"));
}

#[test]
fn a_component_that_already_has_the_new_text_is_not_taken_for_the_edited_one() {
    let project = Project::new("other");
    let login = project.0.join("repo/src/Login.jsx");
    fs::write(&login, LOGIN).unwrap();
    let state = project.serve(true, true);
    edit(&state, texts("Sign in", "Another sentence"));
    edit(&state, json!([{ "op": "corner_radius", "guid": "1:3", "radius": 16 }]));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    let (files, unsure) = changed(&proposal);
    assert_eq!(files, ["src/Card.jsx", "src/Welcome.jsx"], "{proposal}");
    assert_eq!(unsure.len(), 1, "only the heading: {proposal}");
    call(&state, WRITE, json!({ "proposal_id": proposal["proposal_id"] })).unwrap();
    assert_eq!(fs::read_to_string(&login).unwrap(), LOGIN);
    call(&state, UNDO, json!({})).unwrap();

    // All of its texts.
    edit(&state, texts("Sign in", "Type your name here"));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    let (files, unsure) = changed(&proposal);
    assert_eq!((files, unsure.len()), (vec!["src/Card.jsx", "src/Welcome.jsx"], 2), "{proposal}");
    assert!(unsure.iter().all(|why| why.contains("Login already has the new text")), "{unsure:?}");

    // The heading is not in the code of the component that was edited.
    fs::write(project.0.join("repo/src/Welcome.jsx"), PAGE.replace("    <h1>Welcome to the demo</h1>\n", "")).unwrap();
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert_eq!((&proposal["same_already"], &proposal["refused"][0]["guid"]), (&json!(0), &json!("1:4")), "{proposal}");
}

#[test]
fn changes_need_the_design_as_it_was_opened_but_undo_does_not() {
    let project = Project::new("exported");
    let state = project.serve(true, true);
    edit(&state, json!([{ "op": "corner_radius", "guid": "1:3", "radius": 16 }]));
    let first = call(&state, PROPOSE, json!({})).unwrap();
    call(&state, WRITE, json!({ "proposal_id": first["proposal_id"] })).unwrap();
    edit(&state, json!([{ "op": "corner_radius", "guid": "1:3", "radius": 12 }]));
    let next = call(&state, PROPOSE, json!({})).unwrap();
    let written = project.code();

    let (fig, edits) = (project.0.join("design.fig"), project.0.join("design.ponte"));
    let (old_fig, old_edits) = (fs::read(&fig).unwrap(), fs::read(&edits).unwrap());
    for (broken, old) in [(&fig, &old_fig), (&edits, &old_edits)] {
        fs::write(broken, "not a design").unwrap();
        assert!(call(&state, PROPOSE, json!({})).is_err(), "{}", broken.display());
        assert!(call(&state, WRITE, json!({ "proposal_id": next["proposal_id"] })).is_err(), "{}", broken.display());
        fs::write(broken, old).unwrap();
    }
    assert_eq!(project.code(), written);
    fs::write(&fig, "not a design").unwrap();
    fs::write(&edits, "not a design").unwrap();
    call(&state, UNDO, json!({})).unwrap();
    assert_eq!(project.code()[0], CARD);
}

#[test]
fn a_component_that_already_has_the_new_look_is_not_taken_for_the_edited_one() {
    let project = Project::new("look");
    let one = |name: &str, corner: &str| {
        format!("export const {name} = () => (\n  <section className=\"{corner} p-4 flex flex-col\">\n    <h1>Welcome to the demo</h1>\n    <p>Old words here</p>\n  </section>\n);\n")
    };
    fs::write(project.0.join("repo/src/Welcome.jsx"), one("Welcome", "rounded-lg")).unwrap();
    fs::write(project.0.join("repo/src/Other.jsx"), one("Other", "rounded-2xl")).unwrap();
    let state = project.serve(true, true);
    edit(&state, json!([{ "op": "corner_radius", "guid": "1:3", "radius": 16 }]));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert_eq!(changed(&proposal).0, ["src/Welcome.jsx"], "{proposal}");
    assert!(proposal["diff"].as_str().unwrap().contains("rounded-2xl"), "{proposal}");
}

/// Another card with one text, below the first.
fn second_card(edit: impl Fn(Node) -> Node) -> Vec<Node> {
    let card = Node::new(6, Some(2), "FRAME").pair("size", 300.0, 60.0).name("stackMode", "VERTICAL").grey(0.0);
    let card = card.padding(16.0, 16.0, 16.0, 16.0);
    vec![edit(card), Node::new(7, Some(6), "TEXT").pair("size", 150.0, 20.0).text("See you soon")]
}

const BYE: &str = r#"export const Bye = () => (
  <section className="bg-black p-4 flex flex-col">
    <h1>See you soon</h1>
  </section>
);
"#;

#[test]
fn a_value_that_is_new_or_gone_is_compared_where_the_layer_was() {
    let project = Project::with("gone", "Page", second_card(|card| card));
    fs::write(project.0.join("repo/src/Bye.jsx"), BYE).unwrap();
    let state = project.serve(true, true);
    // Like the card after the edit.
    let later = BYE.replace("Bye", "Later").replace("p-4", "rounded-lg pt-4 pr-4 pl-4 pb-5");
    fs::write(project.0.join("repo/src/Later.jsx"), later).unwrap();
    edit(&state, json!([{ "op": "corner_radius", "guid": "1:6", "radius": 8 }]));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert_eq!(proposal["refused"][0]["why"], "nothing sets this in the code, see src/Bye.jsx:2", "{proposal}");
    // From 8 to none.
    edit(&state, json!([{ "op": "corner_radius", "guid": "1:3", "radius": 0 }]));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert!(proposal["diff"].as_str().unwrap().contains("+  <section className=\"rounded-none p-4"), "{proposal}");
}

#[test]
fn layers_that_were_hidden_are_compared_once_they_are_shown() {
    let project = Project::with("shown", "Page", second_card(|card| card.raw("visible", |o| o.push(0))));
    fs::write(project.0.join("repo/src/Bye.jsx"), BYE.replace("p-4", "p-6")).unwrap();
    let state = project.serve(true, true);
    let nodes = json!({ "node_ids": ["1:6"] });
    assert!(call(&state, PROPOSE, nodes.clone()).unwrap().get("diff").is_none());
    edit(&state, json!([{ "op": "visible", "guid": "1:6", "visible": true }]));
    let proposal = call(&state, PROPOSE, nodes).unwrap();
    assert_eq!(changed(&proposal).0, ["src/Bye.jsx"], "{proposal}");
}

#[test]
fn an_edited_layer_was_not_like_the_code_before() {
    let project = Project::with("others", "Page", second_card(|card| card.float("cornerRadius", 8.0)));
    fs::write(project.0.join("repo/src/Bye.jsx"), "import { Card } from \"./Card\";\nexport const Bye = () => <Card><h1>See you soon</h1></Card>;\n").unwrap();
    let state = project.serve(true, true);
    let first = json!({ "node_ids": ["1:3"], "only": true });
    edit(&state, json!([{ "op": "corner_radius", "guid": "1:3", "radius": 16 }]));
    let proposal = call(&state, PROPOSE, first.clone()).unwrap();
    assert_eq!(proposal["no_longer_same"][0]["guid"], "1:6", "{proposal}");
    edit(&state, json!([{ "op": "corner_radius", "guid": "1:6", "radius": 12 }]));
    let proposal = call(&state, PROPOSE, first).unwrap();
    assert!(changed(&proposal).0 == ["src/Card.jsx"] && proposal["no_longer_same"] == json!([]), "{proposal}");
}

/// The same words twice. The design is like Welcome, and like Other once its padding is 24.
fn look_alikes(name: &str) -> Project {
    let project = Project::new(name);
    for (name, padding) in [("Welcome", "p-4"), ("Other", "p-6")] {
        let code = format!(
            "export const {name} = () => (\n  <section className=\"rounded-lg {padding} flex flex-col\">\n    \
             <h1>Welcome to the demo</h1>\n    <p>Old words here</p>\n  </section>\n);\n"
        );
        fs::write(project.0.join(format!("repo/src/{name}.jsx")), code).unwrap();
    }
    project
}

fn look(radius: u32, padding: u32) -> Value {
    json!([
        { "op": "corner_radius", "guid": "1:3", "radius": radius },
        { "op": "padding", "guid": "1:3", "padding": [padding, padding, padding, padding] },
    ])
}

fn write_edits(state: &McpState) -> Value {
    let proposal = call(state, PROPOSE, json!({})).unwrap();
    call(state, WRITE, json!({ "proposal_id": proposal["proposal_id"] })).unwrap();
    proposal
}

#[test]
fn what_was_written_is_known_afterwards() {
    let project = look_alikes("written");
    let other = || fs::read_to_string(project.0.join("repo/src/Other.jsx")).unwrap();
    let (old, untouched) = (project.code()[1].clone(), other());
    let state = project.serve(true, true);
    edit(&state, look(12, 32));
    write_edits(&state);
    let written = old.replace("rounded-lg p-4", "rounded-xl p-8");
    assert_eq!(project.code()[1], written);

    // The same server, and a new one.
    for state in [&state, &project.serve(true, true)] {
        let again = call(state, PROPOSE, json!({})).unwrap();
        assert!(again["same_already"] == 2 && again.get("diff").is_none(), "{again}");
    }
    let next = project.serve(true, true);
    edit(&next, look(16, 24));
    let proposal = write_edits(&next);
    assert_eq!(changed(&proposal), (vec!["src/Welcome.jsx"], vec![]), "{proposal}");
    assert_eq!(project.code()[1], old.replace("rounded-lg p-4", "rounded-2xl p-6"));

    // Back to the first write, and to none.
    call(&next, UNDO, json!({})).unwrap();
    edit(&next, look(8, 24));
    assert_eq!(changed(&call(&next, PROPOSE, json!({})).unwrap()).0, ["src/Welcome.jsx"]);
    assert_eq!(project.code()[1], written);
    call(&state, UNDO, json!({})).unwrap();
    assert_eq!(project.code()[1], old);
    let proposal = write_edits(&next);
    assert_eq!(changed(&proposal).0, ["src/Welcome.jsx"], "{proposal}");
    assert_eq!(project.code()[1], old.replace("p-4", "p-6"));
    assert_eq!(other(), untouched);
}

#[test]
fn a_value_that_is_set_back_after_it_was_written_is_offered() {
    let project = look_alikes("back");
    let old = project.code();
    let state = project.serve(true, true);
    edit(&state, look(12, 32));
    write_edits(&state);
    edit(&state, look(8, 16));
    let proposal = write_edits(&state);
    assert_eq!(changed(&proposal), (vec!["src/Welcome.jsx"], vec![]), "{proposal}");
    assert_eq!(project.code(), old);
    assert!(call(&state, PROPOSE, json!({})).unwrap_err().contains("no value of the design was edited"));
}

#[test]
fn a_write_that_the_projects_own_git_took_back_does_not_count() {
    let project = look_alikes("reverted");
    let old = project.code();
    let state = project.serve(true, true);
    // Two writes to the same file.
    for (radius, padding) in [(12, 32), (16, 24)] {
        edit(&state, look(radius, padding));
        write_edits(&state);
    }
    for text in [&old[1], &old[1].replace("rounded-lg p-4", "rounded-xl p-8")] {
        fs::write(project.0.join("repo/src/Welcome.jsx"), text).unwrap();
        let proposal = call(&state, PROPOSE, json!({})).unwrap();
        assert_eq!(changed(&proposal), (vec!["src/Welcome.jsx"], vec![]), "{proposal}");
    }
    // Other work on the file does not take the writes back.
    let newer = old[1].replace("rounded-lg p-4", "rounded-2xl p-6 shadow");
    fs::write(project.0.join("repo/src/Welcome.jsx"), newer).unwrap();
    edit(&state, look(12, 16));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert_eq!(changed(&proposal), (vec!["src/Welcome.jsx"], vec![]), "{proposal}");
}

#[test]
fn a_write_counts_only_for_its_own_design() {
    let project = look_alikes("designs");
    let state = project.serve(true, true);
    edit(&state, look(12, 32));
    write_edits(&state);
    // Its layers have the same ids, and it is like Other.
    let theirs = Project::with("designs-2", "Page", Vec::new());
    let fig = fs::read(theirs.0.join("design.fig")).unwrap();
    fs::write(project.0.join("other.fig"), fig).unwrap();
    let id = |name: &str| ponte_sync::DesignId::new(None, project.0.join(name).to_str().unwrap());
    let folder = ponte_sync::Folder::open(&project.0.join("repo"), None, Some(&project.0.join("store"))).unwrap();
    for (name, is_known) in [("design.fig", true), ("other.fig", false)] {
        let doc = ponte_fig::FigDocument::open(project.0.join(name)).unwrap();
        let pages: Vec<_> = doc.visible_pages().iter().map(|page| page.guid).collect();
        let id = id(name);
        let design = ponte_sync::Design { id: &id, pages: &pages, get: &|guid| doc.get_node(guid), edited: &[], created: &Default::default() };
        // The design was never edited here, so all that differs is what was written.
        assert_eq!(folder.edited(design).unwrap().len(), if is_known { 2 } else { 0 }, "{name}");
    }
}

/// Two copies of the same frame in the design, which are one component in the code.
#[test]
fn a_write_also_counts_for_other_layers_with_the_same_code() {
    let copy = Node::new(6, Some(2), "FRAME").pair("size", 300.0, 120.0).name("stackMode", "VERTICAL").grey(0.0);
    let text = |id, words: &str| Node::new(id, Some(6), "TEXT").pair("size", 150.0, 20.0).text(words);
    let copy = copy.float("cornerRadius", 8.0).padding(16.0, 16.0, 16.0, 16.0);
    let more = vec![copy, text(7, "Welcome to the demo"), text(8, "Old words here")];
    let project = Project::with("copies", "Page", more);
    let alike = look_alikes("copies-code");
    for name in ["Welcome", "Other"] {
        fs::copy(alike.0.join(format!("repo/src/{name}.jsx")), project.0.join(format!("repo/src/{name}.jsx"))).unwrap();
    }
    let state = project.serve(true, true);
    let for_copy = |edits: Value| serde_json::from_str::<Value>(&edits.to_string().replace("1:3", "1:6")).unwrap();
    edit(&state, look(8, 32));
    let proposal = write_edits(&state);
    assert_eq!(proposal["no_longer_same"][0]["guid"], "1:6", "{proposal}");
    // Nobody edited the copy, so its old padding is not wanted back.
    let again = call(&state, PROPOSE, json!({})).unwrap();
    assert!(again["same_already"] == 1 && again["changes"] == json!([]) && again["refused"] == json!([]), "{again}");
    // With 24 it looks like Other.
    edit(&state, for_copy(look(8, 24)));
    let proposal = call(&state, PROPOSE, json!({ "node_ids": ["1:6"] })).unwrap();
    assert_eq!(changed(&proposal), (vec!["src/Welcome.jsx"], vec![]), "{proposal}");
}

/// Someone brought the file back and worked on it, so Ponte cannot know that its write is gone.
#[test]
fn a_change_in_another_file_than_the_last_write_is_marked() {
    let project = look_alikes("elsewhere");
    let old = project.code()[1].clone();
    let other = project.0.join("repo/src/Other.jsx");
    fs::write(&other, old.replace("Welcome =", "Other =").replace("p-4", "p-6").replace("-lg", "-xl")).unwrap();
    let state = project.serve(true, true);
    edit(&state, look(12, 32));
    let proposal = write_edits(&state);
    assert_eq!(changed(&proposal), (vec!["src/Welcome.jsx"], vec![]), "{proposal}");
    fs::write(project.0.join("repo/src/Welcome.jsx"), format!("// Newer\n{old}")).unwrap();
    edit(&state, look(16, 16));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert_eq!(changed(&proposal).0, ["src/Other.jsx"], "the case is not there any more: {proposal}");
    let whys = |proposal: &Value| -> Vec<String> {
        let all = proposal["changes"].as_array().unwrap().iter();
        all.map(|change| change["unsure"].as_str().unwrap_or_default().split(" before").next().unwrap().into()).collect()
    };
    let marked = ["this value was written to src/Welcome.jsx"; 2];
    assert_eq!(whys(&proposal), marked, "{proposal}");

    // Written there by mistake and taken back, by Ponte or with the project's own git.
    let before = fs::read_to_string(&other).unwrap();
    for is_undo in [true, false] {
        write_edits(&state);
        assert_ne!(fs::read_to_string(&other).unwrap(), before);
        if is_undo {
            call(&state, UNDO, json!({})).unwrap();
        } else {
            fs::write(&other, &before).unwrap();
        }
        let proposal = call(&state, PROPOSE, json!({})).unwrap();
        assert_eq!(whys(&proposal), marked, "undo {is_undo}: {proposal}");
    }
    // Once Welcome is as it was written, it is the right place again.
    let newer = fs::read_to_string(project.0.join("repo/src/Welcome.jsx")).unwrap();
    fs::write(project.0.join("repo/src/Welcome.jsx"), old.replace("rounded-lg p-4", "rounded-xl p-8")).unwrap();
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert_eq!(changed(&proposal), (vec!["src/Welcome.jsx"], vec![]), "{proposal}");
    fs::write(project.0.join("repo/src/Welcome.jsx"), newer).unwrap();

    // A text that was never written is in the same component.
    edit(&state, texts("Welcome to the demo", "New words"));
    let proposal = write_edits(&state);
    assert_eq!(whys(&proposal)[2], "other values of this component were written to src/Welcome.jsx", "{proposal}");
    // It was written there now, so that is where the component is.
    edit(&state, texts("Hello", "New words"));
    edit(&state, look(12, 16));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert_eq!(changed(&proposal), (vec!["src/Other.jsx"], vec![]), "{proposal}");
}

#[test]
fn a_component_can_move_to_another_file() {
    let project = look_alikes("moved");
    let state = project.serve(true, true);
    edit(&state, look(12, 32));
    write_edits(&state);
    let page = project.0.join("repo/src/Welcome.jsx");
    fs::rename(&page, page.with_file_name("Hello.jsx")).unwrap();
    edit(&state, look(16, 32));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert_eq!(changed(&proposal), (vec!["src/Hello.jsx"], vec![]), "{proposal}");
}

#[test]
fn values_that_the_code_had_already_are_kept_with_a_write() {
    let project = look_alikes("had");
    let page = project.0.join("repo/src/Welcome.jsx");
    let by_hand = project.code()[1].replace("rounded-lg", "rounded-xl");
    fs::write(&page, &by_hand).unwrap();
    let state = project.serve(true, true);
    edit(&state, look(12, 32));
    let proposal = write_edits(&state);
    assert_eq!(proposal["same_already"], 1, "{proposal}");
    assert!(proposal.get("written_earlier").is_none(), "{proposal}");
    // Now only the padding is edited, but the code still has the radius.
    edit(&state, look(8, 32));
    let proposal = write_edits(&state);
    assert_eq!(project.code()[1], by_hand.replace("rounded-xl p-4", "rounded-lg p-8"), "{proposal}");
    let told = proposal["written_earlier"].as_str().unwrap();
    assert!(told.starts_with("1 value was not edited in this design"), "{told}");
}

/// The only write was taken back, so nothing but that write tells where the component is.
#[test]
fn a_write_that_was_taken_back_still_tells_the_place() {
    let project = look_alikes("only");
    let old = project.code()[1].clone();
    let state = project.serve(true, true);
    edit(&state, look(12, 32));
    write_edits(&state);
    call(&state, UNDO, json!({})).unwrap();
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert_eq!(changed(&proposal), (vec!["src/Welcome.jsx"], vec![]), "{proposal}");
    // Someone changes both, and Other is like the design now.
    fs::write(project.0.join("repo/src/Welcome.jsx"), old.replace("rounded-lg p-4", "rounded-sm p-2")).unwrap();
    fs::write(project.0.join("repo/src/Other.jsx"), old.replace("Welcome =", "Other =")).unwrap();
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    let (files, whys) = changed(&proposal);
    assert_eq!((files, whys.len()), (vec!["src/Other.jsx"], 2), "{proposal}");
    assert!(whys.iter().all(|why| why.starts_with("this value was written to src/Welcome.jsx")), "{proposal}");
    // Also after a second one, which was a mistake.
    write_edits(&state);
    call(&state, UNDO, json!({})).unwrap();
    let again = call(&state, PROPOSE, json!({})).unwrap();
    assert_eq!(again["changes"], proposal["changes"]);
}

/// All writes were taken back, and the corners were only written by mistake.
#[test]
fn a_mistake_that_was_taken_back_does_not_mark_the_right_place() {
    let project = look_alikes("mistake");
    let old = project.code()[1].clone();
    let page = |name: &str| project.0.join(format!("repo/src/{name}.jsx"));
    fs::write(page("Other"), old.replace("Welcome =", "Other =").replace("p-4", "p-8").replace("-lg", "-md")).unwrap();
    let state = project.serve(true, true);
    edit(&state, look(8, 32));
    write_edits(&state);
    let written = project.code()[1].clone();
    fs::write(page("Welcome"), format!("// Newer\n{}", old.replace("rounded-lg p-4", "rounded-sm p-2"))).unwrap();
    edit(&state, look(16, 32));
    let proposal = write_edits(&state);
    assert_eq!(changed(&proposal).0, ["src/Other.jsx"], "{proposal}");
    call(&state, UNDO, json!({})).unwrap();
    // Brought back to before the first write.
    assert_ne!(written, old);
    fs::write(page("Welcome"), &old).unwrap();
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    assert_eq!(changed(&proposal), (vec!["src/Welcome.jsx"], vec![]), "{proposal}");
}

/// Values of one component that were written to two files.
#[test]
fn a_component_is_where_one_of_its_values_still_is() {
    let project = look_alikes("two-files");
    let old = project.code()[1].clone();
    let page = |name: &str| project.0.join(format!("repo/src/{name}.jsx"));
    fs::write(page("Other"), old.replace("Welcome =", "Other =").replace("p-4", "p-8").replace("-lg", "-md")).unwrap();
    let state = project.serve(true, true);
    edit(&state, look(8, 32));
    let proposal = write_edits(&state);
    assert_eq!(changed(&proposal), (vec!["src/Welcome.jsx"], vec![]), "{proposal}");
    fs::write(page("Welcome"), format!("// Newer\n{}", old.replace("rounded-lg p-4", "rounded-sm p-2"))).unwrap();
    // Only the padding was ever written, so the radius is known by its component.
    edit(&state, look(16, 32));
    edit(&state, texts("Hello", "Old words here"));
    let radius = json!({ "node_ids": ["1:3"], "only": true, "values": ["corner_radius"] });
    let text = json!({ "node_ids": ["1:4"] });
    for is_mistake in [true, false] {
        let proposal = call(&state, PROPOSE, radius.clone()).unwrap();
        let (files, whys) = changed(&proposal);
        assert_eq!((files, whys.len()), (vec!["src/Other.jsx"], 1), "{proposal}");
        call(&state, WRITE, json!({ "proposal_id": proposal["proposal_id"] })).unwrap();
        if is_mistake {
            call(&state, UNDO, json!({})).unwrap();
        }
        // The text was never written. What was taken back does not say that this is the place.
        let proposal = call(&state, PROPOSE, text.clone()).unwrap();
        let (files, whys) = changed(&proposal);
        assert_eq!((files, whys.len()), (vec!["src/Other.jsx"], usize::from(is_mistake)), "{proposal}");
    }
    // The padding itself was written to the other file.
    edit(&state, look(16, 24));
    let proposal = call(&state, PROPOSE, json!({ "node_ids": ["1:3"], "only": true, "values": ["padding"] })).unwrap();
    let (files, whys) = changed(&proposal);
    assert_eq!((files, whys.len()), (vec!["src/Other.jsx"], 1), "{proposal}");
    assert!(whys[0].starts_with("this value was written to src/Welcome.jsx"), "{proposal}");
}
