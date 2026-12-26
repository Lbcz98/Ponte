//! Choose a symbol already present in this design. The attached library index is only metadata.

use ponte_core::{Guid, INTERNAL_PAGE};
use ponte_doc::Document;

struct Choice {
    guid: Guid,
    title: String,
    source: String,
    search: String,
}

#[derive(Default)]
pub struct Picker {
    open: bool,
    focus: bool,
    query: String,
    choices: Vec<Choice>,
    revision: (u64, u64),
}

impl Picker {
    pub fn open(&mut self, doc: &Document) {
        self.open = true;
        self.focus = true;
        self.query.clear();
        self.collect(doc);
    }

    fn collect(&mut self, doc: &Document) {
        self.revision = (doc.component_changes(), doc.times_replaced());
        self.choices.clear();
        for main in doc.nodes.iter().filter(|n| n.node_type == "SYMBOL" && !n.is_state_group && n.style_type.is_none()) {
            let Some(page) = doc.page_of(&main.guid) else { continue };
            let set = main.parent.and_then(|g| doc.get_node(&g)).filter(|p| p.is_state_group);
            let title = match set {
                Some(set) => format!("{} / {}", set.name, main.name),
                None => main.name.clone(),
            };
            let source = if page == INTERNAL_PAGE { "Library" } else { page };
            let source = format!("{source}  ·  {}", main.guid);
            let search = format!("{title} {source}").to_lowercase();
            self.choices.push(Choice { guid: main.guid, title, source, search });
        }
        self.choices.sort_by(|a, b| a.search.cmp(&b.search));
    }

    pub fn show(&mut self, ctx: &egui::Context, doc: &Document) -> Option<Guid> {
        if !self.open {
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
            .default_width(400.0)
            .show(ctx, |ui| {
                if self.choices.is_empty() {
                    ui.label("This design has no components.");
                    return;
                }
                let field = ui.add(egui::TextEdit::singleline(&mut self.query)
                    .desired_width(f32::INFINITY).hint_text("Search by component, variant or page"));
                if std::mem::take(&mut self.focus) {
                    field.request_focus();
                }
                let query = self.query.to_lowercase();
                let results: Vec<_> = self.choices.iter()
                    .filter(|c| query.split_whitespace().all(|word| c.search.contains(word))).collect();
                if results.is_empty() {
                    ui.weak("No matching components");
                    return;
                }
                if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    chosen = Some(results[0].guid);
                }
                ui.weak("Choose a component, then click on the canvas.");
                let height = ui.text_style_height(&egui::TextStyle::Body) + 10.0;
                egui::ScrollArea::vertical().max_height(360.0).show_rows(ui, height, results.len(), |ui, range| {
                    for item in &results[range] {
                        let button = egui::Button::selectable(false, &item.title)
                            .right_text(egui::RichText::new(&item.source).weak().small())
                            .truncate();
                        let response = ui.add_sized([ui.available_width(), height], button);
                        if response.on_hover_text(format!("{}\n{}", item.title, item.source)).clicked() {
                            chosen = Some(item.guid);
                        }
                    }
                });
            });
        if chosen.is_some() {
            self.open = false;
        }
        chosen
    }
}
