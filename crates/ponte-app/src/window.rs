//! The window: a start screen until a design is open, and opening another one.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, RichText};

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
    pub fn new(design: Option<PonteApp>, system: DesignSystem, recent: Recent) -> Self {
        Self {
            design,
            system,
            listed: recent.existing(),
            recent,
            error: None,
        }
    }

    fn open(&mut self, path: &Path, ctx: &egui::Context) {
        if self.design.as_mut().is_some_and(|d| !d.can_be_replaced()) {
            return;
        }
        match open_design(path, None, &self.system) {
            Ok((design, title)) => {
                self.recent.add(path);
                self.design = Some(design);
                self.error = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
            }
            Err(e) => self.report(format!("Can't open this design: {e}")),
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
        if let Some(path) = chosen.and_then(|path| path.or_else(choose_design)) {
            self.open(&path, &ctx);
            ctx.request_repaint();
        }
    }
}
