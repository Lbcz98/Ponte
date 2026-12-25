//! The coding agents on this machine, and how to connect one to a design. Ponte starts an agent only
//! to ask whether it is signed in. The user connects it, with a command that is shown here.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Color32, RichText};

const GREEN: Color32 = Color32::from_rgb(74, 222, 128);
const AMBER: Color32 = Color32::from_rgb(251, 191, 36);
/// How long an agent has to say whether it is signed in.
const PATIENCE: Duration = Duration::from_secs(10);

/// How an agent learns about the program `ponte`.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Connect {
    /// What comes before the program and its arguments. The agent has one list of designs, and the
    /// new one takes the place of the one before.
    Command(&'static str),
    /// The same for an agent with a list for each folder where it is started, and how to take a
    /// design out of it. It refuses a second one.
    PerFolder { add: &'static str, remove: &'static str },
    /// An entry in this file.
    File(&'static str),
    /// Wherever the agent keeps its MCP servers.
    Anywhere,
}

#[derive(Debug)]
struct Kind {
    name: &'static str,
    /// Its command, if Ponte can look for it.
    program: Option<&'static str>,
    /// Its app on macOS.
    app: Option<&'static str>,
    install: &'static str,
    sign_in: &'static str,
    connect: Connect,
}

const KINDS: [Kind; 5] = [
    Kind {
        name: "Claude Code",
        program: Some("claude"),
        app: None,
        install: "npm install -g @anthropic-ai/claude-code",
        sign_in: "claude auth login",
        connect: Connect::PerFolder { add: "claude mcp add ponte --", remove: "claude mcp remove ponte" },
    },
    Kind {
        name: "Codex (ChatGPT)",
        program: Some("codex"),
        app: None,
        install: "npm install -g @openai/codex",
        sign_in: "codex login",
        connect: Connect::Command("codex mcp add ponte --"),
    },
    Kind {
        name: "Cursor",
        program: Some("cursor-agent"),
        app: Some("Cursor.app"),
        install: "",
        sign_in: "",
        connect: Connect::File("~/.cursor/mcp.json"),
    },
    Kind {
        name: "Gemini CLI",
        program: Some("gemini"),
        app: None,
        install: "npm install -g @google/gemini-cli",
        sign_in: "gemini",
        connect: Connect::Command("gemini mcp add --scope user ponte"),
    },
    Kind { name: "Another agent", program: None, app: None, install: "", sign_in: "", connect: Connect::Anywhere },
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum SignedIn {
    Yes,
    No,
    /// The agent has no command that tells, or did not answer.
    Unknown,
}

/// The agents on this machine, as positions in [`KINDS`].
type Found = Vec<(usize, SignedIn)>;

/// The design that an agent is to work on.
pub enum Target {
    /// No design is open.
    Nothing,
    /// The design has no `.ponte` file yet. An agent that made one would work on its own copy, which
    /// the window does not show.
    Unsaved,
    /// The `.ponte` file that the window shows, from the root: an agent starts in another folder.
    File(PathBuf),
}

/// Shared by the start screen and the open design, so that it is only looked for once.
#[derive(Clone, Default)]
pub struct Agents {
    /// `None` until the search is over.
    found: Arc<Mutex<Option<Found>>>,
    /// Whose instructions are shown.
    shown: Option<usize>,
}

impl Agents {
    /// Looks in the background.
    pub fn search(&self, ctx: &egui::Context) {
        *self.lock() = None;
        let (agents, ctx) = (self.clone(), ctx.clone());
        std::thread::spawn(move || {
            let folders = folders();
            let found = look(&folders, Path::new("/Applications"));
            *agents.lock() = Some(found);
            ctx.request_repaint();
        });
    }

    /// As on a machine without agents.
    #[cfg(test)]
    pub fn find_none(&self) {
        *self.lock() = Some(Vec::new());
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Found>> {
        self.found.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The agents on this machine, and the others to choose from.
    pub fn list(&mut self, ui: &mut egui::Ui) {
        let Some(found) = self.lock().clone() else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Looking for agents on this computer…");
            });
            return;
        };
        for (kind, signed_in) in &found {
            ui.horizontal(|ui| {
                ui.label(RichText::new(KINDS[*kind].name).size(14.0).strong());
                match signed_in {
                    SignedIn::Yes => ui.colored_label(GREEN, "Signed in"),
                    SignedIn::No => ui.colored_label(AMBER, "Not signed in"),
                    SignedIn::Unknown => ui.weak("Installed"),
                };
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Connect…").clicked() {
                        self.shown = Some(*kind);
                    }
                });
            });
        }
        if found.is_empty() {
            ui.label("No agent was found on this computer. Choose one to see how to set it up:");
        }
        ui.horizontal_wrapped(|ui| {
            ui.weak(if found.is_empty() { "Set up:" } else { "Others:" });
            for (i, kind) in KINDS.iter().enumerate().filter(|(i, _)| !found.iter().any(|(k, _)| k == i)) {
                if ui.link(kind.name).clicked() {
                    self.shown = Some(i);
                }
            }
            if ui.link("Look again").clicked() {
                self.search(ui.ctx());
            }
        });
    }

    /// The instructions that were asked for. Returns whether the design is to be saved.
    pub fn window(&mut self, ctx: &egui::Context, target: &Target) -> bool {
        let Some(shown) = self.shown else {
            return false;
        };
        let kind = &KINDS[shown];
        let signed_in = self.lock().iter().flatten().find(|(k, _)| *k == shown).map(|(_, s)| *s);
        let (mut save, mut close) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("connect_agent")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading(format!("Connect {}", kind.name));
            ui.label("The agent works on the design with your own subscription. Commands go into a terminal.");
            ui.add_space(8.0);
            if kind.program == Some("codex") {
                ui.label("Codex is the agent that comes with a ChatGPT subscription: choose “Sign in with ChatGPT”.");
            }
            if signed_in.is_none() && !kind.install.is_empty() {
                step(ui, "Install it:", kind.install);
            }
            if signed_in != Some(SignedIn::Yes) && !kind.sign_in.is_empty() {
                step(ui, "Sign in:", kind.sign_in);
            }
            if signed_in.is_none() && kind.name == "Cursor" {
                ui.label("Install Cursor from cursor.com and sign in there.");
            }
            match target {
                Target::Nothing => {
                    ui.label("Then open or start a design, and come back here from its right side: the last step names its file.");
                }
                Target::Unsaved => {
                    ui.label("Save this design first, so that the agent can open it. Then the last step appears here.");
                    save = ui.button("Save the design").clicked();
                }
                Target::File(file) => {
                    let args = arguments(file);
                    match kind.connect {
                        Connect::Command(start) => {
                            step(ui, "Connect it to this design, in place of the one before:", &command(start, &args));
                        }
                        Connect::PerFolder { add, remove } => {
                            let what = format!("Connect it to this design, in the folder where you will start {}:", kind.name);
                            step(ui, &what, &command(add, &args));
                            ui.label("It knows the design only when it is started there.");
                            ui.add_space(6.0);
                            step(ui, "If it says that ponte already exists, remove the design before, then connect again:", remove);
                        }
                        Connect::File(file) => step(ui, &format!("Connect it to this design, in {file}:"), &entry(&args)),
                        Connect::Anywhere => {
                            ui.label("Any agent that can start a local MCP server works.");
                            step(ui, "Many take an entry like this:", &entry(&args));
                        }
                    }
                    ui.label("Then ask it to change something in the design. What it changes shows here at once.");
                    ui.weak("Agents can change the layers that are there. They cannot add new ones yet.");
                }
            }
            ui.add_space(8.0);
            close = ui.button("Close").clicked();
        });
        if close || modal.should_close() {
            self.shown = None;
        }
        save
    }
}

/// Something to copy, with what it is for.
fn step(ui: &mut egui::Ui, what: &str, text: &str) {
    ui.horizontal(|ui| {
        ui.label(what);
        if ui.small_button("Copy").clicked() {
            ui.ctx().copy_text(text.to_string());
        }
    });
    egui::Frame::new().fill(Color32::from_rgb(20, 20, 22)).inner_margin(8.0).corner_radius(4.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(RichText::new(text).monospace()).wrap());
    });
    ui.add_space(6.0);
}

/// The program `ponte`, which the app comes with, and what makes it serve a design.
fn arguments(file: &Path) -> Vec<String> {
    let beside = std::env::current_exe().ok().map(|app| app.with_file_name("ponte")).filter(|p| p.is_file());
    let program = beside.map_or("ponte".into(), |p| p.display().to_string());
    vec![program, "mcp".into(), "--edits".into(), file.display().to_string()]
}

fn command(start: &str, args: &[String]) -> String {
    let args: Vec<String> = args.iter().map(|arg| quoted(arg)).collect();
    format!("{start} {}", args.join(" "))
}

/// For a shell, which must not take a part of a file name for something else.
fn quoted(arg: &str) -> String {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "/._-+=:,".contains(c);
    match !arg.is_empty() && arg.chars().all(is_plain) {
        true => arg.to_string(),
        false => format!("'{}'", arg.replace('\'', r"'\''")),
    }
}

fn entry(args: &[String]) -> String {
    let server = serde_json::json!({ "mcpServers": { "ponte": { "command": args[0], "args": args[1..] } } });
    serde_json::to_string_pretty(&server).unwrap_or_default()
}

/// Where commands are. An app that is started from the Finder does not get the `PATH` of the
/// terminal, so the usual places are added.
fn folders() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = std::env::var_os("PATH").iter().flat_map(std::env::split_paths).collect();
    if let Some(home) = std::env::home_dir() {
        let own = [".local/bin", ".claude/local", ".npm-global/bin", ".bun/bin", ".volta/bin", ".cargo/bin", "Library/pnpm"];
        folders.extend(own.map(|folder| home.join(folder)));
        // One folder for each version of Node.
        let versions = std::fs::read_dir(home.join(".nvm/versions/node")).into_iter().flatten().flatten();
        let mut versions: Vec<PathBuf> = versions.map(|version| version.path().join("bin")).collect();
        versions.sort();
        folders.extend(versions.into_iter().rev());
    }
    folders.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    folders.retain(|folder| folder.is_absolute());
    folders
}

fn look(folders: &[PathBuf], apps: &Path) -> Found {
    // At the same time, because each may take a while to answer.
    std::thread::scope(|scope| {
        let ask = |kind: &'static Kind| {
            let program = kind.program.and_then(|name| find(name, folders));
            match program {
                Some(program) => Some(ask(kind, &program, folders)),
                None => kind.app.filter(|app| apps.join(app).is_dir()).map(|_| SignedIn::Unknown),
            }
        };
        let asked: Vec<_> = KINDS.iter().map(|kind| scope.spawn(move || ask(kind))).collect();
        let answers = asked.into_iter().map(|thread| thread.join().unwrap_or_default());
        answers.enumerate().filter_map(|(i, answer)| Some((i, answer?))).collect()
    })
}

fn find(program: &str, folders: &[PathBuf]) -> Option<PathBuf> {
    folders.iter().map(|folder| folder.join(program)).find(|path| is_program(path))
}

#[cfg(unix)]
fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(path: &Path) -> bool {
    path.is_file()
}

/// Whether an agent is signed in, by its own account.
fn ask(kind: &Kind, program: &Path, folders: &[PathBuf]) -> SignedIn {
    let args: &[&str] = match kind.program {
        Some("claude") => &["auth", "status"],
        Some("codex") => &["login", "status"],
        _ => return SignedIn::Unknown,
    };
    let Some((is_ok, text)) = run(program, args, folders) else {
        return SignedIn::Unknown;
    };
    if kind.program == Some("claude") {
        let status: Option<serde_json::Value> = serde_json::from_str(&text).ok();
        return match status.and_then(|s| s["loggedIn"].as_bool()) {
            Some(true) => SignedIn::Yes,
            Some(false) => SignedIn::No,
            None => SignedIn::Unknown,
        };
    }
    match is_ok {
        true => SignedIn::Yes,
        false if text.contains("Not logged in") => SignedIn::No,
        false => SignedIn::Unknown,
    }
}

/// Whether the program succeeded and what it wrote, or `None` if it did not end in time.
fn run(program: &Path, args: &[&str], folders: &[PathBuf]) -> Option<(bool, String)> {
    let mut command = Command::new(program);
    // Many are scripts, which look for Node themselves.
    if let Ok(path) = std::env::join_paths(folders) {
        command.env("PATH", path);
    }
    if let Some(home) = std::env::home_dir() {
        command.current_dir(home);
    }
    let command = command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().ok()?;
    let start = Instant::now();
    while child.try_wait().ok()?.is_none() {
        if start.elapsed() > PATIENCE {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let output = child.wait_with_output().ok()?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if text.trim().is_empty() || !output.status.success() {
        text.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    Some((output.status.success(), text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Hand;

    #[cfg(unix)]
    #[test]
    fn agents_are_found_and_asked_whether_they_are_signed_in() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ponte-agents-{}", std::process::id()));
        let (bin, apps) = (dir.join("bin"), dir.join("apps"));
        std::fs::create_dir_all(&bin).unwrap();
        let folders = [bin.clone(), PathBuf::from("/bin"), PathBuf::from("/usr/bin")];
        let write = |name: &str, script: &str, mode| {
            std::fs::write(bin.join(name), format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
        };
        assert_eq!(look(&folders, &apps), []);
        write("claude", r#"[ "$1 $2" = "auth status" ] && echo '{"loggedIn": false}'; exit 1"#, 0o755);
        write("codex", r#"[ "$1 $2" = "login status" ] && echo "Logged in using ChatGPT" >&2"#, 0o755);
        write("gemini", "", 0o644);
        std::fs::create_dir_all(apps.join("Cursor.app")).unwrap();
        assert_eq!(look(&folders, &apps), [(0, SignedIn::No), (1, SignedIn::Yes), (2, SignedIn::Unknown)]);
        write("claude", r#"echo '{"loggedIn": true}'"#, 0o755);
        write("codex", "echo 'Not logged in' >&2; exit 1", 0o755);
        assert_eq!(look(&folders, &apps)[..2], [(0, SignedIn::Yes), (1, SignedIn::No)]);
        write("claude", "echo unknown command >&2; exit 1", 0o755);
        write("codex", "echo unknown command >&2; exit 1", 0o755);
        assert_eq!(look(&folders, &apps)[..2], [(0, SignedIn::Unknown), (1, SignedIn::Unknown)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn file_names_are_safe_in_a_command() {
        let args = arguments(Path::new("/a b/it's $(x).ponte"));
        let line = command("claude mcp add ponte --", &args);
        assert!(line.starts_with("claude mcp add ponte -- "), "{line}");
        assert!(line.ends_with(r"mcp --edits '/a b/it'\''s $(x).ponte'"), "{line}");
        let entry: serde_json::Value = serde_json::from_str(&entry(&args)).unwrap();
        assert_eq!(entry["mcpServers"]["ponte"]["args"][2], "/a b/it's $(x).ponte");
    }

    #[test]
    fn the_instructions_name_what_is_missing() {
        let mut agents = Agents::default();
        *agents.lock() = Some(vec![(0, SignedIn::Yes), (1, SignedIn::No)]);
        let mut hand = Hand::new(900.0, 700.0);
        let file = Target::File("/x/mine.ponte".into());
        let show = |hand: &mut Hand, agents: &mut Agents, target: &Target, events| {
            hand.frame(events, |ui| {
                agents.list(ui);
                agents.window(&ui.ctx().clone(), target);
            });
        };
        show(&mut hand, &mut agents, &file, vec![]);
        assert!(hand.has("Signed in") && hand.has("Not signed in") && hand.has("Gemini CLI"), "{:?}", hand.texts);
        agents.shown = Some(1);
        (0..2).for_each(|_| show(&mut hand, &mut agents, &file, vec![]));
        assert!(hand.has("codex login") && hand.has("codex mcp add ponte -- ") && !hand.has("npm install"), "{:?}", hand.texts);
        // It has one list for all folders, which takes a second design.
        assert!(hand.has("in place of the one before"), "{:?}", hand.texts);
        assert!(!hand.has("remove ponte") && !hand.has("in the folder"), "{:?}", hand.texts);
        agents.shown = Some(0);
        (0..2).for_each(|_| show(&mut hand, &mut agents, &file, vec![]));
        assert!(hand.has("claude mcp add ponte -- ") && hand.has("claude mcp remove ponte"), "{:?}", hand.texts);
        assert!(hand.has("in the folder where you will start Claude Code"), "{:?}", hand.texts);
        agents.shown = Some(3);
        (0..2).for_each(|_| show(&mut hand, &mut agents, &Target::Unsaved, vec![]));
        assert!(hand.has("npm install -g @google/gemini-cli") && hand.has("Save this design first"), "{:?}", hand.texts);
        assert!(!hand.has("mcp add"));
    }
}
