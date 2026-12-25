//! Names from designs, stories and source code cannot give commands to the terminal.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod common;

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use common::design::{write_fig_with, Node, ODD_NAME};

/// Clears the terminal, and gives its window another title. The last one is the same as `ESC [`.
const CODES: &str = "\u{1b}[2J\u{1b}]0;owned\u{7}\u{9b}31m";

/// A page that shows a story, as far as Ponte asks.
const PREVIEW: &str = r#"<!doctype html><body class="sb-show-main"><div id="storybook-root"><p>Set</p></div><script>
const id = new URLSearchParams(location.search).get("id");
const listeners = {};
window.__STORYBOOK_ADDONS_CHANNEL__ = {
  once: (event, listener) => (listeners[event] = listener),
  emit: () => setTimeout(() => listeners.storyRendered(), 20),
};
window.__STORYBOOK_PREVIEW__ = {
  currentRender: { id, phase: "finished" },
  loadStory: async () => ({ initialArgs: { label: "" }, argTypes: { label: { name: "label", type: { name: "string" }, control: { type: "text" } } }, parameters: { __isArgsStory: true }, moduleExport: {} }),
};
</script>"#;

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Folder {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ponte-terminal-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("repo")).unwrap();
        let name = |node: Node, name: &str| node.raw("name", |o| common::cstr(&format!("{name}{CODES}"), o)).pair("size", 200.0, 40.0);
        let text = |id, parent| name(Node::new(id, Some(parent), "TEXT"), "Label").text(&format!("Hello{CODES}"));
        let nodes = vec![
            Node::new(1, None, "DOCUMENT"),
            name(Node::new(2, Some(1), "CANVAS"), "Page"),
            name(Node::new(3, Some(2), "FRAME"), "Set").state_group(),
            name(Node::new(4, Some(3), "SYMBOL"), "Kind=Big"),
            text(5, 4),
            name(Node::new(6, Some(2), "FRAME"), "Screen"),
            name(Node::new(7, Some(6), "INSTANCE"), "Copy").copy_of(4, &[]),
            text(8, 6),
            name(Node::new(9, Some(2), "SYMBOL"), "Lone"),
            name(Node::new(10, Some(6), "INSTANCE"), "Copy").copy_of(9, &[]),
            // Does not fit its content, so the layout check lists it.
            Node::new(11, Some(2), "FRAME").pair("size", 50.0, 40.0).name("stackMode", "HORIZONTAL")
                .name("stackPrimarySizing", "RESIZE_TO_FIT").name("stackCounterSizing", ODD_NAME),
            text(12, 11),
        ];
        let canvas = serde_json::json!({ "file_name": format!("Design{CODES}") }).to_string();
        write_fig_with(&dir.join("design.fig"), nodes, &[]);
        write_fig_with(&dir.join("named.fig"), vec![Node::new(1, None, "DOCUMENT")], &[("meta.json", canvas.as_bytes())]);
        fs::write(dir.join("repo/App.jsx"), format!("export const App = () => <p>Hello{CODES}</p>;")).unwrap();
        fs::write(dir.join(format!("repo/{}.css", &CODES[..4])), "a").unwrap();
        let story = serde_json::json!({ "id": "set--a", "title": format!("Set{CODES}"), "name": "A", "importPath": "./a.jsx", "type": "story" });
        fs::write(dir.join("index.json"), serde_json::json!({ "v": 5, "entries": { "set--a": story } }).to_string()).unwrap();
        fs::write(dir.join("iframe.html"), PREVIEW).unwrap();
        Self(dir)
    }

    fn run(&self, args: &[&str]) -> (bool, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ponte"));
        let out = command.current_dir(&self.0).env("PONTE_DATA_DIR", self.0.join("data")).args(args).output().unwrap();
        (out.status.success(), String::from_utf8([out.stdout, out.stderr].concat()).unwrap())
    }
}

fn check(command: &str, text: &str) {
    let bad: Vec<&str> = text.lines().filter(|line| line.chars().any(|c| c.is_control() && c != '\t')).collect();
    assert!(bad.is_empty(), "{command}: {bad:?}");
}

#[test]
fn names_cannot_give_commands_to_the_terminal() {
    let folder = Folder::new("design");
    let file = format!("repo/{}.css", &CODES[..4]);
    // What each command prints next to the names, so that they are known to be there.
    for (command, shown) in [
        ("fig summary named.fig", "Design\u{fffd}"),
        ("fig outline design.fig --depth 9", "Screen\u{fffd}"),
        ("fig lint design.fig", ""),
        ("fig summary named.fig --json", "Design\\u001b[2J\\u001b]0;owned\\u0007\\u009b31m"),
        ("fig export-evidence design.fig --id a", "textStyles"),
        ("fig diff design.fig named.fig", "\\u009b"),
        ("fig layout-check design.fig", "ODD\\u009b31m"),
        ("fig layout-check design.fig --children", "itself"),
        ("fig inspect design.fig 1:8", "Hello\\u001b[2J\\u001b]0;owned\\u0007\\u009b31m"),
        ("code places design.fig --repo repo", "Screen\u{fffd}"),
        ("code places design.fig --repo repo --node 1:6", "Label\u{fffd}"),
        ("checkpoint --root . save FILE", "Saved"),
        ("checkpoint --root . list", ""),
    ] {
        let args: Vec<&str> = command.split(' ').map(|arg| if arg == "FILE" { &file } else { arg }).collect();
        let (is_ok, text) = folder.run(&args);
        assert!(is_ok && text.contains(shown), "{command}: {text:?}");
        check(command, &text);
    }
    let (_, list) = folder.run(&["checkpoint", "--root", ".", "list"]);
    let id = list.split(' ').next().unwrap();
    // A diff can be read by another program, so it is only changed for a terminal.
    fs::write(folder.0.join(&file), format!("{CODES}\r\n")).unwrap();
    let (is_ok, text) = folder.run(&["checkpoint", "--root", ".", "diff", id]);
    assert!(is_ok && text.contains(&format!("+{CODES}\r\n")), "{text:?}");
    let (is_ok, text) = folder.run(&["checkpoint", "--root", ".", "restore", id]);
    assert!(is_ok && text.contains("restored  repo/\u{fffd}[2J.css"), "{text:?}");
    check("restore", &text);
}

#[test]
fn names_of_stories_cannot_give_commands_to_the_terminal() {
    if ponte_verify::find_browser().is_none() && std::env::var_os("CI").is_none() {
        eprintln!("NOT TESTED: no browser found, name one in PONTE_CHROME");
        return;
    }
    let folder = Folder::new("stories");
    let sandbox = std::env::var_os("PONTE_CHROME_NO_SANDBOX").map(|_| "--no-sandbox");
    for (command, shown) in [
        ("live stories --from .", "set--a"),
        ("live links design.fig --from .", "Lone\u{fffd}"),
        ("live links design.fig --from . --json", "Lone\\u001b[2J\\u001b]0;owned\\u0007\\u009b31m"),
        ("live variants design.fig --node 1:7 --from .", "Big\u{fffd}"),
        ("live picture design.fig --node 1:7 --from . --out a.png", "with label=\"Hello"),
    ] {
        let (is_ok, text) = folder.run(&command.split(' ').chain(sandbox).collect::<Vec<_>>());
        assert!(is_ok && text.contains(shown), "{command}: {text:?}");
        check(command, &text);
    }
}
