//! `ponte code change` from a design file to the source code, and back with `ponte code undo`.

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
const PREVIEW: &str = r##"
const code = async (file) => (await fetch(file, { cache: "no-store" })).text();
const [card, page] = await Promise.all([code("repo/src/Card.jsx"), code("repo/src/Welcome.jsx")]);
const id = new URLSearchParams(location.search).get("id");
const isBroken = id.endsWith("--picky") && !card.includes(" p-4 ");
const root = document.querySelector("#storybook-root");
root.innerHTML = `<div style="background: #246; color: #fff; padding: ${card.match(/ px?-(\d+)/)[1] * 4}px"></div>`;
root.firstChild.textContent = page.match(/<p>(.*)<\/p>/)[1];
document.body.className = isBroken ? "sb-show-errordisplay" : "sb-show-main";
document.querySelector("#error-message").innerText = isBroken ? "broken on purpose" : "";
window.__STORYBOOK_PREVIEW__ = {
  currentRender: { id, phase: "finished" },
  loadStory: async () => ({ initialArgs: {}, argTypes: {}, parameters: { __isArgsStory: true }, moduleExport: {} }),
};
"##;

/// A design, the code for it in a folder, and a Storybook that shows this code.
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
        fs::write(dir.join("preview.js"), PREVIEW).unwrap();
        let html = "<!doctype html><body><div id=error-message></div><div id=storybook-root></div>\
            <script type=module src=./preview.js></script>";
        fs::write(dir.join("iframe.html"), html).unwrap();
        let story = |id: &str| format!(r#""{id}":{{"id":"{id}","title":"Welcome","name":"A","importPath":"./a.jsx","type":"story"}}"#);
        let index = format!(r#"{{"v":5,"entries":{{{},{}}}}}"#, story("welcome--default"), story("welcome--picky"));
        fs::write(dir.join("index.json"), index).unwrap();

        let text = |id, words: &str| {
            Node::new(id, Some(3), "TEXT").name("textAutoResize", "WIDTH_AND_HEIGHT").pair("size", 150.0, 20.0).raw("name", |o| {
                common::cstr("Words", o);
            }).text(words)
        };
        let card = Node::new(3, Some(2), "FRAME").pair("size", 300.0, 120.0).name("stackMode", "VERTICAL");
        let card = card.float("cornerRadius", 16.0).float("stackHorizontalPadding", 32.0).float("stackVerticalPadding", 24.0);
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
fn a_change_is_shown_then_written_then_undone() {
    let demo = Demo::new("write");
    let old = [CARD.to_string(), PAGE.to_string()];
    let (is_ok, text) = demo.change(&[]);
    assert!(is_ok && text.contains("Nothing was written"), "{text}");
    for line in [
        "-  <section className=\"rounded-lg p-4 flex flex-col\">{children}</section>",
        "+  <section className=\"rounded-2xl px-8 py-6 flex flex-col\">{children}</section>",
        "+    <p>New sentence</p>",
    ] {
        assert!(text.contains(line), "{text}");
    }
    assert_eq!(demo.code(), old);

    let (is_ok, text) = demo.change(&["--write"]);
    assert!(is_ok, "{text}");
    let new = [
        CARD.replace("rounded-lg p-4", "rounded-2xl px-8 py-6"),
        PAGE.replace("Old words here", "New sentence"),
    ];
    assert_eq!(demo.code(), new);
    let (is_ok, text) = demo.change(&["--write"]);
    assert!(is_ok && text.contains("There is nothing to write"), "{text}");

    let (is_ok, text) = demo.run(&["undo", "--repo", "repo"]);
    assert!(is_ok && text.contains("undone: "), "{text}");
    assert_eq!(demo.code(), old);
    assert!(!demo.run(&["undo", "--repo", "repo"]).0);
}

#[test]
fn a_story_that_breaks_takes_the_change_back() {
    if std::env::var_os("PONTE_CHROME").is_none() {
        eprintln!("skipped: PONTE_CHROME is not set");
        return;
    }
    let demo = Demo::new("story");
    let mut check = vec!["--write", "--from", ".", "--wait", "2", "--out", "check.png", "--story"];
    if std::env::var_os("PONTE_CHROME_NO_SANDBOX").is_some() {
        check.insert(0, "--no-sandbox");
    }
    let (is_ok, text) = demo.change(&[&check[..], &["welcome--picky"]].concat());
    assert!(!text.contains("Browser error: Browser error"), "{text}");
    assert!(!is_ok && text.contains("broken on purpose") && text.contains("was taken back"), "{text}");
    assert_eq!(demo.code(), [CARD, PAGE]);
    // A story that does not exist is noticed before anything is written.
    assert!(!demo.change(&[&check[..], &["welcome--missing"]].concat()).0);
    assert_eq!(demo.code(), [CARD, PAGE]);

    let (is_ok, text) = demo.change(&[&check[..], &["welcome--default"]].concat());
    assert!(is_ok && text.contains("still works and has changed"), "{text}");
    assert!(demo.0.join("check.png").exists());
    assert_ne!(demo.code(), [CARD, PAGE]);
    if let Some(keep) = std::env::var_os("PONTE_KEEP_CHECK") {
        fs::copy(demo.0.join("check.png"), keep).unwrap();
    }
}
