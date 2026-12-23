//! The switch between the design and the real components, and what belongs to it.

use std::collections::HashMap;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use egui::{Color32, ColorImage, CornerRadius, Painter, Rect as EguiRect, Sense, Stroke, StrokeKind, Vec2};
use ponte_code::{read_code_connect, CodeConnectConfig, DesignSystemWorkspace};
use ponte_core::{Guid, Rect, Result};
use ponte_fig::{FigDocument, LibraryIndex};
use ponte_live::{
    variant_title, CopyState, LiveCopy, LivePage, LiveVariants, Picture, PictureOptions, Prop, StoryDetails,
};
use ponte_render::{looks_different, DecodedPicture, LivePicture, LivePictures, SheetCell, SheetPlan};
use serde_json::{Map, Value};

use crate::app::draw_pill;

const AMBER: Color32 = Color32::from_rgb(245, 158, 11);
const RED: Color32 = Color32::from_rgb(248, 113, 113);
const GRAY: Color32 = Color32::from_rgb(140, 140, 150);
/// Copies narrower than this on screen get an outline without a label. The label goes above those
/// that are not high enough.
const LABEL_WIDTH: f32 = 90.0;
const LABEL_HEIGHT: f32 = 24.0;
const LINKS_CHECK: Duration = Duration::from_secs(1);
/// How long a frame may work on the window with all variants. The rest follows in the next ones.
const VARIANTS_WORK: Duration = Duration::from_millis(8);
/// The sheet is not drawn more often than this while pictures arrive.
const SHEET_PAUSE: Duration = Duration::from_millis(500);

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
    /// The page and the edits that the stories were found for. `None` when all are to be found again,
    /// which waits while the design is shown.
    found_for: Option<(Guid, u64)>,
    pictures: LivePictures,
    /// `pictures` is out of date.
    outdated: bool,
    /// Where the line of [`View::Compare`] is, from 0 to 1.
    split: f32,
    marks: bool,
    variants: Option<VariantsWindow>,
}

/// All variants of the component that `copy` is a copy of.
struct VariantsWindow {
    copy: Guid,
    /// The variants as designed, and what they were drawn from.
    designs: HashMap<Guid, (DrawnFrom, Option<Rc<LivePicture>>)>,
    live: HashMap<Guid, Rc<LivePicture>>,
    /// How much each design differs from the live picture next to it.
    compared: HashMap<Guid, (Same, Same, f32)>,
    /// The rows of the sheet from the top.
    sheet: Option<Vec<SheetRow>>,
    /// What the sheet shows, and its width and scale.
    drawn: (Vec<Cell>, f32, f32),
    next_sheet: f64,
}

/// The changes of the components, the scale and the pixels per point.
type DrawnFrom = (u64, f32, f32);

/// Equal only if it is the very same picture.
#[derive(Clone)]
struct Same(Rc<LivePicture>);

impl PartialEq for Same {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// What the sheet shows of a variant.
#[derive(PartialEq)]
struct Cell {
    title: String,
    notes: Vec<String>,
    difference: Option<f32>,
    design: Option<Same>,
    live: Option<Same>,
    missing: String,
}

/// A row of the sheet. Only the rows that can be seen have a picture, because one of everything takes
/// long to draw and is too small to read.
struct SheetRow {
    /// Which cells it shows.
    cells: Range<usize>,
    /// Its place on the sheet in points.
    top: f32,
    size: [f32; 2],
    picture: Option<std::result::Result<egui::TextureHandle, String>>,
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
            variants: None,
        }
    }

    pub fn settings(&self) -> LiveSettings {
        LiveSettings { start: self.view != View::Design, ..self.settings.clone() }
    }

    pub fn links(&self) -> Option<&Path> {
        self.settings.links.as_deref()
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
        page.show_variants(self.variants.as_ref().map(|v| v.copy));
        let now = Some((shown.page, shown.edits));
        if self.found_for != now && !shown.is_moving {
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
        if let (Some(window), Some(variants)) = (&mut self.variants, page.variants()) {
            let mut before = std::mem::take(&mut window.live);
            for copy in &variants.copies {
                let picture = page.picture(copy).and_then(|(source, scale)| decoder.get(source, scale));
                if let Some(picture) = picture.or_else(|| before.remove(&copy.guid)) {
                    window.live.insert(copy.guid, picture);
                }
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
                self.found_for = None;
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
    pub fn bar(&mut self, ui: &mut egui::Ui, doc: &FigDocument) {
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
                    (None, Some(page)) if page.is_connected() => ui.label(summary(page, doc)),
                    _ => ui.label("Connecting…"),
                };
                if let Some(why) = self.page.as_ref().and_then(LivePage::paused) {
                    ui.colored_label(RED, format!("No changes are shown until this is put right: {why}"));
                }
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

    /// The selected copy: how it fits the design, and its props to try out.
    pub fn inspect(&mut self, ui: &mut egui::Ui, doc: &FigDocument, guid: Guid) {
        let Some(page) = self.page.as_mut().filter(|_| self.view != View::Design) else {
            return;
        };
        let Some(copy) = page.copy(guid) else {
            return;
        };
        let state = page.state(copy);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Live component").strong());
            // On a line of its own, it would move the fields below while someone clicks on them.
            if state == CopyState::Loading {
                ui.small("Loading…");
            }
        });
        match state {
            CopyState::Live | CopyState::Loading => {}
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
        if let Some(missing) = pick(copy).and_then(|pick| pick.missing()) {
            ui.colored_label(AMBER, missing);
        }
        let is_changed = page.is_changed(copy);
        let edited = edit_props(ui, page, copy);
        let mut reset = false;
        ui.horizontal(|ui| {
            if ui.button("All variants…").clicked() && self.variants.as_ref().is_none_or(|v| v.copy != guid) {
                self.variants = Some(VariantsWindow::new(guid));
                ui.ctx().request_repaint();
            }
            reset = is_changed && ui.button("Reset to the design").clicked();
        });
        if is_changed {
            ui.small("Only this picture is changed, not the design or the code.");
        }
        if reset || edited.is_some() {
            page.change(guid, edited.filter(|_| !reset));
            self.outdated = true;
            ui.ctx().request_repaint();
        }
        ui.separator();
    }

    /// The window with all variants. `changes` differs after every edit inside a component. `draw`
    /// gives a layer of the design at a scale, for some pixels per point and with a margin.
    pub fn variants_window(
        &mut self,
        ctx: &egui::Context,
        doc: &FigDocument,
        changes: u64,
        mut draw: impl FnMut(Guid, f32, f32, f32) -> Option<LivePicture>,
    ) {
        let Some(page) = self.page.as_ref().filter(|_| self.view != View::Design) else {
            return;
        };
        let Some(window) = &mut self.variants else {
            return;
        };
        let name = page.variants().map_or("Variants".into(), |v| format!("Variants of {}", v.set.name));
        let mut open = true;
        let frame = egui::Window::new(name)
            .id(egui::Id::unique("ponte_variants"))
            .open(&mut open)
            .default_pos(ctx.content_rect().min + Vec2::new(256.0, 80.0))
            .default_size([860.0, 560.0])
            .collapsible(false);
        frame.show(ctx, |ui| {
            let Some(variants) = page.variants() else {
                ui.label(if page.copy(window.copy).is_some() { "Loading…" } else { "This copy is gone." });
                return;
            };
            let is_current = window.can_work(ctx) && {
                let (scale, dpr) = (variants.set.scale, ctx.pixels_per_point());
                let margin = PictureOptions::default().margin;
                let guids: Vec<Guid> = variants.copies.iter().map(|c| c.guid).collect();
                let is_done =
                    window.catch_up(&guids, (changes, scale, dpr), |guid| draw(guid, scale, dpr, margin));
                if !is_done {
                    ctx.request_repaint();
                }
                is_done
            };
            let fits = |c: &&LiveCopy| pick(c).is_some_and(|p| p.unmatched.is_empty());
            let found = variants.copies.iter().filter(fits).count();
            ui.label(format!("{found} of {} variants are in the code", variants.copies.len()));
            let compared: Vec<f32> = variants.copies.iter().filter_map(|c| window.difference(c)).collect();
            let other = compared.iter().filter(|share| looks_different(**share).is_some()).count();
            ui.label(format!("{other} of {} compared variants look different", compared.len()));
            for (what, which) in variants.differences.lines() {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(AMBER, format!("{what}:"));
                    ui.label(which);
                });
            }
            ui.separator();
            egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                if is_current {
                    let cells = window.cells(page, doc, variants);
                    window.draw(ctx, cells, ui.available_width());
                }
                window.show_sheet(ui);
            });
        });
        if !open {
            self.variants = None;
        }
    }
}

impl VariantsWindow {
    fn new(copy: Guid) -> Self {
        Self {
            copy,
            designs: HashMap::new(),
            live: HashMap::new(),
            compared: HashMap::new(),
            sheet: None,
            drawn: (Vec::new(), 0.0, 0.0),
            next_sheet: 0.0,
        }
    }

    /// While someone holds a slider, the sheet waits for what comes of it.
    fn can_work(&self, ctx: &egui::Context) -> bool {
        self.sheet.is_none() || !ctx.egui_is_using_pointer()
    }

    /// Draws the designs that may have changed, and compares the pictures that did. Returns whether
    /// it is done, or has to go on in the next frame.
    fn catch_up(
        &mut self,
        variants: &[Guid],
        from: DrawnFrom,
        mut draw: impl FnMut(Guid) -> Option<LivePicture>,
    ) -> bool {
        let start = Instant::now();
        for guid in variants {
            if start.elapsed() > VARIANTS_WORK {
                return false;
            }
            let last = self.designs.get(guid);
            if last.is_none_or(|(seen, _)| *seen != from) {
                let last = last.and_then(|(_, picture)| picture.clone());
                let new = draw(*guid).map(Rc::new);
                // Most look as before. Their comparison stays.
                let same = last.filter(|last| new.as_ref().is_some_and(|new| last.is_same(new)));
                self.designs.insert(*guid, (from, same.or(new)));
            }
            let design = self.designs.get(guid).and_then(|(_, picture)| picture.clone()).map(Same);
            let (Some(design), Some(live)) = (design, self.live.get(guid).cloned().map(Same)) else {
                self.compared.remove(guid);
                continue;
            };
            if self.compared.get(guid).is_none_or(|(d, l, _)| *d != design || *l != live) {
                let share = design.0.difference(&live.0);
                self.compared.insert(*guid, (design, live, share));
            }
        }
        true
    }

    fn difference(&self, copy: &LiveCopy) -> Option<f32> {
        self.compared.get(&copy.guid).map(|(_, _, share)| *share)
    }

    fn cells(&self, page: &LivePage, doc: &FigDocument, variants: &LiveVariants) -> Vec<Cell> {
        let cells = variants.copies.iter().zip(&variants.set.variants).map(|(copy, variant)| {
            let size = page.sizes(doc, copy).filter(|s| s.differ()).map(|s| format!("Other size: {s}"));
            Cell {
                title: variant_title(&variant.uses[0].variants),
                notes: pick(copy).and_then(|p| p.missing()).into_iter().chain(size).collect(),
                difference: self.difference(copy),
                design: self.designs.get(&copy.guid).and_then(|(_, picture)| picture.clone()).map(Same),
                live: self.live.get(&copy.guid).cloned().map(Same),
                missing: match page.state(copy) {
                    CopyState::Live | CopyState::Loading => "Loading…".into(),
                    CopyState::Unlinked(why) | CopyState::Failed(why) => why,
                },
            }
        });
        cells.collect()
    }

    /// Takes over what the sheet shows if it is something else now. Returns whether it is.
    fn draw(&mut self, ctx: &egui::Context, cells: Vec<Cell>, width: f32) -> bool {
        let dpr = ctx.pixels_per_point();
        let (drawn, drawn_width, drawn_dpr) = &self.drawn;
        let is_same = *drawn == cells && (width - drawn_width).abs() <= 8.0 && *drawn_dpr == dpr;
        if self.sheet.is_some() && is_same {
            return false;
        }
        let now = ctx.input(|i| i.time);
        if self.sheet.is_some() && now < self.next_sheet {
            ctx.request_repaint_after(Duration::from_secs_f64(self.next_sheet - now));
            return false;
        }
        self.next_sheet = now + SHEET_PAUSE.as_secs_f64();
        let mut before = self.sheet.take().unwrap_or_default().into_iter();
        let shown = sheet_cells(&cells);
        let plan = SheetPlan::new(&shown, width);
        let (mut rows, mut from) = (Vec::new(), 0);
        for (i, row) in plan.rows().enumerate() {
            let (cells_of_row, size) = (from..from + row.len(), plan.size(i..i + 1));
            let is_same = |old: &SheetRow| {
                old.size == size && *drawn_dpr == dpr && drawn.get(old.cells.clone()) == cells.get(cells_of_row.clone())
            };
            let picture = before.next().filter(is_same).and_then(|old| old.picture);
            from = cells_of_row.end;
            rows.push(SheetRow { cells: cells_of_row, top: plan.top(i), size, picture });
        }
        self.sheet = Some(rows);
        self.drawn = (cells, width, dpr);
        true
    }

    /// Shows the sheet, and draws the rows that came into view. Returns how many those are.
    fn show_sheet(&mut self, ui: &mut egui::Ui) -> usize {
        let Some(rows) = &mut self.sheet else {
            ui.label("Loading…");
            return 0;
        };
        let (cells, width, dpr) = &self.drawn;
        let size = rows.last().map_or(Vec2::ZERO, |last| Vec2::new(last.size[0], last.top + last.size[1]));
        let (sheet, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let place = |row: &SheetRow| {
            egui::Rect::from_min_size(sheet.min + Vec2::new(0.0, row.top), Vec2::from(row.size))
        };
        let mut new = Vec::new();
        for (i, row) in rows.iter_mut().enumerate() {
            if !ui.is_rect_visible(place(row)) {
                row.picture = None;
            } else if row.picture.is_none() {
                new.push(i);
            }
        }
        if !new.is_empty() {
            let shown = sheet_cells(cells);
            let plan = SheetPlan::new(&shown, *width);
            for i in &new {
                let picture = draw_row(&plan, *i, *dpr).map_err(|e| e.to_string());
                let load = |image| ui.ctx().load_texture("ponte_variants", image, egui::TextureOptions::LINEAR);
                rows[*i].picture = Some(picture.map(load));
            }
        }
        for row in rows.iter() {
            match &row.picture {
                Some(Ok(texture)) => egui::Image::new((texture.id(), Vec2::from(row.size))).paint_at(ui, place(row)),
                Some(Err(why)) => _ = ui.put(place(row), egui::Label::new(egui::RichText::new(why).color(RED))),
                None => {}
            }
        }
        new.len()
    }
}

fn sheet_cells(cells: &[Cell]) -> Vec<SheetCell<'_>> {
    let cells = cells.iter().map(|cell| SheetCell {
        title: cell.title.clone(),
        notes: cell.notes.clone(),
        difference: cell.difference,
        design: cell.design.as_ref().map(|p| &*p.0),
        live: cell.live.as_ref().map(|p| &*p.0),
        missing: cell.missing.clone(),
    });
    cells.collect()
}

fn draw_row(plan: &SheetPlan, row: usize, dpr: f32) -> Result<ColorImage> {
    let (pixels, rgba) = plan.draw(row..row + 1, dpr)?.rgba()?;
    Ok(ColorImage::from_rgba_unmultiplied(pixels, &rgba))
}

/// Fields for the story of a copy and its props. Returns what was chosen.
fn edit_props(ui: &mut egui::Ui, page: &LivePage, copy: &LiveCopy) -> Option<(String, Map<String, Value>)> {
    let (id, args) = copy.choice()?;
    let others = copy.link.iter().flat_map(|l| &l.stories);
    let others: Vec<(&str, &str)> =
        others.map(|other| (other.as_str(), page.story(other).map_or(other.as_str(), |s| &s.name))).collect();
    story_fields(ui, copy.guid, page.story(id)?, args, &others)
}

/// The same for a story with `args`. `stories` are the id and the name of each that can be chosen.
fn story_fields(
    ui: &mut egui::Ui,
    copy: Guid,
    story: &StoryDetails,
    args: &Map<String, Value>,
    stories: &[(&str, &str)],
) -> Option<(String, Map<String, Value>)> {
    let id = story.id.as_str();
    let mut chosen = None;
    // Otherwise egui counts what is above, and a field where someone types would become another one,
    // without the focus, when an error appears there.
    let place = egui::UiBuilder::new().scope_id(egui::Id::unique(("ponte_props", copy)));
    ui.scope_builder(place, |ui| {
        egui::Grid::new("props").num_columns(2).show(ui, |ui| {
            ui.label("Story");
            egui::ComboBox::from_id_salt("story").selected_text(&story.name).show_ui(ui, |ui| {
                for (other, name) in stories {
                    if ui.selectable_label(*other == id, *name).clicked() && *other != id {
                        chosen = Some((other.to_string(), Map::new()));
                    }
                }
            });
            ui.end_row();
            for (name, prop) in &story.props {
                let own = story.args.get(name);
                let Some(field) = Field::of(prop, own) else {
                    continue;
                };
                ui.label(name);
                if let Some(value) = field.show(ui, name, prop, args.get(name).or(own)) {
                    chosen = Some((id.to_string(), with_prop(story, args, name, value)));
                }
                ui.end_row();
            }
        });
    });
    chosen
}

/// `args` with another value. The story's own values are not repeated.
fn with_prop(story: &StoryDetails, args: &Map<String, Value>, name: &str, value: Value) -> Map<String, Value> {
    let mut args = args.clone();
    if story.args.get(name) == Some(&value) {
        args.remove(name);
    } else {
        args.insert(name.into(), value);
    }
    args
}

/// How a prop is edited.
#[derive(Debug, PartialEq)]
enum Field {
    Switch,
    Choice,
    Number,
    Text,
}

impl Field {
    /// `None` for functions, objects and others that have no simple value.
    fn of(prop: &Prop, own: Option<&Value>) -> Option<Self> {
        if !prop.options.is_empty() {
            return Some(Self::Choice);
        }
        if prop.is_switch(own) {
            return Some(Self::Switch);
        }
        match (prop.kind.as_str(), own) {
            ("number", _) | (_, Some(Value::Number(_))) => Some(Self::Number),
            ("string", _) | (_, Some(Value::String(_))) => Some(Self::Text),
            _ => None,
        }
    }

    /// Returns the new value when it was changed.
    fn show(&self, ui: &mut egui::Ui, name: &str, prop: &Prop, value: Option<&Value>) -> Option<Value> {
        let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
        match self {
            Self::Switch => {
                let default = prop.default.as_deref() == Some("true");
                let mut on = value.and_then(Value::as_bool).unwrap_or(default);
                ui.checkbox(&mut on, "").changed().then_some(Value::Bool(on))
            }
            Self::Choice => {
                let default = prop.default.as_deref().map(|d| d.trim_matches(['"', '\'']).to_string());
                let shown = value.map(text).or(default).unwrap_or_else(|| "Not set".into());
                let mut chosen = None;
                egui::ComboBox::from_id_salt(name).selected_text(shown).show_ui(ui, |ui| {
                    for option in &prop.options {
                        if ui.selectable_label(value == Some(option), text(option)).clicked() {
                            chosen = Some(option.clone());
                        }
                    }
                });
                chosen
            }
            Self::Number => {
                let before = value.and_then(Value::as_f64).unwrap_or(0.0);
                let mut number = before;
                ui.add(egui::DragValue::new(&mut number).speed(0.1));
                // Whole numbers stay whole in the code.
                let whole = number.fract() == 0.0 && number.abs() < 1e15;
                (number != before).then(|| if whole { (number as i64).into() } else { number.into() })
            }
            Self::Text => {
                let mut typed = value.map(text).unwrap_or_default();
                let field = egui::TextEdit::singleline(&mut typed).desired_width(150.0);
                ui.add(field).changed().then_some(Value::String(typed))
            }
        }
    }
}

fn pick(copy: &LiveCopy) -> Option<&ponte_live::Choice> {
    Some(&copy.link.as_ref()?.picks.first()?.choice)
}

/// Whether a copy shows a component of the code that is likely the right one.
fn is_live(page: &LivePage, doc: &FigDocument, copy: &LiveCopy) -> bool {
    page.state(copy) == CopyState::Live && page.sizes(doc, copy).is_none_or(|s| !s.differ())
}

fn summary(page: &LivePage, doc: &FigDocument) -> String {
    let [mut live, mut other, mut loading, mut unlinked, mut failed, mut changed] = [0; 6];
    for copy in page.copies() {
        changed += usize::from(page.is_changed(copy));
        match page.state(copy) {
            CopyState::Live if is_live(page, doc, copy) => live += 1,
            CopyState::Live => other += 1,
            CopyState::Loading => loading += 1,
            CopyState::Unlinked(_) => unlinked += 1,
            CopyState::Failed(_) => failed += 1,
        }
    }
    let mut parts = vec![format!("{live} of {} components live", page.copies().len())];
    let rest = [
        (other, "with another size"),
        (unlinked, "not linked"),
        (failed, "with an error"),
        (loading, "loading"),
        (changed, "changed by hand"),
    ];
    for (count, what) in rest {
        if count > 0 {
            parts.push(format!("{count} {what}"));
        }
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{self, design::{write_fig, Node}};
    use ponte_core::{CornerRadii, Edit};
    use ponte_doc::Document;
    use ponte_render::{render_node_picture, GlyphPathCache, ImageCache, SkiaTextMeasurer};
    use serde_json::json;

    #[test]
    fn props_are_edited_by_their_kind() {
        let field = |prop: Value, own: Value| {
            Field::of(&serde_json::from_value(prop).unwrap(), Some(&own).filter(|v| !v.is_null()))
        };
        assert_eq!(field(json!({ "kind": "boolean" }), json!(null)), Some(Field::Switch));
        assert_eq!(field(json!({ "kind": "enum", "options": ["a"] }), json!(null)), Some(Field::Choice));
        assert_eq!(field(json!({ "kind": "" }), json!(3)), Some(Field::Number));
        assert_eq!(field(json!({ "kind": "string" }), json!(null)), Some(Field::Text));
        assert_eq!(field(json!({ "kind": "function" }), json!(null)), None);

        let story: StoryDetails = serde_json::from_value(json!({
            "id": "a", "args": { "title": "A" }, "props": {}, "own_render": false, "uses_args": true,
        }))
        .unwrap();
        let args = with_prop(&story, &Map::new(), "title", json!("B"));
        assert_eq!(Value::Object(args.clone()), json!({ "title": "B" }));
        assert!(with_prop(&story, &args, "title", json!("A")).is_empty(), "the story's own value");
    }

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
    #[test]
    fn links_saved_while_the_design_is_shown_are_used_later() {
        let fig = common::temp_fig_path("late-links");
        write_fig(&fig, vec![Node::new(1, None, "CANVAS")]);
        let (doc, path) = (FigDocument::open(&fig).unwrap(), fig.with_extension("json"));
        fs::remove_file(&fig).unwrap();
        let settings = LiveSettings { from: String::new(), links: Some(path.clone()), start: false };
        let mut ws = DesignSystemWorkspace::new();
        let mut live = LiveView::new(settings, &ws);
        let shown = Shown {
            page: Guid::new(1, 1),
            view: Rect::new(0.0, 0.0, 100.0, 100.0),
            scale: 1.0,
            edits: 0,
            is_moving: false,
        };
        // As it is after the live components were shown.
        live.found_for = Some((shown.page, shown.edits));
        let ctx = egui::Context::default();
        let mut update = |live: &mut LiveView| {
            live.next_links_check = 0.0;
            let changes = live.update(&ctx, &doc, &LibraryIndex::new(), &mut ws, Some(&shown));
            (changes.code, live.found_for.is_some())
        };
        fs::write(&path, r#"{ "rules": [{ "figmaComponent": "Tag", "codeComponent": "Chip" }] }"#).unwrap();
        assert_eq!(update(&mut live), (true, false), "the stories have to be found again");
        assert_eq!(update(&mut live), (false, false), "until they are");
        live.found_for = Some((shown.page, shown.edits));
        assert_eq!(update(&mut live), (false, true), "and only once");
        fs::remove_file(&path).unwrap();
    }
    /// A set of three variants (11, 12 and 13), and a frame (30) beside it.
    fn variants(name: &str) -> Document {
        let fig = common::temp_fig_path(name);
        let named = |id, parent, kind: &str, name: &str| {
            Node::new(id, Some(parent), kind).raw("name", |o| common::cstr(name, o))
        };
        let variant = |id| {
            named(id, 10, "SYMBOL", &format!("Kind={id}")).pair("size", 60.0, 20.0).grey(0.5)
        };
        let set = named(10, 1, "FRAME", "Tag").state_group();
        let frame = named(30, 1, "FRAME", "Screen").pair("size", 60.0, 20.0).grey(0.5);
        write_fig(&fig, vec![Node::new(1, None, "CANVAS"), set, variant(11), variant(12), variant(13), frame]);
        let doc = FigDocument::open(&fig);
        fs::remove_file(&fig).unwrap();
        Document::new(doc.unwrap(), Box::new(SkiaTextMeasurer))
    }

    fn drawn(doc: &Document, guid: Guid) -> Option<LivePicture> {
        let (images, glyphs) = (&mut ImageCache::new(), &mut GlyphPathCache::default());
        render_node_picture(doc, None, images, glyphs, guid, 1.0, 1.0, 8.0).ok()
    }

    #[test]
    fn only_variants_that_look_different_are_compared_again() {
        let mut doc = variants("compared-again");
        let [a, b, c] = [11, 12, 13].map(|id| Guid::new(1, id));
        let mut window = VariantsWindow::new(a);
        window.live = [a, b, c].map(|guid| (guid, Rc::new(drawn(&doc, a).unwrap()))).into();
        // Returns how many variants were drawn, and which were compared.
        let catch_up = |window: &mut VariantsWindow, doc: &Document| {
            const BEFORE: f32 = -1.0;
            window.compared.values_mut().for_each(|(_, _, share)| *share = BEFORE);
            let (mut count, from) = (0, (doc.component_changes(), 1.0, 1.0));
            let mut draw = |guid| {
                count += 1;
                drawn(doc, guid)
            };
            assert!((0..100).any(|_| window.catch_up(&[a, b, c], from, &mut draw)));
            let is_new = |guid: &Guid| window.compared.get(guid).is_some_and(|(_, _, share)| *share != BEFORE);
            (count, [a, b, c].into_iter().filter(is_new).collect::<Vec<_>>())
        };
        assert_eq!(catch_up(&mut window, &doc), (3, vec![a, b, c]));
        assert_eq!(catch_up(&mut window, &doc), (0, vec![]));

        let radii = |id, radius| Edit::CornerRadius { guid: Guid::new(1, id), radii: CornerRadii::uniform(radius) };
        assert!(doc.edit(&radii(30, 9.0)).unwrap());
        assert_eq!(catch_up(&mut window, &doc), (0, vec![]), "an edit of the page");
        assert!(doc.edit(&radii(12, 9.0)).unwrap());
        assert_eq!(catch_up(&mut window, &doc), (3, vec![b]), "an edit of one variant");
        assert!(doc.undo().is_some());
        assert_eq!(catch_up(&mut window, &doc), (3, vec![b]));

        window.live.insert(c, Rc::new(drawn(&doc, a).unwrap()));
        assert_eq!(catch_up(&mut window, &doc), (0, vec![c]), "another live picture");
        window.live.remove(&c);
        assert_eq!(catch_up(&mut window, &doc), (0, vec![]));
        assert!(!window.compared.contains_key(&c));
    }

    #[test]
    fn many_variants_are_spread_over_frames() {
        let doc = variants("spread");
        let guids = [11, 12, 13].map(|id| Guid::new(1, id));
        let (mut window, mut count) = (VariantsWindow::new(guids[0]), 0);
        let mut slow = |guid| {
            count += 1;
            std::thread::sleep(VARIANTS_WORK * 2);
            drawn(&doc, guid)
        };
        assert!(!window.catch_up(&guids, (0, 1.0, 1.0), &mut slow));
        assert_eq!(window.designs.len(), 1);
        assert!((0..100).any(|_| window.catch_up(&guids, (0, 1.0, 1.0), &mut slow)));
        assert_eq!((window.designs.len(), count), (3, 3), "each is drawn once");
    }

    #[test]
    fn the_sheet_is_drawn_only_when_it_shows_something_else() {
        let doc = variants("sheet");
        let picture = Same(Rc::new(drawn(&doc, Guid::new(1, 11)).unwrap()));
        let cells = |note: &str| {
            let (design, live) = (Some(picture.clone()), Some(picture.clone()));
            let (title, notes) = ("Kind=11".into(), vec![note.to_string()]);
            vec![Cell { title, notes, difference: None, design, live, missing: String::new() }]
        };
        let ctx = egui::Context::default();
        let mut window = VariantsWindow::new(Guid::new(1, 11));
        let mut draw = |time: f64, note: &str, width: f32| {
            let mut is_drawn = false;
            let input = egui::RawInput { time: Some(time), ..Default::default() };
            let output = ctx.run_ui(input, |ui| is_drawn |= window.draw(ui.ctx(), cells(note), width));
            output.drop_without_applying_deltas();
            assert_eq!(window.sheet.as_ref().map(Vec::len), Some(1));
            is_drawn
        };
        assert!(draw(0.0, "a", 400.0));
        assert!(!draw(9.0, "a", 400.0) && !draw(9.0, "a", 405.0), "nothing new");
        assert!(draw(9.0, "b", 400.0));
        assert!(!draw(9.1, "c", 400.0), "a moment later");
        assert!(draw(9.6, "c", 400.0) && draw(19.0, "c", 500.0));
    }

    #[test]
    fn only_the_rows_in_view_are_drawn() {
        let doc = variants("sheet-rows");
        let [a, b] = [11, 12].map(|id| Same(Rc::new(drawn(&doc, Guid::new(1, id)).unwrap())));
        let (images, glyphs) = (&mut ImageCache::new(), &mut GlyphPathCache::default());
        let wide = render_node_picture(&doc, None, images, glyphs, Guid::new(1, 11), 4.0, 1.0, 8.0);
        let wide = Same(Rc::new(wide.unwrap()));
        let cells = |changed: usize, has_wide: bool| -> Vec<Cell> {
            let live = |i| match i {
                90 if has_wide => &wide,
                _ if i == changed => &b,
                _ => &a,
            };
            let cell = |i: usize| Cell {
                title: format!("Kind={i}"),
                notes: Vec::new(),
                difference: None,
                design: Some(a.clone()),
                live: Some(live(i).clone()),
                missing: String::new(),
            };
            (0..100).map(cell).collect()
        };
        let ctx = egui::Context::default();
        let mut window = VariantsWindow::new(Guid::new(1, 11));
        let mut time = 0.0;
        // Returns how many rows were drawn, and which have a picture.
        let (has_wide, dpr) = (std::cell::Cell::new(false), std::cell::Cell::new(1.0));
        let mut frame = |changed: usize, scrolled: f32, width: f32| {
            time += 1.0;
            let mut new = 0;
            let screen = EguiRect::from_min_size(egui::Pos2::ZERO, Vec2::new(700.0, 300.0));
            let mut input = egui::RawInput { time: Some(time), screen_rect: Some(screen), ..Default::default() };
            let screen = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            screen.native_pixels_per_point = Some(dpr.get());
            let output = ctx.run_ui(input, |ui| {
                window.draw(ui.ctx(), cells(changed, has_wide.get()), width);
                let area = egui::ScrollArea::vertical().vertical_scroll_offset(scrolled);
                new = area.show(ui, |ui| window.show_sheet(ui)).inner;
            });
            output.drop_without_applying_deltas();
            let rows = window.sheet.as_ref().unwrap();
            assert!(rows.iter().flat_map(|row| &row.picture).all(|p| p.is_ok()));
            let with_picture = rows.iter().enumerate().filter(|(_, row)| row.picture.is_some());
            (new, with_picture.map(|(i, _)| i).collect::<Vec<_>>())
        };
        let (new, seen) = frame(99, 0.0, 300.0);
        assert!(new == seen.len() && (2..=4).contains(&new) && seen[0] == 0, "{seen:?}");
        assert_eq!(frame(99, 0.0, 300.0), (0, seen.clone()));
        assert_eq!(frame(50, 0.0, 300.0), (0, seen.clone()), "a change below");
        assert_eq!(frame(1, 0.0, 300.0), (1, seen.clone()), "a change of one row");
        let (new, below) = frame(1, 5000.0, 300.0);
        assert!(new == below.len() && (2..=4).contains(&new) && below[0] > 20, "{below:?}");
        assert_eq!(frame(1, 0.0, 300.0), (seen.len(), seen));
        dpr.set(2.0);
        let (new, seen) = frame(1, 0.0, 300.0);
        assert_eq!((new, frame(1, 0.0, 300.0).0), (seen.len(), 0), "on a sharper screen");
        has_wide.set(true);
        let (new, seen) = frame(1, 0.0, 300.0);
        assert_eq!(new, seen.len(), "a wide picture below makes all cards wider");
        has_wide.set(false);
        let (new, seen) = frame(1, 0.0, 700.0);
        assert!(new == seen.len() && window.sheet.as_ref().unwrap().len() < 100, "with more columns");
    }

    #[test]
    fn the_sheet_waits_while_a_slider_is_held() {
        let ctx = egui::Context::default();
        let mut window = VariantsWindow::new(Guid::new(1, 11));
        let mut value = 0.0;
        let mut frame = |window: &VariantsWindow, pressed: Option<bool>| {
            let (pos, mut can_work) = (egui::pos2(30.0, 20.0), false);
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            let events = [egui::Event::PointerMoved(pos)].into_iter().chain(pressed.map(button)).collect();
            let input = egui::RawInput { events, ..Default::default() };
            let output = ctx.run_ui(input, |ui| {
                can_work = window.can_work(ui.ctx());
                ui.add_sized([200.0, 40.0], egui::Slider::new(&mut value, 0.0..=1.0));
            });
            output.drop_without_applying_deltas();
            can_work
        };
        assert!(frame(&window, None) && frame(&window, None));
        assert!(frame(&window, Some(true)), "the first one does not wait");
        window.sheet = Some(Vec::new());
        assert!(!frame(&window, None));
        assert!(frame(&window, Some(false)));
    }

    #[test]
    fn typing_goes_on_when_an_error_appears_above_the_field() {
        let story: StoryDetails = serde_json::from_value(json!({
            "id": "a", "own_render": false, "uses_args": true,
            "args": { "count": 5, "title": "" },
            "props": { "count": { "kind": "number" }, "title": { "kind": "string" } },
        }))
        .unwrap();
        // Types a letter in each frame. In every other one, an error is above the fields.
        let typed = |name: &str, field: usize, letters: &str| {
            let ctx = egui::Context::default();
            let mut args = Map::new();
            let mut frame = |copy: u32, events: Vec<egui::Event>, has_error: bool| {
                let input = egui::RawInput { events, ..Default::default() };
                let output = ctx.run_ui(input, |ui| {
                    if has_error {
                        ui.colored_label(RED, "The component does not work");
                    }
                    if let Some((_, new)) = story_fields(ui, Guid::new(1, copy), &story, &args, &[]) {
                        args = new;
                    }
                });
                output.drop_without_applying_deltas();
            };
            let tab = |pressed| egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Default::default(),
            };
            frame(1, Vec::new(), false);
            for _ in 0..field {
                frame(1, vec![tab(true), tab(false)], false);
            }
            frame(1, Vec::new(), false);
            for (i, letter) in letters.chars().enumerate() {
                frame(1, vec![egui::Event::Text(letter.into())], i % 2 == 1);
            }
            // Another copy is selected. Nobody clicked on its fields yet.
            frame(2, vec![egui::Event::Text("9".into())], false);
            args.get(name).cloned()
        };
        assert_eq!(typed("title", 3, "Hello"), Some(json!("Hello")));
        assert_eq!(typed("count", 2, "123"), Some(json!(123)));
    }
}
