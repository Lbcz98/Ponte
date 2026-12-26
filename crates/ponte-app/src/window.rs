//! The window: a start screen until a design is open, and opening or starting another one.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, RichText};
use ponte_core::PonteError;
use ponte_doc::Document;

use crate::agents::{Agents, Target};
use crate::app::{PonteApp, OPEN};
use crate::project::{self, designs_in, first_design, is_design, Clone};
use crate::recent::Recent;
use crate::{new_design, open_design, DesignSystem};

const RED: Color32 = Color32::from_rgb(255, 120, 110);
const BLUE: Color32 = Color32::from_rgb(84, 148, 250);
/// How wide the start screen is.
const WIDTH: f32 = 620.0;

pub fn set_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Color32::from_rgb(30, 30, 32);
    visuals.window_fill = Color32::from_rgb(34, 34, 38);
    visuals.extreme_bg_color = Color32::from_rgb(20, 20, 22);
    ctx.set_visuals(visuals);
    // Reserve Cmd/Ctrl +/-/0 for canvas zoom rather than scaling the entire UI.
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
}

pub struct Window {
    design: Option<PonteApp>,
    /// The project that the open design is from.
    project: Option<PathBuf>,
    title: String,
    system: DesignSystem,
    recent: Recent,
    /// The recent designs and projects that exist, looked up when the start screen appears.
    listed: Vec<PathBuf>,
    error: Option<String>,
    /// A `.ponte` whose design cannot be used as it is, until the user says which to use.
    blocked: Option<Blocked>,
    /// The designs of a project that has several, until the user chooses one.
    several: Option<(PathBuf, Vec<PathBuf>)>,
    cloning: Option<CloneForm>,
    agents: Agents,
    logo: Option<egui::TextureHandle>,
    /// Whether what the first frame starts was started.
    has_started: bool,
}

pub struct Blocked {
    path: PathBuf,
    why: String,
    /// The design it refers to, when that was only exported again.
    new_export: Option<PathBuf>,
    /// The project it was opened from.
    project: Option<PathBuf>,
}

impl Blocked {
    /// What can be offered when `path` could not be opened, if anything.
    pub fn from(path: &Path, project: Option<&Path>, error: &PonteError) -> Option<Self> {
        let design = Document::design_of(path).ok()??;
        let new_export = ponte_doc::is_design_changed(error).then(|| design.clone());
        (new_export.is_some() || !design.is_file()).then(|| Self {
            path: path.to_path_buf(),
            why: error.to_string(),
            new_export,
            project: project.map(Path::to_path_buf),
        })
    }
}

/// What to clone, and where to.
struct CloneForm {
    address: String,
    /// The folder that gets the one of the repository.
    into: PathBuf,
    running: Option<Clone>,
    error: Option<String>,
}

/// What the user wants to work on.
enum Start {
    /// Asks for a file or project.
    Open,
    Path(PathBuf),
    NewProject,
    NewCanvas,
    Clone,
}

/// Ask for a design or the folder of a project. The window waits meanwhile.
fn choose_project() -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new().set_title("Open a project folder or a design");
    // Only the dialog of macOS can offer both.
    #[cfg(target_os = "macos")]
    return dialog.add_filter("Projects and designs (.fig, .ponte)", &["fig", "ponte"]).pick_file_or_folder();
    #[cfg(not(target_os = "macos"))]
    dialog.pick_folder()
}

fn logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).ok()?;
    let size = [icon.width as usize, icon.height as usize];
    let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
    // It is drawn much smaller than it is.
    let options = egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR };
    Some(ctx.load_texture("ponte_logo", image, options))
}

fn choose_new_project() -> Option<PathBuf> {
    rfd::FileDialog::new().set_title("Name the folder of the new project").set_file_name("New project").save_file()
}

impl Window {
    pub fn new(
        mut design: Option<PonteApp>,
        system: DesignSystem,
        recent: Recent,
        blocked: Option<Blocked>,
    ) -> Self {
        let agents = Agents::default();
        if let Some(design) = &mut design {
            design.use_agents(agents.clone());
        }
        Self {
            design,
            project: None,
            title: String::new(),
            system,
            listed: recent.existing(),
            recent,
            error: None,
            blocked,
            several: None,
            cloning: None,
            agents,
            logo: None,
            has_started: false,
        }
    }

    /// The design system for another design, which keeps what was set for the last one.
    fn system_for(&mut self, project: Option<&Path>) -> DesignSystem {
        if let Some(design) = &mut self.design {
            self.system.live = design.live_settings();
            let mut send = design.send_settings();
            if self.project.is_some() {
                // The folder of a project is for its own designs.
                send.folder = self.system.send.folder.take();
            }
            self.system.send = send;
        }
        let mut system = self.system.clone();
        if let Some(project) = project {
            system.project = Some(project.to_path_buf());
            // Only a suggestion: nothing is written before the user says so.
            system.send.folder = system.project.clone();
        }
        system
    }

    fn show(&mut self, mut design: PonteApp, project: Option<&Path>) {
        design.use_agents(self.agents.clone());
        self.design = Some(design);
        self.project = project.map(Path::to_path_buf);
        (self.error, self.several, self.cloning) = (None, None, None);
    }

    fn open(&mut self, path: &Path, fig: Option<&Path>, project: Option<&Path>, ctx: &egui::Context) {
        if self.design.as_mut().is_some_and(|d| !d.can_be_replaced()) {
            return;
        }
        let system = self.system_for(project);
        match open_design(path, fig, &system) {
            Ok(mut design) => {
                if fig.is_some() {
                    design.keep_new_export();
                }
                self.recent.add(project.unwrap_or(path));
                self.show(design, project);
            }
            Err(e) => match Blocked::from(path, project, &e) {
                Some(blocked) => self.blocked = Some(blocked),
                None => self.report(format!("Can't open this design: {e}")),
            },
        }
        ctx.request_repaint();
    }

    /// Open the design of a project, ask which one, or start its first one.
    fn open_project(&mut self, folder: &Path, ctx: &egui::Context) {
        if self.design.as_mut().is_some_and(|d| !d.can_be_replaced()) {
            return;
        }
        let designs = designs_in(folder);
        match &designs[..] {
            [] => self.start_design(Some(folder), false),
            [design] => self.open(design, None, Some(folder), ctx),
            _ => self.several = Some((folder.to_path_buf(), designs)),
        }
    }

    /// Start from an empty page, in a project or without a file. `write` makes the file at once.
    fn start_design(&mut self, project: Option<&Path>, write: bool) {
        let file = project.map(first_design);
        let system = self.system_for(project);
        match new_design(file.as_deref(), &system) {
            Ok(mut design) => {
                if write {
                    design.save_new();
                }
                if let Some(project) = project {
                    self.recent.add(project);
                }
                self.show(design, project);
            }
            Err(e) => self.report(format!("Can't start a design: {e}")),
        }
    }

    fn new_project(&mut self, folder: &Path) {
        match project::make_folder(folder) {
            Ok(()) => self.start_design(Some(folder), true),
            Err(e) => self.report(e),
        }
    }

    fn start(&mut self, start: Start, ctx: &egui::Context) {
        match start {
            Start::Open => {
                if let Some(path) = choose_project() {
                    self.start(Start::Path(path), ctx);
                }
            }
            Start::Path(path) if path.is_dir() => self.open_project(&path, ctx),
            Start::Path(path) => self.open(&path, None, None, ctx),
            Start::NewProject => {
                if let Some(folder) = choose_new_project() {
                    self.new_project(&folder);
                }
            }
            Start::NewCanvas => self.start_design(None, false),
            Start::Clone => {
                let into = std::env::home_dir().unwrap_or_default();
                self.cloning = Some(CloneForm { address: String::new(), into, running: None, error: None });
            }
        }
    }

    /// Ask what to open a `.ponte` with, and do it.
    fn offer_design(&mut self, ctx: &egui::Context) {
        let Some(blocked) = &self.blocked else {
            return;
        };
        let (mut chosen, mut close) = (None, false);
        let modal = egui::Modal::new(egui::Id::unique("blocked_design")).show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.heading("The design does not match the edits");
            ui.label(&blocked.why);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if let Some(design) = &blocked.new_export
                    && ui.button("Use the new export").clicked()
                {
                    chosen = Some(design.clone());
                }
                if ui.button("Choose the .fig…").clicked() {
                    chosen = rfd::FileDialog::new()
                        .set_title("Choose the design")
                        .add_filter("Figma designs (.fig)", &["fig"])
                        .pick_file();
                }
                close = ui.button("Cancel").clicked();
            });
        });
        if let Some(fig) = chosen
            && let Some(blocked) = self.blocked.take()
        {
            self.open(&blocked.path, Some(&fig), blocked.project.as_deref(), ctx);
            ctx.request_repaint();
        } else if close || modal.should_close() {
            self.blocked = None;
        }
    }

    fn offer_designs(&mut self, ctx: &egui::Context) {
        let Some((folder, designs)) = &self.several else {
            return;
        };
        let (mut chosen, mut close) = (None, false);
        let modal = egui::Modal::new(egui::Id::unique("several_designs")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading("Which design?");
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for design in designs {
                    let name = design.strip_prefix(folder).unwrap_or(design).display().to_string();
                    if ui.link(name).clicked() {
                        chosen = Some(design.clone());
                    }
                }
            });
            ui.add_space(8.0);
            close = ui.button("Cancel").clicked();
        });
        if let Some(design) = chosen {
            let folder = folder.clone();
            self.several = None;
            self.open(&design, None, Some(&folder), ctx);
        } else if close || modal.should_close() {
            self.several = None;
        }
    }

    fn clone_window(&mut self, ctx: &egui::Context) {
        let Some(form) = &mut self.cloning else {
            return;
        };
        let mut done = None;
        if let Some(result) = form.running.as_mut().and_then(Clone::result) {
            form.running = None;
            match result {
                Ok(folder) => done = Some(folder),
                Err(e) => form.error = Some(e),
            }
        }
        let (mut close, mut go) = (false, false);
        let modal = egui::Modal::new(egui::Id::unique("clone")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading("Clone a repository");
            let is_running = form.running.is_some();
            ui.add_enabled_ui(!is_running, |ui| {
                let field = egui::TextEdit::singleline(&mut form.address)
                    .hint_text("https://github.com/owner/name or owner/name")
                    .desired_width(f32::INFINITY);
                let field = ui.add(field);
                go = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if form.address.is_empty() && form.error.is_none() {
                    field.request_focus();
                }
                ui.horizontal(|ui| {
                    if ui.button("Change folder…").clicked()
                        && let Some(into) = rfd::FileDialog::new().set_title("Clone into this folder").pick_folder()
                    {
                        form.into = into;
                    }
                    let name = project::repository(&form.address).map(|(_, name)| name).unwrap_or_default();
                    ui.add(egui::Label::new(form.into.join(name).display().to_string()).truncate());
                });
            });
            if let Some(error) = &form.error {
                ui.colored_label(RED, error);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                go |= ui.add_enabled(!is_running, egui::Button::new("Clone")).clicked();
                close = ui.button("Cancel").clicked();
                if is_running {
                    ui.spinner();
                    ui.label("Cloning…");
                }
            });
        });
        if go && form.running.is_none() && done.is_none() {
            let started = project::repository(&form.address)
                .map_err(String::from)
                .and_then(|(address, name)| Clone::start(&address, &form.into.join(name)));
            match started {
                Ok(clone) => (form.running, form.error) = (Some(clone), None),
                Err(e) => form.error = Some(e),
            }
        }
        if form.running.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        // A click beside the window does not stop a clone.
        if close || modal.should_close() && form.running.is_none() {
            self.cloning = None;
        }
        if let Some(folder) = done {
            self.cloning = None;
            self.open_project(&folder, ctx);
        }
    }

    fn report(&mut self, message: String) {
        match &mut self.design {
            Some(design) => design.show_message(message),
            None => self.error = Some(message),
        }
    }

    fn dropped_file(&mut self, ctx: &egui::Context) -> Option<PathBuf> {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        let paths: Vec<PathBuf> =
            dropped.iter().map(|f| f.path().to_path_buf()).collect();
        let found = paths.iter().find(|p| is_design(p) || p.is_dir()).cloned();
        if found.is_none() && !paths.is_empty() {
            self.report("Drop a project folder, or a .fig or .ponte file".into());
        }
        found
    }

    /// Returns what the user chose.
    fn start_screen(&mut self, ui: &mut egui::Ui) -> Option<Start> {
        let mut chosen = None;
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let side = ((ui.available_width() - WIDTH) * 0.5).max(0.0);
                let top = (ui.available_height() * 0.16).max(16.0);
                ui.add_space(top);
                ui.horizontal_top(|ui| {
                    ui.add_space(side);
                    ui.vertical(|ui| {
                        ui.set_width(WIDTH.min(ui.available_width()));
                        self.start_column(ui, &mut chosen);
                    });
                });
            });
        });
        chosen
    }

    fn start_column(&mut self, ui: &mut egui::Ui, chosen: &mut Option<Start>) {
        if let Some(logo) = &self.logo {
            // Without the empty edge of the icon.
            let inner = egui::Rect::from_min_max(egui::pos2(0.1, 0.1), egui::pos2(0.9, 0.9));
            ui.add(egui::Image::new((logo.id(), egui::vec2(56.0, 56.0))).uv(inner));
            ui.add_space(10.0);
        }
        ui.label(RichText::new("Ponte").size(30.0).strong());
        ui.add_space(4.0);
        ui.label(RichText::new("Design here, with your own agents and your own code.").size(16.0));
        ui.add_space(20.0);
        ui.horizontal_wrapped(|ui| {
            const GAP: f32 = 10.0;
            ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
            let width = ((ui.available_width() - 3.0 * GAP) / 4.0).floor().max(130.0);
            let choices = [
                ("Open project…", "A folder, or a .fig or .ponte file", Start::Open),
                ("New project…", "A new folder with a design in it", Start::NewProject),
                ("New canvas", "Start drawing now, and choose a file when you save", Start::NewCanvas),
                ("Clone…", "Get a project from a git repository", Start::Clone),
            ];
            for (i, (name, about, start)) in choices.into_iter().enumerate() {
                let text = RichText::new(name).size(16.0);
                let button = match i {
                    0 => egui::Button::new(text.color(Color32::from_rgb(12, 18, 30))).fill(BLUE),
                    _ => egui::Button::new(text),
                };
                let button = button.min_size(egui::vec2(width, 42.0)).corner_radius(6.0);
                if ui.add(button).on_hover_text(about).clicked() {
                    *chosen = Some(start);
                }
            }
        });
        ui.add_space(6.0);
        ui.weak("or drop a folder, .fig or .ponte file here");
        if let Some(error) = &self.error {
            ui.add_space(12.0);
            ui.colored_label(RED, error);
        }

        ui.add_space(26.0);
        ui.label(RichText::new("Agents").size(15.0).weak());
        ui.add_space(6.0);
        self.agents.list(ui);

        if !self.listed.is_empty() {
            ui.add_space(26.0);
            ui.label(RichText::new("Recent").size(15.0).weak());
            ui.add_space(6.0);
            for path in &self.listed {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                ui.horizontal(|ui| {
                    let link = ui.link(name).on_hover_text(path.display().to_string());
                    if link.clicked() {
                        *chosen = Some(Start::Path(path.clone()));
                    }
                    if let Some(folder) = path.parent() {
                        ui.add(egui::Label::new(RichText::new(folder.display().to_string()).weak().small()).truncate());
                    }
                });
            }
        }
    }

    fn contents(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !std::mem::replace(&mut self.has_started, true) {
            self.agents.search(&ctx);
            self.logo = logo(&ctx);
        }
        let mut chosen = self.dropped_file(&ctx).map(Start::Path);
        if let Some(design) = &mut self.design {
            design.ui(ui);
            if design.take_open_request() && design.can_be_replaced() {
                chosen = Some(Start::Open);
            }
            if design.take_start_request() {
                self.system = self.system_for(None);
                self.design = None;
                self.listed = self.recent.existing();
                ctx.request_repaint();
            }
        } else {
            if ctx.input_mut(|i| i.consume_shortcut(&OPEN)) {
                chosen = Some(Start::Open);
            }
            chosen = self.start_screen(ui).or(chosen);
            self.agents.window(&ctx, &Target::Nothing);
        }
        self.offer_design(&ctx);
        self.offer_designs(&ctx);
        self.clone_window(&ctx);
        if let Some(start) = chosen {
            self.start(start, &ctx);
            ctx.request_repaint();
        }
        // The name of a new design changes when it is saved.
        let title = self.design.as_ref().map_or("Ponte".into(), PonteApp::title);
        if self.title != title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }
}

impl eframe::App for Window {
    /// The browser behind live components must not outlive the window, nor a running clone.
    fn on_exit(&mut self) {
        (self.design, self.cloning) = (None, None);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.contents(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::design::{write_fig, Node};
    use crate::live::LiveSettings;
    use crate::testing::Hand;
    use egui::{Event, Key, Modifiers, Pos2};
    use ponte_core::{Edit, Guid};

    struct Screen {
        window: Window,
        hand: Hand,
        dir: PathBuf,
    }

    impl Screen {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("ponte-window-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            // The folder for temporary files is a link on macOS.
            let dir = dir.canonicalize().unwrap();
            let live = LiveSettings { from: String::new(), links: None, start: false };
            let (project, chroma, repo, storybook) = (None, None, None, None);
            let system = DesignSystem { project, libs: vec![], chroma, repo, storybook, live, send: Default::default() };
            let mut window = Window::new(None, system, Recent::default(), None);
            // The agents of this machine do not matter here.
            window.has_started = true;
            window.agents.find_none();
            let mut screen = Self { window, hand: Hand::new(1440.0, 900.0), dir };
            screen.show(vec![]);
            screen
        }

        fn show(&mut self, events: Vec<Event>) {
            self.hand.frame(events, |ui| self.window.contents(ui));
        }

        fn click(&mut self, text: &str) {
            self.hand.click(text).into_iter().for_each(|events| self.show(events));
            // A window that opens is measured first, and then shown.
            (0..3).for_each(|_| self.show(vec![]));
        }

        fn press(&mut self, key: Key) {
            self.press_with(key, Modifiers::NONE);
        }

        fn press_with(&mut self, key: Key, modifiers: Modifiers) {
            let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
            self.show(vec![event(true)]);
            self.show(vec![event(false)]);
        }

        fn drag(&mut self, from: Pos2, to: Pos2) {
            self.drag_with(from, to, Modifiers::NONE);
        }

        fn drag_with(&mut self, from: Pos2, to: Pos2, modifiers: Modifiers) {
            let button = |pos, pressed| {
                let button = egui::PointerButton::Primary;
                Event::PointerButton { pos, button, pressed, modifiers }
            };
            self.show(vec![Event::ModifiersChanged(modifiers)]);
            self.show(vec![Event::PointerMoved(from)]);
            self.show(vec![button(from, true)]);
            self.show(vec![Event::PointerMoved(from + (to - from) * 0.5)]);
            self.show(vec![Event::PointerMoved(to)]);
            self.show(vec![button(to, false)]);
            self.show(vec![Event::ModifiersChanged(Modifiers::NONE)]);
        }

        fn click_with(&mut self, at: Pos2, modifiers: Modifiers) {
            self.drag_with(at, at, modifiers);
        }

        fn draw(&mut self, tool: Key, from: [f32; 2], to: [f32; 2]) {
            self.press(tool);
            self.drag(from.into(), to.into());
        }

        /// How many layers of a kind the list has.
        fn count(&self, tag: &str) -> usize {
            self.hand.texts.iter().filter(|(t, _)| t.starts_with(tag)).count()
        }

        /// The folder that is suggested for the source code.
        fn folder_for_code(&mut self) -> Option<PathBuf> {
            self.window.design.as_mut().unwrap().send_settings().folder
        }
    }

    impl Drop for Screen {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn a_new_canvas_can_use_an_unused_library_variant() {
        let mut screen = Screen::new("attached");
        let library = screen.dir.join("Controls.fig");
        let named = |node: Node, name: &str| node.raw("name", |o| crate::common::cstr(name, o));
        write_fig(&library, vec![
            Node::new(1, None, "CANVAS"),
            named(Node::new(2, Some(1), "FRAME").state_group(), "Button"),
            named(Node::new(3, Some(2), "SYMBOL").pair("size", 60.0, 30.0), "Size=Large"),
            named(Node::new(4, Some(2), "SYMBOL").pair("size", 40.0, 24.0), "Size=Small"),
        ]);
        screen.window.system.libs.push(library);
        screen.click("New canvas");
        screen.press(Key::I);
        screen.show(vec![Event::Text("controls button".into())]);
        screen.show(vec![]);
        assert!(screen.hand.has("Attach library"));
        assert!(screen.hand.has("Size=Small"));
        screen.press(Key::ArrowDown);
        screen.press(Key::Enter);
        screen.click_with(Pos2::new(600.0, 350.0), Modifiers::NONE);
        assert_eq!(screen.count("[I]"), 1);
        assert!(screen.hand.has("Size=Small"));
        screen.press_with(Key::Z, Modifiers::COMMAND);
        assert_eq!(screen.count("[I]"), 0);
    }

    #[test]
    fn placing_a_component_on_the_canvas_links_it_to_live() {
        let mut screen = Screen::new("placement");
        let fig = screen.dir.join("buttons.fig");
        let main = Node::new(2, Some(1), "SYMBOL").pair("size", 100.0, 40.0)
            .raw("name", |o| crate::common::cstr("Button", o));
        write_fig(&fig, vec![Node::new(1, None, "CANVAS"), main]);
        screen.window.start(Start::Path(fig), &screen.hand.ctx.clone());
        screen.show(vec![]);
        screen.press(Key::I);
        screen.show(vec![Event::Text("missing".into())]);
        screen.show(vec![]);
        assert!(screen.hand.has("No matching"));
        screen.press(Key::Escape);
        screen.click("Components  I");
        screen.click("1:2");
        screen.click_with(Pos2::new(480.0, 380.0), Modifiers::NONE);
        assert!(screen.hand.has("cannot contain a copy of itself"));
        assert_eq!(screen.count("[I]"), 0);
        screen.press(Key::I);
        screen.show(vec![]);
        screen.press(Key::Enter);
        screen.click_with(Pos2::new(480.0, 800.0), Modifiers::NONE);
        assert_eq!(screen.count("[I]"), 1);
        screen.press_with(Key::Z, Modifiers::COMMAND);
        assert_eq!(screen.count("[I]"), 0);
        screen.press_with(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
        screen.press_with(Key::S, Modifiers::COMMAND);
        let doc = ponte_doc::Document::open(&screen.dir.join("buttons.ponte"), None, Box::new(ponte_render::SkiaTextMeasurer)).unwrap().document;
        let guid = *doc.created_layers().iter().next().unwrap();
        let component = ponte_live::DesignComponent::of(&doc, &ponte_fig::LibraryIndex::new(), guid).unwrap();
        assert_eq!(component.name, "Button");
        let story = ponte_live::Story { id: "button".into(), name: "Default".into(), title: "UI/Button".into(),
            file: "./Button.stories.tsx".into(), component_file: None };
        let mut catalog = ponte_live::Catalog::new(vec![story]);
        let details = serde_json::json!({
            "id": "button", "args": {}, "props": {}, "own_render": false, "uses_args": true
        });
        catalog.add(vec![serde_json::from_value(details).unwrap()], Vec::new());
        let links = catalog.links(&doc, &[component], &mut ponte_code::DesignSystemWorkspace::new());
        assert_eq!(links[0].picks[0].node, guid);
    }

    #[test]
    fn the_start_screen_offers_every_way_to_start() {
        let mut screen = Screen::new("start");
        for text in ["Open project…", "New project…", "New canvas", "Clone…", "Agents"] {
            assert!(screen.hand.has(text), "{text} is not in {:?}", screen.hand.texts);
        }
        screen.click("Clone…");
        screen.click("Clone a repository");
        assert!(screen.hand.has("Change folder…"));
        screen.show(vec![Event::Text("not an address".into())]);
        screen.press(Key::Enter);
        screen.show(vec![]);
        assert!(screen.hand.has("Type the address of a repository"), "{:?}", screen.hand.texts);
    }

    #[test]
    fn a_new_canvas_can_be_drawn_on_without_a_file() {
        let mut screen = Screen::new("canvas");
        screen.click("New canvas");
        assert!(screen.hand.has("Press F and drag"), "{:?}", screen.hand.texts);
        assert_eq!(screen.window.title, "Ponte — Untitled");

        screen.press(Key::F);
        screen.drag(Pos2::new(400.0, 200.0), Pos2::new(800.0, 500.0));
        assert!(screen.hand.has("[F]  Frame") && screen.hand.has("400 × 300"), "{:?}", screen.hand.texts);
        // Inside the frame, and ready to type.
        screen.press(Key::T);
        screen.drag(Pos2::new(450.0, 250.0), Pos2::new(450.0, 250.0));
        assert!(screen.hand.has("[T]"), "{:?}", screen.hand.texts);
        screen.show(vec![Event::Text("Hello".into())]);
        screen.click("Apply Text");
        assert!(screen.hand.has("Hello") && !screen.hand.has("TextHello"), "{:?}", screen.hand.texts);
        // Clicking away keeps what was typed.
        screen.press(Key::Escape);
        screen.press(Key::T);
        screen.drag(Pos2::new(450.0, 400.0), Pos2::new(450.0, 400.0));
        screen.show(vec![Event::Text("Goodbye".into())]);
        screen.drag(Pos2::new(1000.0, 600.0), Pos2::new(1000.0, 600.0));
        assert!(screen.hand.has("Click any layer"), "{:?}", screen.hand.texts);
        for (y, text) in [(135.0, "Hello"), (159.0, "Goodbye")] {
            let at = Pos2::new(70.0, y);
            screen.drag(at, at);
            screen.show(vec![]);
            assert!(screen.hand.has(text), "{text}: {:?}", screen.hand.texts);
        }

        // Nothing is lost by leaving.
        screen.click("Home");
        assert!(screen.hand.has("Save your edits before closing?") && !screen.hand.has(".fig file itself"));
        screen.click("Cancel");
        assert!(screen.window.design.is_some());
        screen.click("Home");
        screen.click("Don't save");
        assert!(screen.window.design.is_none() && screen.hand.has("New canvas"));
    }

    #[test]
    fn layers_are_deleted_and_come_back() {
        let mut screen = Screen::new("delete");
        screen.click("New canvas");
        screen.press(Key::R);
        screen.drag(Pos2::new(400.0, 200.0), Pos2::new(500.0, 300.0));
        assert!(screen.hand.has("[R]"), "{:?}", screen.hand.texts);
        screen.press(Key::Backspace);
        screen.show(vec![]);
        assert!(!screen.hand.has("[R]") && screen.hand.has("Press F and drag"), "{:?}", screen.hand.texts);
        screen.click("Undo");
        assert!(screen.hand.has("[R]"));
        screen.click("Undo");
        assert!(!screen.hand.has("[R]"));
    }

    /// Three rectangles of 40 × 40 in a row on an empty page.
    fn three_rectangles(name: &str) -> Screen {
        let mut screen = Screen::new(name);
        screen.click("New canvas");
        for x in [400.0, 500.0, 600.0] {
            screen.draw(Key::R, [x, 300.0], [x + 40.0, 340.0]);
        }
        assert_eq!(screen.count("[R]"), 3, "{:?}", screen.hand.texts);
        screen
    }

    #[test]
    fn several_layers_are_selected_deleted_and_come_back() {
        let mut screen = three_rectangles("several");
        let [first, second, third] = [420.0, 520.0, 620.0].map(|x| Pos2::new(x, 320.0));
        screen.click_with(first, Modifiers::NONE);
        screen.click_with(second, Modifiers::SHIFT);
        assert!(screen.hand.has("2 layers") && screen.hand.has("140 × 40"), "{:?}", screen.hand.texts);
        // Once more leaves it out, and a click next to all of them changes nothing.
        screen.click_with(second, Modifiers::SHIFT);
        assert!(!screen.hand.has("2 layers") && screen.hand.has("40 × 40"), "{:?}", screen.hand.texts);
        screen.click_with(third, Modifiers::SHIFT);
        screen.click_with(Pos2::new(800.0, 600.0), Modifiers::SHIFT);
        assert!(screen.hand.has("2 layers") && screen.hand.has("240 × 40"), "{:?}", screen.hand.texts);

        screen.press(Key::Backspace);
        screen.show(vec![]);
        assert_eq!(screen.count("[R]"), 1, "{:?}", screen.hand.texts);
        // Both come back at once, and are selected again.
        screen.press_with(Key::Z, Modifiers::COMMAND);
        screen.show(vec![]);
        assert_eq!(screen.count("[R]"), 3, "{:?}", screen.hand.texts);
        assert!(screen.hand.has("2 layers") && screen.hand.has("240 × 40"), "{:?}", screen.hand.texts);
        screen.click("Delete all");
        assert_eq!(screen.count("[R]"), 1, "{:?}", screen.hand.texts);
    }

    #[test]
    fn a_quick_click_counts_the_keys_that_were_held() {
        let mut screen = three_rectangles("quick");
        // The key is up again before the frame is drawn.
        let quick = |at: Pos2, modifiers| {
            let button = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers };
            let held = Event::ModifiersChanged(modifiers);
            vec![held, Event::PointerMoved(at), button(true), button(false), Event::ModifiersChanged(Modifiers::NONE)]
        };
        screen.show(quick(Pos2::new(420.0, 320.0), Modifiers::NONE));
        screen.show(quick(Pos2::new(520.0, 320.0), Modifiers::SHIFT));
        screen.show(vec![]);
        assert!(screen.hand.has("2 layers") && screen.hand.has("140 × 40"), "{:?}", screen.hand.texts);

        let in_list = screen.hand.texts.iter().filter(|(t, _)| t.starts_with("[R]")).nth(2).unwrap().1.center();
        screen.show(quick(in_list, Modifiers::COMMAND));
        screen.show(vec![]);
        assert!(screen.hand.has("3 layers"), "{:?}", screen.hand.texts);
    }

    #[test]
    fn a_rectangle_or_a_key_selects_several_layers() {
        let mut screen = three_rectangles("marquee");
        // It only has to touch them.
        screen.drag(Pos2::new(380.0, 280.0), Pos2::new(510.0, 310.0));
        assert!(screen.hand.has("2 layers") && screen.hand.has("140 × 40"), "{:?}", screen.hand.texts);
        // The view did not move.
        screen.drag_with(Pos2::new(660.0, 380.0), Pos2::new(610.0, 330.0), Modifiers::SHIFT);
        assert!(screen.hand.has("3 layers") && screen.hand.has("240 × 40"), "{:?}", screen.hand.texts);
        screen.drag(Pos2::new(700.0, 500.0), Pos2::new(800.0, 600.0));
        assert!(screen.hand.has("Click any layer"), "{:?}", screen.hand.texts);
        screen.press_with(Key::A, Modifiers::COMMAND);
        screen.show(vec![]);
        assert!(screen.hand.has("3 layers"), "{:?}", screen.hand.texts);

        // In a text field, the key is for the text.
        screen.click_with(Pos2::new(420.0, 320.0), Modifiers::NONE);
        screen.click("Search layers...");
        screen.press_with(Key::A, Modifiers::COMMAND);
        screen.show(vec![]);
        assert!(!screen.hand.has("3 layers"), "{:?}", screen.hand.texts);
    }

    #[test]
    fn a_layer_moves_without_being_selected_first() {
        let mut screen = three_rectangles("move");
        screen.click_with(Pos2::new(800.0, 600.0), Modifiers::NONE);
        screen.drag(Pos2::new(420.0, 320.0), Pos2::new(420.0, 420.0));
        // It is where it was left, and the only one.
        screen.click_with(Pos2::new(420.0, 320.0), Modifiers::NONE);
        assert!(screen.hand.has("Click any layer"), "{:?}", screen.hand.texts);
        screen.click_with(Pos2::new(420.0, 420.0), Modifiers::NONE);
        assert!(!screen.hand.has("Click any layer"), "{:?}", screen.hand.texts);
        screen.press_with(Key::Z, Modifiers::COMMAND);
        screen.show(vec![]);
        screen.click_with(Pos2::new(420.0, 320.0), Modifiers::NONE);
        assert!(!screen.hand.has("Click any layer"), "{:?}", screen.hand.texts);
    }

    #[test]
    fn selected_layers_move_together_and_escape_takes_it_back() {
        let mut screen = three_rectangles("together");
        let [first, second, third] = [420.0, 520.0, 620.0].map(|x| Pos2::new(x, 320.0));
        let down = egui::vec2(0.0, 100.0);
        let is_at = |screen: &mut Screen, at: Pos2| {
            screen.click_with(Pos2::new(900.0, 700.0), Modifiers::NONE);
            screen.click_with(at, Modifiers::NONE);
            screen.show(vec![]);
            !screen.hand.has("Click any layer")
        };
        screen.click_with(first, Modifiers::NONE);
        screen.click_with(second, Modifiers::SHIFT);
        screen.drag(second, second + down);
        screen.show(vec![]);
        // Both are still selected, and one undo brings both back.
        assert!(screen.hand.has("2 layers") && screen.hand.has("140 × 40"), "{:?}", screen.hand.texts);
        assert!(screen.hand.has("Moved 2 layers (0 tokens)"), "{:?}", screen.hand.texts);
        let after = [first + down, second + down, third, first, second].map(|at| is_at(&mut screen, at));
        assert_eq!(after, [true, true, true, false, false]);
        screen.press_with(Key::Z, Modifiers::COMMAND);
        screen.show(vec![]);
        assert!(screen.hand.has("2 layers"), "{:?}", screen.hand.texts);

        let button = |pos, pressed| {
            Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
        };
        screen.show(vec![Event::PointerMoved(first)]);
        screen.show(vec![button(first, true)]);
        screen.show(vec![Event::PointerMoved(first + down)]);
        screen.show(vec![Event::PointerMoved(first + down * 2.0)]);
        assert!(screen.hand.has("Moved 2 layers (0 tokens)"), "{:?}", screen.hand.texts);
        screen.press(Key::Escape);
        // The rest of the drag moves neither the layers nor the view.
        screen.show(vec![Event::PointerMoved(first + down * 3.0)]);
        screen.show(vec![button(first + down * 3.0, false)]);
        screen.show(vec![]);
        assert!(screen.hand.has("2 layers") && screen.hand.has("Nothing was moved"), "{:?}", screen.hand.texts);
        let after = [first, second, third, first + down * 2.0].map(|at| is_at(&mut screen, at));
        assert_eq!(after, [true, true, true, false]);
    }

    #[test]
    fn selected_layers_of_a_row_move_together_in_it() {
        let mut screen = Screen::new("row");
        screen.click("New canvas");
        screen.draw(Key::F, [400.0, 200.0], [800.0, 500.0]);
        for (tool, x) in [(Key::R, 450.0), (Key::O, 550.0), (Key::R, 650.0), (Key::O, 750.0)] {
            screen.draw(tool, [x, 300.0], [x + 40.0, 340.0]);
        }
        screen.click_with(Pos2::new(600.0, 480.0), Modifiers::NONE);
        screen.click("Row");
        // The list has the layers in their order: [R], [O], [R], [O].
        let order = |screen: &Screen| -> String {
            let tags = screen.hand.texts.iter().filter_map(|(t, _)| t.strip_prefix('[')?.chars().next());
            tags.filter(|t| "RO".contains(*t)).collect()
        };
        assert_eq!(order(&screen), "RORO");
        let in_list = |screen: &Screen, nth: usize| {
            let layers = screen.hand.texts.iter().filter(|(t, _)| t.starts_with("[R]") || t.starts_with("[O]"));
            layers.map(|(_, at)| at.center()).nth(nth).unwrap()
        };
        let [first, third] = [0, 2].map(|nth| in_list(&screen, nth));
        screen.click_with(first, Modifiers::NONE);
        screen.click_with(third, Modifiers::SHIFT);
        assert!(screen.hand.has("2 layers"), "{:?}", screen.hand.texts);
        // The row starts at the edge of the frame.
        screen.drag(Pos2::new(420.0, 220.0), Pos2::new(780.0, 220.0));
        screen.show(vec![]);
        assert_eq!(order(&screen), "OORR", "{:?}", screen.hand.texts);
        screen.press_with(Key::Z, Modifiers::COMMAND);
        screen.show(vec![]);
        assert_eq!(order(&screen), "RORO");
        assert!(screen.hand.has("2 layers"), "{:?}", screen.hand.texts);
    }

    /// The kinds of the layers in the list, those inside a frame in lower case.
    fn listed(screen: &Screen) -> String {
        let mut rows: Vec<_> = screen.hand.texts.iter().filter(|(t, _)| t.starts_with('[')).collect();
        rows.sort_by(|a, b| a.1.top().total_cmp(&b.1.top()));
        let kind = |(text, at): &(String, egui::Rect)| {
            let kind = text.chars().nth(1).unwrap();
            // Those right on the page start at 33, but a button moves a frame that is not empty.
            if kind != 'F' && at.left() > 40.0 { kind.to_ascii_lowercase() } else { kind }
        };
        rows.into_iter().map(kind).collect()
    }

    #[test]
    fn layers_are_grouped_and_taken_apart_with_keys() {
        const UNGROUP: Modifiers = Modifiers { shift: true, ..Modifiers::COMMAND };
        let mut screen = three_rectangles("group");
        screen.click_with(Pos2::new(420.0, 320.0), Modifiers::NONE);
        screen.click_with(Pos2::new(520.0, 320.0), Modifiers::SHIFT);
        screen.press_with(Key::G, Modifiers::COMMAND);
        screen.show(vec![]);
        assert!(screen.hand.has("Grouped 2 layers") && screen.hand.has("140 × 40"), "{:?}", screen.hand.texts);
        assert_eq!((screen.count("[G]"), screen.count("[R]")), (1, 1), "{:?}", screen.hand.texts);
        // The group moves as one layer, and nothing else does.
        screen.drag(Pos2::new(420.0, 320.0), Pos2::new(420.0, 520.0));
        screen.press_with(Key::G, UNGROUP);
        screen.show(vec![]);
        assert!(screen.hand.has("Ungrouped 2 layers") && screen.hand.has("2 layers"), "{:?}", screen.hand.texts);
        assert_eq!((screen.count("[G]"), screen.count("[R]")), (0, 3), "{:?}", screen.hand.texts);
        screen.click_with(Pos2::new(520.0, 520.0), Modifiers::NONE);
        assert!(screen.hand.has("40 × 40"), "{:?}", screen.hand.texts);
        // There is nothing to take apart now.
        screen.press_with(Key::G, UNGROUP);
        screen.show(vec![]);
        assert!(screen.hand.has("Can't ungroup"), "{:?}", screen.hand.texts);

        for (groups, selected) in [(1, "140 × 40"), (1, "140 × 40"), (0, "2 layers")] {
            screen.press_with(Key::Z, Modifiers::COMMAND);
            screen.show(vec![]);
            assert_eq!(screen.count("[G]"), groups, "{:?}", screen.hand.texts);
            assert!(screen.hand.has(selected), "{:?}", screen.hand.texts);
        }
        // Only the group is selected again, and not also what is in it.
        screen.press_with(Key::Z, UNGROUP);
        screen.show(vec![]);
        assert!(screen.hand.has("Redid Group") && !screen.hand.has("3 layers"), "{:?}", screen.hand.texts);
    }

    #[test]
    fn buttons_combine_layers_and_take_the_shape_apart() {
        let mut screen = three_rectangles("combine");
        screen.press_with(Key::A, Modifiers::COMMAND);
        for operation in ["Union", "Subtract", "Intersect", "Exclude"] {
            screen.click(operation);
            assert_eq!((screen.count("[B]"), screen.count("[R]")), (1, 0), "{:?}", screen.hand.texts);
            assert!(screen.hand.has(&format!("Combined 3 layers: {operation}")), "{:?}", screen.hand.texts);
            screen.click("Ungroup");
            assert_eq!((screen.count("[B]"), screen.count("[R]")), (0, 3), "{:?}", screen.hand.texts);
        }
        screen.click("Group");
        assert_eq!((screen.count("[G]"), screen.count("[R]")), (1, 0), "{:?}", screen.hand.texts);
        screen.click("Ungroup");
        assert_eq!((screen.count("[G]"), screen.count("[R]")), (0, 3), "{:?}", screen.hand.texts);
        // A text cannot be part of a shape, which is said, and nothing changes.
        screen.draw(Key::T, [400.0, 500.0], [500.0, 540.0]);
        screen.press(Key::Escape);
        screen.click_with(Pos2::new(420.0, 320.0), Modifiers::SHIFT);
        screen.click("Union");
        assert!(screen.hand.has("it contains text"), "{:?}", screen.hand.texts);
        assert_eq!((screen.count("[B]"), screen.count("[R]")), (0, 3), "{:?}", screen.hand.texts);
        // Nothing is grouped in Inspect.
        screen.click("Inspect");
        screen.press_with(Key::A, Modifiers::COMMAND);
        screen.press_with(Key::G, Modifiers::COMMAND);
        screen.show(vec![]);
        assert!(screen.count("[G]") == 0 && !screen.hand.has("Combine"), "{:?}", screen.hand.texts);
    }

    fn drop_design(screen: &Screen) -> ponte_doc::Document {
        let fig = screen.dir.join("drop.fig");
        let layer = |n, parent, kind: &str, size| Node::new(n, Some(parent), kind).pair("size", size, size);
        write_fig(&fig, vec![
            Node::new(1, None, "CANVAS"),
            layer(2, 1, "FRAME", 200.0),
            layer(3, 2, "SYMBOL", 100.0),
            layer(4, 3, "FRAME", 40.0),
            layer(5, 1, "INSTANCE", 10.0).copy_of(3, &[]),
            layer(6, 1, "FRAME", 10.0),
            layer(7, 6, "INSTANCE", 10.0).copy_of(3, &[]),
            layer(8, 1, "SYMBOL", 10.0),
            layer(9, 1, "RECTANGLE", 10.0),
        ]);
        ponte_doc::Document::open(&fig, None, Box::new(ponte_render::SkiaTextMeasurer)).unwrap().document
    }

    #[test]
    fn dragging_over_an_incompatible_main_uses_the_enclosing_frame() {
        let screen = Screen::new("drag-over-main");
        let id = |n| Guid::new(1, n);
        for layers in [vec![id(5)], vec![id(6)], vec![id(8)], vec![id(9), id(5)]] {
            let mut doc = drop_design(&screen);
            let drag = crate::drag::Drag::new(&doc, id(1), &layers, layers[0], (5.0, 5.0)).unwrap();
            for point in [80.0, 30.0] {
                assert_eq!(drag.target_at(point, point), Some(id(2)), "{layers:?}");
                assert!(drag.to(&mut doc, point, point).0.unwrap());
                for g in &layers {
                    assert_eq!(doc.get_node(g).unwrap().parent, Some(id(2)));
                }
            }
            doc.end_gesture();
            doc.undo().unwrap();
            for g in &layers {
                assert_eq!(doc.get_node(g).unwrap().parent, Some(id(1)));
            }
        }
    }

    #[test]
    fn pasting_over_an_incompatible_main_uses_the_enclosing_frame() {
        let screen = Screen::new("paste-over-main");
        let id = |n| Guid::new(1, n);
        let mut doc = drop_design(&screen);
        let mut clipboard = crate::clipboard::Clipboard::new(&mut doc, &[id(5)]).unwrap();
        for selected in [3, 4, 8] {
            let pasted = clipboard.paste(&mut doc, id(1), &[id(selected)], ponte_core::Rect::default()).unwrap();
            let expected = if selected == 8 { 8 } else { 2 };
            assert_eq!(doc.get_node(&pasted[0]).unwrap().parent, Some(id(expected)));
        }
    }

    #[test]
    fn a_variant_accepts_drawing_dragging_and_deleting_layers() {
        let mut screen = Screen::new("edit-main");
        let fig = screen.dir.join("variants.fig");
        let set = Node::new(2, Some(1), "FRAME").pair("size", 400.0, 300.0).state_group();
        let main = Node::new(3, Some(2), "SYMBOL").pair("size", 400.0, 300.0).grey(0.3);
        let copy = Node::new(4, Some(1), "INSTANCE").pair("size", 120.0, 90.0).copy_of(3, &[]);
        write_fig(&fig, vec![Node::new(1, None, "CANVAS"), set, main, copy]);
        screen.window.start(Start::Path(fig), &screen.hand.ctx.clone());
        screen.show(vec![]);
        screen.draw(Key::R, [650.0, 400.0], [710.0, 460.0]);
        let parent = |screen: &mut Screen| {
            screen.press_with(Key::S, Modifiers::COMMAND);
            let path = screen.dir.join("variants.ponte");
            let opened = ponte_doc::Document::open(&path, None, Box::new(ponte_render::SkiaTextMeasurer)).unwrap();
            assert!(opened.missing.is_empty());
            let doc = opened.document;
            doc.created_layers().iter().next().and_then(|g| doc.get_node(g)?.parent).map(|p| p.local_id)
        };
        assert_eq!(parent(&mut screen), Some(3));
        let inside = Pos2::new(680.0, 430.0);
        let outside = Pos2::new(260.0, 430.0);
        screen.drag(inside, outside);
        assert_eq!(parent(&mut screen), Some(1));
        screen.drag(outside, inside);
        assert_eq!(parent(&mut screen), Some(3));
        screen.show(vec![Event::Copy]);
        let marker = screen.hand.copied.take().unwrap();
        screen.press(Key::Delete);
        assert_eq!(parent(&mut screen), None);
        screen.press_with(Key::Z, Modifiers::COMMAND);
        assert_eq!(parent(&mut screen), Some(3));
        screen.press(Key::Delete);
        screen.click_with(inside, Modifiers::COMMAND);
        screen.show(vec![Event::Paste(marker)]);
        assert_eq!(parent(&mut screen), Some(3));
    }

    #[test]
    fn a_layer_is_dragged_into_a_frame_and_out_again() {
        let mut screen = Screen::new("into");
        screen.click("New canvas");
        screen.draw(Key::R, [420.0, 300.0], [460.0, 340.0]);
        screen.draw(Key::F, [600.0, 200.0], [900.0, 500.0]);
        assert_eq!(listed(&screen), "RF");
        let (outside, inside) = (Pos2::new(440.0, 320.0), Pos2::new(740.0, 320.0));
        screen.drag(outside, inside);
        screen.show(vec![]);
        assert_eq!(listed(&screen), "Fr", "{:?}", screen.hand.texts);
        assert!(screen.hand.has("Moved layer into Frame"), "{:?}", screen.hand.texts);
        // It is where it was dropped, 120 from the corner of the frame.
        assert_eq!(screen.hand.texts.iter().filter(|(t, _)| t == "120").count(), 1, "{:?}", screen.hand.texts);
        screen.drag(inside, outside);
        screen.show(vec![]);
        assert_eq!(listed(&screen), "FR", "{:?}", screen.hand.texts);
        assert!(screen.hand.has("Moved layer onto the page"), "{:?}", screen.hand.texts);
        for was in ["Fr", "RF"] {
            screen.press_with(Key::Z, Modifiers::COMMAND);
            screen.show(vec![]);
            assert_eq!(listed(&screen), was, "{:?}", screen.hand.texts);
        }
        // A frame does not go into itself.
        screen.drag(Pos2::new(700.0, 450.0), Pos2::new(720.0, 470.0));
        screen.show(vec![]);
        assert!(listed(&screen) == "RF" && screen.hand.has("Moved layer (0"), "{:?}", screen.hand.texts);
    }

    #[test]
    fn a_layer_leaves_a_grid_only_when_it_is_dragged_out() {
        let mut screen = Screen::new("grid");
        let (fig, ctx) = (screen.dir.join("grid.fig"), screen.hand.ctx.clone());
        let grid = Node::new(2, Some(1), "FRAME").pair("size", 400.0, 300.0).name("stackMode", "GRID");
        let inner = Node::new(3, Some(2), "RECTANGLE").pair("size", 100.0, 100.0);
        // Without this, the grid would be as large as the view.
        let far = Node::new(4, Some(1), "ELLIPSE").pair("size", 1200.0, 900.0);
        write_fig(&fig, vec![Node::new(1, None, "CANVAS"), far, grid, inner]);
        screen.window.start(Start::Path(fig), &ctx);
        screen.show(vec![]);
        screen.click("Edit (0");
        // Its place on the screen depends on how the page was fitted.
        screen.click("[F]");
        let row = |screen: &Screen| screen.hand.texts.iter().any(|(t, _)| t.starts_with("[R]"));
        if !row(&screen) {
            let at = screen.hand.find("[F]");
            screen.click_with(Pos2::new(18.0, at.center().y), Modifiers::NONE);
            screen.show(vec![]);
        }
        assert!(row(&screen), "{:?}", screen.hand.texts);
        screen.click("[R]");
        assert_eq!(listed(&screen), "FrO", "{:?}", screen.hand.texts);
        // The label of the selection is right below its middle.
        let label = screen.hand.find("100 × 100").center();
        let inside = label - egui::vec2(0.0, 30.0);
        screen.drag(inside, inside + egui::vec2(20.0, 5.0));
        screen.show(vec![]);
        assert!(listed(&screen) == "FrO" && !screen.hand.has("Moved"), "{:?}", screen.hand.texts);
        screen.drag(inside, Pos2::new(900.0, 780.0));
        screen.show(vec![]);
        assert!(listed(&screen) == "FOR" && screen.hand.has("onto the page"), "{:?}", screen.hand.texts);
    }

    #[test]
    fn layers_are_dragged_into_a_row_together() {
        let mut screen = Screen::new("into-row");
        screen.click("New canvas");
        screen.draw(Key::F, [600.0, 200.0], [1000.0, 300.0]);
        for x in [620.0, 720.0] {
            screen.draw(Key::O, [x, 220.0], [x + 60.0, 260.0]);
        }
        for x in [400.0, 500.0] {
            screen.draw(Key::R, [x, 500.0], [x + 40.0, 540.0]);
        }
        screen.click_with(Pos2::new(950.0, 290.0), Modifiers::NONE);
        screen.click("Row");
        assert_eq!(listed(&screen), "FooRR", "{:?}", screen.hand.texts);
        screen.click_with(Pos2::new(420.0, 520.0), Modifiers::NONE);
        screen.click_with(Pos2::new(520.0, 520.0), Modifiers::SHIFT);
        // The ellipses are at the start of the row now, 60 wide each.
        let between = Pos2::new(660.0, 220.0);
        let button = |pos, pressed| {
            Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
        };
        let start = Pos2::new(520.0, 520.0);
        screen.show(vec![Event::PointerMoved(start)]);
        screen.show(vec![button(start, true)]);
        // Over the end of the row first, and then back and forth.
        for at in [Pos2::new(900.0, 220.0), between, Pos2::new(560.0, 400.0), between] {
            screen.show(vec![Event::PointerMoved(at)]);
        }
        screen.show(vec![]);
        assert!(listed(&screen) == "Forro" && screen.hand.has("Moved 2 layers into Frame"), "{:?}", screen.hand.texts);
        screen.show(vec![button(between, false)]);
        screen.show(vec![]);
        assert!(listed(&screen) == "Forro" && screen.hand.has("2 layers"), "{:?}", screen.hand.texts);
        // All of it was one step.
        screen.press_with(Key::Z, Modifiers::COMMAND);
        screen.show(vec![]);
        assert_eq!(listed(&screen), "FooRR", "{:?}", screen.hand.texts);

        screen.show(vec![Event::PointerMoved(start)]);
        screen.show(vec![button(start, true)]);
        screen.show(vec![Event::PointerMoved(between)]);
        screen.show(vec![Event::PointerMoved(between)]);
        assert_eq!(listed(&screen), "Forro", "{:?}", screen.hand.texts);
        screen.press(Key::Escape);
        screen.show(vec![button(between, false)]);
        screen.show(vec![]);
        assert!(listed(&screen) == "FooRR" && screen.hand.has("Nothing was moved"), "{:?}", screen.hand.texts);
    }

    #[test]
    fn layers_inside_a_frame_are_selected_with_cmd() {
        let mut screen = Screen::new("inside");
        screen.click("New canvas");
        screen.draw(Key::F, [400.0, 200.0], [800.0, 500.0]);
        for x in [450.0, 550.0] {
            screen.draw(Key::R, [x, 300.0], [x + 40.0, 340.0]);
        }
        screen.drag_with(Pos2::new(430.0, 280.0), Pos2::new(600.0, 350.0), Modifiers::COMMAND);
        assert!(screen.hand.has("2 layers") && screen.hand.has("140 × 40"), "{:?}", screen.hand.texts);
        // With the frame around them, only that is deleted, and all of it comes back.
        screen.click_with(Pos2::new(780.0, 480.0), Modifiers::SHIFT);
        assert!(screen.hand.has("3 layers") && screen.hand.has("400 × 300"), "{:?}", screen.hand.texts);
        screen.press(Key::Delete);
        screen.show(vec![]);
        assert_eq!((screen.count("[F]"), screen.count("[R]")), (0, 0), "{:?}", screen.hand.texts);
        screen.press_with(Key::Z, Modifiers::COMMAND);
        screen.show(vec![]);
        assert_eq!((screen.count("[F]"), screen.count("[R]")), (1, 2), "{:?}", screen.hand.texts);
    }

    #[test]
    fn layers_are_copied_cut_and_pasted() {
        let mut screen = three_rectangles("paste");
        screen.show(vec![Event::Paste("something".into())]);
        screen.show(vec![]);
        assert!(screen.hand.has("the clipboard has no layers"), "{:?}", screen.hand.texts);

        screen.click_with(Pos2::new(420.0, 320.0), Modifiers::NONE);
        screen.click_with(Pos2::new(520.0, 320.0), Modifiers::SHIFT);
        screen.show(vec![Event::Copy]);
        screen.show(vec![]);
        assert!(screen.hand.has("Copied 2 layers"), "{:?}", screen.hand.texts);
        let marker = screen.hand.copied.take().unwrap();
        // The third one is cut, which takes the place of the others on the clipboard.
        screen.click_with(Pos2::new(620.0, 320.0), Modifiers::NONE);
        screen.show(vec![Event::Cut]);
        screen.show(vec![]);
        assert!(screen.count("[R]") == 2 && screen.hand.has("Cut a layer"), "{:?}", screen.hand.texts);
        let cut = screen.hand.copied.take().unwrap();
        for text in [marker, format!("{cut} and more"), String::new()] {
            screen.show(vec![Event::Paste(text)]);
            screen.show(vec![]);
            assert!(screen.count("[R]") == 2 && screen.hand.has("the clipboard has no layers"), "{:?}", screen.hand.texts);
        }
        for n in [3, 4] {
            screen.show(vec![Event::Paste(cut.clone())]);
            screen.show(vec![]);
            assert!(screen.count("[R]") == n && screen.hand.has("Pasted a layer"), "{:?}", screen.hand.texts);
            assert!(screen.hand.has("40 × 40"), "{:?}", screen.hand.texts);
        }
        // Each is a step of its own.
        for n in [3, 2, 3] {
            screen.press_with(Key::Z, Modifiers::COMMAND);
            screen.show(vec![]);
            assert_eq!(screen.count("[R]"), n, "{:?}", screen.hand.texts);
        }

        // Without a selection there is nothing to copy, and what was copied stays.
        screen.click_with(Pos2::new(800.0, 700.0), Modifiers::NONE);
        [Event::Copy, Event::Cut].into_iter().for_each(|event| screen.show(vec![event]));
        assert_eq!(screen.hand.copied, None);
        // Layers can be copied in Inspect, but nothing changes there.
        screen.click("Inspect");
        screen.click_with(Pos2::new(420.0, 320.0), Modifiers::NONE);
        for event in [Event::Cut, Event::Paste(cut)] {
            screen.show(vec![event]);
        }
        screen.press_with(Key::D, Modifiers::COMMAND);
        assert!(screen.count("[R]") == 3 && screen.hand.copied.is_none(), "{:?}", screen.hand.texts);
        screen.show(vec![Event::Copy]);
        assert!(screen.hand.copied.is_some());
    }

    /// A frame goes into the selected one, but not into one that was pasted before it.
    #[test]
    fn pasted_frames_go_next_to_each_other() {
        for event in [Event::Copy, Event::Cut] {
            let mut screen = Screen::new("paste-frames");
            screen.click("New canvas");
            screen.draw(Key::F, [600.0, 200.0], [900.0, 500.0]);
            let was_cut = event == Event::Cut;
            screen.show(vec![event]);
            screen.show(vec![]);
            let marker = screen.hand.copied.take().unwrap();
            let paste = |screen: &mut Screen, expected: usize| {
                screen.show(vec![Event::Paste(marker.clone())]);
                screen.show(vec![]);
                // The list moves a frame to the right that is inside another one.
                let frames = screen.hand.texts.iter().filter(|(t, _)| t.starts_with("[F]"));
                let lefts: Vec<f32> = frames.map(|(_, at)| at.left()).collect();
                assert_eq!(lefts, vec![lefts[0]; expected], "{:?}", screen.hand.texts);
            };
            let there = usize::from(!was_cut);
            (1..=3).for_each(|n| paste(&mut screen, there + n));
            // The one that was pasted before is selected again when the last one is taken back.
            screen.press_with(Key::Z, Modifiers::COMMAND);
            screen.show(vec![]);
            paste(&mut screen, there + 3);
        }
    }

    /// A duplicate is selected and lies exactly on the copied frame, so nobody would see one inside.
    #[test]
    fn frames_are_pasted_next_to_a_duplicate_of_them() {
        let mut screen = Screen::new("paste-duplicate");
        screen.click("New canvas");
        screen.draw(Key::F, [600.0, 200.0], [900.0, 500.0]);
        screen.show(vec![Event::Copy]);
        screen.show(vec![]);
        let marker = screen.hand.copied.take().unwrap();
        // Of the copied frame, of the duplicate, and of one that was pasted.
        for (n, step) in "DDVDV".chars().enumerate() {
            match step {
                'D' => screen.press_with(Key::D, Modifiers::COMMAND),
                _ => screen.show(vec![Event::Paste(marker.clone())]),
            }
            screen.show(vec![]);
            let frames = screen.hand.texts.iter().filter(|(t, _)| t.starts_with("[F]"));
            let lefts: Vec<f32> = frames.map(|(_, at)| at.left()).collect();
            assert_eq!(lefts, vec![lefts[0]; n + 2], "{:?}", screen.hand.texts);
        }
    }

    #[test]
    fn a_key_duplicates_the_selected_layers() {
        let mut screen = three_rectangles("duplicate");
        screen.press_with(Key::A, Modifiers::COMMAND);
        screen.press_with(Key::D, Modifiers::COMMAND);
        screen.show(vec![]);
        assert_eq!(screen.count("[R]"), 6, "{:?}", screen.hand.texts);
        assert!(screen.hand.has("Duplicated 3 layers") && screen.hand.has("240 × 40"), "{:?}", screen.hand.texts);
        // The new ones are selected, so that they can be moved away from the originals.
        screen.drag(Pos2::new(420.0, 320.0), Pos2::new(420.0, 520.0));
        screen.press(Key::Delete);
        screen.show(vec![]);
        assert_eq!(screen.count("[R]"), 3, "{:?}", screen.hand.texts);
        screen.click_with(Pos2::new(420.0, 320.0), Modifiers::NONE);
        assert!(screen.hand.has("40 × 40"), "{:?}", screen.hand.texts);
        for n in [6, 6, 3] {
            screen.press_with(Key::Z, Modifiers::COMMAND);
            screen.show(vec![]);
            assert_eq!(screen.count("[R]"), n, "{:?}", screen.hand.texts);
        }
    }

    #[test]
    fn copying_is_for_the_text_that_is_typed_or_marked() {
        let mut screen = Screen::new("copy-text");
        screen.click("New canvas");
        screen.draw(Key::T, [450.0, 300.0], [450.0, 300.0]);
        screen.show(vec![Event::Text("Hello".into())]);
        screen.press_with(Key::A, Modifiers::COMMAND);
        screen.show(vec![Event::Cut]);
        screen.show(vec![]);
        assert_eq!(screen.hand.copied.take().as_deref(), Some("Hello"));
        screen.show(vec![Event::Paste("Goodbye".into())]);
        screen.show(vec![]);
        assert!(screen.count("[T]") == 1 && screen.hand.has("Goodbye"), "{:?}", screen.hand.texts);
        screen.press(Key::Escape);
        screen.show(vec![]);

        // A text of a panel, marked with the mouse.
        let label = screen.hand.find("Text · ");
        screen.drag(label.left_center() + egui::vec2(1.0, 0.0), label.right_center() - egui::vec2(1.0, 0.0));
        screen.show(vec![Event::Copy]);
        screen.show(vec![]);
        let marked = screen.hand.copied.take().unwrap();
        assert!(marked.contains("ext · "), "{marked}");
        // Cutting copies it too, and leaves the layer alone.
        screen.show(vec![Event::Cut]);
        screen.show(vec![]);
        assert_eq!(screen.hand.copied.take(), Some(marked));
        assert_eq!(screen.count("[T]"), 1, "{:?}", screen.hand.texts);
        // Once the canvas or the list was clicked, it is the layer again.
        for at in [Pos2::new(455.0, 305.0), screen.hand.find("[T]").center()] {
            screen.click_with(at, Modifiers::NONE);
            screen.show(vec![Event::Copy]);
            screen.show(vec![]);
            let copied = screen.hand.copied.take().unwrap();
            assert!(copied.starts_with("Ponte layers "), "{copied}");
        }
    }

    #[test]
    fn windows_for_one_layer_do_not_take_several_for_the_page() {
        let mut screen = three_rectangles("one-layer");
        screen.click("Plugins…");
        assert!(screen.hand.has("Run on Rectangle"), "{:?}", screen.hand.texts);
        // From the list, because the window can be over the canvas.
        let rows: Vec<Pos2> = screen.hand.texts.iter().filter(|(t, _)| t.starts_with("[R]")).map(|(_, r)| r.center()).collect();
        screen.click_with(rows[0], Modifiers::NONE);
        screen.click_with(rows[1], Modifiers::COMMAND);
        assert!(screen.hand.has("2 layers") && screen.hand.has("Select only one layer to run on"), "{:?}", screen.hand.texts);
        assert!(!screen.hand.has("Run on the whole page"));
    }

    #[test]
    fn a_project_opens_its_design_or_asks_which_one() {
        let mut screen = Screen::new("project");
        let (folder, ctx) = (screen.dir.join("shop"), screen.hand.ctx.clone());
        screen.window.new_project(&folder);
        screen.show(vec![]);
        assert_eq!(screen.window.title, "Ponte — shop");
        assert!(folder.join("shop.ponte").is_file());
        // It is not there to be taken by another project.
        screen.click("Home");
        std::fs::write(folder.join("code.ts"), "").unwrap();
        screen.window.new_project(&folder);
        screen.show(vec![]);
        assert!(screen.window.design.is_none() && screen.hand.has("is there already"), "{:?}", screen.hand.texts);

        screen.window.start(Start::Path(folder.clone()), &ctx);
        screen.show(vec![]);
        assert_eq!(screen.window.title, "Ponte — shop");
        screen.click("Home");
        std::fs::copy(folder.join("shop.ponte"), folder.join("cart.ponte")).unwrap();
        screen.window.start(Start::Path(folder.clone()), &ctx);
        (0..2).for_each(|_| screen.show(vec![]));
        assert!(screen.window.design.is_none() && screen.hand.has("Which design?"));
        screen.click("cart.ponte");
        assert_eq!(screen.window.title, "Ponte — cart");
    }

    #[test]
    fn an_agent_gets_the_file_that_the_window_shows() {
        let mut screen = Screen::new("agent");
        let (fig, file, ctx) = (screen.dir.join("shop.fig"), screen.dir.join("shop.ponte"), screen.hand.ctx.clone());
        let frame = Node::new(2, Some(1), "FRAME").pair("size", 100.0, 40.0);
        write_fig(&fig, vec![Node::new(1, None, "CANVAS"), frame]);
        screen.window.start(Start::Path(fig), &ctx);
        screen.show(vec![]);
        // Without a file, nothing that an agent saves could be shown.
        screen.click("Claude Code");
        assert!(screen.hand.has("Save this design first") && !screen.hand.has("mcp add"), "{:?}", screen.hand.texts);
        assert!(!file.exists());
        screen.click("Save the design");
        assert!(file.is_file());
        assert!(screen.hand.has(&format!("mcp --edits {}", file.display())), "{:?}", screen.hand.texts);
        screen.click("Close");

        let open = |path: &Path| ponte_doc::Document::open(path, None, Box::new(ponte_render::SkiaTextMeasurer)).unwrap().document;
        let mut agent = open(&file);
        let guid = Guid { session_id: 1, local_id: 2 };
        agent.edit(&Edit::Name { guid, name: "Checkout".into() }).unwrap();
        agent.save(&file).unwrap();
        // It looks once a second.
        (0..15).for_each(|_| screen.show(vec![]));
        assert!(screen.hand.has("Checkout"), "{:?}", screen.hand.texts);
        // What is done here afterwards goes into the same file.
        screen.press(Key::R);
        screen.drag(Pos2::new(400.0, 200.0), Pos2::new(500.0, 300.0));
        screen.press_with(Key::S, Modifiers::COMMAND);
        assert_eq!(open(&file).layer_count(), agent.layer_count() + 1);
        assert!(!screen.dir.join("shop-2.ponte").exists());

        // An agent that made the file again would take the place of what is only here.
        std::fs::remove_file(&file).unwrap();
        screen.drag(Pos2::new(700.0, 800.0), Pos2::new(700.0, 800.0));
        screen.click("Claude Code");
        assert!(screen.hand.has("Save this design first") && !screen.hand.has("mcp add"), "{:?}", screen.hand.texts);
    }

    #[test]
    fn an_agent_gets_the_whole_path() {
        let mut screen = Screen::new("whole-path");
        let (folder, ctx) = (screen.dir.join("shop"), screen.hand.ctx.clone());
        screen.window.new_project(&folder);
        screen.show(vec![]);
        screen.click("Home");
        // As in a terminal. An agent starts in another folder.
        let up: PathBuf = std::env::current_dir().unwrap().ancestors().skip(1).map(|_| "..").collect();
        let file = up.join(folder.join("shop.ponte").strip_prefix("/").unwrap());
        screen.window.start(Start::Path(file), &ctx);
        screen.show(vec![]);
        screen.click("Claude Code");
        assert!(screen.hand.has("mcp --edits /"), "{:?}", screen.hand.texts);
    }

    #[test]
    fn keys_are_for_the_window_that_was_used_last() {
        let mut screen = Screen::new("keys");
        screen.click("New canvas");
        let layers = |screen: &Screen| screen.hand.texts.iter().filter(|(t, _)| t.starts_with("[R]")).count();
        let draw = |screen: &mut Screen, x: f32| {
            screen.press(Key::R);
            screen.drag(Pos2::new(x, 600.0), Pos2::new(x + 40.0, 640.0));
        };
        (0..3).for_each(|i| draw(&mut screen, 850.0 + 60.0 * i as f32));
        assert_eq!(layers(&screen), 3, "{:?}", screen.hand.texts);

        for (button, inside, left) in [("Send to code…", "No folder yet", 2), ("Plugins…", "No plugin yet", 1)] {
            screen.click(button);
            assert!(screen.hand.has(inside), "{:?}", screen.hand.texts);
            [Key::Backspace, Key::Delete, Key::F].into_iter().for_each(|key| screen.press(key));
            screen.click(inside);
            screen.press(Key::Backspace);
            assert_eq!(layers(&screen), left + 1, "{button}: {:?}", screen.hand.texts);
            // Back to the design, with the window still there.
            screen.click("[R]");
            screen.press(Key::Backspace);
            screen.show(vec![]);
            assert_eq!(layers(&screen), left, "{button}: {:?}", screen.hand.texts);
            assert!(screen.hand.has(inside));
        }
        // The tools are for the design, too.
        screen.click("Plugins…");
        screen.click("Move");
        draw(&mut screen, 970.0);
        assert_eq!(layers(&screen), 2, "{:?}", screen.hand.texts);

        // Nothing changes behind a question.
        screen.window.several = Some((screen.dir.clone(), vec![screen.dir.join("shop.ponte")]));
        (0..2).for_each(|_| screen.show(vec![]));
        assert!(screen.hand.has("Which design?"));
        screen.press(Key::Backspace);
        screen.show(vec![]);
        assert_eq!(layers(&screen), 2, "{:?}", screen.hand.texts);
        // This would take the last layer back.
        screen.press_with(Key::Z, Modifiers::COMMAND);
        screen.show(vec![]);
        assert_eq!(layers(&screen), 2, "{:?}", screen.hand.texts);
        screen.click("Cancel");
        screen.click("[R]");
        screen.press(Key::Backspace);
        screen.show(vec![]);
        assert_eq!(layers(&screen), 1, "{:?}", screen.hand.texts);
    }

    #[test]
    fn a_project_keeps_its_folder_with_a_new_export() {
        let mut screen = Screen::new("new-export");
        let folder = screen.dir.join("shop");
        std::fs::create_dir_all(&folder).unwrap();
        let (fig, file) = (folder.join("shop.fig"), folder.join("shop.ponte"));
        let write = |width| {
            let frame = Node::new(2, Some(1), "FRAME").pair("size", width, 40.0);
            write_fig(&fig, vec![Node::new(1, None, "CANVAS"), frame]);
        };
        write(100.0);
        let measurer = Box::new(ponte_render::SkiaTextMeasurer);
        ponte_doc::Document::open(&fig, None, measurer).unwrap().document.save(&file).unwrap();
        write(120.0);
        screen.window.several = Some((folder.clone(), vec![file]));
        (0..2).for_each(|_| screen.show(vec![]));
        screen.click("shop.ponte");
        screen.click("Use the new export");
        assert!(screen.window.design.is_some() && screen.window.blocked.is_none(), "{:?}", screen.hand.texts);
        assert_eq!(screen.folder_for_code(), Some(folder.clone()));
        assert_eq!(screen.window.recent.existing(), [folder]);
    }

    #[test]
    fn the_folder_of_a_project_is_for_its_designs_only() {
        let mut screen = Screen::new("folders");
        let ctx = screen.hand.ctx.clone();
        let (shop, own) = (screen.dir.join("shop"), screen.dir.join("own"));
        screen.window.new_project(&shop);
        screen.show(vec![]);
        assert_eq!(screen.folder_for_code(), Some(shop.clone()));
        // Straight from the project, and through the start screen.
        screen.window.start(Start::NewCanvas, &ctx);
        assert_eq!(screen.folder_for_code(), None);
        screen.window.start(Start::Path(shop.clone()), &ctx);
        screen.show(vec![]);
        assert_eq!(screen.folder_for_code(), Some(shop.clone()));
        screen.click("Home");
        screen.click("New canvas");
        assert_eq!(screen.folder_for_code(), None);

        // A folder that was chosen for a design without a project stays, also after a project.
        screen.window.system.send.folder = Some(own.clone());
        screen.window.design = None;
        for start in [Start::NewCanvas, Start::Path(shop.clone()), Start::NewCanvas] {
            let expected = if matches!(start, Start::Path(_)) { &shop } else { &own };
            screen.window.start(start, &ctx);
            assert_eq!(screen.folder_for_code().as_ref(), Some(expected));
        }
    }
}
