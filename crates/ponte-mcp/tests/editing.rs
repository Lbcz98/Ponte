//! Editing over JSON-RPC, on a synthetic design.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod fig;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fig::design::{write_fig, Node};
use ponte_code::DesignSystemWorkspace;
use ponte_core::{Edit, LayerKind, NewLayer};
use ponte_doc::Document;
use ponte_fig::{LibraryIndex, FIRST_PAGE};
use ponte_mcp::{handle_jsonrpc, McpOptions, McpState};
use ponte_render::SkiaTextMeasurer;
use serde_json::{json, Value};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ponte-mcp-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_fig(
            &dir.join("design.fig"),
            vec![
                Node::new(1, None, "CANVAS"),
                Node::new(2, Some(1), "FRAME").pair("size", 100.0, 40.0),
            ],
        );
        Self(dir)
    }

    fn serve(&self, fig: &str, edits: Option<&str>) -> Arc<McpState> {
        McpState::open(McpOptions {
            fig: self.0.join(fig),
            edits: edits.map(|e| self.0.join(e)),
            accept_new_export: false,
            code: None,
            libs: LibraryIndex::new(),
            ds: DesignSystemWorkspace::new(),
            export_dir: Some(self.0.join("exports")),
            checkpoint_store: Some(self.0.join("store")),
        })
        .unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn request(state: &McpState, method: &str, params: Value) -> Value {
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    handle_jsonrpc(state, &request).unwrap()
}

fn call(state: &McpState, tool: &str, args: Value) -> Result<String, String> {
    let r = request(state, "tools/call", json!({ "name": tool, "arguments": args }));
    let text = r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string();
    if r["result"]["isError"] == false { Ok(text) } else { Err(r.to_string()) }
}

fn json_call(state: &McpState, tool: &str, args: Value) -> Value {
    serde_json::from_str(&call(state, tool, args).unwrap()).unwrap()
}

fn tools(state: &McpState) -> Vec<String> {
    let list = request(state, "tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    tools.iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
}

fn width(state: &McpState) -> f64 {
    let outline = call(state, "ponte_get_node_spec", json!({ "node_id": "1:2" })).unwrap();
    let spec: Value = serde_json::from_str(&outline).unwrap();
    find(&spec, "width").unwrap_or_else(|| panic!("{outline}"))
}

fn find(value: &Value, key: &str) -> Option<f64> {
    match value {
        Value::Object(o) => o
            .get(key)
            .and_then(Value::as_f64)
            .or_else(|| o.values().find_map(|v| find(v, key))),
        _ => None,
    }
}

fn resize(width: f64) -> Value {
    json!({ "reason": "Wider", "edits": [{ "op": "resize", "guid": "1:2", "width": width, "height": 40 }] })
}

#[test]
fn a_server_without_an_edits_file_only_reads() {
    let dir = Folder::new("readonly");
    let state = dir.serve("design.fig", None);
    let tools = tools(&state);
    assert!(tools.contains(&"ponte_get_design_system".to_string()));
    assert!(!tools.iter().any(|t| t.contains("edits")));
    let refused = request(
        &state,
        "tools/call",
        json!({ "name": "ponte_propose_edits", "arguments": resize(150.0) }),
    );
    assert_eq!(refused["error"]["code"], -32602);
    assert_eq!(files(&dir.0), ["design.fig"]);
}

#[test]
fn an_agent_edits_and_everyone_sees_it() {
    let dir = Folder::new("editing");
    let fig = fs::read(dir.0.join("design.fig")).unwrap();
    let state = dir.serve("design.fig", Some("design.ponte"));
    assert_eq!(tools(&state).len(), 14);
    let init = request(&state, "initialize", json!({}));
    assert!(init["result"]["instructions"].as_str().unwrap().contains("ponte_apply_edits"));

    let review = json_call(&state, "ponte_propose_edits", resize(150.0));
    assert_eq!(review["can_apply"], true);
    assert_eq!(width(&state), 100.0);
    assert_eq!(files(&dir.0), ["design.fig"]);

    json_call(&state, "ponte_apply_edits", json!({ "proposal_id": review["proposal_id"] }));
    assert_eq!(width(&state), 150.0);

    // A second server on the edits file follows it.
    let reader = dir.serve("design.ponte", None);
    assert_eq!(width(&reader), 150.0);
    json_call(&state, "ponte_undo_edits", json!({}));
    assert_eq!((width(&state), width(&reader)), (100.0, 100.0));
    assert!(call(&state, "ponte_undo_edits", json!({})).unwrap_err().contains("cannot undo"));

    let bad = call(&state, "ponte_propose_edits", json!({ "reason": "x", "edits": [{ "op": "grow" }] }));
    assert!(bad.unwrap_err().contains("edit 0"));
    assert_eq!(fs::read(dir.0.join("design.fig")).unwrap(), fig);
}

fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_new_export_stops_edits_and_a_broken_file_does_not_stop_reading() {
    let folder = Folder::new("guards");
    let state = folder.serve("design.fig", Some("design.ponte"));
    let edits = json!({ "edits": [{ "op": "resize", "guid": "1:2", "width": 80, "height": 40 }], "reason": "r" });

    fs::write(folder.0.join("design.ponte"), "{").unwrap();
    assert!(call(&state, "ponte_propose_edits", edits.clone()).is_err());
    assert_eq!(width(&state), 100.0);
    fs::remove_file(folder.0.join("design.ponte")).unwrap();

    write_fig(&folder.0.join("design.fig"), vec![Node::new(1, None, "CANVAS")]);
    let refused = call(&state, "ponte_propose_edits", edits).unwrap_err();
    assert!(refused.contains("exported again"), "{refused}");
}

/// The edited shape is worked out by the renderer, which this crate connects with the edits.
#[test]
fn an_agent_changes_a_boolean_shape() {
    let dir = Folder::new("boolean");
    let layer = |id, parent, kind, width| Node::new(id, Some(parent), kind).pair("size", width, 40.0);
    write_fig(
        &dir.0.join("shape.fig"),
        vec![
            Node::new(1, None, "CANVAS"),
            layer(2, 1, "BOOLEAN_OPERATION", 60.0).name("booleanOperation", "UNION").grey(0.0),
            layer(3, 2, "RECTANGLE", 60.0),
            layer(4, 2, "RECTANGLE", 25.0),
        ],
    );
    let state = dir.serve("shape.fig", Some("shape.ponte"));
    let svg = || call(&state, "ponte_export_asset", json!({ "node_id": "1:2" })).unwrap();
    let operation = || json_call(&state, "ponte_get_node_spec", json!({ "node_id": "1:2" }))["boolean_operation"].clone();
    let before = svg();
    assert_eq!(operation(), "union");
    assert!(!before.contains("25"), "{before}");

    let edits = json!([{ "op": "boolean", "guid": "1:2", "operation": "subtract" }]);
    let review = json_call(&state, "ponte_propose_edits", json!({ "reason": "Cut", "edits": edits }));
    assert_eq!(review["can_apply"], true, "{review}");
    json_call(&state, "ponte_apply_edits", json!({ "proposal_id": review["proposal_id"] }));
    assert_eq!(operation(), "subtract");
    assert!(svg().contains("25"), "{}", svg());

    json_call(&state, "ponte_undo_edits", json!({}));
    assert_eq!((operation(), svg()), (json!("union"), before));
}

#[test]
fn a_design_without_a_fig_is_edited_by_its_own_file() {
    let folder = Folder::new("blank");
    let path = folder.0.join("mine.ponte");
    let mut doc = Document::blank(Some(&path), Box::new(SkiaTextMeasurer));
    let guid = doc.new_guid();
    let layer = NewLayer { width: Some(100.0), height: Some(40.0), ..NewLayer::new(LayerKind::Frame) };
    doc.edit(&Edit::Create { guid, parent: FIRST_PAGE, index: None, layer }).unwrap();
    doc.save(&path).unwrap();

    let state = folder.serve("mine.ponte", Some("mine.ponte"));
    let edits = json!([{ "op": "resize", "guid": guid.to_string(), "width": 120, "height": 40 }]);
    let review = json_call(&state, "ponte_propose_edits", json!({ "edits": edits, "reason": "wider" }));
    json_call(&state, "ponte_apply_edits", json!({ "proposal_id": review["proposal_id"] }));
    doc.reload().unwrap();
    assert_eq!(doc.get_node(&guid).unwrap().width, 120.0);
}

#[test]
fn a_document_is_compared_with_its_edits() {
    let dir = Folder::new("diff");
    let state = dir.serve("design.fig", Some("design.ponte"));
    let proposal = json_call(&state, "ponte_propose_edits", resize(150.0));
    json_call(&state, "ponte_apply_edits", json!({ "proposal_id": proposal["proposal_id"] }));
    let mut blank = Document::blank(None, Box::new(SkiaTextMeasurer));
    blank.save(&dir.0.join("empty.ponte")).unwrap();
    let guid = blank.new_guid();
    let layer = NewLayer { width: Some(40.0), height: Some(30.0), ..NewLayer::new(LayerKind::Frame) };
    blank.edit(&Edit::Create { guid, parent: FIRST_PAGE, index: None, layer }).unwrap();
    blank.save(&dir.0.join("new.ponte")).unwrap();

    let diff = |from: &Path, to: &Path| call(&state, "ponte_get_design_diff", json!({ "from_file": from, "to_file": to }));
    let counts = |from: &str, to: &str| {
        let found: Value = serde_json::from_str(&diff(&dir.0.join(from), &dir.0.join(to)).unwrap()).unwrap();
        ["added_count", "removed_count", "changed_count"].map(|key| found[key].as_u64().unwrap())
    };
    assert_eq!(counts("design.fig", "design.ponte"), [0, 0, 1]);
    assert_eq!(counts("design.ponte", "design.ponte"), [0, 0, 0]);
    assert_eq!(counts("empty.ponte", "new.ponte"), [1, 0, 0]);

    // A document cannot lead out of the folder, and neither can a link in it.
    let outside = Folder::new("diff-outside");
    let mut other = Document::open(&outside.0.join("design.fig"), None, Box::new(SkiaTextMeasurer)).unwrap().document;
    other.save(&dir.0.join("leads-out.ponte")).unwrap();
    let mut refused = vec![outside.0.join("design.fig"), dir.0.join("leads-out.ponte"), dir.0.join("store")];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.0.join("design.fig"), dir.0.join("link.fig")).unwrap();
        refused.push(dir.0.join("link.fig"));
    }
    for file in refused {
        let why = diff(&dir.0.join("design.fig"), &file).unwrap_err();
        assert!(why.contains("outside allowed directories") || why.contains("must reference"), "{}: {why}", file.display());
    }
    // The edits are for another export.
    write_fig(&dir.0.join("design.fig"), vec![Node::new(1, None, "CANVAS")]);
    let why = diff(&dir.0.join("design.fig"), &dir.0.join("design.ponte")).unwrap_err();
    assert!(why.contains("the design changed since the edits were saved") && why.contains("Ponte app"), "{why}");
}
