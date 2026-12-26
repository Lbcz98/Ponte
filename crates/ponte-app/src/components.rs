//! Search local, embedded and attached symbols. Render only the highlighted result.

use ponte_core::{Guid, INTERNAL_PAGE};
use ponte_doc::Document;

struct Choice {
    guid: Guid,
    title: String,
    source: String,
    search: String,
    library: Option<u32>,
}

#[derive(Default)]
pub struct Picker {
    open: bool,
    attach: bool,
    notice: Option<String>,
    loading: Option<std::sync::mpsc::Receiver<ponte_core::Result<ponte_doc::LibraryFile>>>,
    focus: bool,
    query: String,
    choices: Vec<Choice>,
    sources: std::collections::BTreeSet<u32>,
    selected: usize,
    library: Option<u32>,
    preview: Preview,
    revision: (u64, u64),
}

impl Picker {
    pub fn open(&mut self, doc: &Document) {
        self.open = true;
        self.focus = true;
        self.query.clear();
        self.selected = 0;
        self.library = None;
        self.notice = None;
        self.collect(doc);
    }

    fn collect(&mut self, doc: &Document) {
        self.revision = (doc.component_changes(), doc.times_replaced());
        self.choices.clear();
        self.preview.texture = None;
        // A published key is a positive match. File-local GUIDs, names and variants are not.
        let embedded: std::collections::HashSet<_> = doc.nodes.iter()
            .filter(|n| n.node_type == "SYMBOL" && doc.library_name(n.guid).is_none())
            .filter_map(|n| n.component_key.as_deref().filter(|k| !k.is_empty())).collect();
        for main in doc.nodes.iter().filter(|n| n.node_type == "SYMBOL" && !n.is_state_group && n.style_type.is_none()) {
            let attached = doc.library_name(main.guid);
            if attached.is_some() && main.component_key.as_deref().is_some_and(|key| embedded.contains(key)) {
                continue;
            }
            let Some(page) = doc.page_of(&main.guid) else { continue };
            let set = main.parent.and_then(|g| doc.get_node(&g)).filter(|p| p.is_state_group);
            let title = match set {
                Some(set) => format!("{} / {}", set.name, main.name),
                None => main.name.clone(),
            };
            let source = attached.unwrap_or(if page == INTERNAL_PAGE { "Embedded" } else { page });
            let original = doc.library_original(main.guid).unwrap_or(main.guid);
            let source = format!("{source}  ·  {original}");
            let search = format!("{title} {source}").to_lowercase();
            self.choices.push(Choice { guid: main.guid, title, source, search, library: attached.map(|_| main.guid.session_id) });
        }
        self.sources = self.choices.iter().filter_map(|c| c.library).collect();
        self.choices.sort_by(|a, b| a.search.cmp(&b.search));
    }

    pub fn attachments(&mut self, ctx: &egui::Context, doc: &mut Document, archive: &mut ponte_fig::FigArchive,
                       index: &mut ponte_fig::LibraryIndex) {
        if std::mem::take(&mut self.attach)
            && let Some(path) = rfd::FileDialog::new().set_title("Attach component library")
                .add_filter("Figma library", &["fig"]).pick_file()
        {
            let (send, receive) = std::sync::mpsc::channel();
            self.loading = Some(receive);
            self.notice = None;
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = send.send(ponte_doc::LibraryFile::read(&path));
                ctx.request_repaint();
            });
        }
        let Some(receiver) = &self.loading else { return };
        let result = match receiver.try_recv() {
            Ok(file) => file.and_then(|file| doc.attach_loaded(archive, index, file)),
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(_) => Err(ponte_core::PonteError::InvalidArgument("Library reader stopped".into())),
        };
        self.loading = None;
        self.collect(doc);
        self.focus = true;
        self.notice = Some(match result {
            Ok(0) => "Already attached or no components found.".into(),
            Ok(_) => "Keep this library with your design after placing a copy.".into(),
            Err(e) => format!("Could not attach library: {e}"),
        });
    }

    pub fn show(&mut self, ctx: &egui::Context, doc: &Document, archive: &mut ponte_fig::FigArchive) -> Option<Guid> {
        if !self.open {
            self.preview.images = None;
            self.preview.texture = None;
            return None;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.open = false;
            return None;
        }
        if self.revision != (doc.component_changes(), doc.times_replaced()) {
            self.collect(doc);
        }
        let mut chosen = None;
        egui::Window::new("Place a component")
            .open(&mut self.open)
            .collapsible(false)
            .default_width(680.0)
            .min_width(460.0)
            .default_height(410.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let name = |id| doc.library_name(Guid::new(id, 0)).unwrap_or("Library");
                    if !self.sources.is_empty() {
                        egui::ComboBox::from_id_salt("library")
                            .selected_text(self.library.map_or("All sources", name)).show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.library, None, "All sources");
                                for &source in &self.sources {
                                    if ui.selectable_value(&mut self.library, Some(source), name(source)).clicked() {
                                        self.selected = 0;
                                        self.focus = true;
                                    }
                                }
                            });
                    }
                    ui.weak(format!("{} components", self.choices.len()));
                    if self.loading.is_some() {
                        ui.spinner();
                        ui.label("Reading library…");
                    } else if ui.button("Attach library…").on_hover_text("Choose a .fig file. Keep it with the design after placing a copy.").clicked() {
                        self.attach = true;
                    }
                });
                if let Some(text) = &self.notice {
                    ui.label(text);
                }
                if self.choices.is_empty() {
                    ui.label("This design has no components.");
                    return;
                }
                let field = ui.add(egui::TextEdit::singleline(&mut self.query)
                    .desired_width(f32::INFINITY).hint_text("Search components, variants, libraries or IDs"));
                if std::mem::take(&mut self.focus) {
                    field.request_focus();
                }
                if field.changed() {
                    self.selected = 0;
                }
                let query = self.query.to_lowercase();
                let words: Vec<_> = query.split_whitespace().collect();
                let results: Vec<_> = self.choices.iter()
                    .filter(|c| self.library.is_none() || self.library == c.library)
                    .filter(|c| words.iter().all(|word| c.search.contains(*word))).collect();
                if results.is_empty() {
                    ui.weak("No matching components");
                    return;
                }
                let last = results.len() - 1;
                self.selected = self.selected.min(last);
                let before = self.selected;
                if field.has_focus() && ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                    self.selected = (self.selected + 1).min(last);
                }
                if field.has_focus() && ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                    self.selected = self.selected.saturating_sub(1);
                }
                if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    chosen = Some(results[self.selected].guid);
                }
                if let Some(images) = &mut self.preview.images {
                    if images.new_frames() {
                        self.preview.texture = None;
                    }
                    if images.is_reading_videos() {
                        ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    }
                }
                ui.horizontal_top(|ui| {
                    let width = (ui.available_width() - 192.0).max(1.0);
                    ui.allocate_ui_with_layout(egui::vec2(width, 330.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        let height = ui.text_style_height(&egui::TextStyle::Body) + 10.0;
                        let mut area = egui::ScrollArea::vertical().max_height(330.0).auto_shrink([false, false]);
                        if field.changed() || self.selected != before {
                            let y = self.selected as f32 * (height + ui.spacing().item_spacing.y);
                            area = area.vertical_scroll_offset((y - 140.0).max(0.0));
                        }
                        area.show_rows(ui, height, results.len(), |ui, range| {
                            for i in range {
                                let item = results[i];
                                let button = egui::Button::selectable(i == self.selected, &item.title)
                                    .right_text(egui::RichText::new(&item.source).small()).truncate();
                                let response = ui.add_sized([ui.available_width(), height], button);
                                if response.hovered() && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                                    self.selected = i;
                                }
                                if response.clicked() {
                                    chosen = Some(item.guid);
                                }
                            }
                        });
                    });
                    ui.add_space(5.0);
                    ui.vertical(|ui| {
                        ui.set_width(170.0);
                        let item = results[self.selected];
                        if self.preview.show(ui, item, doc, archive) {
                            chosen = Some(item.guid);
                        }
                    });
                });
                ui.weak("↑ ↓ to browse    Enter to choose    Click the canvas to place    Esc to cancel");
            });
        if chosen.is_some() {
            self.open = false;
        }
        chosen
    }
}

/// Only retain the current thumbnail. Preview drawing has its own image budget so browsing
/// does not evict canvas pictures or cancel pending canvas video requests.
#[derive(Default)]
struct Preview {
    texture: Option<(Guid, Option<egui::TextureHandle>)>,
    images: Option<ponte_render::ImageCache>,
}

impl Preview {
    fn show(&mut self, ui: &mut egui::Ui, item: &Choice, doc: &Document, archive: &mut ponte_fig::FigArchive) -> bool {
        let id = item.guid;
        if self.texture.as_ref().is_none_or(|(g, _)| *g != id) {
            let images = self.images.get_or_insert_with(|| {
                ponte_render::ImageCache::with_max_bytes(32 * 1024 * 1024).read_videos_in_background()
            });
            let texture = ponte_render::render_thumbnail(doc, archive, images, id).ok().map(|(rgba, stats)| {
                let size = [stats.width as usize, stats.height as usize];
                let image = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                ui.ctx().load_texture("component-preview", image, egui::TextureOptions::LINEAR)
            });
            self.texture = Some((id, texture));
        }
        let (rect, _) = ui.allocate_exact_size(egui::vec2(170.0, 152.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 5.0, ui.visuals().extreme_bg_color);
        if let Some((_, Some(tex))) = &self.texture {
            let size = tex.resolution_vec2();
            let scale = (150.0 / size.x).min(132.0 / size.y).min(1.0);
            let dest = egui::Rect::from_center_size(rect.center(), size * scale);
            egui::Image::new(tex).paint_at(ui, dest);
        } else {
            ui.weak("Preview unavailable");
        }
        let title: String = item.title.chars().take(75).collect();
        ui.add(egui::Label::new(egui::RichText::new(title).strong()).wrap())
            .on_hover_text(&item.title);
        if let Some(node) = doc.get_node(&id) {
            ui.weak(format!("{:.0} × {:.0}", node.width, node.height));
        }
        ui.add(egui::Label::new(&item.source).truncate()).on_hover_text(&item.source);
        ui.button("Place component").clicked()
    }
}
