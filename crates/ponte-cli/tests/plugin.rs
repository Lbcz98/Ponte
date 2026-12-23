//! A plugin from its source to a saved design.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::design::{write_fig, Node};

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Folder {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ponte-plugin-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let text = |id, text: &str| Node::new(id, Some(2), "TEXT").pair("size", 200.0, 40.0).text(text);
        write_fig(&dir.join("design.fig"), vec![
            Node::new(1, None, "CANVAS"),
            Node::new(2, Some(1), "FRAME").pair("size", 400.0, 400.0),
            text(3, "Hello   there "),
            text(4, "Fine as it is"),
        ]);
        Self(dir)
    }

    fn run(&self, args: &[&str]) -> (bool, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ponte"));
        let out = command.current_dir(&self.0).env("PONTE_DATA_DIR", self.0.join("data")).args(args).output().unwrap();
        (out.status.success(), String::from_utf8([out.stdout, out.stderr].concat()).unwrap())
    }

    fn plugin(&self, more: &[&str]) -> (bool, String) {
        let all = ["plugin", "run", "plugin.wasm", "--fig", "design.fig", "--edits", "design.ponte"];
        self.run(&[&all, more].concat())
    }

    fn write(&self, answer: &str) {
        let wat = format!(
            r#"(module (memory (export "memory") 2) (data (i32.const 0) "{}")
            (func (export "alloc") (param i32) (result i32) (i32.const 65536))
            (func (export "run") (param i32 i32) (result i64) (i64.const {})))"#,
            answer.replace('\\', "\\\\").replace('"', "\\\""),
            answer.len()
        );
        std::fs::write(self.0.join("plugin.wasm"), wat::parse_str(wat).unwrap()).unwrap();
    }
}

#[test]
fn a_plugin_changes_nothing_until_it_is_told_to() {
    let folder = Folder::new("apply");
    let saved = folder.0.join("design.ponte");
    folder.write(r#"{"message":"Hidden\u001b[2J","edits":[{"op":"visible","guid":"1:4","visible":false}]}"#);

    let (is_ok, text) = folder.plugin(&["--node", "1:2"]);
    assert!(is_ok && text.contains("Hidden[2J") && text.contains("Nothing was saved"), "{text}");
    assert!(!saved.exists());
    folder.write(r#"{"edits":[{"op":"text","guid":"1:4","text":"a\u009b2J\u202eb"}]}"#);
    let (is_ok, text) = folder.plugin(&["--node", "1:2"]);
    assert!(is_ok && text.contains("a\u{fffd}2J\u{fffd}b"), "{text}");
    for edit in [r#""op":"x\nSaved in design.ponte""#, r#""op":"visible","visible":true,"x\nSaved in design.ponte":1"#] {
        folder.write(&format!(r#"{{"edits":[{{"guid":"1:4",{edit}}}]}}"#));
        let (is_ok, text) = folder.plugin(&["--node", "1:2"]);
        assert!(!is_ok && text.contains("x Saved in") && !text.contains("\nSaved in"), "{text}");
    }
    let (is_ok, text) = folder.plugin(&["--node", "1:3"]);
    assert!(!is_ok && text.contains("not for a layer that it was given"), "{text}");

    // The way back is a file from before, so there has to be one.
    folder.write(r#"{"edits":[{"op":"opacity","guid":"1:4","opacity":0.5}]}"#);
    assert!(folder.plugin(&["--node", "1:4", "--apply"]).0);
    let before = std::fs::read(&saved).unwrap();
    folder.write(r#"{"edits":[{"op":"visible","guid":"1:4","visible":false}]}"#);
    let (is_ok, text) = folder.plugin(&["--node", "1:4", "--apply"]);
    assert!(is_ok && text.contains("Saved in design.ponte"), "{text}");
    assert_ne!(std::fs::read(&saved).unwrap(), before);
    let id = text.split("restore ").nth(1).unwrap().trim();
    let (is_ok, text) = folder.run(&["checkpoint", "restore", id]);
    assert!(is_ok, "{text}");
    assert_eq!(std::fs::read(&saved).unwrap(), before);

    // The same checks as for the edits of an agent.
    folder.write(r#"{"edits":[{"op":"opacity","guid":"1:4","opacity":0.1},{"op":"opacity","guid":"1:4","opacity":7}]}"#);
    let (is_ok, text) = folder.plugin(&["--node", "1:4", "--apply"]);
    assert!(!is_ok && text.contains("About edit 2") && text.contains("nothing was saved"), "{text}");
    assert_eq!(std::fs::read(&saved).unwrap(), before);
}

#[test]
fn the_example_works() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/tidy-text");
    let folder = Folder::new("example");
    let target = folder.0.join("target");
    let mut build = Command::new(env!("CARGO"));
    build.current_dir(&example).args(["build", "--release", "--locked", "--target", "wasm32-unknown-unknown", "--target-dir"]);
    let out = build.arg(&target).output().unwrap();
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        assert!(std::env::var_os("PONTE_TEST_PLUGIN").is_none(), "{why}");
        return eprintln!("NOT TESTED: the example was not built, `rustup target add wasm32-unknown-unknown` may help\n{why}");
    }
    std::fs::copy(target.join("wasm32-unknown-unknown/release/tidy_text.wasm"), folder.0.join("plugin.wasm")).unwrap();
    let (is_ok, text) = folder.plugin(&["--node", "1:2", "--json"]);
    let answer: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|_| panic!("{text}"));
    assert!(is_ok);
    assert_eq!(answer["message"], "1 texts have extra spaces");
    assert_eq!(answer["edits"], serde_json::json!([{ "op": "text", "guid": "1:3", "text": "Hello there" }]));
    assert_eq!(answer["review"]["can_apply"], true);
}
