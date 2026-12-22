//! `ponte code change` suggests a change of the source code from a design file, and writes nothing.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod common;

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use common::design::{write_fig, Node};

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
/// A design, and the code for it in a folder.
struct Demo(PathBuf);

impl Demo {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ponte-change-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("repo/src")).unwrap();
        let dir = dir.canonicalize().unwrap();
        fs::write(dir.join("repo/package.json"), r#"{"name":"demo","devDependencies":{"tailwindcss":"2.2.16"}}"#).unwrap();
        fs::write(dir.join("repo/src/Card.jsx"), CARD).unwrap();
        fs::write(dir.join("repo/src/Welcome.jsx"), PAGE).unwrap();
        let text = |id, words: &str| {
            Node::new(id, Some(3), "TEXT").name("textAutoResize", "WIDTH_AND_HEIGHT").pair("size", 150.0, 20.0).raw("name", |o| {
                common::cstr("Words", o);
            }).text(words)
        };
        let card = Node::new(3, Some(2), "FRAME").pair("size", 300.0, 120.0).name("stackMode", "VERTICAL");
        let card = card.grey(0.0).float("cornerRadius", 16.0).float("stackHorizontalPadding", 32.0).float("stackVerticalPadding", 24.0);
        let nodes = vec![
            Node::new(1, None, "DOCUMENT"),
            Node::new(2, Some(1), "CANVAS"),
            card,
            text(4, "Welcome to the demo"),
            text(5, "New sentence"),
        ];
        write_fig(&dir.join("design.fig"), nodes);
        Self(dir)
    }

    fn code(&self) -> [String; 2] {
        ["Card", "Welcome"].map(|name| fs::read_to_string(self.0.join(format!("repo/src/{name}.jsx"))).unwrap())
    }

    /// The exit code with everything that is printed.
    fn run(&self, args: &[&str]) -> (bool, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ponte"));
        command.current_dir(&self.0).env("PONTE_DATA_DIR", self.0.join("data")).args(["code"]).args(args);
        let out = command.output().unwrap();
        (out.status.success(), String::from_utf8([out.stdout, out.stderr].concat()).unwrap())
    }

    fn change(&self, more: &[&str]) -> (bool, String) {
        self.run(&[&["change", "design.fig", "--repo", "repo", "--node", "1:3"], more].concat())
    }
}

impl Drop for Demo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_change_is_suggested_and_nothing_is_written() {
    let demo = Demo::new("suggest");
    let (is_ok, text) = demo.change(&[]);
    assert!(is_ok && text.contains("This is a suggestion, and nothing was written."), "{text}");
    for line in [
        "-  <section className=\"rounded-lg p-4 flex flex-col\">{children}</section>",
        "+  <section className=\"rounded-2xl px-8 py-6 flex flex-col\">{children}</section>",
        "+    <p>New sentence</p>",
    ] {
        assert!(text.contains(line), "{text}");
    }
    let (is_ok, json) = demo.change(&["--json"]);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert!(is_ok && json["note"].as_str().unwrap().starts_with("This is a suggestion"), "{json}");
    assert_eq!(json["diffs"].as_array().unwrap().len(), 2);

    // It comes back once its mistakes are fixed.
    for args in [&["--write"][..], &["--write", "--story", "welcome--default"]] {
        let (is_ok, text) = demo.change(args);
        assert!(!is_ok && text.contains("unexpected argument '--write'"), "{text}");
    }
    assert!(!demo.run(&["undo", "--repo", "repo"]).0);
    assert_eq!(demo.code(), [CARD, PAGE]);
}

#[test]
fn a_colour_for_dark_mode_is_named() {
    let demo = Demo::new("dark");
    fs::write(demo.0.join("repo/src/Card.jsx"), CARD.replace("rounded-lg", "bg-white dark:bg-gray-900 rounded-lg")).unwrap();
    let (is_ok, text) = demo.change(&["--only", "--value", "fill"]);
    assert!(is_ok && text.contains("`bg-white` -> `bg-black`"), "{text}");
    assert!(text.contains("only the light colour changes: `dark:bg-gray-900` stays for dark mode"), "{text}");
    let (_, json) = demo.change(&["--only", "--value", "fill", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["plan"]["changes"][0]["dark"], "dark:bg-gray-900", "{json}");
}
