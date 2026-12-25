//! The window that takes values of the design to source code: it shows what would change, and writes
//! it when the user says so. The code is read and written in the background.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::thread::JoinHandle;

use egui::{Color32, RichText};
use ponte_code::source::{NewFile, Plan};
use ponte_core::{DesignNode, Guid, Result};
use ponte_doc::Document;
use ponte_fig::FigDocument;
use ponte_sync::{count, is_same, left_out, named, told, written_earlier, Design, DesignId, Edited, Folder, Planned, Scope, CHECK_IT, WRITABLE};

/// How long the design has to stay the same before it is compared with the code.
const WAIT: f64 = 0.4;
/// How long another diff than the one that was accepted is on the screen before it can be written. A
/// double click would write it at once.
const READ: f64 = 1.0;

const RED: Color32 = Color32::from_rgb(248, 113, 113);
const GREEN: Color32 = Color32::from_rgb(74, 222, 128);
const AMBER: Color32 = Color32::from_rgb(251, 191, 36);
const BLUE: Color32 = Color32::from_rgb(125, 211, 252);

/// What stays the same when another design is opened.
#[derive(Clone, Default)]
pub struct SendSettings {
    /// The user named it. Nothing is written anywhere else.
    pub folder: Option<PathBuf>,
    /// What this window wrote and did not take back: the folder and the checkpoint.
    pub written: Vec<(PathBuf, String)>,
    /// The user's folder for app data by default.
    pub store: Option<PathBuf>,
}

/// The app, as far as this window has to know.
pub struct Shown<'a> {
    pub doc: &'a Document,
    pub selected: &'a [Guid],
    /// Changes with every edit.
    pub edits: (u64, u64),
    /// The links between components of the design and of the code.
    pub links: Option<&'a Path>,
}

#[derive(Clone, Copy, PartialEq)]
enum What {
    Edits,
    Layer { guid: Guid, only: bool },
}

/// What a comparison was made for.
#[derive(Clone, PartialEq)]
struct Asked {
    folder: PathBuf,
    links: Option<PathBuf>,
    what: What,
    edits: (u64, u64),
}

struct Review {
    asked: Asked,
    plan: Plan,
    /// How many values were edited, also those that only the code still has as they were written.
    edits: Option<usize>,
    lines: Vec<(Color32, String)>,
}

enum Done {
    Looked(Plan, Option<usize>),
    Written(String, usize),
    /// Nothing was written, because it would not be what was shown.
    Outdated(Plan, Option<usize>),
    TakenBack(bool),
}

struct Job {
    asked: Option<Asked>,
    done: Receiver<Result<Done>>,
    is_write: bool,
    /// The window waits for it before it closes, so that no write stops halfway.
    writes: Option<JoinHandle<()>>,
}

#[derive(Default)]
pub struct SendToCode {
    pub is_open: bool,
    settings: SendSettings,
    is_layer: bool,
    only: bool,
    /// What is wanted now, and since when.
    wanted: Option<(Asked, f64)>,
    /// What was last compared, also if that failed.
    looked: Option<Asked>,
    review: Option<Review>,
    job: Option<Job>,
    /// When the diff can be written. Infinite: one second after it is shown.
    ready_at: f64,
    /// How the last write went.
    message: Option<(Color32, String)>,
    /// Why the last comparison failed.
    problem: Option<String>,
}

/// The layers of a design for another thread.
struct Layers {
    id: DesignId,
    nodes: Vec<DesignNode>,
    at: HashMap<Guid, usize>,
    pages: Vec<Guid>,
    /// The edited ones as they were.
    before: Vec<DesignNode>,
    created: HashSet<Guid>,
}

impl Layers {
    fn of(doc: &Document) -> Self {
        let pages = doc.visible_pages().iter().map(|page| page.guid).collect();
        let before = doc.edited_layers().into_iter().map(|(before, _)| before.clone()).collect();
        let fig: &FigDocument = doc;
        let id = DesignId::new(fig.origin_file_key.as_deref(), &fig.path);
        Self { id, nodes: doc.nodes.clone(), at: doc.guid_to_idx.clone(), pages, before, created: doc.created_layers().clone() }
    }

    /// Also returns how many values were edited, if it is about those.
    fn plan(&self, folder: &Folder, what: What) -> Result<(Planned, Option<usize>)> {
        let get = |guid: &Guid| self.at.get(guid).map(|at| &self.nodes[*at]);
        let edited: Vec<_> = self.before.iter().filter_map(|before| Some((before, get(&before.guid)?))).collect();
        let design = Design { id: &self.id, pages: &self.pages, get: &get, edited: &edited, created: &self.created };
        let (scope, edits) = match what {
            What::Layer { guid, only } => (Scope::Layers { nodes: vec![guid], only, values: WRITABLE.to_vec() }, None),
            What::Edits => {
                let values = folder.edited(design)?;
                let count = values.len();
                if values.is_empty() {
                    return Ok((Planned::default(), Some(count)));
                }
                (Scope::Values(values), Some(count))
            }
        };
        Ok((folder.plan(design, &scope)?, edits))
    }
}

impl SendToCode {
    pub fn new(settings: SendSettings) -> Self {
        Self { settings, ..Self::default() }
    }

    /// What another design in this window is to keep.
    pub fn settings(&mut self) -> SendSettings {
        if let Some(thread) = self.job.as_mut().and_then(|job| job.writes.take()) {
            let _ = thread.join();
            self.finish_job();
        }
        self.settings.clone()
    }

    pub fn window(&mut self, ctx: &egui::Context, shown: &Shown<'_>) {
        self.finish_job();
        if !self.is_open {
            return;
        }
        let mut is_open = true;
        egui::Window::new("Send to code")
            .open(&mut is_open)
            // Beside the layers and below the bars.
            .default_pos([260.0, 90.0])
            .default_size([760.0, 560.0])
            .show(ctx, |ui| self.contents(ui, shown));
        self.is_open = is_open;
    }

    fn contents(&mut self, ui: &mut egui::Ui, shown: &Shown<'_>) {
        ui.horizontal(|ui| {
            let choose = ui.add_enabled(self.job.is_none(), egui::Button::new("Choose folder…"));
            if choose.clicked()
                && let Some(folder) = rfd::FileDialog::new().set_title("Choose the folder with the source code").pick_folder()
            {
                self.settings.folder = Some(folder);
            }
            match &self.settings.folder {
                Some(folder) => ui.add(egui::Label::new(folder.display().to_string()).truncate()),
                None => ui.label("No folder yet. Ponte writes only in the one that you choose, and only when you say so."),
            };
        });
        let edited = Edited::of(shown.doc.edited_layers());
        let layer = match shown.selected {
            [guid] => shown.doc.get_node(guid),
            _ => None,
        };
        ui.horizontal(|ui| {
            let is_this = |r: &&Review| r.asked.edits == shown.edits && Some(&r.asked.folder) == self.settings.folder.as_ref();
            let edits = self.review.as_ref().filter(is_this).and_then(|r| r.edits).unwrap_or(edited.values.len());
            let edits = format!("My edits ({})", count(edits, "value"));
            ui.radio_value(&mut self.is_layer, false, edits);
            let name = layer.map_or("Selected layer".into(), |n| format!("Selected layer: {}", n.name));
            ui.radio_value(&mut self.is_layer, true, name);
            ui.add_enabled(self.is_layer, egui::Checkbox::new(&mut self.only, "without the layers in it"));
        });
        ui.separator();

        let what = match (self.is_layer, layer) {
            // Also without an edit: a value that was written can be set back.
            (false, _) => Ok(What::Edits),
            (true, Some(layer)) if shown.doc.is_created(&layer.guid) => {
                Err("This layer is new, so the code has no place for it.")
            }
            (true, Some(layer)) => Ok(What::Layer { guid: layer.guid, only: self.only }),
            (true, None) if shown.selected.len() > 1 => Err("Select only one layer in the design."),
            (true, None) => Err("Select a layer in the design."),
        };
        let scope = match what {
            Ok(What::Layer { guid, only }) => Some(Scope::Layers { nodes: vec![guid], only, values: Vec::new() }),
            _ => None,
        };
        let new = left_out(&|guid| shown.doc.get_node(guid), shown.doc.created_layers(), scope.as_ref()).filter(|_| what.is_ok());
        let folder = self.settings.folder.clone();
        let asked = folder.zip(what.ok()).map(|(folder, what)| {
            Asked { folder, links: shown.links.map(Path::to_path_buf), what, edits: shown.edits }
        });
        self.look(ui.ctx(), shown.doc, asked.as_ref());

        let mut again = false;
        ui.horizontal(|ui| {
            let review = self.review.as_ref().filter(|r| Some(&r.asked) == asked.as_ref());
            let (values, files) = review.map_or((0, 0), |r| (r.plan.changes.len(), r.plan.files.len()));
            let write = format!("Write {} to {}", count(values, "value"), count(files, "file"));
            let is_idle = self.job.is_none();
            let now = ui.input(|i| i.time);
            if self.ready_at.is_infinite() {
                self.ready_at = now + READ;
            }
            let is_ready = now >= self.ready_at;
            if !is_ready {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(self.ready_at - now));
            }
            if ui.add_enabled(is_idle && is_ready && files > 0, egui::Button::new(write)).clicked() {
                self.write(ui.ctx(), shown.doc);
            }
            let undo = ui.add_enabled(is_idle && !self.settings.written.is_empty(), egui::Button::new("Take back"));
            if undo.on_hover_text("Takes back the latest write of this window").clicked() {
                self.take_back(ui.ctx());
            }
            again = ui.add_enabled(is_idle && asked.is_some(), egui::Button::new("Compare again")).clicked();
            if !is_idle {
                ui.spinner();
            }
        });
        if again {
            (self.looked, self.message) = (None, None);
        }
        if let Some((color, message)) = &self.message {
            ui.colored_label(*color, message);
        }
        if let Some(problem) = &self.problem {
            ui.colored_label(RED, problem);
        }
        if let Err(why) = what {
            ui.label(why);
        }
        if edited.not_sent > 0 && !self.is_layer {
            let layers = count(edited.not_sent, "edited layer");
            ui.small(format!("{layers} changed in {}, which is not sent to code.", ponte_sync::NOT_SENT));
        }
        if let Some(told) = new {
            ui.small(told);
        }
        let all = self.review.as_ref().filter(|r| r.asked.edits == shown.edits && !self.is_layer).and_then(|r| r.edits);
        if let Some(told) = all.and_then(|all| written_earlier(all, edited.values.len())) {
            ui.small(told);
        }
        // What was compared before is only shown until there is something newer.
        let review = self.review.as_ref().filter(|_| asked.is_some());
        let is_unedited = review.map_or(edited.values.is_empty(), |r| r.edits == Some(0));
        if !self.is_layer && is_unedited {
            ui.label("No value that code could have was edited yet.");
            return;
        }
        let Some(review) = review else {
            return;
        };
        let [changes, same, refused] = [&review.plan.changes.len(), &review.plan.same.len(), &review.plan.refused.len()];
        ui.label(format!("{changes} to change, {same} the same already, {refused} not possible"));
        if !review.plan.files.is_empty() {
            ui.small(CHECK_IT);
        }
        let height = ui.text_style_height(&egui::TextStyle::Monospace);
        egui::ScrollArea::both().auto_shrink([false, false]).show_rows(ui, height, review.lines.len(), |ui, rows| {
            for (color, line) in &review.lines[rows] {
                let text = RichText::new(line).monospace().color(*color);
                ui.add(egui::Label::new(text).extend());
            }
        });
    }

    /// Compares the design with the code once `asked` has stayed the same for a moment.
    fn look(&mut self, ctx: &egui::Context, doc: &Document, asked: Option<&Asked>) {
        let now = ctx.input(|i| i.time);
        let Some(asked) = asked else {
            self.wanted = None;
            return;
        };
        let since = match &self.wanted {
            Some((wanted, since)) if wanted == asked => *since,
            _ => {
                self.wanted = Some((asked.clone(), now));
                now
            }
        };
        if self.job.is_some() || self.looked.as_ref() == Some(asked) {
            return;
        }
        if now - since < WAIT {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(WAIT));
            return;
        }
        let (layers, what) = (Layers::of(doc), asked.what);
        self.looked = Some(asked.clone());
        self.start(ctx, Some(asked.clone()), false, move |folder| {
            let (planned, edits) = layers.plan(folder, what)?;
            Ok(Done::Looked(planned.plan, edits))
        });
    }

    /// Writes what is shown, or nothing if that is not what would change any more.
    fn write(&mut self, ctx: &egui::Context, doc: &Document) {
        let Some(review) = &self.review else {
            return;
        };
        let asked = review.asked.clone();
        let (layers, what, seen) = (Layers::of(doc), asked.what, review.plan.files.clone());
        let first = match what {
            What::Layer { guid, .. } => Some(guid),
            What::Edits => review.plan.changes.first().map(|change| change.guid),
        };
        let name = first.and_then(|guid| doc.get_node(&guid)).map_or(String::new(), |n| n.name.clone());
        self.start(ctx, Some(asked), true, move |folder| {
            let (planned, edits) = layers.plan(folder, what)?;
            if !is_same(&planned.plan.files, &seen) {
                return Ok(Done::Outdated(planned.plan, edits));
            }
            Ok(Done::Written(folder.write(&planned, &name)?.id, seen.len()))
        });
    }

    fn take_back(&mut self, ctx: &egui::Context) {
        if let Some((folder, id)) = self.settings.written.last().cloned() {
            let asked = Asked { folder, links: None, what: What::Edits, edits: (0, 0) };
            self.start(ctx, Some(asked), true, move |folder| Ok(Done::TakenBack(folder.undo_write(&id)?.is_some())));
        }
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        asked: Option<Asked>,
        is_write: bool,
        work: impl FnOnce(&Folder) -> Result<Done> + Send + 'static,
    ) {
        let Some((root, links)) = asked.as_ref().map(|a| (a.folder.clone(), a.links.clone())) else {
            return;
        };
        let (send, done) = channel();
        let (ctx, store) = (ctx.clone(), self.settings.store.clone());
        let thread = std::thread::spawn(move || {
            let result = Folder::open(&root, links.as_deref(), store.as_deref()).and_then(|folder| work(&folder));
            let _ = send.send(result);
            ctx.request_repaint();
        });
        if is_write {
            self.message = None;
        }
        self.job = Some(Job { asked, done, is_write, writes: is_write.then_some(thread) });
    }

    fn finish_job(&mut self) {
        let Some(job) = &self.job else {
            return;
        };
        let result = match job.done.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => None,
            Ok(result) => Some(result),
        };
        let is_write = job.is_write;
        let asked = self.job.take().and_then(|mut job| job.asked.take());
        let mut review = |plan: Plan, edits| {
            self.review = asked.clone().map(|asked| Review { asked, lines: lines(&plan), plan, edits });
        };
        match result {
            Some(Ok(Done::Looked(plan, edits))) => {
                review(plan, edits);
                self.problem = None;
            }
            Some(Ok(Done::Outdated(plan, edits))) => {
                review(plan, edits);
                let why = "Nothing was written: the code changed since it was compared. This is what would change now.";
                (self.message, self.ready_at) = (Some((AMBER, why.into())), f64::INFINITY);
            }
            Some(Ok(Done::Written(id, files))) => {
                if let Some(asked) = asked {
                    self.settings.written.push((asked.folder, id));
                }
                self.message = Some((GREEN, format!("Written to {}.", count(files, "file"))));
                self.looked = None;
            }
            Some(Ok(Done::TakenBack(is_done))) => {
                self.settings.written.pop();
                let what = if is_done { "The files are as they were before." } else { "That was taken back before." };
                self.message = Some((GREEN, what.into()));
                self.looked = None;
            }
            failed => {
                let why = failed.and_then(Result::err).map_or("This could not be worked out.".into(), |e| e.to_string());
                self.review = None;
                if is_write {
                    // What is there now is compared again.
                    (self.message, self.looked) = (Some((RED, why)), None);
                } else {
                    self.problem = Some(why);
                }
            }
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(thread) = self.writes.take() {
            let _ = thread.join();
        }
    }
}

/// What the window shows of a plan: what to look out for, then the diff, then what is not possible.
fn lines(plan: &Plan) -> Vec<(Color32, String)> {
    let mut lines = Vec::new();
    for change in told(plan) {
        lines.push((Color32::WHITE, change.what));
        lines.push((Color32::GRAY, format!("    for {}", change.layers)));
        lines.extend(change.warnings.into_iter().map(|warning| (AMBER, format!("    {warning}"))));
    }
    if !plan.no_longer_same.is_empty() {
        lines.push((AMBER, "Like the design now, but not after this:".into()));
        lines.extend(plan.no_longer_same.iter().map(|n| (AMBER, format!("    {}", named(n)))));
    }
    for diff in plan.files.iter().map(NewFile::diff) {
        lines.push((Color32::GRAY, String::new()));
        lines.extend(diff.lines().map(|line| {
            let color = match line.chars().next() {
                _ if line.starts_with("+++") || line.starts_with("---") => Color32::WHITE,
                Some('+') => GREEN,
                Some('-') => RED,
                Some('@') => BLUE,
                _ => Color32::GRAY,
            };
            (color, line.to_string())
        }));
    }
    if !plan.refused.is_empty() {
        lines.push((Color32::GRAY, String::new()));
        lines.push((Color32::WHITE, "Not changed:".into()));
        lines.extend(plan.refused.iter().map(|r| (Color32::GRAY, format!("    {}: {}", named(&r.what), r.why))));
    }
    lines
}

#[cfg(test)]
mod tests {
    use std::fs;

    use ponte_core::{CornerRadii, Edit};
    use ponte_fig::FigDocument;
    use ponte_render::SkiaTextMeasurer;

    use super::*;
    use crate::common::{self, design::{write_fig, Node}};
    use crate::testing::Hand;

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

    /// The window over a design, with the code for it in a folder.
    struct Demo {
        dir: PathBuf,
        doc: Document,
        edits: u64,
        selected: Vec<Guid>,
        send: SendToCode,
        hand: Hand,
    }

    impl Demo {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("ponte-send-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("repo/src")).unwrap();
            fs::write(dir.join("repo/package.json"), r#"{"name":"demo","devDependencies":{"tailwindcss":"2.2.16"}}"#).unwrap();
            fs::write(dir.join("repo/src/Card.jsx"), CARD).unwrap();
            fs::write(dir.join("repo/src/Welcome.jsx"), PAGE).unwrap();
            let text = |id, words: &str| Node::new(id, Some(3), "TEXT").pair("size", 150.0, 20.0).text(words);
            let card = Node::new(3, Some(2), "FRAME").pair("size", 300.0, 120.0).name("stackMode", "VERTICAL").grey(0.0);
            let card = card.raw("name", |o| common::cstr("Welcome card", o)).float("cornerRadius", 8.0);
            let nodes = vec![
                Node::new(1, None, "DOCUMENT"),
                Node::new(2, Some(1), "CANVAS"),
                card.padding(16.0, 16.0, 16.0, 16.0),
                text(4, "Welcome to the demo"),
                text(5, "Old words here"),
            ];
            write_fig(&dir.join("design.fig"), nodes);
            let doc = Document::new(FigDocument::open(dir.join("design.fig")).unwrap(), Box::new(SkiaTextMeasurer));
            let settings =
                SendSettings { folder: Some(dir.join("repo")), written: Vec::new(), store: Some(dir.join("store")) };
            let mut send = SendToCode::new(settings);
            send.is_open = true;
            Self { dir, doc, edits: 0, selected: Vec::new(), send, hand: Hand::new(1200.0, 900.0) }
        }

        fn edit(&mut self, edit: &Edit) {
            assert!(self.doc.edit(edit).unwrap());
            self.edits += 1;
        }

        fn radius(&mut self, radius: f32) {
            self.edit(&Edit::CornerRadius { guid: Guid::new(1, 3), radii: CornerRadii::uniform(radius) });
        }

        fn show(&mut self, events: Vec<egui::Event>) {
            let shown =
                Shown { doc: &self.doc, selected: &self.selected, edits: (self.edits, 0), links: None };
            let send = &mut self.send;
            self.hand.frame(events, |ui| send.window(ui.ctx(), &shown));
        }

        /// Until nothing is left to compare or write.
        fn settle(&mut self) {
            for _ in 0..1000 {
                self.show(vec![]);
                let is_asked = self.send.wanted.as_ref().map(|(asked, _)| asked) != self.send.looked.as_ref();
                if self.send.job.is_none() && (self.send.wanted.is_none() || !is_asked) {
                    self.show(vec![]);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("still busy: {:?}", self.hand.texts);
        }

        fn click(&mut self, text: &str) {
            for events in self.hand.click(text) {
                self.show(events);
            }
            self.settle();
        }

        fn code(&self) -> [String; 2] {
            ["Card", "Welcome"].map(|name| fs::read_to_string(self.dir.join(format!("repo/src/{name}.jsx"))).unwrap())
        }
    }

    impl Drop for Demo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn new_layers_are_left_out_and_never_taken_for_those_they_look_like() {
        let mut demo = Demo::new("new");
        let before = demo.code();
        let [card, title, old] = [3, 4, 5].map(|n| Guid::new(1, n));
        // The copy of a card is not in the code, although it looks like the one that is.
        let copy = demo.doc.duplicate(&[card]).unwrap()[0];
        let words = demo.doc.get_node(&copy).unwrap().children[1];
        demo.edit(&Edit::Text { guid: words, text: "New sentence".into() });
        demo.settle();
        assert!(demo.hand.has("My edits (0 values)"), "{:?}", demo.hand.texts);
        assert!(demo.hand.has("3 new layers are not sent"), "{:?}", demo.hand.texts);
        demo.selected = vec![copy];
        demo.settle();
        demo.click("Selected layer: ");
        assert!(demo.hand.has("This layer is new") && !demo.hand.has("New sentence"), "{:?}", demo.hand.texts);
        assert!(demo.send.review.as_ref().is_none_or(|r| r.plan.files.is_empty()));

        // What was there before keeps its place, also in a new group and next to a new layer.
        demo.edit(&Edit::Delete { guid: copy });
        demo.doc.duplicate(&[title]).unwrap();
        demo.doc.group(&[title, old], None).unwrap();
        demo.edit(&Edit::Text { guid: old, text: "New sentence".into() });
        demo.selected = vec![card];
        demo.settle();
        assert!(demo.hand.has("2 new layers are not sent"), "{:?}", demo.hand.texts);
        for button in ["Selected layer: ", "My edits"] {
            demo.click(button);
            let files = &demo.send.review.as_ref().unwrap().plan.files;
            assert_eq!(files.len(), 1, "{button}: {:?}", demo.hand.texts);
            assert_eq!(files[0].after, before[1].replace("Old words here", "New sentence"), "{button}");
        }
        // Also if the whole frame is in a new group now.
        let group = demo.doc.group(&[card], None).unwrap();
        demo.edit(&Edit::Text { guid: old, text: "Newer sentence".into() });
        demo.settle();
        for button in ["Selected layer: ", "My edits"] {
            demo.click(button);
            let files = &demo.send.review.as_ref().unwrap().plan.files;
            assert_eq!(files.len(), 1, "{button}: {:?}", demo.hand.texts);
            assert_eq!(files[0].after, before[1].replace("Old words here", "Newer sentence"), "{button}");
        }
        // And if a text was taken out of the frame, into that group.
        demo.edit(&Edit::Reparent { guid: old, parent: group, index: None });
        demo.edit(&Edit::Text { guid: old, text: "Moved sentence".into() });
        demo.click("My edits");
        let files = &demo.send.review.as_ref().unwrap().plan.files;
        assert_eq!(files.len(), 1, "{:?}", demo.hand.texts);
        assert_eq!(files[0].after, before[1].replace("Old words here", "Moved sentence"));
    }

    #[test]
    fn edits_are_shown_then_written_then_taken_back() {
        let mut demo = Demo::new("edits");
        let old = [CARD.to_string(), PAGE.to_string()];
        demo.settle();
        assert!(demo.hand.has("was edited yet") && demo.hand.has("My edits (0 values)") && !demo.hand.has("to change"));

        demo.radius(16.0);
        demo.edit(&Edit::Text { guid: Guid::new(1, 5), text: "New sentence".into() });
        demo.edit(&Edit::Opacity { guid: Guid::new(1, 4), opacity: 0.5 });
        demo.settle();
        for text in ["My edits (3 values)", "2 to change, 0 the same already, 1 not"] {
            assert!(demo.hand.has(text), "{text} is not in {:?}", demo.hand.texts);
        }
        let lines: Vec<&str> = demo.send.review.as_ref().unwrap().lines.iter().map(|(_, line)| line.as_str()).collect();
        assert!(lines.contains(&"+    <p>New sentence</p>") && lines.contains(&"Not changed:"), "{lines:?}");
        assert!(lines.last().unwrap().contains("(Opacity): "), "{lines:?}");
        assert_eq!(demo.code(), old, "looking writes nothing");

        demo.click("Write 2 values to 2 files");
        let new = [CARD.replace("rounded-lg", "rounded-2xl"), PAGE.replace("Old words here", "New sentence")];
        assert_eq!(demo.code(), new);
        assert!(demo.hand.has("Written to 2 files.") && demo.hand.has("0 to change, 2 the same already"));
        demo.click("Write 0 values");
        assert_eq!(demo.code(), new);

        demo.click("Take back");
        assert_eq!(demo.code(), old);
        assert!(demo.hand.has("as they were before") && demo.hand.has("2 to change"));
        assert!(demo.send.settings().written.is_empty());
    }

    #[test]
    fn nothing_is_written_that_was_not_shown() {
        let mut demo = Demo::new("stale");
        demo.radius(12.0);
        demo.settle();
        assert!(demo.hand.has("Write 1 value to 1 file"));
        // An edit that was not compared yet cannot be written.
        demo.radius(16.0);
        demo.show(vec![]);
        assert!(demo.hand.has("Write 0 values to 0 files"));
        demo.settle();
        let theirs = CARD.replace("p-4", "p-4 shadow");
        fs::write(demo.dir.join("repo/src/Card.jsx"), &theirs).unwrap();
        demo.click("Write 1 value to 1 file");
        assert_eq!(demo.code()[0], theirs);
        assert!(demo.hand.has("Nothing was written") && demo.hand.has("shadow"), "{:?}", demo.hand.texts);
        // A double click does not write what was on the screen only for a moment.
        demo.click("Write 1 value to 1 file");
        assert_eq!(demo.code()[0], theirs);
        // Now it was shown.
        (0..10).for_each(|_| demo.show(vec![]));
        demo.click("Write 1 value to 1 file");
        assert_eq!(demo.code()[0], theirs.replace("rounded-lg", "rounded-2xl"));

        // Work since then is not lost.
        let newer = format!("{}// More\n", demo.code()[0]);
        fs::write(demo.dir.join("repo/src/Card.jsx"), &newer).unwrap();
        demo.settle();
        demo.click("Take back");
        assert_eq!(demo.code()[0], newer);
        assert!(demo.hand.has("changed since"), "{:?}", demo.hand.texts);
        assert_eq!(demo.send.settings().written.len(), 1);
    }

    #[test]
    fn an_edited_text_is_found_by_the_one_before() {
        let mut demo = Demo::new("texts");
        let other = "export const Login = () => <main><h1>Sign in</h1><p>Your name</p></main>;\n";
        fs::write(demo.dir.join("repo/src/Login.jsx"), other).unwrap();
        demo.edit(&Edit::Text { guid: Guid::new(1, 4), text: "Sign in".into() });
        demo.edit(&Edit::Text { guid: Guid::new(1, 5), text: "Your name".into() });
        demo.settle();
        assert!(demo.hand.has("2 to change") && demo.hand.has("Login already has the new text"), "{:?}", demo.hand.texts);
        demo.click("Write 2 values to 1 file");
        let new = PAGE.replace("Welcome to the demo", "Sign in").replace("Old words here", "Your name");
        assert_eq!(demo.code()[1], new);
        assert_eq!(fs::read_to_string(demo.dir.join("repo/src/Login.jsx")).unwrap(), other);
    }

    /// Another component with the same words. The design is like it once its padding is 24.
    #[test]
    fn what_was_written_is_known_afterwards() {
        let mut demo = Demo::new("again");
        let one = |name: &str, look: &str| {
            format!(
                "export const {name} = () => (\n  <section className=\"{look} flex flex-col\">\n    <h1>Welcome to the \
                 demo</h1>\n    <p>Old words here</p>\n  </section>\n);\n"
            )
        };
        let (page, other) = (demo.dir.join("repo/src/Welcome.jsx"), demo.dir.join("repo/src/Other.jsx"));
        fs::write(&page, one("Welcome", "rounded-lg p-4")).unwrap();
        fs::write(&other, one("Other", "rounded-lg p-6")).unwrap();
        let padding = |all: f32| Edit::Padding { guid: Guid::new(1, 3), padding: [all; 4] };
        demo.radius(12.0);
        demo.edit(&padding(32.0));
        demo.settle();
        demo.click("Write 2 values to 1 file");
        assert_eq!(demo.code()[1], one("Welcome", "rounded-xl p-8"));
        assert!(demo.hand.has("0 to change, 2 the same already"), "{:?}", demo.hand.texts);
        assert!(!demo.hand.has("not edited in this design"), "{:?}", demo.hand.texts);

        // The app was started again.
        demo.send = SendToCode::new(SendSettings { written: Vec::new(), ..demo.send.settings() });
        demo.send.is_open = true;
        demo.edit(&padding(24.0));
        demo.settle();
        demo.click("Write 1 value to 1 file");
        assert_eq!(demo.code()[1], one("Welcome", "rounded-xl p-6"));

        // Set back in the design, so that nothing is edited any more.
        demo.radius(8.0);
        demo.edit(&padding(16.0));
        demo.settle();
        assert!(demo.hand.has("My edits (2 values)"), "{:?}", demo.hand.texts);
        assert!(demo.hand.has("2 values were not edited in this design"), "{:?}", demo.hand.texts);
        demo.click("Write 2 values to 1 file");
        assert_eq!(demo.code()[1], one("Welcome", "rounded-lg p-4"));
        assert!(demo.hand.has("was edited yet"), "{:?}", demo.hand.texts);
        assert_eq!(fs::read_to_string(&other).unwrap(), one("Other", "rounded-lg p-6"));
    }

    #[test]
    fn a_layer_can_be_sent_without_an_edit() {
        let mut demo = Demo::new("layer");
        fs::write(demo.dir.join("repo/src/Card.jsx"), CARD.replace("p-4", "p-6")).unwrap();
        demo.settle();
        demo.click("Selected layer");
        assert!(demo.hand.has("Select a layer in the design."));
        demo.selected = vec![Guid::new(1, 3)];
        demo.settle();
        assert!(demo.hand.has("Selected layer: Welcome card") && demo.hand.has("1 to change"), "{:?}", demo.hand.texts);
        demo.click("Write 1 value to 1 file");
        assert_eq!(demo.code()[0], CARD);
    }

    #[test]
    fn a_folder_that_cannot_be_read_is_told_once() {
        let mut demo = Demo::new("missing");
        demo.radius(16.0);
        demo.send.settings.folder = None;
        demo.settle();
        assert!(demo.hand.has("No folder yet") && demo.hand.has("Write 0 values"));
        demo.send.settings.folder = Some(demo.dir.join("nowhere"));
        demo.settle();
        assert!(demo.hand.has("nowhere") && demo.send.problem.is_some() && demo.send.review.is_none());
        demo.show(vec![]);
        assert!(demo.send.job.is_none(), "not again and again");
        demo.send.settings.folder = Some(demo.dir.join("repo"));
        demo.settle();
        assert!(demo.send.problem.is_none() && demo.hand.has("1 to change"));
    }

    /// Work that takes a moment and then leaves a file behind.
    fn slow(demo: &mut Demo, is_write: bool) -> PathBuf {
        let asked = Asked { folder: demo.dir.join("repo"), links: None, what: What::Edits, edits: (0, 0) };
        let file = demo.dir.join("is-done");
        let (ctx, done) = (demo.hand.ctx.clone(), file.clone());
        demo.send.start(&ctx, Some(asked), is_write, move |_| {
            std::thread::sleep(std::time::Duration::from_millis(400));
            fs::write(done, "").unwrap();
            Ok(Done::TakenBack(true))
        });
        file
    }

    #[test]
    fn a_write_ends_before_the_window_is_gone() {
        let mut demo = Demo::new("close");
        let file = slow(&mut demo, true);
        demo.send = SendToCode::default();
        assert!(file.exists());
    }

    #[test]
    fn one_thing_is_done_at_a_time() {
        let mut demo = Demo::new("busy");
        demo.radius(16.0);
        demo.settle();
        slow(&mut demo, false);
        for events in demo.hand.click("Write 1 value to 1 file") {
            demo.show(events);
        }
        assert!(demo.send.job.as_ref().is_some_and(|job| !job.is_write), "a write was started");
    }

    #[test]
    fn a_write_ends_before_another_design_is_opened() {
        let mut demo = Demo::new("switch");
        demo.radius(16.0);
        demo.settle();
        for events in demo.hand.click("Write 1 value to 1 file") {
            demo.show(events);
        }
        let kept = demo.send.settings();
        assert_eq!(kept.written.len(), 1);
        assert_eq!(demo.code()[0], CARD.replace("rounded-lg", "rounded-2xl"));
        demo.send = SendToCode::new(kept);
        demo.send.is_open = true;
        demo.settle();
        demo.click("Take back");
        assert_eq!(demo.code()[0], CARD);
    }
}
