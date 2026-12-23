//! The window: a start screen until a design is open, and opening another one.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, RichText};
use ponte_core::PonteError;
use ponte_doc::Document;

use crate::app::{PonteApp, OPEN};
use crate::recent::Recent;
use crate::{open_design, DesignSystem};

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
    system: DesignSystem,
    recent: Recent,
    /// The recent designs that exist, looked up when the start screen appears.
    listed: Vec<PathBuf>,
    error: Option<String>,
    /// A `.ponte` whose design cannot be used as it is, until the user says which to use.
    blocked: Option<Blocked>,
}

pub struct Blocked {
    path: PathBuf,
    why: String,
    /// The design it refers to, when that was only exported again.
    new_export: Option<PathBuf>,
}

impl Blocked {
    /// What can be offered when `path` could not be opened, if anything.
    pub fn from(path: &Path, error: &PonteError) -> Option<Self> {
        let design = Document::design_of(path).ok()?;
        let new_export = ponte_doc::is_design_changed(error).then(|| design.clone());
        (new_export.is_some() || !design.is_file()).then(|| Self {
            path: path.to_path_buf(),
            why: error.to_string(),
            new_export,
        })
    }
}

fn is_design(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("fig") || e.eq_ignore_ascii_case("ponte"))
}

/// Ask for a file. The window waits meanwhile.
fn choose_design() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Open a design")
        .add_filter("Designs (.fig, .ponte)", &["fig", "ponte"])
        .pick_file()
}

impl Window {
    pub fn new(
        design: Option<PonteApp>,
        system: DesignSystem,
        recent: Recent,
        blocked: Option<Blocked>,
    ) -> Self {
        Self {
            design,
            system,
            listed: recent.existing(),
            recent,
            error: None,
            blocked,
        }
    }

    fn open(&mut self, path: &Path, fig: Option<&Path>, ctx: &egui::Context) {
        if self.design.as_mut().is_some_and(|d| !d.can_be_replaced()) {
            return;
        }
        if let Some(design) = &mut self.design {
            self.system.live = design.live_settings();
            self.system.send = design.send_settings();
        }
        match open_design(path, fig, &self.system) {
            Ok((mut design, title)) => {
                if fig.is_some() {
                    design.keep_new_export();
                }
                self.recent.add(path);
                self.design = Some(design);
                self.error = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
            }
            Err(e) => match Blocked::from(path, &e) {
                Some(blocked) => self.blocked = Some(blocked),
                None => self.report(format!("Can't open this design: {e}")),
            },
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
        if let Some(fig) = chosen {
            let path = blocked.path.clone();
            self.blocked = None;
            self.open(&path, Some(&fig), ctx);
            ctx.request_repaint();
        } else if close || modal.should_close() {
            self.blocked = None;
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
        let found = paths.iter().find(|p| is_design(p)).cloned();
        if found.is_none() && !paths.is_empty() {
            self.report("Drop a .fig or .ponte file".into());
        }
        found
    }

    /// Returns the design to open, or `None` inside to ask for one.
    fn start_screen(&self, ui: &mut egui::Ui) -> Option<Option<PathBuf>> {
        let mut chosen = None;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.25);
                ui.label(RichText::new("Ponte").size(34.0).strong());
                ui.add_space(18.0);
                let button = egui::Button::new(RichText::new("Open a design…").size(16.0));
                if ui.add(button.min_size(egui::vec2(180.0, 36.0))).clicked() {
                    chosen = Some(None);
                }
                ui.add_space(6.0);
                ui.weak("or drop a .fig or .ponte file here");
                if let Some(error) = &self.error {
                    ui.add_space(12.0);
                    ui.colored_label(Color32::from_rgb(255, 120, 110), error);
                }
                if !self.listed.is_empty() {
                    ui.add_space(28.0);
                    ui.label(RichText::new("Recent").strong());
                    for path in &self.listed {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        let link = ui.link(name).on_hover_text(path.display().to_string());
                        if link.clicked() {
                            chosen = Some(Some(path.clone()));
                        }
                    }
                }
            });
        });
        chosen
    }
}

impl eframe::App for Window {
    /// The browser behind live components must not outlive the window.
    fn on_exit(&mut self) {
        self.design = None;
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let mut chosen = self.dropped_file(&ctx).map(Some);
        if let Some(design) = &mut self.design {
            design.ui(ui, frame);
            if design.take_open_request() && design.can_be_replaced() {
                chosen = Some(None);
            }
        } else {
            if ctx.input_mut(|i| i.consume_shortcut(&OPEN)) {
                chosen = Some(None);
            }
            chosen = self.start_screen(ui).or(chosen);
        }
        self.offer_design(&ctx);
        if let Some(path) = chosen.and_then(|path| path.or_else(choose_design)) {
            self.open(&path, None, &ctx);
            ctx.request_repaint();
        }
    }
}
