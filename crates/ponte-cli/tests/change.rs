//! `ponte code change` from a design file to the source code, and back with `ponte code undo`.

#[path = "../../ponte-fig/tests/common/mod.rs"]
mod common;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use common::design::{write_fig, Node};
use ponte_git::{Checkpoints, NewText};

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
const fail = (why) => {
  document.body.className = "sb-show-errordisplay";
  document.querySelector("#error-message").innerText = why;
};
const code = async (file) => {
  try {
    return await (await fetch(file, { cache: "no-store" })).text();
  } catch (error) {
    fail(`The story cannot be loaded: ${error}`);
    throw error;
  }
};
const [card, page] = await Promise.all([code("repo/src/Card.jsx"), code("repo/src/Welcome.jsx")]);
const id = new URLSearchParams(location.search).get("id");
const isBroken = card.includes("BREAK") || (id.endsWith("--picky") && !card.includes(" p-4 "));
const root = document.querySelector("#storybook-root");
const isOld = card.includes(" p-4 ");
const styles = {
  subtle: `background: ${isOld ? "#1f2937" : "#111827"}`,
  cold: "background: url(slow.svg)",
};
const own = styles[id.split("--")[1]];
root.innerHTML = `<div style="${own ?? `background: #246; padding: ${card.match(/ px?-(\d+)/)[1] * 4}px`}; color: #fff"></div>`;
root.firstChild.textContent = own ? "Fixed" : page.match(/<p>(.*)<\/p>/)[1];
if (id.endsWith("--restless")) root.firstChild.textContent = Math.random();
document.body.className = "sb-show-main";
if (isBroken) fail("broken on purpose\u001b[31m");
if (card.includes("GONE")) document.body.className = "sb-show-nopreview";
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
        let stories = ["default", "picky", "subtle", "cold", "restless"].map(|name| story(&format!("welcome--{name}")));
        let index = format!(r#"{{"v":5,"entries":{{{}}}}}"#, stories.join(","));
        fs::write(dir.join("index.json"), index).unwrap();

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
    let (is_ok, json) = demo.change(&["--json"]);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert!(is_ok && json["note"].as_str().unwrap().starts_with("Check this change"), "{json}");
    assert_eq!(json["diffs"].as_array().unwrap().len(), 2);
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

/// The arguments for a check of a story, or `None` on a developer's machine without a browser. CI
/// must have one.
fn check(wait: &str, from: &str, story: &str) -> Option<Vec<String>> {
    if ponte_verify::find_browser().is_none() && std::env::var_os("CI").is_none() {
        eprintln!("NOT TESTED: no browser found, name one in PONTE_CHROME");
        return None;
    }
    let mut all = vec!["--write", "--wait", wait, "--out", "check.png", "--from", from, "--story", story];
    if std::env::var_os("PONTE_CHROME_NO_SANDBOX").is_some() {
        all.push("--no-sandbox");
    }
    Some(all.into_iter().map(String::from).collect())
}

impl Demo {
    /// `None` without a browser.
    fn check(&self, from: &str, story: &str) -> Option<(bool, String)> {
        self.check_for("2", from, story, &[])
    }

    fn check_for(&self, wait: &str, from: &str, story: &str, more: &[&str]) -> Option<(bool, String)> {
        let args = check(wait, from, story)?;
        Some(self.change(&args.iter().map(String::as_str).chain(more.iter().copied()).collect::<Vec<_>>()))
    }
}

#[test]
fn a_story_that_breaks_takes_the_change_back() {
    let demo = Demo::new("story");
    let Some((is_ok, text)) = demo.check(".", "welcome--picky") else {
        return;
    };
    assert!(!is_ok && text.contains("[PONTE_STORY]") && text.contains("broken on purpose"), "{text}");
    assert!(text.contains("was taken back"), "{text}");
    assert_eq!(demo.code(), [CARD, PAGE]);
    // A story that does not exist is noticed before anything is written.
    assert!(!demo.check(".", "welcome--missing").unwrap().0);
    assert_eq!(demo.code(), [CARD, PAGE]);

    let (is_ok, text) = demo.check(".", "welcome--default").unwrap();
    assert!(is_ok && text.contains("has changed and reports no error"), "{text}");
    assert!(demo.0.join("check.png").exists());
    assert_ne!(demo.code(), [CARD, PAGE]);
    if let Some(keep) = std::env::var_os("PONTE_KEEP_CHECK") {
        fs::copy(demo.0.join("check.png"), keep).unwrap();
    }
}

#[test]
fn small_changes_of_a_story_count_but_not_its_own_moves() {
    let demo = Demo::new("small");
    let Some((is_ok, text)) = demo.check(".", "welcome--subtle") else {
        return;
    };
    assert!(is_ok && text.contains("has changed and reports no error"), "{text}");
    assert!(demo.run(&["undo", "--repo", "repo"]).0);
    let (is_ok, text) = demo.check(".", "welcome--restless").unwrap();
    assert!(is_ok && text.contains("looks different every time"), "{text}");
}

/// What happens to a Storybook once the code has changed.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    Works,
    /// It answers nothing more.
    Stops,
    /// The page was loaded, but not the code of the story. The story reports that.
    StopsHalfway,
    /// Another Ponte writes a file.
    Writes,
    /// The story works for a moment, and then reports an error.
    BreaksLater,
    /// It reports an error only once, while the code is being built.
    BreaksOnce,
    /// It reports an error every other time.
    BreaksSometimes,
    /// The story is no longer there, which it does not report as an error.
    Forgets,
}

/// Serves the folder of a demo.
fn serve(demo: &Demo, then: Then) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let folder = demo.0.clone();
    std::thread::spawn(move || {
        let (is_cold, is_first) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(true)));
        let changed = Arc::new(OnceLock::new());
        for mut stream in listener.incoming().map_while(Result::ok) {
            let (folder, is_cold, is_first, changed) = (folder.clone(), is_cold.clone(), is_first.clone(), changed.clone());
            std::thread::spawn(move || {
                let mut request = String::new();
                let _ = BufReader::new(&stream).read_line(&mut request);
                let path = request.split(' ').nth(1).unwrap_or("/").split('?').next().unwrap_or("").trim_start_matches('/');
                let card = fs::read_to_string(folder.join("repo/src/Card.jsx")).unwrap_or_default();
                if card != CARD {
                    let is_page = ["iframe.html", "preview.js"].contains(&path);
                    if then == Then::Stops || (then == Then::StopsHalfway && !is_page) {
                        return;
                    }
                    if then == Then::Writes && is_first.swap(false, Ordering::SeqCst) {
                        let checkpoints = Checkpoints::open(&folder.join("repo"), &folder.join("data/checkpoints")).unwrap();
                        checkpoints.write(&[NewText { path: "src/other.css", before: "old", after: "new" }], "other").unwrap();
                    }
                }
                let mut more = "";
                if card != CARD && path.ends_with("Card.jsx") {
                    let since = changed.get_or_init(Instant::now).elapsed();
                    more = match then {
                        Then::BreaksLater if since > Duration::from_millis(1200) => "BREAK",
                        Then::BreaksSometimes if !is_first.fetch_xor(true, Ordering::SeqCst) => "BREAK",
                        Then::BreaksOnce if is_first.swap(false, Ordering::SeqCst) => "BREAK",
                        Then::Forgets => "GONE",
                        _ => "",
                    };
                }
                let (kind, body) = match path {
                    "slow.svg" => {
                        if is_cold.swap(false, Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(1500));
                        }
                        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><rect width="40" height="40" fill="red"/></svg>"#;
                        ("image/svg+xml", svg.into())
                    }
                    path => {
                        let kinds = [(".html", "text/html"), (".js", "text/javascript"), (".json", "application/json")];
                        let kind = kinds.iter().find(|(end, _)| path.ends_with(end)).map_or("text/plain", |(_, kind)| kind);
                        (kind, [&fs::read(folder.join(path)).unwrap_or_default(), more.as_bytes()].concat())
                    }
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body));
            });
        }
    });
    address
}

/// The change is as good as before, so it stays.
#[test]
fn a_storybook_that_stops_does_not_take_the_change_back() {
    for (name, then) in [("stops", Then::Stops), ("halfway", Then::StopsHalfway), ("forgets", Then::Forgets)] {
        let demo = Demo::new(name);
        let address = serve(&demo, then);
        let Some((is_ok, text)) = demo.check(&address, "welcome--default") else {
            return;
        };
        assert!(!is_ok && text.contains("was not checked. The change is still there"), "{name}: {text}");
        assert!(!text.contains("taken back"), "{name}: {text}");
        assert_ne!(demo.code(), [CARD, PAGE], "{name}");
    }
}

#[test]
fn only_the_change_of_the_broken_story_is_taken_back() {
    let demo = Demo::new("other");
    let other = demo.0.join("repo/src/other.css");
    fs::write(&other, "old").unwrap();
    let address = serve(&demo, Then::Writes);
    let Some((is_ok, text)) = demo.check(&address, "welcome--picky") else {
        return;
    };
    assert!(!is_ok && text.contains("so the change was taken back"), "{text}");
    assert_eq!(demo.code(), [CARD, PAGE]);
    assert_eq!(fs::read_to_string(&other).unwrap(), "new");
}

#[test]
fn an_error_that_comes_later_counts_but_not_one_that_goes_away() {
    let demo = Demo::new("later");
    let Some((is_ok, text)) = demo.check(&serve(&demo, Then::BreaksLater), "welcome--default") else {
        return;
    };
    assert!(!is_ok && text.contains("so the change was taken back"), "{text}");
    // It could be a command for the terminal.
    assert!(text.contains("broken on purpose") && !text.contains('\u{1b}'), "{text}");
    assert_eq!(demo.code(), [CARD, PAGE]);

    let (is_ok, text) = demo.check_for("0", &serve(&demo, Then::BreaksOnce), "welcome--default", &[]).unwrap();
    assert!(is_ok && text.contains("has changed and reports no error"), "{text}");
    assert_ne!(demo.code(), [CARD, PAGE]);

    demo.run(&["undo", "--repo", "repo"]);
    let (is_ok, text) = demo.check_for("0", &serve(&demo, Then::BreaksSometimes), "welcome--default", &[]).unwrap();
    assert!(!is_ok && text.contains("only sometimes") && text.contains("The change is still there"), "{text}");
    assert_ne!(demo.code(), [CARD, PAGE]);
}

#[test]
fn json_says_what_was_written_and_seen() {
    let demo = Demo::new("json");
    let read = |text: &str| -> serde_json::Value { serde_json::Deserializer::from_str(text).into_iter().next().unwrap().unwrap() };
    let done = |json: &serde_json::Value| ["written", "taken_back", "story"].map(|name| json[name].to_string());
    let (_, text) = demo.change(&["--json"]);
    assert_eq!(done(&read(&text)), ["null", "false", "null"], "{text}");
    for (story, taken_back, seen) in [("picky", "true", "\"broken\""), ("restless", "false", "\"unsteady\""), ("missing", "false", "null")] {
        let Some((_, text)) = demo.check_for("1", ".", &format!("welcome--{story}"), &["--json"]) else {
            return;
        };
        let json = read(&text);
        assert_eq!(json["written"].is_null(), story == "missing", "{text}");
        assert_eq!(done(&json)[1..], [taken_back, seen], "{text}");
        demo.run(&["undo", "--repo", "repo"]);
    }
    let address = serve(&demo, Then::Stops);
    let (is_ok, text) = demo.check_for("1", &address, "welcome--default", &["--json"]).unwrap();
    assert!(!is_ok && done(&read(&text))[1..] == ["false", "\"not_checked\""], "{text}");
}

/// Its background comes late, but only the first time.
#[test]
fn a_picture_that_loads_late_is_no_change() {
    let demo = Demo::new("cold");
    let address = serve(&demo, Then::Works);
    let Some((is_ok, text)) = demo.check(&address, "welcome--cold") else {
        return;
    };
    assert!(is_ok && text.contains("looks the same as before"), "{text}");

    // One picture alone waits for it, too.
    let address = serve(&demo, Then::Works);
    let pictures = ["first.png", "second.png"].map(|out| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ponte"));
        command.current_dir(&demo.0).args(["live", "picture", "--story", "welcome--cold", "--from", &address, "--out", out]);
        if std::env::var_os("PONTE_CHROME_NO_SANDBOX").is_some() {
            command.arg("--no-sandbox");
        }
        assert!(command.output().unwrap().status.success());
        fs::read(demo.0.join(out)).unwrap()
    });
    assert!(pictures[0] == pictures[1]);
}

#[test]
fn a_picture_never_takes_the_place_of_the_design() {
    let demo = Demo::new("out");
    let before = fs::read(demo.0.join("design.fig")).unwrap();
    for (out, why) in [("design.fig", "design"), ("repo/src/Card.jsx", "not a PNG"), ("no-such-folder/a.png", "no such folder")] {
        let (is_ok, text) = demo.change(&["--write", "--story", "welcome--default", "--out", out]);
        assert!(!is_ok && text.contains(why), "{out}: {text}");
    }
    assert_eq!(fs::read(demo.0.join("design.fig")).unwrap(), before);
    let (is_ok, text) = demo.change(&["--write", "--story", "welcome--default", "--wait", "18446744073709551615"]);
    assert!(!is_ok && text.contains("--wait"), "{text}");
    assert_eq!(demo.code(), [CARD, PAGE]);
}

/// The ends of lines on Windows are no hidden characters.
#[test]
fn a_file_with_windows_line_ends_is_shown_as_it_is() {
    let demo = Demo::new("windows");
    let old = CARD.replace('\n', "\r\n");
    fs::write(demo.0.join("repo/src/Card.jsx"), &old).unwrap();
    let (is_ok, text) = demo.change(&["--write"]);
    assert!(is_ok && text.contains("flex flex-col") && !text.contains('\u{fffd}'), "{text}");
    assert_eq!(demo.code()[0], old.replace("rounded-lg p-4", "rounded-2xl px-8 py-6"));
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

#[test]
fn only_writing_needs_a_place_for_checkpoints() {
    let demo = Demo::new("homeless");
    let old = demo.code();
    let change = |more: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ponte"));
        command.current_dir(&demo.0).args(["code", "change", "design.fig", "--repo", "repo", "--node", "1:3"]).args(more);
        ["PONTE_DATA_DIR", "HOME", "XDG_DATA_HOME", "APPDATA", "LOCALAPPDATA", "USERPROFILE"].iter().for_each(|name| {
            command.env_remove(name);
        });
        let out = command.output().unwrap();
        (out.status.success(), String::from_utf8([out.stdout, out.stderr].concat()).unwrap())
    };
    let (is_ok, text) = change(&[]);
    assert!(is_ok && text.contains("--write writes it."), "{text}");
    assert!(!change(&["--write"]).0);
    assert_eq!(demo.code(), old);
}

/// Over stdio, as an agent uses it: everything on stdout is an answer.
#[test]
fn an_agent_writes_code_only_with_the_flag() {
    let demo = Demo::new("mcp");
    let ask = |more: &[&str], requests: &[serde_json::Value]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ponte"));
        command.current_dir(&demo.0).env("PONTE_DATA_DIR", demo.0.join("data")).args(["mcp", "--fig", "design.fig"]).args(more);
        command.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        let mut server = command.spawn().unwrap();
        let mut stdin = server.stdin.take().unwrap();
        requests.iter().for_each(|r| writeln!(stdin, "{r}").unwrap());
        drop(stdin);
        let out = server.wait_with_output().unwrap();
        let answers = String::from_utf8(out.stdout).unwrap();
        answers.lines().map(|line| serde_json::from_str(line).unwrap()).collect::<Vec<serde_json::Value>>()
    };
    let call = |tool: &str, args: serde_json::Value| {
        let params = serde_json::json!({ "name": tool, "arguments": args });
        serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params })
    };
    let requests = [
        call("ponte_propose_code_change", serde_json::json!({ "node_ids": ["1:3"] })),
        call("ponte_write_code_change", serde_json::json!({ "proposal_id": "code-1" })),
    ];
    let old = demo.code();
    let answers = ask(&["--repo", "repo"], &requests);
    assert!(answers.len() == 2 && answers.iter().all(|a| a["error"]["code"] == -32602), "{answers:?}");
    assert_eq!(demo.code(), old);

    let answers = ask(&["--write-code", "repo"], &requests);
    assert!(answers.len() == 2 && answers.iter().all(|a| a["result"]["isError"] == false), "{answers:?}");
    assert!(demo.code()[1].contains("New sentence"));
    // The user can take it back, too.
    assert!(demo.run(&["undo", "--repo", "repo"]).0);
    assert_eq!(demo.code(), old);
    assert!(ask(&["--write-code", "missing"], &requests).is_empty());
}

/// As it is written in a terminal, in the folder of the design.
#[test]
fn an_agent_is_connected_to_a_document_by_its_name() {
    let demo = Demo::new("by-name");
    let measurer = Box::new(ponte_render::SkiaTextMeasurer);
    let mut doc = ponte_doc::Document::open(&demo.0.join("design.fig"), None, measurer).unwrap().document;
    doc.save(&demo.0.join("mine.ponte")).unwrap();
    for args in [&["--edits", "mine.ponte"][..], &["--edits", "./mine.ponte"], &["--fig", "mine.ponte", "--edits", "mine.ponte"]] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ponte"));
        command.current_dir(&demo.0).env("PONTE_DATA_DIR", demo.0.join("data"));
        let out = command.arg("mcp").args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
}
