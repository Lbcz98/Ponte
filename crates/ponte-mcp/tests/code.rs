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
        let card = card.float("cornerRadius", 8.0).float("stackHorizontalPadding", 16.0).float("stackVerticalPadding", 16.0);
        let nodes = vec![
            Node::new(1, None, "DOCUMENT"),
            Node::new(2, Some(1), "CANVAS").raw("name", |o| fig::cstr(page, o)),
            card,
            text(4, "Welcome to the demo"),
            text(5, "Old words here"),
        ];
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

    // The texts from before are nowhere now, so only the new ones tell what the layers are.
    assert_eq!(call(&state, PROPOSE, json!({})).unwrap()["same_already"], 2);
    edit(&state, json!([{ "op": "corner_radius", "guid": "1:3", "radius": 16 }]));
    let proposal = call(&state, PROPOSE, json!({})).unwrap();
    let (files, unsure) = changed(&proposal);
    assert_eq!((files, unsure.len()), (vec!["src/Card.jsx"], 1), "{proposal}");
    assert!(unsure[0].contains("only by a text that was edited"));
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
