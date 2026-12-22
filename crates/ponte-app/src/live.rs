//! The switch between the design and the real components, and what belongs to it.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use egui::{Color32, CornerRadius, Painter, Rect as EguiRect, Sense, Stroke, StrokeKind, Vec2};
use ponte_code::{read_code_connect, CodeConnectConfig, DesignSystemWorkspace};
use ponte_core::{Guid, Rect};
use ponte_fig::{FigDocument, LibraryIndex};
use ponte_live::{CopyState, LiveCopy, LivePage, Picture};
use ponte_render::{DecodedPicture, LivePicture, LivePictures};

use crate::app::draw_pill;

const AMBER: Color32 = Color32::from_rgb(245, 158, 11);
const RED: Color32 = Color32::from_rgb(248, 113, 113);
const GRAY: Color32 = Color32::from_rgb(140, 140, 150);
/// Copies narrower than this on screen get an outline without a label. The label goes above those
/// that are not high enough.
const LABEL_WIDTH: f32 = 90.0;
const LABEL_HEIGHT: f32 = 24.0;
const LINKS_CHECK: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Design,
    Live,
    /// The design on the left of a line that can be dragged, and the live components on the right.
    Compare,
}

/// What stays the same when another design is opened.
#[derive(Debug, Clone)]
pub struct LiveSettings {
    /// A running Storybook, or the folder of a built one.
    pub from: String,
    /// The Code Connect file with the links between design and code.
    pub links: Option<PathBuf>,
    /// Whether to show live components right away.
    pub start: bool,
}

/// What part of the page is on screen.
pub struct Shown {
    pub page: Guid,
    pub view: Rect,
    /// Screen pixels per pixel of the design.
    pub scale: f32,
    /// Differs after every edit.
    pub edits: u64,
    /// The design is still moving under the pointer.
    pub is_moving: bool,
}

#[derive(Default)]
pub struct Changes {
    pub redraw: bool,
    /// More, or something else, is known of the code.
    pub code: bool,
}

pub struct LiveView {
    pub view: View,
    settings: LiveSettings,
    /// The links that do not come from the links file.
    other_links: CodeConnectConfig,
    links_seen: Option<SystemTime>,
    links_error: Option<String>,
    next_links_check: f64,
    page: Option<LivePage>,
    decoder: Option<Decoder>,
    error: Option<String>,
    found_for: Option<(Guid, u64)>,
    pictures: LivePictures,
    /// `pictures` is out of date.
    outdated: bool,
    /// Where the line of [`View::Compare`] is, from 0 to 1.
    split: f32,
    marks: bool,
}

/// Decodes pictures beside the app, so that large ones do not hold up the canvas.
struct Decoder {
    ask: Sender<(Arc<Picture>, f32)>,
    done: Receiver<(Arc<Picture>, Option<DecodedPicture>)>,
    known: HashMap<*const Picture, Decoding>,
}

struct Decoding {
    /// Keeps the address, which names it.
    _source: Arc<Picture>,
    /// `None` until it is decoded, or if it cannot be.
    picture: Option<Rc<LivePicture>>,
    used: bool,
}

impl Decoder {
    fn start(ctx: egui::Context) -> Self {
        let (ask, asked) = channel::<(Arc<Picture>, f32)>();
        let (send, done) = channel();
        // Ends with `ask`.
        std::thread::spawn(move || {
            for (source, scale) in asked {
                let picture = DecodedPicture::new(&source.png, source.component, scale);
                let _ = send.send((source, picture));
                ctx.request_repaint();
            }
        });
        Self { ask, done, known: HashMap::new() }
    }

    /// Whether there are new pictures.
    fn receive(&mut self) -> bool {
        let mut any = false;
        for (source, picture) in self.done.try_iter() {
            if let Some(known) = self.known.get_mut(&Arc::as_ptr(&source)) {
                known.picture = picture.map(|p| Rc::new(p.into()));
                any = true;
            }
        }
        any
    }

    /// `None` while it is decoded.
    fn get(&mut self, source: &Arc<Picture>, scale: f32) -> Option<Rc<LivePicture>> {
        let known = self.known.entry(Arc::as_ptr(source)).or_insert_with(|| {
            // The thread only ends together with this.
            let _ = self.ask.send((source.clone(), scale));
            Decoding { _source: source.clone(), picture: None, used: true }
        });
        known.used = true;
        known.picture.clone()
    }

    /// Forgets what [`Decoder::get`] was not called for since the last time.
    fn forget_unused(&mut self) {
        self.known.retain(|_, known| std::mem::take(&mut known.used));
    }
}

impl LiveView {
    /// `ws` holds every link except those of the links file.
    pub fn new(settings: LiveSettings, ws: &DesignSystemWorkspace) -> Self {
        Self {
            view: if settings.start { View::Live } else { View::Design },
            settings,
            other_links: ws.code_connect.clone(),
            links_seen: None,
            links_error: None,
            next_links_check: 0.0,
            page: None,
            decoder: None,
            error: None,
            found_for: None,
            pictures: LivePictures::default(),
            outdated: false,
            split: 0.5,
            marks: true,
        }
    }

    pub fn settings(&self) -> LiveSettings {
        LiveSettings { start: self.view != View::Design, ..self.settings.clone() }
    }

    /// What to draw in place of the design's components, in a view of the given width.
    pub fn pictures(&mut self, width: f32) -> Option<&LivePictures> {
        self.pictures.right_of = match self.view {
            View::Design => return None,
            View::Live => None,
            View::Compare => Some(self.split * width),
        };
        Some(&self.pictures)
    }

    /// Ends the browser. The canvas shows the design again.
    fn disconnect(&mut self) {
        self.page = None;
        self.decoder = None;
        self.found_for = None;
        self.pictures.pictures.clear();
        self.outdated = true;
    }

    fn connect(&mut self, ctx: &egui::Context) {
        self.disconnect();
        self.error = None;
        match self.settings.from.trim().parse() {
            Ok(location) => {
                self.decoder = Some(Decoder::start(ctx.clone()));
                let ctx = ctx.clone();
                self.page = Some(LivePage::start(location, move || ctx.request_repaint()));
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    /// Follows the links file, the code and the design.
    pub fn update(
        &mut self,
        ctx: &egui::Context,
        doc: &FigDocument,
        libs: &LibraryIndex,
        ws: &mut DesignSystemWorkspace,
        shown: Option<&Shown>,
    ) -> Changes {
        let links = self.follow_links(ctx, ws);
        if self.view != View::Design && self.page.is_none() && self.error.is_none() {
            self.connect(ctx);
        }
        let mut changes = Changes { code: links, redraw: std::mem::take(&mut self.outdated) };
        let Some(page) = &mut self.page else {
            return changes;
        };
        let update = page.update();
        if let Some(why) = update.stopped {
            self.disconnect();
            self.error = Some(why);
            return changes;
        }
        changes.redraw |= update.redraw | self.decoder.as_mut().is_some_and(Decoder::receive);
        let (Some(shown), false) = (shown, self.view == View::Design) else {
            self.outdated = changes.redraw;
            return changes;
        };
        let now = Some((shown.page, shown.edits));
        if links || (self.found_for != now && !shown.is_moving) {
            self.found_for = now;
            page.design_changed();
        }
        if page.find_stories(doc, libs, ws, shown.page) {
            changes = Changes { redraw: true, code: true };
        }
        page.show(doc, shown.view, shown.scale);
        if changes.redraw {
            self.choose_pictures();
        }
        changes
    }

    /// Decides what the canvas draws. A picture stays until the next one is decoded.
    fn choose_pictures(&mut self) {
        let (Some(page), Some(decoder)) = (&self.page, &mut self.decoder) else {
            return;
        };
        let mut before = std::mem::take(&mut self.pictures.pictures);
        for copy in page.copies() {
            let Some((source, scale)) = page.picture(copy) else {
                continue;
            };
            if let Some(picture) = decoder.get(source, scale).or_else(|| before.remove(&copy.guid)) {
                self.pictures.pictures.insert(copy.guid, picture);
            }
        }
        decoder.forget_unused();
    }

    /// Reads the links file when it was saved. Returns whether other links are used now.
    fn follow_links(&mut self, ctx: &egui::Context, ws: &mut DesignSystemWorkspace) -> bool {
        let Some(path) = &self.settings.links else {
            return false;
        };
        ctx.request_repaint_after(LINKS_CHECK);
        let now = ctx.input(|i| i.time);
        if now < self.next_links_check {
            return false;
        }
        self.next_links_check = now + LINKS_CHECK.as_secs_f64();
        let saved = fs::metadata(path).and_then(|m| m.modified()).ok();
        if saved.is_some() && saved == self.links_seen {
            return false;
        }
        self.links_seen = saved;
        match read_code_connect(path) {
            Ok(links) => {
                ws.code_connect = self.other_links.clone();
                ws.code_connect.merge(links);
                self.links_error = None;
                true
            }
            // The links from before stay.
            Err(e) => {
                self.links_error = Some(e.to_string());
                false
            }
        }
    }

    /// The bar under the toolbar while live components are shown.
    pub fn bar(&mut self, ui: &mut egui::Ui) {
        if self.view == View::Design {
            return;
        }
        let ctx = ui.ctx().clone();
        egui::Panel::top("ponte_live").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label("Storybook");
                let field = egui::TextEdit::singleline(&mut self.settings.from)
                    .hint_text("http://localhost:6006")
                    .desired_width(220.0);
                let entered = ui.add(field).lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let mut connect = ui.button("Connect").clicked() || entered;
                let folder = ui.button("Built folder…");
                if folder.on_hover_text("The folder that `storybook build` makes").clicked()
                    && let Some(folder) = rfd::FileDialog::new().set_title("Choose a built Storybook").pick_folder()
                {
                    self.settings.from = folder.display().to_string();
                    connect = true;
                }
                if connect {
                    self.connect(&ctx);
                }
                ui.separator();
                let name = self.settings.links.as_ref().and_then(|p| p.file_name());
                let label = name.map_or("Links file…".into(), |n| format!("Links: {}", n.to_string_lossy()));
                let links = ui.button(label).on_hover_text(
                    "Which component of the design is which in the code (Code Connect). \
                     Saved changes are used at once.",
                );
                if links.clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .set_title("Choose the links between design and code")
                        .add_filter("Code Connect (.json)", &["json"])
                        .pick_file()
                {
                    self.settings.links = Some(path);
                    self.links_seen = None;
                    self.next_links_check = 0.0;
                }
                ui.checkbox(&mut self.marks, "Mark what is not live");
                ui.separator();
                match (&self.error, &self.page) {
                    (Some(why), _) => ui.colored_label(RED, why),
                    (None, Some(page)) if page.is_connected() => ui.label(summary(page)),
                    _ => ui.label("Connecting…"),
                };
                if let Some(why) = &self.links_error {
                    ui.colored_label(RED, why);
                }
            });
        });
    }

    /// The line between design and live components. Returns whether it moved.
    pub fn split_line(&mut self, ui: &mut egui::Ui, canvas: EguiRect) -> bool {
        if self.view != View::Compare {
            return false;
        }
        let line = |split: f32| canvas.min.x + split * canvas.width();
        let handle = EguiRect::from_center_size(
            egui::pos2(line(self.split), canvas.center().y),
            Vec2::new(12.0, canvas.height()),
        );
        let drag = ui.interact(handle, egui::Id::unique("ponte_split"), Sense::drag());
        let drag = drag.on_hover_and_drag_cursor(egui::CursorIcon::ResizeHorizontal);
        let mut moved = false;
        if drag.dragged()
            && let Some(at) = drag.interact_pointer_pos()
        {
            let split = ((at.x - canvas.min.x) / canvas.width().max(1.0)).clamp(0.0, 1.0);
            moved = split != self.split;
            self.split = split;
        }
        let x = line(self.split);
        let painter = ui.painter().with_clip_rect(canvas);
        painter.vline(x, canvas.y_range(), Stroke::new(2.0, Color32::WHITE));
        painter.circle_filled(egui::pos2(x, canvas.center().y), 6.0, Color32::WHITE);
        let dark = Color32::from_rgb(60, 60, 68);
        draw_pill(&painter, egui::pos2(x - 32.0, canvas.min.y + 16.0), "Design", dark);
        draw_pill(&painter, egui::pos2(x + 26.0, canvas.min.y + 16.0), "Live", dark);
        moved
    }

    /// Outlines on every copy that is not live. `painter` covers the canvas.
    pub fn paint_marks(&self, painter: &Painter, doc: &FigDocument, to_screen: impl Fn(Rect) -> EguiRect) {
        let (Some(page), true) = (&self.page, self.marks && self.view != View::Design) else {
            return;
        };
        let mut clip = painter.clip_rect();
        if self.view == View::Compare {
            clip.min.x += self.split * clip.width();
        }
        let painter = &painter.with_clip_rect(clip);
        for copy in page.copies() {
            let Some(node) = doc.get_node(&copy.guid) else {
                continue;
            };
            let rect = to_screen(node.abs_bounds);
            if !rect.intersects(clip) {
                continue;
            }
            let (color, filled, label) = match page.state(copy) {
                CopyState::Live => match page.sizes(doc, copy).filter(|s| s.differ()) {
                    Some(_) => (AMBER, false, "Other size"),
                    None => continue,
                },
                // The bar says so when a picture is only out of date.
                CopyState::Loading if page.picture(copy).is_some() => continue,
                CopyState::Loading => (GRAY, false, "Loading…"),
                CopyState::Unlinked(_) => (AMBER, true, "Not linked"),
                CopyState::Failed(_) => (RED, true, "Error"),
            };
            if filled {
                painter.rect_filled(rect, CornerRadius::ZERO, color.gamma_multiply(0.12));
            }
            painter.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0, color), StrokeKind::Inside);
            if rect.width() >= LABEL_WIDTH {
                let y = if rect.height() >= LABEL_HEIGHT { 12.0 } else { -12.0 };
                let place = rect.min + Vec2::new(38.0, y);
                draw_pill(painter, place, label, color.lerp_to_gamma(Color32::BLACK, 0.45));
            }
        }
    }

    /// What is known of the selected layer, for the inspector.
    pub fn inspect(&self, ui: &mut egui::Ui, doc: &FigDocument, guid: Guid) {
        let Some(page) = self.page.as_ref().filter(|_| self.view != View::Design) else {
            return;
        };
        let Some(copy) = page.copy(guid) else {
            return;
        };
        ui.label(egui::RichText::new("Live component").strong());
        match page.state(copy) {
            CopyState::Live => {}
            CopyState::Loading => _ = ui.label("Loading…"),
            CopyState::Unlinked(why) => _ = ui.colored_label(AMBER, format!("Not linked: {why}")),
            CopyState::Failed(why) => _ = ui.colored_label(RED, why),
        }
        if let Some(sizes) = page.sizes(doc, copy) {
            if sizes.differ() {
                ui.colored_label(AMBER, format!("Probably not the same component: {sizes}"));
            } else {
                ui.small(sizes.to_string());
            }
        }
        if let Some(pick) = pick(copy) {
            ui.small(format!("Story: {}", pick.story));
            for (name, value) in &pick.args {
                ui.small(format!("{name} = {value}"));
            }
            for (name, value) in &pick.unmatched {
                ui.colored_label(AMBER, format!("Not in the code: {name} = {value}"));
            }
        }
        ui.separator();
    }
}

fn pick(copy: &LiveCopy) -> Option<&ponte_live::Choice> {
    Some(&copy.link.as_ref()?.picks.first()?.choice)
}

fn summary(page: &LivePage) -> String {
    let [mut live, mut loading, mut unlinked, mut failed] = [0; 4];
    for copy in page.copies() {
        match page.state(copy) {
            CopyState::Live => live += 1,
            CopyState::Loading => loading += 1,
            CopyState::Unlinked(_) => unlinked += 1,
            CopyState::Failed(_) => failed += 1,
        }
    }
    let mut parts = vec![format!("{live} of {} components live", page.copies().len())];
    for (count, what) in [(unlinked, "not linked"), (failed, "with an error"), (loading, "loading")] {
        if count > 0 {
            parts.push(format!("{count} {what}"));
        }
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_used_as_soon_as_they_are_saved() {
        let path = std::env::temp_dir().join(format!("ponte-links-{}.json", std::process::id()));
        let settings = LiveSettings { from: String::new(), links: Some(path.clone()), start: false };
        let rule = |design: &str, code: &str| {
            format!(r#"{{ "figmaComponent": "{design}", "codeComponent": "{code}" }}"#)
        };
        let config = |rules: &[String]| format!(r#"{{ "rules": [{}] }}"#, rules.join(","));
        let mut ws = DesignSystemWorkspace::new();
        ws.code_connect = serde_json::from_str(&config(&[rule("Tag", "Badge")])).unwrap();
        let mut live = LiveView::new(settings, &ws);
        let ctx = egui::Context::default();
        let mut follow = |text: Option<String>| {
            if let Some(text) = text {
                fs::write(&path, text).unwrap();
                // Some file systems only know the second.
                live.links_seen = None;
            }
            live.next_links_check = 0.0;
            let new = live.follow_links(&ctx, &mut ws);
            let names = ws.code_connect.rules.iter().map(|r| r.code_component.clone());
            (new, live.links_error.is_some(), names.collect::<Vec<_>>().join(" "))
        };
        assert_eq!(follow(Some(config(&[rule("Card", "Poster")]))), (true, false, "Badge Poster".into()));
        assert_eq!(follow(None), (false, false, "Badge Poster".into()));
        assert_eq!(follow(Some("{ not finished".into())), (false, true, "Badge Poster".into()));
        assert_eq!(follow(Some(config(&[rule("Tag", "Chip")]))), (true, false, "Chip".into()));
        fs::remove_file(&path).unwrap();
        assert_eq!(follow(None), (false, true, "Chip".into()));
    }
}
