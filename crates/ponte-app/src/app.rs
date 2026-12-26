use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use egui::text_selection::LabelSelectionState;
use egui::{
    Color32, ColorImage, CornerRadius, FontId, Key, Painter, Pos2, Rect as EguiRect, Sense, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use ponte_code::{
    generate_node_snippets, parse_color, resolve_component_for_file, DesignSystemWorkspace,
    NodeCodeSnippets,
};
use ponte_core::{
    why_not_set, AutoLayoutDirection, BooleanOperation, Color, ComponentMatch, CornerRadii, CounterAlign,
    CssBaseline, DesignNode, Guid, LayerKind, LayoutDirection, LayoutSettings, LineHeight, Matrix2D, Paint,
    PrimaryAlign, Rect, Result, SizeSettings, Sizing, StrokeAlign, StrokeSettings, TextAlign, TextSettings,
    TextVerticalAlign, TokenMatchVerdict, MAX_LENGTH,
};
use ponte_doc::{Document, Edit};
use ponte_fig::{FigArchive, LibraryIndex, ResolvedInstance, VariableValue};
use ponte_render::{
    check_shader, font_installed, hit_test_with_slop, render_live_viewport_rgba, render_node_to_png,
    render_node_picture, Camera2D,
    GlyphPathCache, ImageCache,
};

use crate::agents::{Agents, Target};
use crate::clipboard::Clipboard;
use crate::drag::Drag;
use crate::draw::{self, Frames, TOOLS};
use crate::live::{LiveSettings, LiveView, Shown, View};
use crate::redline::compute_redlines;
use crate::select::{self, Marquee};
use crate::plugin::{self, Plugins};
use crate::send::{self, SendSettings, SendToCode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppMode {
    Inspect,
    Edit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodeTab {
    Css,
    Tailwind,
    Jsx,
}

/// What the fields of the edit panel hold. Numbers are not here, because they are applied as they are
/// typed.
#[derive(Debug, Clone, Default, PartialEq)]
struct Fields {
    name: String,
    text: String,
    font: String,
    fill: String,
    stroke: String,
    shader: String,
}

struct InspectorCache {
    guid: Guid,
    history_gen: u64,
    mode: Option<String>,
    resolved_inst: Option<ResolvedInstance>,
    comp_match: Option<ComponentMatch>,
    snippets: NodeCodeSnippets,
    resolved_vars: Vec<(String, String)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Draw(LayerKind),
    Place(Guid),
}

pub struct PonteApp {
    doc: Document,
    archive: FigArchive,
    lib_idx: LibraryIndex,
    ws: DesignSystemWorkspace,
    image_cache: ImageCache,
    glyph_cache: GlyphPathCache,
    history_gen: u64,

    mode: AppMode,
    code_tab: CodeTab,
    current_page: Option<Guid>,
    selected_mode: Option<String>,
    available_modes: Vec<String>,
    /// In the order in which they were selected.
    selected: Vec<Guid>,
    hovered: Option<Guid>,
    expanded: HashSet<Guid>,
    layer_search: String,

    camera: Camera2D,
    canvas_size_px: [u32; 2],
    canvas_dpr: f32,
    canvas_tex: Option<TextureHandle>,
    dirty: bool,
    /// When to look next whether another program changed the `.ponte` file.
    next_file_check: f64,
    /// How many windows were on top of the design in the last frame.
    windows: usize,
    /// Whether one of them was opened or clicked after the design was.
    window_has_keys: bool,
    fitted_once: bool,
    last_draw_ms: u64,
    last_nodes_drawn: usize,
    render_error: Option<String>,

    inspector_cache: Option<InspectorCache>,
    drag: Option<Drag>,
    marquee: Option<Marquee>,
    clipboard: Option<Clipboard>,
    /// What a drag or click on the canvas draws. `None` selects and moves.
    tool: Option<Tool>,
    components: crate::components::Picker,
    /// Where the layer that is being drawn started, on the page.
    drawn_from: Option<(f32, f32)>,
    /// The text of a new layer is to be typed at once.
    type_text: bool,
    edit_node_guid: Option<Guid>,
    typed: Fields,
    /// Why the typed shader was not applied. Too long for the toolbar.
    shader_error: Option<String>,
    /// What the fields were filled with. One that differs holds typing that was not applied.
    typed_from: Fields,
    /// What is wrong with the last value typed in the edit panel.
    edit_note: Option<String>,
    /// The selected layer before a number is typed for it.
    before_typing: Option<DesignNode>,
    status_msg: Option<String>,
    confirm_close: bool,
    close_anyway: bool,
    /// The question about unsaved edits is for the start screen, not for closing.
    leaves_for_start: bool,
    start_requested: bool,
    open_requested: bool,
    /// Another program saved while there are edits that are not saved.
    conflict: bool,
    live: LiveView,
    send: SendToCode,
    plugins: Plugins,
    agents: Agents,
}

/// The shortcut to open a design.
pub const OPEN: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::O);

impl PonteApp {
    pub fn new(
        doc: Document,
        archive: FigArchive,
        lib_idx: LibraryIndex,
        ws: DesignSystemWorkspace,
        live: LiveSettings,
        send: SendSettings,
        status_msg: Option<String>,
    ) -> Self {
        let live = LiveView::new(live, &ws);
        let current_page = doc.visible_pages().first().map(|p| p.guid);
        let mut modes_set = BTreeSet::new();
        for set in &doc.variables.sets {
            for m in &set.modes {
                if !m.name.is_empty() {
                    modes_set.insert(m.name.clone());
                }
            }
        }
        let available_modes: Vec<String> = modes_set.into_iter().collect();
        // `None` shows each collection's own default mode.
        let selected_mode = None;

        Self {
            doc,
            archive,
            lib_idx,
            ws,
            image_cache: ImageCache::new().read_videos_in_background(),
            glyph_cache: GlyphPathCache::default(),
            history_gen: 0,
            mode: AppMode::Inspect,
            code_tab: CodeTab::Css,
            current_page,
            selected_mode,
            available_modes,
            selected: Vec::new(),
            hovered: None,
            expanded: HashSet::new(),
            layer_search: String::new(),
            camera: Camera2D::default(),
            canvas_size_px: [800, 600],
            canvas_dpr: 1.0,
            canvas_tex: None,
            dirty: true,
            next_file_check: 0.0,
            windows: 0,
            window_has_keys: false,
            fitted_once: false,
            last_draw_ms: 0,
            last_nodes_drawn: 0,
            render_error: None,
            inspector_cache: None,
            drag: None,
            marquee: None,
            clipboard: None,
            tool: None,
            components: Default::default(),
            drawn_from: None,
            type_text: false,
            edit_node_guid: None,
            typed: Fields::default(),
            shader_error: None,
            typed_from: Fields::default(),
            edit_note: None,
            before_typing: None,
            status_msg,
            confirm_close: false,
            close_anyway: false,
            leaves_for_start: false,
            start_requested: false,
            open_requested: false,
            conflict: false,
            live,
            send: SendToCode::new(send),
            plugins: Plugins::default(),
            agents: Agents::default(),
        }
    }

    /// What the window is called.
    pub fn title(&self) -> String {
        format!("Ponte — {}", self.doc.meta.file_name.as_deref().unwrap_or(&self.doc.path))
    }

    /// For a design that starts here: there is more to draw than to inspect.
    pub fn start_drawing(&mut self) {
        self.mode = AppMode::Edit;
    }

    pub fn use_agents(&mut self, agents: Agents) {
        self.agents = agents;
    }

    /// Write a new design to its file, so that it is there from the start.
    pub fn save_new(&mut self) {
        self.save();
    }

    /// Whether the user wants to go back to the start screen, and nothing would be lost.
    pub fn take_start_request(&mut self) -> bool {
        std::mem::take(&mut self.start_requested)
    }

    /// The file an agent needs for this design.
    fn agent_target(&self) -> Target {
        let file = self.doc.path().filter(|path| path.is_file());
        file.and_then(|path| std::path::absolute(path).ok()).map_or(Target::Unsaved, Target::File)
    }

    /// Whether the user asked for another design since the last call.
    pub fn take_open_request(&mut self) -> bool {
        std::mem::take(&mut self.open_requested)
    }

    /// Whether another design can take the place of this one. Says why if not.
    pub fn can_be_replaced(&mut self) -> bool {
        self.keep_typed();
        if self.doc.has_unsaved_changes() {
            self.status_msg = Some("Save your edits before opening another design".into());
            return false;
        }
        if self.has_typing() {
            self.status_msg = Some(
                "Apply what you typed, or select another layer to drop it, before opening another design"
                    .into(),
            );
            return false;
        }
        true
    }

    /// Whether something was typed in a field and not applied.
    fn has_typing(&self) -> bool {
        self.typed != self.typed_from
    }

    /// What another design in this window is to keep.
    pub fn live_settings(&self) -> LiveSettings {
        self.live.settings()
    }

    /// The same for the source code.
    pub fn send_settings(&mut self) -> SendSettings {
        self.send.settings()
    }

    /// Follow the code behind the live components.
    fn follow_code(&mut self, ctx: &egui::Context) {
        let shown = self.current_page.map(|page| {
            let view = self.view();
            // Pictures just outside are ready when the canvas moves.
            let (mx, my) = (view.width * 0.25, view.height * 0.25);
            Shown {
                page,
                view: Rect::new(view.x - mx, view.y - my, view.width + 2.0 * mx, view.height + 2.0 * my),
                scale: self.camera.zoom * ctx.pixels_per_point(),
                edits: self.history_gen,
                is_moving: self.drag.is_some(),
            }
        });
        let changes = self.live.update(
            ctx,
            &self.doc,
            &self.lib_idx,
            &mut self.ws,
            shown.as_ref(),
        );
        self.dirty |= changes.redraw && self.live.view != View::Design;
        if changes.code {
            self.inspector_cache = None;
        }
    }

    /// Open another export of the design: saving then ties the edits to it.
    pub fn keep_new_export(&mut self) {
        self.doc.keep_new_export();
        self.status_msg = Some("Using the new export: save to keep it".into());
    }

    pub fn show_message(&mut self, message: String) {
        self.status_msg = Some(message);
    }

    /// Draw again when shaders have been drawn, or the first frames of videos read.
    fn follow_pictures(&mut self, ctx: &egui::Context) {
        let any = self.image_cache.new_frames();
        self.dirty |= any;
        // The canvas is drawn after this, and may ask for others.
        if any || self.image_cache.is_reading_videos() || self.image_cache.is_drawing_shaders() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        } else if self.image_cache.shaders_lack_a_place() {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        if self.status_msg.is_none()
            && self.image_cache.shader_problem().is_some()
        {
            self.status_msg = Some("A shader fill is not shown: select its layer in Edit to see why".into());
        }
        if self.image_cache.needs_ffmpeg() && self.status_msg.is_none() {
            self.status_msg = Some("Install ffmpeg to see videos (brew install ffmpeg)".into());
        }
        if self.image_cache.out_of_room() && self.status_msg.is_none() {
            self.status_msg = Some("Too many videos to show at once: zoom in to see the others".into());
        }
    }

    /// Make the name, font and text typed for a layer part of the design, as if the field was left or
    /// **Apply Text** was clicked.
    fn keep_typed(&mut self) {
        let Some(guid) = self.edit_node_guid.filter(|_| self.mode == AppMode::Edit) else { return };
        let Some(node) = self.doc.get_node(&guid) else { return };
        let (is_text, is_page) = (node.node_type == "TEXT", node.is_page());
        let (typed, from) = (&self.typed, &self.typed_from);
        let mut edits = Vec::new();
        if !is_page && typed.name != from.name {
            edits.push((Edit::Name { guid, name: typed.name.clone() }, "Renamed the layer"));
        }
        if is_text && typed.font != from.font {
            let style = TextSettings { font_family: Some(typed.font.clone()), ..Default::default() };
            edits.push((Edit::TextStyle { guid, style }, "Updated font"));
        }
        if is_text && typed.text != from.text {
            edits.push((Edit::Text { guid, text: typed.text.clone() }, "Updated text"));
        }
        for (edit, done) in edits {
            self.apply_typed(&edit, done);
        }
    }

    /// Apply an edit that may come from one of the fields, which then holds nothing new.
    fn apply_typed(&mut self, edit: &Edit, done: &str) {
        let result = self.doc.edit(edit);
        if result.is_ok() {
            let (typed, from) = (&self.typed, &mut self.typed_from);
            match edit {
                Edit::Name { .. } => from.name.clone_from(&typed.name),
                Edit::Text { .. } => from.text.clone_from(&typed.text),
                Edit::TextStyle { style, .. } if style.font_family.is_some() => from.font.clone_from(&typed.font),
                _ => {}
            }
        }
        self.edited(result, Some(done));
    }

    /// The selected layer, if it is the only one.
    fn only_selected(&self) -> Option<Guid> {
        match self.selected[..] {
            [guid] => Some(guid),
            _ => None,
        }
    }

    fn select_node(&mut self, guid: Option<Guid>) {
        self.select(guid.into_iter().collect());
    }

    /// Select a layer besides the others, or no longer.
    fn toggle_node(&mut self, guid: Guid) {
        let mut selected = self.selected.clone();
        match selected.iter().position(|g| *g == guid) {
            Some(i) => drop(selected.remove(i)),
            None => selected.push(guid),
        }
        self.select(selected);
    }

    /// A click on a layer in the list. With Shift or Cmd it is for one more layer.
    fn click_in_list(&mut self, ui: &egui::Ui, guid: Guid) {
        let held = ui.input(held_in_click);
        if held.shift || held.command {
            self.toggle_node(guid);
        } else {
            self.select_node(Some(guid));
        }
    }

    fn select(&mut self, guids: Vec<Guid>) {
        self.selected = guids;
        // The fields are for one layer.
        let only = self.only_selected();
        if only != self.edit_node_guid {
            self.keep_typed();
        }
        self.doc.end_gesture();
        self.sync_edit_buffers(only);
        for mut cur in self.selected.clone() {
            for _ in 0..256 {
                let Some(node) = self.doc.get_node(&cur) else {
                    break;
                };
                let Some(parent) = node.parent else {
                    break;
                };
                if parent == cur {
                    break;
                }
                self.expanded.insert(parent);
                cur = parent;
            }
        }
    }

    fn finish_history_step(&mut self, layers: Vec<Guid>, verb: &str) {
        self.history_gen = self.history_gen.wrapping_add(1);
        self.dirty = true;
        self.edit_node_guid = None;
        if let Some(page_name) = layers.iter().find_map(|g| self.doc.page_of(g))
            && let Some(target_page) = self
                .doc
                .visible_pages()
                .into_iter()
                .find(|p| p.name == page_name)
                .map(|p| p.guid)
            && self.current_page != Some(target_page)
        {
            self.current_page = Some(target_page);
            self.fitted_once = false;
        }
        // Undoing a new layer takes it away.
        let there = select::outermost(&self.doc, &layers);
        let layers = if there.is_empty() { layers } else { there.clone() };
        self.select(there);
        let label = match layers[..] {
            [guid] => self.doc.get_node(&guid).map_or("layer".into(), |n| shown_name(n).to_string()),
            _ => format!("{} layers", layers.len()),
        };
        self.status_msg = Some(format!("{verb} {label} (0 tokens)"));
    }

    fn perform_undo(&mut self) {
        if self.drag.is_some() {
            return;
        }
        if self.doc.undo().is_some() {
            self.finish_history_step(self.doc.undone_layers().to_vec(), "Undid");
        }
    }

    fn perform_redo(&mut self) {
        if self.drag.is_some() {
            return;
        }
        if self.doc.redo().is_some() {
            self.finish_history_step(self.doc.done_layers().to_vec(), "Redid");
        }
    }

    /// Show the outcome of an edit.
    fn edited(&mut self, result: Result<bool>, done: Option<&str>) {
        match result {
            Ok(changed) => {
                if changed && let Some(done) = done {
                    self.status_msg = Some(format!("{done} (0 tokens)"));
                }
            }
            Err(e) => self.status_msg = Some(format!("Can't edit: {e}")),
        }
        // A live edit may also have taken back the previous one.
        self.history_gen = self.history_gen.wrapping_add(1);
        self.dirty = true;
    }

    /// Changes with every edit, also with Undo and when the document is replaced.
    fn edits_made(&self) -> (u64, u64) {
        (self.history_gen, self.doc.times_replaced())
    }

    fn show_plugins(&mut self, ctx: &egui::Context) {
        let edits = self.edits_made();
        let shown = plugin::Shown {
            doc: &mut self.doc,
            ws: &self.ws,
            selected: &self.selected,
            page: self.current_page,
            edits,
        };
        if let Some(edits) = self.plugins.window(ctx, shown) {
            let result = self.doc.edit_all(&edits);
            let error = result.as_ref().err().map(|e| e.to_string());
            self.edited(result, Some("Applied the plugin"));
            self.plugins.applied(error, self.edits_made());
            self.reload_edit_buffers();
        }
    }

    fn save(&mut self) -> bool {
        if self.drag.is_some() {
            return false;
        }
        self.keep_typed();
        let path = match self.doc.default_path() {
            Some(path) => path,
            None if self.doc.has_no_fig() => match ask_where_to_save() {
                Some(path) => path,
                None => return false,
            },
            None => {
                self.status_msg = Some("Save failed: no free file name next to the .fig".into());
                return false;
            }
        };
        let result = self.doc.save(&path);
        self.status_msg = Some(match &result {
            Ok(()) => format!("Saved {}", path.display()),
            Err(e) => format!("Save failed: {e}"),
        });
        // A conflict shows at once.
        self.next_file_check = 0.0;
        result.is_ok()
    }

    /// Save the edits next to the file that another program changed, and go on with the copy.
    fn save_copy(&mut self) {
        let Some(path) = self.doc.path().and_then(free_copy) else {
            self.status_msg = Some("Save failed: no free file name".into());
            return;
        };
        self.status_msg = Some(match self.doc.save(&path) {
            Ok(()) => {
                self.conflict = false;
                format!("Saved a copy: {}", path.display())
            }
            Err(e) => format!("Save failed: {e}"),
        });
    }

    /// Show what the file holds in place of what was on screen.
    fn reload(&mut self) {
        let was_missing = self.doc.file_missing();
        let replaced = self.doc.times_replaced();
        match self.doc.reload() {
            Ok(_) if self.doc.file_missing() => {
                self.status_msg = Some(
                    "The .ponte file is gone. Your edits are still here: save to write it again".into(),
                );
            }
            Ok(_) if was_missing && self.doc.times_replaced() == replaced => {
                self.status_msg = Some("The .ponte file is back".into());
            }
            Ok(_) => {
                self.history_gen = self.history_gen.wrapping_add(1);
                self.dirty = true;
                self.selected.retain(|g| self.doc.get_node(g).is_some());
                let replaced = self.reload_edit_buffers();
                self.status_msg = Some(if replaced {
                    "Another program changed what you were typing over: the field shows its value".into()
                } else {
                    "Updated: another program changed the file".into()
                });
            }
            Err(e) => self.status_msg = Some(format!("Can't read the changed file: {e}")),
        }
    }

    fn conflict_bar(&mut self, ui: &mut egui::Ui) {
        if !self.conflict {
            return;
        }
        egui::Panel::top("ponte_conflict").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    Color32::from_rgb(245, 158, 11),
                    "Another program changed the file, so your edits can't be saved over it.",
                );
                if ui.button("Save mine as a copy").clicked() {
                    self.save_copy();
                }
                if ui.button("Discard mine and reload").clicked() {
                    self.reload();
                    self.conflict = false;
                }
            });
        });
    }

    /// Show what another program, such as a coding agent, saved in the same file. Unsaved edits are
    /// never replaced: saving them then reports the conflict.
    fn follow_file(&mut self, ctx: &egui::Context) {
        const SECONDS: f64 = 1.0;
        if self.doc.path().is_none() {
            return;
        }
        let now = ctx.input(|i| i.time);
        if now >= self.next_file_check {
            self.next_file_check = now + SECONDS;
            let unsaved = self.doc.has_unsaved_edits();
            // A file that cannot be read may still be on its way: try again next time.
            match self.doc.changed_by_another() {
                Ok(changed) => self.conflict = unsaved && changed,
                Err(_) => self.conflict &= unsaved,
            }
            let idle = self.drag.is_none() && !unsaved;
            if idle && self.doc.changed_on_disk().unwrap_or(false) {
                self.reload();
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(SECONDS));
    }

    /// Ask before closing the window with unsaved edits.
    fn guard_close(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested())
            && (self.doc.has_unsaved_changes() || self.has_typing())
            && !self.close_anyway
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_close = true;
            self.leaves_for_start = false;
        }
        if !self.confirm_close {
            return;
        }
        let modal = egui::Modal::new(egui::Id::unique("confirm_close")).show(ctx, |ui| {
            let unsaved = self.doc.has_unsaved_changes();
            if unsaved {
                ui.heading("Save your edits before closing?");
                if !self.doc.has_no_fig() {
                    ui.label("The .fig file itself is never changed. Edits go to a .ponte file next to it.");
                }
            } else {
                ui.heading("Close without applying what you typed?");
            }
            if unsaved && self.has_typing() {
                ui.label("What you typed and did not apply is not saved.");
            }
            if let Some(ref msg) = self.status_msg {
                ui.small(msg);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if unsaved && ui.button("Save").clicked() && self.save() {
                    self.close_anyway = true;
                }
                if ui.button(if unsaved { "Don't save" } else { "Close" }).clicked() {
                    self.close_anyway = true;
                }
                if ui.button("Cancel").clicked() {
                    self.confirm_close = false;
                }
            });
        });
        if modal.should_close() {
            self.confirm_close = false;
        }
        if self.close_anyway && self.leaves_for_start {
            self.start_requested = true;
        } else if self.close_anyway {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn page_bounds(&self, page_guid: Guid) -> Rect {
        let Some(page) = self.doc.get_node(&page_guid) else {
            return Rect::new(0.0, 0.0, 1280.0, 720.0);
        };
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        for cg in &page.children {
            if let Some(child) = self.doc.get_node(cg)
                && child.visible
                && child.abs_bounds.width > 0.0
                && child.abs_bounds.height > 0.0
            {
                min_x = min_x.min(child.abs_bounds.x);
                min_y = min_y.min(child.abs_bounds.y);
                max_x = max_x.max(child.abs_bounds.right());
                max_y = max_y.max(child.abs_bounds.bottom());
            }
        }
        if min_x < max_x && min_y < max_y {
            Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
        } else {
            Rect::new(0.0, 0.0, 1280.0, 720.0)
        }
    }

    fn is_page_empty(&self) -> bool {
        self.current_page.and_then(|page| self.doc.get_node(&page)).is_some_and(|page| page.children.is_empty())
    }

    /// Choose a tool, which only works while editing.
    fn take_tool(&mut self, tool: Option<Tool>) {
        (self.tool, self.drawn_from) = (tool, None);
        if tool.is_some() {
            self.mode = AppMode::Edit;
        }
    }

    /// Add the layer drawn between two points of the page.
    fn draw_layer(&mut self, tool: Tool, from: (f32, f32), to: (f32, f32)) {
        self.take_tool(None);
        self.keep_typed();
        let Some(page) = self.current_page else {
            return;
        };
        let parent = Frames::of(&self.doc, page).at(from.0, from.1);
        let guid = self.doc.new_guid();
        let edit = match tool {
            Tool::Draw(kind) => {
                let layer = draw::layer(&self.doc, parent, kind, from, to);
                Edit::Create { guid, parent, index: None, layer }
            }
            Tool::Place(component) => {
                let (x, y) = draw::local(&self.doc, parent, from);
                Edit::Place { guid, component, parent, index: None, x, y }
            }
        };
        let result = self.doc.edit(&edit);
        let is_there = result.is_ok();
        self.edited(result, Some("Added a layer"));
        if is_there {
            self.expanded.insert(parent);
            self.select_node(Some(guid));
            self.type_text = tool == Tool::Draw(LayerKind::Text);
        }
    }

    fn delete_selected(&mut self) {
        self.remove_selected("Deleted");
    }

    /// Returns whether the layers are gone.
    fn remove_selected(&mut self, verb: &str) -> bool {
        if self.mode != AppMode::Edit || self.drag.is_some() {
            return false;
        }
        let layers = select::outermost(&self.doc, &self.selected);
        let edits: Vec<Edit> = layers.into_iter().map(|guid| Edit::Delete { guid }).collect();
        let (result, done) = match &edits[..] {
            [] => return false,
            [edit] => (self.doc.edit(edit), format!("{verb} a layer")),
            _ => (self.doc.edit_all(&edits), format!("{verb} {} layers", edits.len())),
        };
        let is_done = result.is_ok();
        if is_done {
            self.select_node(None);
        }
        self.edited(result, Some(&done));
        is_done
    }

    fn copy_selected(&mut self, ctx: &egui::Context) {
        if let Some(clipboard) = self.selected_for_clipboard() {
            self.status_msg = Some(match select::outermost(&self.doc, &self.selected).len() {
                1 => "Copied a layer".into(),
                n => format!("Copied {n} layers"),
            });
            self.keep_copied(ctx, clipboard);
        }
    }

    fn cut_selected(&mut self, ctx: &egui::Context) {
        if self.mode == AppMode::Edit
            && let Some(clipboard) = self.selected_for_clipboard()
            // What was copied before stays if this is refused.
            && self.remove_selected("Cut")
        {
            self.keep_copied(ctx, clipboard);
        }
    }

    fn selected_for_clipboard(&mut self) -> Option<Clipboard> {
        if self.drag.is_some() || self.selected.is_empty() {
            return None;
        }
        self.keep_typed();
        let layers = select::outermost(&self.doc, &self.selected);
        match Clipboard::new(&mut self.doc, &layers) {
            Ok(clipboard) => Some(clipboard),
            Err(e) => {
                self.status_msg = Some(format!("Can't copy: {e}"));
                None
            }
        }
    }

    fn keep_copied(&mut self, ctx: &egui::Context, clipboard: Clipboard) {
        ctx.copy_text(clipboard.marker().into());
        self.clipboard = Some(clipboard);
    }

    /// Paste what the clipboard of the system stands for. `None` if it has no text.
    fn paste(&mut self, text: Option<&str>) {
        let Some(page) = self.current_page.filter(|_| self.mode == AppMode::Edit && self.drag.is_none()) else {
            return;
        };
        self.keep_typed();
        let view = self.view();
        let Some(clipboard) = self.clipboard.as_mut().filter(|c| text.is_some_and(|text| c.is_meant(text))) else {
            self.status_msg = Some("Can't paste: the clipboard has no layers that were copied in this design".into());
            return;
        };
        let result = clipboard.paste(&mut self.doc, page, &self.selected, view);
        self.added(result, "Pasted");
    }

    fn duplicate_selected(&mut self) {
        if self.mode != AppMode::Edit || self.drag.is_some() || self.selected.is_empty() {
            return;
        }
        self.keep_typed();
        let layers = select::outermost(&self.doc, &self.selected);
        let result = self.doc.duplicate(&layers);
        if let (Some(clipboard), Ok(new)) = (&mut self.clipboard, &result) {
            clipboard.duplicated(&layers, new);
        }
        self.added(result, "Duplicated");
    }

    /// Put the selected layers into a new group, or a boolean shape with an `operation`.
    fn group_selected(&mut self, operation: Option<BooleanOperation>) {
        if self.mode != AppMode::Edit || self.drag.is_some() || self.selected.is_empty() {
            return;
        }
        self.keep_typed();
        let layers = select::outermost(&self.doc, &self.selected);
        let done = match (operation, layers.len()) {
            (None, 1) => "Grouped a layer".into(),
            (None, n) => format!("Grouped {n} layers"),
            (Some(to), n) => format!("Combined {n} layers: {}", to.label()),
        };
        let result = self.doc.group(&layers, operation).map(|group| self.select(vec![group]));
        self.edited(result.map(|()| true), Some(&done));
    }

    /// Take the selected groups and boolean shapes apart, and select what was in them.
    fn ungroup_selected(&mut self) {
        if self.mode != AppMode::Edit || self.drag.is_some() || self.selected.is_empty() {
            return;
        }
        self.keep_typed();
        let is_around_others = |g: &Guid| self.doc.get_node(g).is_some_and(|n| n.is_group() || n.is_boolean());
        let (groups, others): (Vec<Guid>, Vec<Guid>) =
            select::outermost(&self.doc, &self.selected).into_iter().partition(is_around_others);
        if groups.is_empty() {
            self.status_msg = Some("Can't ungroup: only groups and boolean shapes can be taken apart".into());
            return;
        }
        let result = self.doc.ungroup(&groups);
        let done = match result.as_deref() {
            Ok([_]) => "Ungrouped a layer".into(),
            Ok(inside) => format!("Ungrouped {} layers", inside.len()),
            Err(_) => String::new(),
        };
        let result = result.map(|inside| self.select(others.into_iter().chain(inside).collect()));
        self.edited(result.map(|()| true), Some(&done));
    }

    /// Select layers that were just added, or say why they were not.
    fn added(&mut self, result: Result<Vec<Guid>>, verb: &str) {
        let done = match result.as_deref() {
            Ok([_]) => format!("{verb} a layer"),
            Ok(new) => format!("{verb} {} layers", new.len()),
            Err(_) => String::new(),
        };
        let result = result.map(|new| self.select(new));
        self.edited(result.map(|()| true), Some(&done));
    }

    /// The part of the page that the canvas shows.
    fn view(&self) -> Rect {
        let [w, h] = self.canvas_size_px.map(|side| side as f32);
        let (x0, y0) = self.camera.screen_to_world(0.0, 0.0);
        let (x1, y1) = self.camera.screen_to_world(w, h);
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }

    fn select_all(&mut self) {
        if let Some(page) = self.current_page
            && self.drag.is_none()
            && self.marquee.is_none()
        {
            self.select(select::siblings(&self.doc, page, &self.selected));
        }
    }

    /// The tools, over the lower edge of the canvas.
    fn tool_bar(&mut self, ctx: &egui::Context, canvas: EguiRect) {
        let area = egui::Area::new(tool_bar_id())
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(canvas.center_bottom() - Vec2::new(0.0, 16.0))
            .order(egui::Order::Middle);
        area.show(ctx, |ui| {
            egui::Frame::window(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.selectable_label(self.tool.is_none(), "Move  V").clicked() {
                        self.take_tool(None);
                    }
                    for (kind, name, key) in TOOLS {
                        let label = format!("{name}  {}", key.symbol_or_name());
                        if ui.selectable_label(self.tool == Some(Tool::Draw(kind)), label).clicked() {
                            self.take_tool(Some(Tool::Draw(kind)));
                        }
                    }
                    let placing = matches!(self.tool, Some(Tool::Place(_)));
                    if ui.selectable_label(placing, "Components  I").clicked() {
                        self.take_tool(None);
                        self.components.open(&self.doc);
                    }
                });
            });
        });
        if let Some(guid) = self.components.show(ctx, &self.doc, &mut self.archive) {
            self.take_tool(Some(Tool::Place(guid)));
        }
        self.components.attachments(ctx, &mut self.doc, &mut self.archive, &mut self.lib_idx);
    }

    fn fit_current_page(&mut self, view_w: f32, view_h: f32) {
        if let Some(pg) = self.current_page {
            let b = self.page_bounds(pg);
            self.camera = match self.is_page_empty() {
                // At full size, with the origin a bit off the corner.
                true => Camera2D { pan_x: 80.0, pan_y: 80.0, zoom: 1.0 },
                false => Camera2D::fit_rect(b, view_w.max(100.0), view_h.max(100.0), 48.0),
            };
            self.dirty = true;
            self.fitted_once = true;
        }
    }

    fn fit_node(&mut self, guid: Guid, view_w: f32, view_h: f32) {
        if let Some(node) = self.doc.get_node(&guid) {
            self.camera =
                Camera2D::fit_rect(node.abs_bounds, view_w.max(100.0), view_h.max(100.0), 64.0);
            self.dirty = true;
        }
    }

    fn ensure_canvas_texture(&mut self, ctx: &egui::Context, w: u32, h: u32, dpr: f32) {
        let size_changed = self.canvas_size_px != [w, h];
        let dpr_changed = (self.canvas_dpr - dpr).abs() > 1e-3;
        if !self.dirty && !size_changed && !dpr_changed && self.canvas_tex.is_some() {
            return;
        }
        if !self.dirty && !size_changed && !dpr_changed && self.render_error.is_some() {
            return;
        }
        self.canvas_size_px = [w, h];
        self.canvas_dpr = dpr;
        let Some(page_guid) = self.current_page else {
            return;
        };
        let bg = Color::new(0.08, 0.08, 0.09, 1.0);
        match render_live_viewport_rgba(
            &self.doc,
            Some(&mut self.archive),
            &mut self.image_cache,
            &mut self.glyph_cache,
            page_guid,
            self.camera,
            w,
            h,
            dpr,
            bg,
            self.live.pictures(w as f32),
        ) {
            Ok((rgba, stats)) => {
                self.last_draw_ms = stats.draw_ms;
                self.last_nodes_drawn = stats.nodes_drawn;
                self.render_error = None;
                let img = ColorImage::from_rgba_unmultiplied(
                    [stats.width as usize, stats.height as usize],
                    &rgba,
                );
                if let Some(tex) = self.canvas_tex.as_mut() {
                    tex.set(img, TextureOptions::LINEAR);
                } else {
                    self.canvas_tex = Some(ctx.load_texture(
                        "ponte_canvas_viewport",
                        img,
                        TextureOptions::LINEAR,
                    ));
                }
                self.dirty = false;
            }
            Err(err) => {
                self.canvas_tex = None;
                let msg = format!("Render error: {err}");
                self.render_error = Some(msg.clone());
                self.status_msg = Some(msg);
                // Clear dirty so a persistent render error does not spin in a retry loop.
                self.dirty = false;
            }
        }
    }

    fn sync_edit_buffers(&mut self, guid: Option<Guid>) {
        if self.edit_node_guid == guid {
            return;
        }
        self.edit_node_guid = guid;
        self.edit_note = None;
        self.typed = self.field_values(guid);
        self.typed_from.clone_from(&self.typed);
        self.shader_error = None;
    }

    /// The values of a layer as the edit fields show them.
    fn field_values(&self, guid: Option<Guid>) -> Fields {
        let Some(node) = guid.and_then(|g| self.doc.get_node(&g)) else {
            return Fields::default();
        };
        let color = |paints: &[Paint]| match top_color(paints).map(|i| &paints[i]) {
            Some(Paint::Solid { color, .. }) => color.to_hex_rgba(),
            _ => String::new(),
        };
        let shader = node.fills.iter().rev().find_map(|p| match p {
            Paint::Shader { source, visible: true, .. } => Some(source.clone()),
            _ => None,
        });
        Fields {
            name: node.name.clone(),
            text: node.text.clone().unwrap_or_default(),
            font: node.text_style.as_ref().and_then(|s| s.font_family.clone()).unwrap_or_default(),
            fill: color(&node.fills),
            stroke: color(&node.strokes),
            shader: shader.unwrap_or_default(),
        }
    }

    /// Follow a reloaded document without losing what was typed. Returns whether typing had to
    /// make way, because the same property changed.
    fn reload_edit_buffers(&mut self) -> bool {
        let now = self.field_values(self.edit_node_guid);
        let (typed, from) = (&mut self.typed, &mut self.typed_from);
        let lost = [
            follow_field(&mut typed.name, &mut from.name, now.name),
            follow_field(&mut typed.text, &mut from.text, now.text),
            follow_field(&mut typed.font, &mut from.font, now.font),
            follow_field(&mut typed.fill, &mut from.fill, now.fill),
            follow_field(&mut typed.stroke, &mut from.stroke, now.stroke),
            follow_field(&mut typed.shader, &mut from.shader, now.shader),
        ];
        lost.contains(&true)
    }

    /// Notes whether keys are for a window on top of the design, such as the one for plugins, or for
    /// the design itself: for what was opened or clicked last.
    fn follow_keys(&mut self, ctx: &egui::Context) {
        let is_window = |layer: &egui::LayerId| layer.order == egui::Order::Middle && layer.id != tool_bar_id();
        let windows = ctx.memory(|m| m.areas().visible_layer_ids().iter().filter(|layer| is_window(layer)).count());
        let clicked = ctx.input(|i| i.pointer.interact_pos().filter(|_| i.pointer.any_pressed()));
        if windows != self.windows {
            self.window_has_keys = windows > 0;
        } else if let Some(layer) = clicked.and_then(|at| ctx.layer_id_at(at))
            // A menu may belong to either.
            && layer.order <= egui::Order::Middle
        {
            self.window_has_keys = is_window(&layer);
        }
        self.windows = windows;
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        self.follow_keys(ctx);
        let save = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::S);
        if ctx.input_mut(|i| i.consume_shortcut(&save)) {
            self.save();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&OPEN)) {
            self.open_requested = true;
        }
        // Nothing changes behind a question.
        if ctx.egui_wants_keyboard_input() || ctx.memory(|m| m.top_modal_layer().is_some()) {
            return;
        }
        // Unlike `modifiers`, these match a quick key press that ends within one slow frame.
        let undo = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::Z);
        let redo = egui::KeyboardShortcut::new(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            Key::Z,
        );
        let redo_pressed = ctx.input_mut(|i| i.consume_shortcut(&redo));
        let undo_pressed = ctx.input_mut(|i| i.consume_shortcut(&undo));
        let all = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::A);
        if !self.window_has_keys && ctx.input_mut(|i| i.consume_shortcut(&all)) {
            self.select_all();
        }
        let duplicate = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::D);
        if !self.window_has_keys && ctx.input_mut(|i| i.consume_shortcut(&duplicate)) {
            self.duplicate_selected();
        }
        let group = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::G);
        let ungroup = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::G);
        // The one with more keys comes first, because the other one matches it too.
        if !self.window_has_keys && ctx.input_mut(|i| i.consume_shortcut(&ungroup)) {
            self.ungroup_selected();
        } else if !self.window_has_keys && ctx.input_mut(|i| i.consume_shortcut(&group)) {
            self.group_selected(None);
        }
        // These come as events of their own, and not as keys.
        let events = if self.window_has_keys { Vec::new() } else { ctx.input(|i| i.events.clone()) };
        for event in &events {
            match event {
                // Text that is marked in a panel is copied instead, also by cutting.
                egui::Event::Copy | egui::Event::Cut if ctx.plugin::<LabelSelectionState>().lock().has_selection() => {}
                egui::Event::Copy => self.copy_selected(ctx),
                egui::Event::Cut => self.cut_selected(ctx),
                egui::Event::Paste(text) => self.paste(Some(text)),
                egui::Event::PasteImage(_) => self.paste(None),
                _ => {}
            }
        }
        let (zoom_in, zoom_out, zoom_fit) = ctx.input(|i| {
            let cmd = i.modifiers.command || i.modifiers.ctrl;
            (
                cmd && (i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals)),
                cmd && i.key_pressed(Key::Minus),
                cmd && i.key_pressed(Key::Num0),
            )
        });
        // Only without Cmd or Ctrl, which make other shortcuts of these keys.
        let is_for_window = self.window_has_keys;
        let pressed = |key| !is_for_window && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
        if let Some((kind, ..)) = TOOLS.into_iter().find(|(_, _, key)| pressed(*key)) {
            self.take_tool(Some(Tool::Draw(kind)));
        } else if pressed(Key::I) {
            self.take_tool(None);
            self.components.open(&self.doc);
        } else if pressed(Key::V) || self.tool.is_some() && pressed(Key::Escape) {
            self.take_tool(None);
        } else if pressed(Key::Delete) || pressed(Key::Backspace) {
            self.delete_selected();
        }
        if undo_pressed {
            self.perform_undo();
        } else if redo_pressed {
            self.perform_redo();
        } else if zoom_in {
            self.zoom_by(1.25);
        } else if zoom_out {
            self.zoom_by(0.8);
        } else if zoom_fit {
            let [w, h] = self.canvas_size_px;
            self.fit_current_page(w as f32, h as f32);
        }
    }

    fn bars(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("ponte_top_bar")
            .exact_size(40.0)
            .show(ui, |ui| {
                ui.centered_and_justified(|ui| self.top_toolbar(ui));
            });
        // It is always there, so that a message does not move the canvas.
        egui::Panel::bottom("ponte_status").exact_size(24.0).show(ui, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let drawn = format!("{} ms · {} nodes", self.last_draw_ms, self.last_nodes_drawn);
                ui.label(egui::RichText::new(drawn).small().color(Color32::from_rgb(160, 160, 170)));
                if let Some(msg) = &self.status_msg {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let msg = egui::RichText::new(msg).color(Color32::from_rgb(125, 211, 252));
                        ui.add(egui::Label::new(msg).truncate());
                    });
                }
            });
        });
    }

    fn top_toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;

            if ui.button("Home").on_hover_text("Back to the start screen, to open or start another design").clicked() {
                if self.doc.has_unsaved_changes() || self.has_typing() {
                    (self.confirm_close, self.leaves_for_start) = (true, true);
                } else {
                    self.start_requested = true;
                }
            }
            ui.separator();
            ui.selectable_value(&mut self.mode, AppMode::Inspect, "Inspect");
            ui.selectable_value(&mut self.mode, AppMode::Edit, "Edit (0 tokens)");
            ui.separator();
            for (view, name, about) in [
                (View::Design, "Design", "The design as it is in Figma"),
                (View::Live, "Live", "The real components from a Storybook, in their place"),
                (View::Compare, "Compare", "The design and the real components on two sides of a line"),
            ] {
                let choice = ui.selectable_value(&mut self.live.view, view, name);
                self.dirty |= choice.on_hover_text(about).changed();
            }
            ui.separator();

            // Page switcher
            let pages: Vec<(Guid, String)> = self
                .doc
                .visible_pages()
                .into_iter()
                .map(|p| (p.guid, p.name.clone()))
                .collect();
            let cur_page_name = pages
                .iter()
                .find(|(g, _)| Some(*g) == self.current_page)
                .map(|(_, n)| n.as_str())
                .unwrap_or("Page");
            egui::ComboBox::from_id_salt("page_selector")
                .selected_text(cur_page_name)
                .width(180.0)
                .show_ui(ui, |ui| {
                    for (g, name) in pages {
                        if ui
                            .selectable_value(&mut self.current_page, Some(g), name)
                            .changed()
                        {
                            self.select_node(None);
                            self.hovered = None;
                            self.fitted_once = false;
                            self.dirty = true;
                        }
                    }
                });

            // Variable Mode selector
            if !self.available_modes.is_empty() {
                let cur_mode = self
                    .selected_mode
                    .as_deref()
                    .unwrap_or("default")
                    .to_string();
                egui::ComboBox::from_id_salt("var_mode_selector")
                    .selected_text(cur_mode)
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_value(&mut self.selected_mode, None, "default")
                            .changed()
                        {
                            self.dirty = true;
                        }
                        for m in self.available_modes.clone() {
                            if ui
                                .selectable_value(&mut self.selected_mode, Some(m.clone()), m)
                                .changed()
                            {
                                self.dirty = true;
                            }
                        }
                    });
            }

            ui.separator();

            // Zoom controls
            if ui.button("-").clicked() {
                self.zoom_by(0.8);
            }
            ui.label(format!("{}%", (self.camera.zoom * 100.0).round() as i32));
            if ui.button("+").clicked() {
                self.zoom_by(1.25);
            }
            if ui.button("Fit").clicked() {
                let [w, h] = self.canvas_size_px;
                self.fit_current_page(w as f32, h as f32);
            }

            ui.separator();

            if ui
                .add_enabled(self.doc.can_undo(), egui::Button::new("Undo"))
                .clicked()
            {
                self.perform_undo();
            }
            if ui
                .add_enabled(self.doc.can_redo(), egui::Button::new("Redo"))
                .clicked()
            {
                self.perform_redo();
            }
            if ui
                .add_enabled(self.doc.has_unsaved_changes(), egui::Button::new("Save"))
                .clicked()
            {
                self.save();
            }
            if ui.button("Send to code…").on_hover_text("Bring source code in line with the design").clicked() {
                self.send.is_open = true;
            }
            if ui.button("Plugins…").on_hover_text("Run a plugin on layers").clicked() {
                self.plugins.is_open = true;
            }

            ui.separator();

            let (baseline_label, badge_color) = match self.ws.platform.css_baseline {
                CssBaseline::Legacy => ("Legacy CSS", Color32::from_rgb(245, 158, 11)),
                CssBaseline::Modern => ("Modern CSS", Color32::from_rgb(52, 211, 153)),
            };
            ui.colored_label(badge_color, baseline_label);
        });
    }

    fn zoom_by(&mut self, factor: f32) {
        let cx = self.canvas_size_px[0] as f32 * 0.5;
        let cy = self.canvas_size_px[1] as f32 * 0.5;
        self.zoom_around(cx, cy, factor);
    }

    fn zoom_around(&mut self, sx: f32, sy: f32, factor: f32) {
        let (wx, wy) = self.camera.screen_to_world(sx, sy);
        let new_zoom = (self.camera.zoom * factor).clamp(0.02, 16.0);
        self.camera.zoom = new_zoom;
        self.camera.pan_x = sx - wx * new_zoom;
        self.camera.pan_y = sy - wy * new_zoom;
        self.dirty = true;
    }

    fn layers_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Layers");
        ui.add(
            egui::TextEdit::singleline(&mut self.layer_search)
                .hint_text("Search layers...")
                .desired_width(f32::INFINITY),
        );
        ui.separator();

        let Some(page_guid) = self.current_page else {
            ui.label("No visible pages");
            return;
        };
        let top_children = self
            .doc
            .get_node(&page_guid)
            .map(|p| p.children.clone())
            .unwrap_or_default();
        let query = self.layer_search.trim().to_ascii_lowercase();
        let mut fit_target: Option<Guid> = None;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if query.is_empty() {
                    for cg in top_children {
                        if let Some(target) = self.render_layer_node(ui, cg, 0) {
                            fit_target = Some(target);
                        }
                    }
                } else {
                    const MAX_SEARCH_DISPLAY: usize = 500;
                    let mut matches = Vec::new();
                    for cg in top_children {
                        self.collect_search_matches(cg, &query, 0, &mut matches);
                    }
                    let total = matches.len();
                    for g in matches.into_iter().take(MAX_SEARCH_DISPLAY) {
                        let Some(node) = self.doc.get_node(&g) else {
                            continue;
                        };
                        let label = format!("{}  {}", short_type_tag(node), shown_name(node));
                        let resp = ui.selectable_label(self.selected.contains(&g), label);
                        if resp.clicked() {
                            self.click_in_list(ui, g);
                        }
                        if resp.double_clicked() {
                            self.select_node(Some(g));
                            fit_target = Some(g);
                        }
                    }
                    if total > MAX_SEARCH_DISPLAY {
                        ui.small(format!("+ {} more matches", total - MAX_SEARCH_DISPLAY));
                    } else if total == 0 {
                        ui.small("No matching layers");
                    }
                }
            });

        if let Some(g) = fit_target {
            let [w, h] = self.canvas_size_px;
            self.fit_node(g, w as f32, h as f32);
        }
    }

    fn collect_search_matches(&self, guid: Guid, query: &str, depth: usize, out: &mut Vec<Guid>) {
        if depth > 64 {
            return;
        }
        let Some(node) = self.doc.get_node(&guid) else {
            return;
        };
        if node.name.to_ascii_lowercase().contains(query) {
            out.push(guid);
        }
        for cg in &node.children {
            self.collect_search_matches(*cg, query, depth + 1, out);
        }
    }

    fn render_layer_node(
        &mut self,
        ui: &mut egui::Ui,
        guid: Guid,
        depth: usize,
    ) -> Option<Guid> {
        if depth > 64 {
            return None;
        }
        let node = self.doc.get_node(&guid)?;
        let children = node.children.clone();
        let has_children = !children.is_empty();
        let is_expanded = self.expanded.contains(&guid);
        let label = format!("{}  {}", short_type_tag(node), shown_name(node));
        let is_selected = self.selected.contains(&guid);
        let mut fit_target = None;

        ui.horizontal(|ui| {
            ui.add_space((depth as f32) * 12.0);
            if has_children {
                let arrow = if is_expanded { "-" } else { "+" };
                if ui.small_button(arrow).clicked() {
                    if is_expanded {
                        self.expanded.remove(&guid);
                    } else {
                        self.expanded.insert(guid);
                    }
                }
            } else {
                ui.add_space(16.0);
            }
            let resp = ui.selectable_label(is_selected, label);
            if resp.clicked() {
                self.click_in_list(ui, guid);
            }
            if resp.double_clicked() {
                self.select_node(Some(guid));
                fit_target = Some(guid);
            }
        });

        if is_expanded {
            for cg in children {
                if let Some(t) = self.render_layer_node(ui, cg, depth + 1) {
                    fit_target = Some(t);
                }
            }
        }
        fit_target
    }

    fn canvas_area(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let avail = ui.available_size();
        let vw = avail.x.max(64.0).round() as u32;
        let vh = avail.y.max(64.0).round() as u32;
        if !self.fitted_once {
            self.fit_current_page(vw as f32, vh as f32);
        }

        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(vw as f32, vh as f32),
            Sense::click_and_drag(),
        );

        let (alt_down, cmd_down, space_down, scroll_delta, zoom_delta) = ctx.input(|i| {
            (
                i.modifiers.alt,
                i.modifiers.command || i.modifiers.ctrl,
                i.key_down(Key::Space),
                i.smooth_scroll_delta,
                i.zoom_delta(),
            )
        });

        // Process inputs BEFORE rendering so overlays and viewport stay in sync on the same frame.
        if response.hovered() && (zoom_delta - 1.0).abs() > 1e-4 {
            let (sx, sy) = response
                .hover_pos()
                .map(|p| (p.x - rect.min.x, p.y - rect.min.y))
                .unwrap_or((vw as f32 * 0.5, vh as f32 * 0.5));
            self.zoom_around(sx, sy, zoom_delta);
        } else if response.hovered() && (scroll_delta.x.abs() > 0.0 || scroll_delta.y.abs() > 0.0) {
            if cmd_down {
                let factor = (1.0f32 + scroll_delta.y * 0.0025).clamp(0.5, 2.0);
                if let Some(pos) = response.hover_pos() {
                    self.zoom_around(pos.x - rect.min.x, pos.y - rect.min.y, factor);
                }
            } else {
                self.camera.pan_x += scroll_delta.x;
                self.camera.pan_y += scroll_delta.y;
                self.dirty = true;
            }
        }

        // Hover hit-test with world-space slop for thin/zero-height lines.
        let hit_slop = 3.0 / self.camera.zoom.max(0.01);
        if let Some(pos) = response.hover_pos()
            && let Some(pg) = self.current_page
        {
            let (wx, wy) = self.camera.screen_to_world(pos.x - rect.min.x, pos.y - rect.min.y);
            self.hovered = hit_test_with_slop(&self.doc, pg, wx, wy, cmd_down || alt_down, hit_slop);
        } else {
            self.hovered = None;
        }

        // Draw with the chosen tool. Space and the middle button still move the canvas.
        let tool = self.tool.filter(|_| !space_down && !response.dragged_by(egui::PointerButton::Middle));
        let to_page = |camera: Camera2D, pos: Pos2| camera.screen_to_world(pos.x - rect.min.x, pos.y - rect.min.y);
        if let Some(active) = tool {
            if response.hovered() {
                ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
            }
            if response.drag_started() {
                // The pointer has moved a bit before it counts as a drag.
                let start = ctx.input(|i| i.pointer.press_origin());
                self.drawn_from = start.map(|pos| to_page(self.camera, pos));
            }
            if let Some(pos) = response.interact_pointer_pos() {
                let at = to_page(self.camera, pos);
                if response.clicked() {
                    self.draw_layer(active, at, at);
                } else if response.drag_stopped()
                    && let Some(from) = self.drawn_from
                {
                    let origin = if matches!(active, Tool::Place(_)) { at } else { from };
                    self.draw_layer(active, origin, at);
                }
            }
        }
        let is_drawing = tool.is_some();

        let held = ctx.input(held_in_click);
        let (cmd_held, shift_held) = (held.command || held.ctrl, held.shift);

        // Click selection (Cmd/Ctrl+Click deep-selects, Shift+Click selects one more).
        if response.clicked()
            && !is_drawing
            && let Some(pos) = response.interact_pointer_pos()
            && let Some(pg) = self.current_page
        {
            let (wx, wy) = self.camera.screen_to_world(pos.x - rect.min.x, pos.y - rect.min.y);
            let picked = hit_test_with_slop(&self.doc, pg, wx, wy, cmd_held, hit_slop);
            match picked {
                Some(guid) if shift_held => self.toggle_node(guid),
                None if shift_held => {}
                _ => self.select_node(picked),
            }
        }

        // Drag: pan with middle/space or in Inspect mode. In Edit mode, move the layer under the
        // pointer, or select with a rectangle: on the empty page, or anywhere with Cmd/Ctrl.
        if response.drag_started_by(egui::PointerButton::Primary)
            && !is_drawing
            && self.mode == AppMode::Edit
            && !space_down
            // The pointer has moved a bit before it counts as a drag.
            && let Some(pos) = ctx.input(|i| i.pointer.press_origin())
            && let Some(page) = self.current_page
        {
            let (wx, wy) = to_page(self.camera, pos);
            let is_at = |guid: &Guid| {
                self.doc.get_node(guid).is_some_and(|node| {
                    let b = node.abs_bounds;
                    (b.x - hit_slop..=b.right() + hit_slop).contains(&wx)
                        && (b.y - hit_slop..=b.bottom() + hit_slop).contains(&wy)
                })
            };
            let pressed = match cmd_held || shift_held {
                true => None,
                // A selected layer moves even if another one is above it.
                false => (self.selected.iter().rev().copied().find(is_at))
                    .or_else(|| hit_test_with_slop(&self.doc, page, wx, wy, false, hit_slop)),
            };
            if let Some(pressed) = pressed {
                if !self.selected.contains(&pressed) {
                    self.select_node(Some(pressed));
                }
                self.doc.end_gesture();
                let layers = select::outermost(&self.doc, &self.selected);
                self.drag = Drag::new(&self.doc, page, &layers, pressed, (wx, wy));
            } else {
                let container = if cmd_held { Frames::of(&self.doc, page).at(wx, wy) } else { page };
                let kept = if shift_held { self.selected.clone() } else { Vec::new() };
                self.marquee = Some(Marquee { from: (wx, wy), container, kept });
            }
        }

        if let Some(marquee) = &self.marquee {
            if let Some(pos) = response.interact_pointer_pos() {
                let at = to_page(self.camera, pos);
                let mut selected = marquee.kept.clone();
                let touched = select::touched(&self.doc, marquee.container, marquee.from, at);
                selected.extend(touched.into_iter().filter(|g| !marquee.kept.contains(g)));
                if selected != self.selected {
                    self.select(selected);
                }
            }
        } else if response.dragged() && !is_drawing {
            if let Some(drag) = &self.drag
                && let Some(pos) = response.interact_pointer_pos()
            {
                let (wx, wy) = to_page(self.camera, pos);
                let (result, done) = drag.to(&mut self.doc, wx, wy);
                self.edited(result, Some(&done));
            } else {
                let d = response.drag_delta();
                self.camera.pan_x += d.x;
                self.camera.pan_y += d.y;
                self.dirty = true;
            }
        }

        if response.drag_stopped() && self.drag.take().is_some() {
            // Escape also ends a drag.
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.doc.cancel_gesture();
                self.dirty = true;
                self.status_msg = Some("Nothing was moved".into());
            }
            self.doc.end_gesture();
            // Shows them in the list, where they can be in another frame now.
            self.select(self.selected.clone());
            self.history_gen = self.history_gen.wrapping_add(1);
        }

        let dpr = ctx.pixels_per_point();
        self.ensure_canvas_texture(ctx, vw, vh, dpr);

        // Draw cached Skia viewport texture or error message.
        if let Some(ref tex) = self.canvas_tex {
            ui.painter().image(
                tex.id(),
                rect,
                EguiRect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else if let Some(ref err_msg) = self.render_error {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                err_msg,
                FontId::proportional(14.0),
                Color32::from_rgb(248, 113, 113),
            );
        }

        self.dirty |= self.live.split_line(ui, rect);
        self.tool_bar(ctx, rect);

        // Paint selection, hover, and Alt redline overlays.
        let painter = ui.painter().with_clip_rect(rect);
        self.live.paint_marks(&painter, &self.doc, |b| self.world_rect_to_screen(rect.min, b));
        if let Some(hov) = self.hovered
            && !self.selected.contains(&hov)
            && let Some(node) = self.doc.get_node(&hov)
        {
            let sr = self.world_rect_to_screen(rect.min, node.abs_bounds);
            painter.rect_stroke(
                sr,
                CornerRadius::ZERO,
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(13, 153, 255, 160)),
                StrokeKind::Outside,
            );
        }

        let blue = Color32::from_rgb(13, 153, 255);
        if let Some(Tool::Place(guid)) = tool
            && let Some(pos) = response.hover_pos()
            && let Some(main) = self.doc.get_node(&guid)
        {
            let size = Vec2::new(main.width, main.height) * self.camera.zoom;
            let drawn = EguiRect::from_min_size(pos, size);
            painter.rect_stroke(drawn, CornerRadius::ZERO, Stroke::new(1.5, blue), StrokeKind::Inside);
            draw_pill(&painter, pos - Vec2::new(0.0, 16.0), "Click to place · Esc to cancel", blue);
        } else if let Some(from) = self.drawn_from
            && let Some(pos) = response.interact_pointer_pos()
        {
            let (x, y) = self.camera.world_to_screen(from.0, from.1);
            let drawn = EguiRect::from_two_pos(rect.min + Vec2::new(x, y), pos);
            painter.rect_stroke(drawn, CornerRadius::ZERO, Stroke::new(1.5, blue), StrokeKind::Inside);
            let size = drawn.size() / self.camera.zoom;
            draw_pill(&painter, drawn.center_bottom() + Vec2::new(0.0, 14.0), &format!("{:.0} × {:.0}", size.x, size.y), blue);
        } else if self.is_page_empty() {
            let hint = "Press F and drag to draw a frame. Rectangle R, ellipse O, text T.";
            let color = Color32::from_rgb(130, 130, 140);
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, hint, FontId::proportional(15.0), color);
        }

        if let Some(marquee) = &self.marquee
            && let Some(pos) = response.interact_pointer_pos()
        {
            let (x, y) = self.camera.world_to_screen(marquee.from.0, marquee.from.1);
            let drawn = EguiRect::from_two_pos(rect.min + Vec2::new(x, y), pos);
            let inside = Color32::from_rgba_unmultiplied(13, 153, 255, 30);
            painter.rect(drawn, CornerRadius::ZERO, inside, Stroke::new(1.0, blue), StrokeKind::Inside);
        }
        if !response.dragged() {
            self.marquee = None;
        }

        for node in self.selected.iter().filter_map(|g| self.doc.get_node(g)) {
            let sr = self.world_rect_to_screen(rect.min, node.abs_bounds);
            painter.rect_stroke(sr, CornerRadius::ZERO, Stroke::new(1.5, blue), StrokeKind::Outside);
        }
        // The frame that the dragged layers are in now, and where in its row.
        if let Some(drag) = &self.drag
            && let Some(pos) = response.interact_pointer_pos()
            && let (x, y) = to_page(self.camera, pos)
            && let Some(frame) = drag.target_at(x, y).and_then(|g| self.doc.get_node(&g)).filter(|n| !n.is_page())
        {
            let around = self.world_rect_to_screen(rect.min, frame.abs_bounds);
            painter.rect_stroke(around, CornerRadius::ZERO, Stroke::new(2.0, blue), StrokeKind::Outside);
            if let Some(line) = drag.line_in(&self.doc, frame.guid) {
                let line = self.world_rect_to_screen(rect.min, line);
                painter.line_segment([line.min, line.max], Stroke::new(4.0, blue));
            }
        }
        if let Some(around) = select::bounds(&self.doc, &self.selected) {
            let sr = self.world_rect_to_screen(rect.min, around);
            let sel_blue = blue;
            // A turned layer is smaller than the box around it.
            let only = self.only_selected().and_then(|g| self.doc.get_node(&g));
            let [width, height] = only.map_or([around.width, around.height], |n| [n.width, n.height]);
            let size_label = format!("{width:.0} × {height:.0}");
            let pill_x = sr
                .center()
                .x
                .clamp(rect.min.x + 40.0, (rect.max.x - 40.0).max(rect.min.x + 40.0));
            let pill_y = (sr.bottom() + 14.0)
                .clamp(rect.min.y + 14.0, (rect.max.y - 14.0).max(rect.min.y + 14.0));
            draw_pill(
                &painter,
                Pos2::new(pill_x, pill_y),
                &size_label,
                sel_blue,
            );

            // Alt/Option redlines to hovered target.
            if alt_down
                && let Some(hov) = self.hovered
                && !self.selected.contains(&hov)
                && let Some(target) = self.doc.get_node(&hov)
            {
                let segs = compute_redlines(
                    around,
                    target.abs_bounds,
                    &self.ws.platform.dimension_unit,
                    self.ws.platform.root_font_size,
                );
                let red = Color32::from_rgb(255, 59, 48);
                for seg in segs {
                    let (x0, y0) = self.camera.world_to_screen(seg.x0, seg.y0);
                    let (x1, y1) = self.camera.world_to_screen(seg.x1, seg.y1);
                    let p0 = Pos2::new(rect.min.x + x0, rect.min.y + y0);
                    let p1 = Pos2::new(rect.min.x + x1, rect.min.y + y1);
                    painter.line_segment([p0, p1], Stroke::new(1.5, red));
                    let dx = (p1.x - p0.x).abs();
                    let dy = (p1.y - p0.y).abs();
                    let len = (dx * dx + dy * dy).sqrt();
                    if len < 16.0 {
                        continue;
                    }
                    let mid = if dy > dx {
                        let ox = if (p0.x + p1.x) * 0.5 + 48.0 > rect.max.x {
                            -24.0
                        } else {
                            24.0
                        };
                        Pos2::new((p0.x + p1.x) * 0.5 + ox, (p0.y + p1.y) * 0.5)
                    } else {
                        Pos2::new((p0.x + p1.x) * 0.5, (p0.y + p1.y) * 0.5 - 12.0)
                    };
                    draw_pill(&painter, mid, &seg.label, red);
                }
            }
        }
    }

    /// What the right side shows while no layer is selected.
    fn nothing_selected(&mut self, ui: &mut egui::Ui) {
        ui.heading("Agents");
        self.agents.list(ui);
        ui.add_space(8.0);
        ui.separator();
        ui.label("Click any layer or frame on the canvas to see and change its values.");
        ui.small(
            "Shortcuts:\n• F, R, O, T: draw a frame, rectangle, ellipse or text\n• I: place a component\n• Delete: delete the layer\n\
             • Cmd/Ctrl+Click: deep select\n• Shift+Click: select one more\n• Cmd/Ctrl+A: select all\n• Cmd/Ctrl+C, X, V, D: copy, cut, paste, duplicate\n• Cmd/Ctrl+G: group, with Shift: ungroup\n• Alt/Option+Hover: redline gaps\n\
             • Space+Drag or Scroll: move the view\n• Cmd/Ctrl+Scroll: zoom\n• Esc: take a drag back\n\
             • Cmd/Ctrl+Z: undo, with Shift: redo\n• Cmd/Ctrl+S: save edits",
        );
    }

    /// What the right side shows while several layers are selected.
    fn several_selected(&mut self, ui: &mut egui::Ui) {
        const MAX_NAMES: usize = 12;
        ui.heading(format!("{} layers", self.selected.len()));
        if let Some(b) = select::bounds(&self.doc, &self.selected) {
            ui.small(format!("{:.0} × {:.0} together", b.width, b.height));
        }
        ui.separator();
        for node in self.selected.iter().take(MAX_NAMES).filter_map(|g| self.doc.get_node(g)) {
            ui.add(egui::Label::new(format!("• {}", shown_name(node))).truncate());
        }
        if self.selected.len() > MAX_NAMES {
            ui.small(format!("+ {} more", self.selected.len() - MAX_NAMES));
        }
        ui.separator();
        if self.mode == AppMode::Edit {
            ui.horizontal(|ui| {
                if ui.button("Group").clicked() {
                    self.group_selected(None);
                }
                if ui.button("Delete all").clicked() {
                    self.delete_selected();
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Combine");
                for operation in BooleanOperation::ALL {
                    if ui.button(operation.label()).clicked() {
                        self.group_selected(Some(operation));
                    }
                }
            });
        }
        ui.small("Shift+Click a layer to add it or leave it out. Select only one to see and change its values.");
    }

    fn world_rect_to_screen(&self, origin: Pos2, r: Rect) -> EguiRect {
        let (x0, y0) = self.camera.world_to_screen(r.x, r.y);
        let (x1, y1) = self.camera.world_to_screen(r.right(), r.bottom());
        EguiRect::from_min_max(
            Pos2::new(origin.x + x0, origin.y + y0),
            Pos2::new(origin.x + x1, origin.y + y1),
        )
    }

    fn right_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let sel = match self.selected[..] {
            [] => return self.nothing_selected(ui),
            [guid] => guid,
            _ => return self.several_selected(ui),
        };
        let Some(node) = self.doc.get_node(&sel).cloned() else {
            return;
        };

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| match self.mode {
                AppMode::Inspect => self.inspect_panel(ui, ctx, &node),
                AppMode::Edit => self.edit_panel(ui, &node),
            });
    }

    fn inspect_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, node: &DesignNode) {
        ui.heading(if node.name.is_empty() {
            &node.node_type
        } else {
            &node.name
        });
        ui.horizontal(|ui| {
            ui.small(format!("{} · {}", node.node_type, node.guid));
            if ui.small_button("Copy GUID").clicked() {
                ctx.copy_text(node.guid.to_string());
                self.status_msg = Some(format!("Copied {}", node.guid));
            }
        });
        ui.separator();
        self.live.inspect(ui, &self.doc, node.guid);

        // Populate/reuse inspector cache keyed by (guid, history_gen, selected_mode).
        let cache_hit = self.inspector_cache.as_ref().is_some_and(|c| {
            c.guid == node.guid
                && c.history_gen == self.history_gen
                && c.mode == self.selected_mode
        });
        if !cache_hit {
            let resolved_inst = if node.node_type == "INSTANCE" {
                self.lib_idx.resolve_instance(&self.doc, &node.guid)
            } else {
                None
            };
            let mut candidates: Vec<&str> = Vec::new();
            if let Some(ref ri) = resolved_inst {
                if let Some(ref cs) = ri.component_set_name {
                    candidates.push(cs.as_str());
                }
                if let Some(ref sn) = ri.symbol_name {
                    candidates.push(sn.as_str());
                }
            }
            if matches!(node.node_type.as_str(), "INSTANCE" | "SYMBOL") {
                candidates.push(node.name.as_str());
            }
            let vprops = resolved_inst
                .as_ref()
                .map(|r| r.variant_props.clone())
                .unwrap_or_default();
            let comp_match = resolve_component_for_file(
                node.guid,
                self.doc.origin_file_key.as_deref(),
                &candidates,
                &vprops,
                &self.ws,
            );
            let mut snippets = generate_node_snippets(
                node,
                &|g| self.doc.get_node(g),
                comp_match.as_ref(),
                &self.ws,
            );
            if let Some(rules) = snippets.child_css.take() {
                snippets.css = format!("{}\n{rules}", snippets.css);
            }
            let mut resolved_vars = Vec::new();
            for (field, vid) in &node.bound_variables {
                // A collection without the selected mode keeps showing its default.
                let variables = &self.doc.variables;
                let value = variables
                    .resolve(vid, self.selected_mode.as_deref())
                    .or_else(|| variables.resolve(vid, None));
                if let Some(val) = value {
                    let formatted = match val {
                        VariableValue::Color { value } => value.to_hex_rgba(),
                        VariableValue::Float { value } => format!("{value:.2}"),
                        VariableValue::Bool { value } => value.to_string(),
                        VariableValue::Text { value } => value,
                        VariableValue::Alias { target } => format!("alias({target})"),
                        VariableValue::Other { kind_name } => kind_name,
                    };
                    resolved_vars.push((field.clone(), formatted));
                }
            }
            self.inspector_cache = Some(InspectorCache {
                guid: node.guid,
                history_gen: self.history_gen,
                mode: self.selected_mode.clone(),
                resolved_inst,
                comp_match,
                snippets,
                resolved_vars,
            });
        }

        let cache = self
            .inspector_cache
            .as_ref()
            .expect("inspector cache populated above");

        if cache.resolved_inst.is_some() || cache.comp_match.is_some() {
            ui.label(egui::RichText::new("Component").strong());
            if let Some(ref ri) = cache.resolved_inst {
                let label = ri
                    .component_set_name
                    .as_deref()
                    .or(ri.symbol_name.as_deref())
                    .unwrap_or("-");
                ui.small(format!(
                    "Library: {} ({})",
                    label,
                    ri.library_name.as_deref().unwrap_or("local")
                ));
            }
            if let Some(ref cm) = cache.comp_match {
                ui.colored_label(
                    Color32::from_rgb(110, 231, 183),
                    format!("Code: <{} /> ({:.0}%)", cm.component_name, cm.confidence * 100.0),
                );
                if !cm.stories.is_empty() {
                    ui.small(format!("Stories: {}", cm.stories.join(", ")));
                }
            }
            ui.separator();
        }

        // Geometry + rem / scale notes
        ui.label(egui::RichText::new("Geometry").strong());
        egui::Grid::new("geom_grid").num_columns(2).show(ui, |ui| {
            ui.label("X");
            ui.monospace(format!("{:.1}px", node.abs_bounds.x));
            ui.end_row();
            ui.label("Y");
            ui.monospace(format!("{:.1}px", node.abs_bounds.y));
            ui.end_row();
            ui.label("W × H");
            ui.monospace(format!("{:.1} × {:.1}px", node.width, node.height));
            ui.end_row();
            if self.ws.platform.dimension_unit == "rem" && self.ws.platform.root_font_size > 0.0 {
                let rfs = self.ws.platform.root_font_size;
                ui.label("rem");
                ui.monospace(format!(
                    "{} × {}",
                    trim_rem(node.width / rfs),
                    trim_rem(node.height / rfs)
                ));
                ui.end_row();
            }
        });
        for note in &cache.snippets.scale_notes {
            ui.small(note);
        }
        ui.separator();

        // Bound variables resolved for the currently selected mode
        if !cache.resolved_vars.is_empty() {
            let mode_label = self.selected_mode.as_deref().unwrap_or("default");
            ui.label(egui::RichText::new(format!("Bound Variables ({mode_label})")).strong());
            egui::Grid::new("bound_vars_grid").num_columns(2).show(ui, |ui| {
                for (field, val) in &cache.resolved_vars {
                    ui.label(field);
                    ui.monospace(val);
                    ui.end_row();
                }
            });
            ui.separator();
        }

        // Matched DS tokens & drift warnings
        if !cache.snippets.token_matches.is_empty() {
            ui.label(egui::RichText::new("Tokens & Drift").strong());
            for tm in &cache.snippets.token_matches {
                let col = match tm.verdict {
                    TokenMatchVerdict::ExactSemantic => Color32::from_rgb(52, 211, 153),
                    TokenMatchVerdict::NearDrift => Color32::from_rgb(245, 158, 11),
                    TokenMatchVerdict::CoreOnly => Color32::from_rgb(250, 204, 21),
                    TokenMatchVerdict::Untracked => Color32::from_rgb(160, 160, 170),
                };
                let label = match tm.token_path.as_deref() {
                    Some(p) => format!("{} -> {p}", tm.observed),
                    None => format!("{} (untracked)", tm.observed),
                };
                ui.colored_label(col, label);
            }
            for warn in &cache.snippets.drift_warnings {
                ui.colored_label(Color32::from_rgb(251, 191, 36), warn);
            }
            ui.separator();
        }

        // Tabbed Code Snippets (read-only selectable `&str` so selection/Cmd+C works without fake edits)
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Code").strong());
            let base = match cache.snippets.css_baseline {
                CssBaseline::Legacy => "Legacy-safe",
                CssBaseline::Modern => "Modern",
            };
            ui.small(format!("({base})"));
        });
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.code_tab, CodeTab::Css, "CSS");
            ui.selectable_value(&mut self.code_tab, CodeTab::Tailwind, "Tailwind");
            ui.selectable_value(&mut self.code_tab, CodeTab::Jsx, "JSX");
        });
        let code_text = match self.code_tab {
            CodeTab::Css => cache.snippets.css.as_str(),
            CodeTab::Tailwind => cache.snippets.tailwind.as_str(),
            CodeTab::Jsx => cache
                .snippets
                .react_jsx
                .as_deref()
                .unwrap_or("// No mapped React component"),
        };
        let mut ro_code: &str = code_text;
        ui.add(
            egui::TextEdit::multiline(&mut ro_code)
                .font(FontId::monospace(11.5))
                .desired_width(f32::INFINITY)
                .desired_rows(8),
        );
        for note in &cache.snippets.layout_notes {
            ui.small(note);
        }
        if ui.button("Copy Snippet").clicked() {
            ctx.copy_text(code_text.to_string());
            self.status_msg = Some("Copied snippet".into());
        }
        ui.separator();

        // Exports
        ui.horizontal(|ui| {
            if ui.button("Export SVG").clicked() {
                match ponte_render::export_svg(&self.doc, &node.guid) {
                    Ok(svg) => {
                        let out = export_path(node.guid, "svg");
                        match safe_write_export(&out, svg.as_bytes()) {
                            Ok(()) => {
                                self.status_msg = Some(format!("Saved {}", out.display()));
                            }
                            Err(e) => self.status_msg = Some(format!("Save failed: {e}")),
                        }
                    }
                    Err(e) => self.status_msg = Some(format!("SVG export failed: {e}")),
                }
            }
            if ui.button("Export PNG 2×").clicked() {
                // The file must show the videos, not what stands in while they are read.
                self.image_cache.set_videos_in_background(false);
                let rendered = render_node_to_png(
                    &self.doc,
                    Some(&mut self.archive),
                    &mut self.image_cache,
                    &mut self.glyph_cache,
                    node.guid,
                    2.0,
                    Color::new(0.0, 0.0, 0.0, 0.0),
                );
                self.image_cache.set_videos_in_background(true);
                match rendered {
                    Ok((png, stats)) => {
                        let out = export_path(node.guid, "png");
                        match safe_write_export(&out, &png) {
                            Ok(()) => {
                                let warn_total = stats.nodes_skipped_depth
                                    + stats.missing_symbols
                                    + stats.paint_failures
                                    + stats.glyph_failures
                                    + stats.dropped_vectors
                                    + stats.video_stand_ins;
                                if let Some(why) = &stats.shader_problem {
                                    self.status_msg =
                                        Some(format!("Saved {} without a shader fill: {why}", out.display()));
                                } else if !stats.not_drawn.is_empty() {
                                    self.status_msg = Some(format!(
                                        "Saved {}. Ponte cannot draw these yet, so they are missing: {} ({warn_total} other render issue(s))",
                                        out.display(),
                                        stats.not_drawn_list()
                                    ));
                                } else if warn_total > 0 {
                                    self.status_msg = Some(format!(
                                        "Saved {} ({warn_total} render issue(s): skip={} miss_sym={} paint={} glyph={} drop={} video={})",
                                        out.display(),
                                        stats.nodes_skipped_depth,
                                        stats.missing_symbols,
                                        stats.paint_failures,
                                        stats.glyph_failures,
                                        stats.dropped_vectors,
                                        stats.video_stand_ins
                                    ));
                                } else {
                                    self.status_msg = Some(format!("Saved {}", out.display()));
                                }
                            }
                            Err(e) => self.status_msg = Some(format!("Save failed: {e}")),
                        }
                    }
                    Err(e) => self.status_msg = Some(format!("PNG export failed: {e}")),
                }
            }
        });
    }

    fn edit_panel(&mut self, ui: &mut egui::Ui, node: &DesignNode) {
        self.sync_edit_buffers(Some(node.guid));
        ui.heading("Edit (0 AI tokens)");
        ui.small(format!("{} · {}", node.name, node.guid));
        ui.separator();

        let guid = node.guid;
        let is_page = matches!(node.node_type.as_str(), "CANVAS" | "DOCUMENT");
        let own = self.doc.layout_of(node);
        let can = |doc: &Document, edit: &Edit| {
            !is_page && why_not_set(edit, node, own.as_ref(), |g| doc.get_node(g)).is_none()
        };
        // What a click asks for, and what to say when it is done. A click can also end the typing in
        // another field.
        let mut chosen: Vec<(Edit, &str)> = Vec::new();
        let mut live: Option<Edit> = None;
        let mut released = false;
        let before = self.before_typing.take().filter(|before| before.guid == guid).unwrap_or_else(|| node.clone());
        let not_a_number = RefCell::new(None);
        // Each letter changes the design. What is not a number, such as "12,5", must not leave the
        // "12" there, so the value from before comes back.
        let parse = |old: f32| {
            let not_a_number = &not_a_number;
            move |text: &str| {
                let number = parse_number(text);
                if number.is_none() {
                    *not_a_number.borrow_mut() = Some(text.to_string());
                }
                Some(number.unwrap_or(old.into()))
            }
        };
        let is_escape = ui.input(|i| i.key_pressed(Key::Escape));
        let (mut note, mut is_typing, mut is_cancelled) = (None, false, false);
        let mut track = |r: egui::Response| {
            released |= r.drag_stopped() || r.lost_focus();
            is_typing |= r.has_focus() || r.lost_focus();
            is_cancelled |= r.lost_focus() && is_escape;
            // Not while it is typed.
            if let Some(text) = not_a_number.take().filter(|_| r.lost_focus()) {
                note = Some(format!("“{text}” is not a number, so nothing was changed"));
            }
            r.changed()
        };

        if !is_page && typed_field(ui, "Name", &mut self.typed.name, &mut self.typed_from.name) {
            chosen.push((Edit::Name { guid, name: self.typed.name.clone() }, "Renamed the layer"));
        }

        let placed = self.doc.is_placed_by_layout(&guid);
        let mut x = node.transform.m02;
        let mut y = node.transform.m12;
        ui.add_enabled_ui(!is_page && !placed, |ui| {
            ui.horizontal(|ui| {
                ui.label("X");
                let cx = track(ui.add(egui::DragValue::new(&mut x).speed(1.0).custom_parser(parse(before.transform.m02))));
                ui.label("Y");
                let cy = track(ui.add(egui::DragValue::new(&mut y).speed(1.0).custom_parser(parse(before.transform.m12))));
                if cx || cy {
                    live = Some(Edit::Move { guid, x, y });
                }
            });
        });
        if placed {
            ui.small("Placed by auto-layout: drag it on the canvas to reorder.");
        }

        let mut width = node.width;
        let mut height = node.height;
        ui.add_enabled_ui(!is_page, |ui| {
            ui.horizontal(|ui| {
                let size = |v, old| egui::DragValue::new(v).speed(1.0).custom_parser(parse(old)).range(0.0..=f32::MAX);
                ui.label("W");
                let cw = track(ui.add(size(&mut width, before.width)));
                ui.label("H");
                let ch = track(ui.add(size(&mut height, before.height)));
                if cw || ch {
                    live = Some(Edit::Resize {
                        guid,
                        width,
                        height,
                    });
                }
            });
        });

        let parent = node.parent.and_then(|p| self.doc.get_node(&p));
        for (axis, label) in ["Width", "Height"].into_iter().enumerate() {
            let set = |to| {
                let sizing = match axis {
                    0 => SizeSettings { width: Some(to), height: None },
                    _ => SizeSettings { width: None, height: Some(to) },
                };
                Edit::Sizing { guid, sizing }
            };
            let options: Vec<Sizing> = Sizing::ALL.iter().copied().filter(|to| can(&self.doc, &set(*to))).collect();
            if options.len() > 1
                && let Some(to) = choice(ui, label, Some(node.sizing(axis, parent, own.as_ref())), &options, Sizing::label)
            {
                chosen.push((set(to), "Updated size"));
            }
        }

        let layout = |layout| Edit::AutoLayout { guid, layout };
        let turn = |to| layout(LayoutSettings { direction: Some(to), ..Default::default() });
        if can(&self.doc, &turn(LayoutDirection::Horizontal)) {
            let now = match node.auto_layout.as_ref().map(|al| al.direction) {
                None => Some(LayoutDirection::None),
                Some(AutoLayoutDirection::Horizontal) => Some(LayoutDirection::Horizontal),
                Some(AutoLayoutDirection::Vertical) => Some(LayoutDirection::Vertical),
                Some(AutoLayoutDirection::Grid) => None,
            };
            if let Some(to) = choice(ui, "Auto-layout", now, LayoutDirection::ALL, LayoutDirection::label) {
                chosen.push((turn(to), "Updated auto-layout"));
            }
        }
        if let Some(al) = node.editable_layout() {
            let mut set = |settings| chosen.push((layout(settings), "Updated auto-layout"));
            let now = match al.primary_align.as_deref() {
                _ if al.has_auto_spacing() => Some(PrimaryAlign::SpaceBetween),
                now => PrimaryAlign::from_stored(now.unwrap_or("MIN")),
            };
            if let Some(to) = choice(ui, "Align", now, PrimaryAlign::ALL, PrimaryAlign::label) {
                set(LayoutSettings { primary_align: Some(to), ..Default::default() });
            }
            let is_row = al.direction == AutoLayoutDirection::Horizontal;
            let across = if is_row { CounterAlign::ALL } else { &CounterAlign::ALL[..3] };
            let now = CounterAlign::from_stored(al.counter_align.as_deref().unwrap_or("MIN"));
            if let Some(to) = choice(ui, "Across", now, across, CounterAlign::label) {
                set(LayoutSettings { counter_align: Some(to), ..Default::default() });
            }
            let mut wraps = al.wrap;
            if is_row && ui.checkbox(&mut wraps, "Wrap").changed() {
                set(LayoutSettings { wrap: Some(wraps), ..Default::default() });
            }

            let mut spacing = al.spacing;
            let mut counter_spacing = al.counter_spacing;
            let mut padding = al.padding;
            let old = before.auto_layout.as_ref().unwrap_or(al);
            ui.horizontal(|ui| {
                ui.label("Spacing");
                let field = egui::DragValue::new(&mut spacing).speed(1.0).custom_parser(parse(old.spacing));
                if track(ui.add(field)) {
                    live = Some(Edit::Spacing { guid, spacing });
                }
                if al.wraps() {
                    ui.label("Lines");
                    let field = egui::DragValue::new(&mut counter_spacing).speed(1.0).custom_parser(parse(old.counter_spacing));
                    if track(ui.add(field).on_hover_text("Space between wrapped lines")) {
                        let counter_spacing = Some(counter_spacing);
                        live = Some(layout(LayoutSettings { counter_spacing, ..Default::default() }));
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("Padding");
                let mut changed = false;
                for ((side, v), old) in ["Top", "Right", "Bottom", "Left"].iter().zip(&mut padding).zip(old.padding) {
                    let field = egui::DragValue::new(v).speed(1.0).custom_parser(parse(old)).range(0.0..=f32::MAX);
                    changed |= track(ui.add(field).on_hover_text(*side));
                }
                if changed {
                    live = Some(Edit::Padding { guid, padding });
                }
            });
        }
        let mut clips = node.clips_content;
        if can(&self.doc, &Edit::Clip { guid, clips }) && ui.checkbox(&mut clips, "Clip Content").changed() {
            chosen.push((Edit::Clip { guid, clips }, "Updated clipping"));
        }

        let mut opacity = node.opacity;
        let slider = egui::Slider::new(&mut opacity, 0.0..=1.0).text("Opacity").custom_parser(parse(before.opacity));
        if track(ui.add(slider)) {
            live = Some(Edit::Opacity { guid, opacity });
        }

        let mut radius = node.corner_radii.top_left;
        let old = before.corner_radii.top_left;
        if track(ui.add(egui::Slider::new(&mut radius, 0.0..=128.0).text("Radius").custom_parser(parse(old)))) {
            live = Some(Edit::CornerRadius {
                guid,
                radii: CornerRadii::uniform(radius),
            });
        }

        let stroke = |stroke| Edit::Stroke { guid, stroke };
        let is_adjustable = {
            let weight = Some(node.stroke_weight + 1.0);
            can(&self.doc, &stroke(StrokeSettings { weight, ..Default::default() }))
        };
        if !node.strokes.is_empty() && is_adjustable {
            let mut weight = node.stroke_weight;
            ui.horizontal(|ui| {
                ui.label("Stroke Weight");
                let field = egui::DragValue::new(&mut weight).speed(0.1).range(0.0..=MAX_LENGTH);
                if track(ui.add(field.custom_parser(parse(before.stroke_weight)))) {
                    live = Some(stroke(StrokeSettings { weight: Some(weight), ..Default::default() }));
                }
            });
            let now = StrokeAlign::from_stored(node.stroke_align.as_deref().unwrap_or("CENTER"));
            if let Some(to) = choice(ui, "Stroke Side", now, StrokeAlign::ALL, StrokeAlign::label) {
                chosen.push((stroke(StrokeSettings { align: Some(to), ..Default::default() }), "Updated stroke"));
            }
        }

        if node.node_type == "TEXT" {
            let look = node.text_style.clone().unwrap_or_default();
            let old = before.text_style.clone().unwrap_or_default();
            let set = |style| Edit::TextStyle { guid, style };
            if typed_field(ui, "Font", &mut self.typed.font, &mut self.typed_from.font) {
                let font_family = Some(self.typed.font.clone());
                chosen.push((set(TextSettings { font_family, ..Default::default() }), "Updated font"));
            }
            ui.horizontal(|ui| {
                ui.label("Font Size");
                let mut size = look.font_size.unwrap_or(12.0);
                let field = egui::DragValue::new(&mut size).speed(0.5).range(1.0..=MAX_LENGTH);
                if track(ui.add(field.custom_parser(parse(old.font_size.unwrap_or(12.0))))) {
                    live = Some(set(TextSettings { font_size: Some(size), ..Default::default() }));
                }
                ui.label("Weight");
                let mut weight = f32::from(look.font_weight.unwrap_or(400));
                let field = egui::DragValue::new(&mut weight).speed(10.0).range(100.0..=900.0).fixed_decimals(0);
                if track(ui.add(field.custom_parser(parse(f32::from(old.font_weight.unwrap_or(400)))))) {
                    live = Some(set(TextSettings { font_weight: Some(weight.round() as u16), ..Default::default() }));
                }
            });
            ui.horizontal(|ui| {
                ui.label("Line Height");
                let height = look.resolved_line_height_px();
                let mut is_auto = height.is_none();
                if ui.checkbox(&mut is_auto, "Auto").changed() {
                    // About what most fonts ask for.
                    let own = (look.font_size.unwrap_or(12.0) * 1.2).round().max(1.0);
                    let line_height = Some(if is_auto { LineHeight::Auto } else { LineHeight::Pixels(own) });
                    chosen.push((set(TextSettings { line_height, ..Default::default() }), "Updated line height"));
                }
                if let Some(mut px) = height {
                    let old = old.resolved_line_height_px().unwrap_or(px);
                    let field = egui::DragValue::new(&mut px).speed(0.5).range(1.0..=MAX_LENGTH);
                    if track(ui.add(field.custom_parser(parse(old)))) {
                        let line_height = Some(LineHeight::Pixels(px));
                        live = Some(set(TextSettings { line_height, ..Default::default() }));
                    }
                }
            });
            let now = TextAlign::from_stored(look.align_horizontal.as_deref().unwrap_or("LEFT"));
            if let Some(to) = choice(ui, "Align Text", now, TextAlign::ALL, TextAlign::label) {
                chosen.push((set(TextSettings { align_horizontal: Some(to), ..Default::default() }), "Updated alignment"));
            }
            let now = TextVerticalAlign::from_stored(look.align_vertical.as_deref().unwrap_or("TOP"));
            if let Some(to) = choice(ui, "In Its Box", now, TextVerticalAlign::ALL, TextVerticalAlign::label) {
                chosen.push((set(TextSettings { align_vertical: Some(to), ..Default::default() }), "Updated alignment"));
            }
        }

        if live.is_some() || note.is_some() {
            self.edit_note = note;
        }
        if let Some(edit) = live {
            let result = self.doc.edit_live(&edit);
            self.edited(result, None);
        }
        if is_typing && !released {
            self.before_typing = Some(before);
        }
        if is_cancelled {
            self.doc.cancel_gesture();
            self.edited(Ok(false), None);
        }
        if released {
            self.doc.end_gesture();
        }
        for (edit, done) in chosen {
            self.apply_typed(&edit, done);
        }

        let mut visible = node.visible;
        if !is_page && ui.checkbox(&mut visible, "Visible").changed() {
            let result = self.doc.edit(&Edit::Visible { guid, visible });
            self.edited(result, Some("Updated visibility"));
        }

        if (node.is_group() || node.is_boolean()) && ui.button("Ungroup").clicked() {
            self.ungroup_selected();
            return;
        }

        if node.is_boolean() {
            ui.horizontal(|ui| {
                ui.label("Shape");
                for operation in BooleanOperation::ALL {
                    let is_set = node.boolean_operation == Some(operation);
                    if ui.selectable_label(is_set, operation.label()).clicked() && !is_set {
                        let result = self.doc.edit(&Edit::Boolean { guid, operation });
                        self.edited(result, Some("Updated shape"));
                    }
                }
            });
        }

        if node.node_type == "TEXT" {
            ui.separator();
            ui.label("Text");
            if let Some(ref style) = node.text_style
                && let Some(ref family) = style.font_family
                && !font_installed(style)
            {
                ui.colored_label(
                    Color32::from_rgb(251, 191, 36),
                    format!(
                        "{family} is not installed. Edited text uses another font, so its \
                         size and the layout around it can differ from Figma. Install the font \
                         and reopen Ponte."
                    ),
                );
            }
            let field = egui::TextEdit::multiline(&mut self.typed.text).show(ui);
            if std::mem::take(&mut self.type_text) {
                let mut state = field.state;
                let all = egui::text::CCursorRange::two(egui::text::CCursor::default(), field.galley.end());
                state.cursor.set_char_range(Some(all));
                state.store(ui.ctx(), field.response.id);
                field.response.request_focus();
            }
            if ui.button("Apply Text").clicked() {
                self.keep_typed();
            }
        }

        ui.separator();
        ui.label("Primary Solid Fill (Hex)");
        if color_field(ui, "Apply Fill", &mut self.typed.fill) {
            self.apply_fill(node);
        }
        if can(&self.doc, &stroke(StrokeSettings::default())) {
            ui.label("Stroke Color (Hex)");
            if color_field(ui, "Apply Stroke", &mut self.typed.stroke) {
                self.apply_stroke(node);
            }
            if !node.strokes.is_empty() && ui.button("Remove Stroke").clicked() {
                let result = self.doc.edit(&stroke(StrokeSettings { paints: Some(Vec::new()), ..Default::default() }));
                if result.is_ok() {
                    self.typed.stroke.clear();
                    self.typed_from.stroke.clear();
                }
                self.edited(result, Some("Removed stroke"));
            }
        }
        if let Some(note) = &self.edit_note {
            ui.colored_label(Color32::from_rgb(248, 113, 113), note);
        }
        self.shader_field(ui, guid, node);
    }

    fn shader_field(&mut self, ui: &mut egui::Ui, guid: Guid, node: &DesignNode) {
        let has_shader = !self.typed_from.shader.is_empty();
        egui::CollapsingHeader::new("Shader Fill (WGSL)")
            .id_salt(("shader", guid))
            .default_open(has_shader)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.typed.shader)
                            .code_editor()
                            .desired_width(f32::INFINITY),
                    );
                });
                ui.horizontal(|ui| {
                    if self.typed.shader.is_empty() && ui.button("Insert Example").clicked() {
                        self.typed.shader = EXAMPLE_SHADER.into();
                    }
                    if ui.button("Apply Shader").clicked() {
                        self.apply_shader(guid, node);
                    }
                });
                let problem = self.shader_error.as_deref();
                let problem = problem.or_else(|| self.image_cache.problem_of_shader(&self.typed_from.shader));
                if let Some(why) = problem {
                    ui.colored_label(Color32::from_rgb(251, 191, 36), why);
                }
                ui.weak("Leave it empty to remove the shader.");
            });
    }

    fn apply_shader(&mut self, guid: Guid, node: &DesignNode) {
        let source = self.typed.shader.clone();
        let is_empty = source.trim().is_empty();
        if !is_empty && let Err(e) = check_shader(&source) {
            self.shader_error = Some(e.to_string());
            return;
        }
        self.shader_error = None;
        let mut fills = node.fills.clone();
        let current = fills.iter().rposition(|p| matches!(p, Paint::Shader { visible: true, .. }));
        match current {
            Some(i) if is_empty => drop(fills.remove(i)),
            None if is_empty => {}
            Some(i) => {
                if let Paint::Shader { source: old, .. } = &mut fills[i] {
                    *old = source;
                }
            }
            None => fills.push(Paint::Shader { source, opacity: 1.0, visible: true }),
        }
        let result = self.doc.edit(&Edit::Fills { guid, fills });
        if result.is_ok() {
            self.typed_from.shader.clone_from(&self.typed.shader);
        }
        self.edited(result, Some("Updated shader"));
    }

    fn apply_fill(&mut self, node: &DesignNode) {
        let Some(fills) = self.with_typed_color(&self.typed.fill.clone(), &node.fills) else { return };
        let result = self.doc.edit(&Edit::Fills { guid: node.guid, fills });
        if result.is_ok() {
            self.typed_from.fill.clone_from(&self.typed.fill);
        }
        self.edited(result, Some("Updated fill"));
    }

    fn apply_stroke(&mut self, node: &DesignNode) {
        let Some(paints) = self.with_typed_color(&self.typed.stroke.clone(), &node.strokes) else { return };
        let stroke = StrokeSettings { paints: Some(paints), ..Default::default() };
        let result = self.doc.edit(&Edit::Stroke { guid: node.guid, stroke });
        if result.is_ok() {
            self.typed_from.stroke.clone_from(&self.typed.stroke);
        }
        self.edited(result, Some("Updated stroke"));
    }

    /// The paints with the typed color as the topmost one. `None`, with a note, if it is no color.
    fn with_typed_color(&mut self, typed: &str, paints: &[Paint]) -> Option<Vec<Paint>> {
        let color = parse_color(typed).filter(|c| [c.r, c.g, c.b, c.a].iter().all(|part| part.is_finite()));
        let Some(color) = color else {
            self.edit_note = Some(format!("“{typed}” is not a color. Use #RGB, #RRGGBB or rgba(...)"));
            return None;
        };
        self.edit_note = None;
        let mut paints = paints.to_vec();
        match top_color(&paints).map(|i| &mut paints[i]) {
            // A design can have finer values than the text of a color.
            Some(Paint::Solid { color: old, .. }) if old.to_hex_rgba() == color.to_hex_rgba() => {}
            Some(Paint::Solid { color: old, .. }) => *old = color,
            _ => paints.push(Paint::Solid {
                color,
                opacity: 1.0,
                visible: true,
                blend_mode: None,
                variable_ref: None,
            }),
        }
        Some(paints)
    }
}

/// One of a few values. Returns another one if it is clicked.
fn choice<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    label: &str,
    now: Option<T>,
    options: &[T],
    name: impl Fn(T) -> &'static str,
) -> Option<T> {
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        let clicked = |to: &&T| {
            let is_set = now == Some(**to);
            ui.selectable_label(is_set, name(**to)).clicked() && !is_set
        };
        options.iter().filter(clicked).last().copied()
    })
    .inner
}

/// A line of text that counts when Enter is pressed or something else is clicked. Escape brings
/// back `from`.
fn typed_field(ui: &mut egui::Ui, label: &str, typed: &mut String, from: &mut String) -> bool {
    let left = ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::TextEdit::singleline(typed).desired_width(f32::INFINITY)).lost_focus()
    });
    if left.inner && ui.input(|i| i.key_pressed(Key::Escape)) {
        typed.clone_from(from);
    }
    left.inner && typed != from
}

/// Whether the color in the field is to be applied, by the button or Enter.
fn color_field(ui: &mut egui::Ui, button: &str, typed: &mut String) -> bool {
    let mut apply = false;
    // The button first: the field gets what is left, so that the panel does not have to grow.
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            apply |= ui.button(button).clicked();
            let field = ui.add(egui::TextEdit::singleline(typed).desired_width(f32::INFINITY));
            apply |= field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        },
    );
    apply
}

/// Which fill the color field shows and changes: the topmost color that is seen.
fn top_color(fills: &[Paint]) -> Option<usize> {
    fills.iter().rposition(|p| matches!(p, Paint::Solid { visible: true, .. }))
}

fn tool_bar_id() -> egui::Id {
    egui::Id::unique("ponte_tools")
}

/// Reads numbers as egui does.
fn parse_number(text: &str) -> Option<f64> {
    let text: String = text.chars().filter(|c| !c.is_whitespace()).map(|c| if c == '−' { '-' } else { c }).collect();
    text.parse().ok().filter(|number: &f64| number.is_finite())
}

const EXAMPLE_SHADER: &str = "\
// at: this point of the layer. size: of the layer.
fn fill(at: vec2f, size: vec2f) -> vec4f {
  let p = at / size;
  let wave = 0.5 + 0.5 * sin(p.x * 12.0 + p.y * 8.0);
  return vec4f(mix(vec3f(0.1, 0.2, 0.9), vec3f(0.9, 0.3, 0.6), wave), 1.0);
}
";

impl PonteApp {
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !self.confirm_close {
            self.handle_shortcuts(&ctx);
        }
        self.guard_close(&ctx);
        self.follow_file(&ctx);
        self.follow_pictures(&ctx);
        self.follow_code(&ctx);

        self.bars(ui);
        self.conflict_bar(ui);
        self.live.bar(ui, &self.doc);
        egui::Panel::left("ponte_layers")
            .resizable(true)
            .default_size(240.0)
            .size_range(180.0..=400.0)
            .show(ui, |ui| self.layers_panel(ui));

        egui::Panel::right("ponte_inspector")
            .resizable(true)
            .default_size(300.0)
            .size_range(240.0..=460.0)
            .show(ui, |ui| self.right_panel(ui, &ctx));

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::from_rgb(20, 20, 22)))
            .show(ui, |ui| self.canvas_area(ui, &ctx));
        let changes = self.doc.component_changes();
        self.live.variants_window(&ctx, &self.doc, changes, |guid, scale, dpr, margin| {
            let (images, glyphs) = (&mut self.image_cache, &mut self.glyph_cache);
            let archive = Some(&mut self.archive);
            render_node_picture(&self.doc, archive, images, glyphs, guid, scale, dpr, margin).ok()
        });

        let shown = send::Shown {
            doc: &self.doc,
            selected: &self.selected,
            edits: self.edits_made(),
            links: self.live.links(),
        };
        self.send.window(&ctx, &shown);
        self.show_plugins(&ctx);
        let target = self.agent_target();
        if self.agents.window(&ctx, &target) {
            self.save();
        }

        if self.dirty {
            ctx.request_repaint();
        }
    }
}

pub(crate) fn world_delta_to_parent_local(parent_xf: Matrix2D, dwx: f32, dwy: f32) -> (f32, f32) {
    let det = parent_xf.m00 * parent_xf.m11 - parent_xf.m01 * parent_xf.m10;
    if det.abs() < 1e-6 || !det.is_finite() {
        return (dwx, dwy);
    }
    let inv = 1.0 / det;
    let dlx = (parent_xf.m11 * dwx - parent_xf.m01 * dwy) * inv;
    let dly = (-parent_xf.m10 * dwx + parent_xf.m00 * dwy) * inv;
    (dlx, dly)
}

pub(crate) fn draw_pill(painter: &Painter, center: Pos2, text: &str, bg: Color32) {
    let font = FontId::proportional(11.0);
    let galley = painter.layout_no_wrap(text.to_string(), font, Color32::WHITE);
    let pad = Vec2::new(6.0, 2.0);
    let rect = EguiRect::from_center_size(center, galley.size() + pad * 2.0);
    painter.rect_filled(rect, CornerRadius::same(4), bg);
    painter.galley(rect.min + pad, galley, Color32::WHITE);
}

fn trim_rem(rem: f32) -> String {
    let s = format!("{rem:.3}");
    format!("{}rem", s.trim_end_matches('0').trim_end_matches('.'))
}

/// Give an edit field the layer's new value, unless it holds typing and the value did not change.
/// Returns whether typing was replaced.
fn follow_field(typed: &mut String, from: &mut String, now: String) -> bool {
    let typing = typed != from;
    if typing && *from == now {
        return false;
    }
    let lost = typing && *typed != now;
    typed.clone_from(&now);
    *from = now;
    lost
}

fn export_path(guid: Guid, ext: &str) -> PathBuf {
    let safe = format!("{}-{}-{}", std::process::id(), guid.session_id, guid.local_id);
    std::env::temp_dir().join(format!("ponte-export-{safe}.{ext}"))
}

fn safe_write_export(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing to write through symlink",
        ));
    }
    fs::write(path, bytes)
}

/// The keys held during a click. `modifiers` has those at the end of the frame, when they may be up
/// again after a quick click.
fn held_in_click(input: &egui::InputState) -> egui::Modifiers {
    let of_button = input.events.iter().find_map(|event| match event {
        egui::Event::PointerButton { modifiers, .. } => Some(*modifiers),
        _ => None,
    });
    of_button.unwrap_or(input.modifiers)
}

/// The name of a layer, or what it is if it has none.
pub(crate) fn shown_name(node: &DesignNode) -> &str {
    if node.name.is_empty() { &node.node_type } else { &node.name }
}

fn short_type_tag(node: &DesignNode) -> &'static str {
    match node.node_type.as_str() {
        _ if node.is_group() => "[G]",
        "FRAME" => "[F]",
        "INSTANCE" => "[I]",
        "SYMBOL" => "[C]",
        "TEXT" => "[T]",
        "VECTOR" => "[V]",
        "BOOLEAN_OPERATION" => "[B]",
        "ELLIPSE" => "[O]",
        "RECTANGLE" | "ROUNDED_RECTANGLE" => "[R]",
        "SECTION" => "[S]",
        _ => "[-]",
    }
}

/// The file for a design that has none yet. The window waits meanwhile.
fn ask_where_to_save() -> Option<PathBuf> {
    let path = rfd::FileDialog::new()
        .set_title("Save the design")
        .add_filter("Ponte designs (.ponte)", &["ponte"])
        .set_file_name("Untitled.ponte")
        .save_file()?;
    Some(match path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ponte")) {
        true => path,
        false => PathBuf::from(format!("{}.ponte", path.display())),
    })
}

/// A name next to `path` that no file has yet.
fn free_copy(path: &Path) -> Option<PathBuf> {
    let stem = path.file_stem()?.to_string_lossy();
    (1..100)
        .map(|n| match n {
            1 => path.with_file_name(format!("{stem} copy.ponte")),
            n => path.with_file_name(format!("{stem} copy {n}.ponte")),
        })
        .find(|copy| fs::symlink_metadata(copy).is_err())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{self, design::{write_fig, Node}};
    use ponte_fig::FigDocument;
    use crate::testing::Hand;
    use egui::Event;
    use ponte_render::SkiaTextMeasurer;

    const FRAME: Guid = Guid { session_id: 1, local_id: 2 };

    /// The app without its window, showing a frame.
    struct Screen {
        app: PonteApp,
        hand: Hand,
        panel_width: f32,
    }

    impl Screen {
        fn new(name: &str, frame: Node) -> Self {
            let fig = common::temp_fig_path(name);
            write_fig(&fig, vec![Node::new(1, None, "CANVAS"), frame.pair("size", 208.0, 160.0)]);
            let (doc, archive) = FigDocument::open_with_archive(&fig).unwrap();
            std::fs::remove_file(&fig).unwrap();
            let doc = Document::new(doc, Box::new(SkiaTextMeasurer));
            let live = LiveSettings { from: String::new(), links: None, start: false };
            let app = PonteApp::new(doc, archive, LibraryIndex::new(), DesignSystemWorkspace::new(), live, Default::default(), None);
            let mut screen = Self { app, hand: Hand::new(1440.0, 900.0), panel_width: 300.0 };
            screen.show(vec![]);
            screen
        }

        fn show(&mut self, events: Vec<Event>) {
            let app = &mut self.app;
            self.hand.frame(events, |ui| {
                app.bars(ui);
                let node = app.doc.get_node(&FRAME).unwrap().clone();
                let panel = egui::Panel::right("panel").resizable(true).default_size(self.panel_width).size_range(240.0..=460.0);
                self.panel_width = panel.show(ui, |ui| app.edit_panel(ui, &node)).response.rect.width();
            });
        }

        /// Replaces the text of a field and presses Enter.
        fn enter(&mut self, field: &str, text: &str) {
            self.type_in(field, text, Key::Enter);
        }

        fn click(&mut self, text: &str) {
            self.hand.click(text).into_iter().for_each(|events| self.show(events));
        }

        /// Click one of the values behind a label.
        fn click_in(&mut self, label: &str, value: &str) {
            let row = self.hand.texts.iter().find(|(text, _)| text == label).expect(label).1;
            let is_it = |(text, at): &&(String, EguiRect)| text == value && (at.center().y - row.center().y).abs() < 6.0;
            let pos = self.hand.texts.iter().find(is_it).unwrap_or_else(|| panic!("{value}: {:?}", self.hand.texts)).1.center();
            self.hand.click_at(pos).into_iter().for_each(|events| self.show(events));
            self.show(vec![]);
        }

        /// Letter by letter, and then the last key.
        fn type_in(&mut self, field: &str, text: &str, end: Key) {
            self.click(field);
            self.type_here(text, end);
        }

        fn type_here(&mut self, text: &str, end: Key) {
            let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
            self.show(vec![key(Key::A, egui::Modifiers::COMMAND)]);
            for letter in text.chars() {
                self.show(vec![Event::Text(letter.into())]);
            }
            self.app.dirty = false;
            self.show(vec![key(end, egui::Modifiers::NONE)]);
            self.show(vec![]);
            self.show(vec![]);
        }
    }

    fn red(node: &DesignNode) -> f32 {
        match node.fills.last() {
            Some(Paint::Solid { color, .. }) => color.r,
            _ => panic!("no color"),
        }
    }

    #[test]
    fn the_edit_panel_keeps_its_width() {
        let mut screen = Screen::new("panel-width", Node::new(2, Some(1), "FRAME").grey(0.5));
        for width in [300.0, 240.0] {
            (screen.panel_width, screen.hand.ctx) = (width, egui::Context::default());
            for _ in 0..3 {
                screen.show(vec![]);
                assert_eq!(screen.panel_width, width);
            }
            assert!(screen.hand.find("Apply Fill").right() <= screen.hand.size.x);
        }
    }

    #[test]
    fn enter_applies_a_color_and_a_wrong_one_is_told_in_the_panel() {
        let mut screen = Screen::new("enter-color", Node::new(2, Some(1), "FRAME").grey(0.5));
        let field = |screen: &Screen| screen.app.typed.fill.clone();
        let old = field(&screen);
        screen.enter(&old, &old);
        assert!(!screen.app.doc.can_undo(), "the same color is not an edit");
        screen.enter(&old, "zzz");
        assert!(screen.hand.has("is not a color"));
        assert_eq!(red(screen.app.doc.get_node(&FRAME).unwrap()), 0.5);
        screen.enter("zzz", "#ff0000");
        assert_eq!(red(screen.app.doc.get_node(&FRAME).unwrap()), 1.0);
        assert!(!screen.hand.has("is not a color"));
    }

    #[test]
    fn the_color_field_shows_the_fill_that_it_changes() {
        let mut screen = Screen::new("top-fill", Node::new(2, Some(1), "FRAME").grey(0.5));
        let solid = |r| Paint::Solid {
            color: Color::new(r, 0.0, 0.0, 1.0),
            opacity: 1.0,
            visible: true,
            blend_mode: None,
            variable_ref: None,
        };
        screen.app.doc.edit(&Edit::Fills { guid: FRAME, fills: vec![solid(0.0), solid(1.0)] }).unwrap();
        assert_eq!(parse_color(&screen.app.field_values(Some(FRAME)).fill).unwrap().r, 1.0);
    }

    #[test]
    fn a_text_that_is_not_a_number_is_told_in_the_panel() {
        let mut screen = Screen::new("wrong-number", Node::new(2, Some(1), "FRAME").grey(0.5));
        screen.enter("208", "abc");
        assert!(screen.hand.has("“abc” is not a number"));
        assert_eq!(screen.app.doc.get_node(&FRAME).unwrap().width, 208.0);
        screen.enter("208", "300");
        assert_eq!(screen.app.doc.get_node(&FRAME).unwrap().width, 300.0);
        assert!(!screen.hand.has("is not a number"));
    }

    #[test]
    fn a_number_counts_only_as_a_whole() {
        let card = Node::new(2, Some(1), "FRAME").grey(0.5).float("cornerRadius", 24.0);
        let mut screen = Screen::new("whole-number", card);
        let now = |screen: &Screen| {
            let node = screen.app.doc.get_node(&FRAME).unwrap();
            (node.width, node.corner_radii.top_left, node.opacity)
        };
        let old = now(&screen);
        assert_eq!(old, (208.0, 24.0, 1.0));
        for (field, text) in [("208", "12,5"), ("208", "30abc"), ("24", "12,5"), ("24", "8abc"), ("1.000", "0,5")] {
            screen.enter(field, text);
            assert_eq!(now(&screen), old, "{text} in {field}");
            assert!(screen.hand.has("is not a number"), "{text} in {field}: {:?}", screen.hand.texts);
            assert!(!screen.app.doc.can_undo(), "{text} in {field}");
            for text in [text, "77"] {
                screen.type_in(field, text, Key::Escape);
                assert_eq!(now(&screen), old, "{text} in {field}, then Escape");
                assert!(!screen.app.doc.can_undo(), "{text} in {field}, then Escape");
            }
            assert!(screen.app.dirty, "the canvas shows the old value again");
        }
        screen.enter("208", "12.5");
        screen.enter("24", "8");
        screen.enter("1.000", "0.5");
        assert_eq!(now(&screen), (12.5, 8.0, 0.5));
        // Each is one step.
        for _ in 0..3 {
            assert_eq!(screen.app.doc.undo(), Some(FRAME));
        }
        assert_eq!(now(&screen), old);

        // To the next field and back, without the pointer. What was typed first stays.
        screen.show(vec![]);
        screen.type_in("208", "300", Key::Tab);
        let key = |modifiers| Event::Key { key: Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers };
        screen.show(vec![key(egui::Modifiers::SHIFT)]);
        (0..2).for_each(|_| screen.show(vec![]));
        ["9", "x"].into_iter().for_each(|letter| screen.show(vec![Event::Text(letter.into())]));
        assert!(screen.app.before_typing.is_some(), "it is typed into a field");
        assert_eq!(now(&screen).0, 300.0);
        screen.show(vec![Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }]);
        assert_eq!(screen.app.doc.undo(), Some(FRAME));
        assert_eq!(now(&screen), old);

        // Another layer was selected while the field is used.
        screen.show(vec![]);
        screen.type_in("208", "50", Key::F1);
        let before = screen.app.before_typing.as_mut().unwrap();
        (before.guid, before.width) = (Guid::new(1, 77), 999.0);
        screen.show(vec![Event::Text("x".into())]);
        assert_eq!(now(&screen).0, 50.0);
        assert!(parse_number("inf").is_none() && parse_number("NaN").is_none());

        let list = Node::new(2, Some(1), "FRAME").name("stackMode", "VERTICAL").float("stackSpacing", 11.0);
        let list = list.padding(17.0, 13.0, 17.0, 13.0);
        let mut screen = Screen::new("whole-spacing", list);
        for field in ["11", "17", "13"] {
            screen.enter(field, "3,5");
            assert!(screen.hand.has("is not a number") && !screen.app.doc.can_undo(), "{field}: {:?}", screen.hand.texts);
        }
        screen.enter("17", "19");
        let node = screen.app.doc.get_node(&FRAME).unwrap();
        assert_eq!(node.auto_layout.as_ref().unwrap().padding, [19.0, 13.0, 17.0, 13.0]);
    }

    #[test]
    fn a_name_counts_when_the_field_is_left() {
        let mut screen = Screen::new("name-field", Node::new(2, Some(1), "FRAME"));
        screen.app.doc.edit(&Edit::Name { guid: FRAME, name: "Old card".into() }).unwrap();
        screen.app.edit_node_guid = None;
        (0..2).for_each(|_| screen.show(vec![]));
        let name = |screen: &Screen| screen.app.doc.get_node(&FRAME).unwrap().name.clone();
        screen.click_in("Name", "Old card");
        screen.type_here("New card", Key::F1);
        assert_eq!((name(&screen).as_str(), screen.app.typed.name.as_str()), ("Old card", "New card"));
        screen.type_here("Newer card", Key::Escape);
        assert_eq!((name(&screen).as_str(), screen.app.typed.name.as_str()), ("Old card", "Old card"));
        screen.click_in("Name", "Old card");
        screen.type_here("New card", Key::Enter);
        assert_eq!(name(&screen), "New card");
        assert!(!screen.app.has_typing());
        screen.click_in("Name", "New card");
        screen.type_here(" ", Key::Enter);
        assert_eq!(name(&screen), "New card");
        assert!(screen.app.status_msg.as_ref().unwrap().contains("needs a name"));

        // A click elsewhere counts too, and does what it is for.
        let mut screen = Screen::new("name-left", Node::new(2, Some(1), "FRAME"));
        screen.app.typed.name = "Kept".into();
        screen.show(vec![]);
        screen.click_in("Name", "Kept");
        screen.click("Column");
        assert_eq!(name(&screen), "Kept");
        assert!(screen.app.doc.get_node(&FRAME).unwrap().auto_layout.is_some());
    }

    #[test]
    fn typing_is_kept_when_another_layer_is_selected_or_the_design_is_saved() {
        let mut screen = Screen::new("kept", Node::new(2, Some(1), "TEXT").text("Words"));
        screen.app.start_drawing();
        let typed = Fields { name: "Title".into(), text: "More".into(), font: "Inter".into(), ..Default::default() };
        let values = |screen: &Screen| {
            let node = screen.app.doc.get_node(&FRAME).unwrap().clone();
            (node.name, node.text.unwrap(), node.text_style.and_then(|s| s.font_family))
        };
        let new = ("Title".to_string(), "More".to_string(), Some("Inter".to_string()));
        for is_saved in [false, true] {
            let app = &mut screen.app;
            app.select_node(Some(FRAME));
            app.typed = typed.clone();
            if is_saved {
                // There is no file for this design, but its fields come first.
                assert!(!app.save());
            } else {
                app.select_node(None);
            }
            assert!(!screen.app.has_typing());
            assert_eq!(values(&screen), new, "{is_saved}");
            while screen.app.doc.undo().is_some() {}
            screen.app.sync_edit_buffers(None);
        }

        // A layer keeps its name if the typed one is only a space.
        let old = values(&screen);
        screen.app.select_node(Some(FRAME));
        screen.app.typed.name = " ".into();
        screen.app.select_node(None);
        assert_eq!(values(&screen), old);
        assert!(screen.app.status_msg.as_ref().unwrap().contains("needs a name"));
    }

    #[test]
    fn auto_layout_strokes_and_clipping_are_set_with_clicks() {
        let mut screen = Screen::new("settings", Node::new(2, Some(1), "FRAME").grey(0.5));
        let node = |screen: &Screen| screen.app.doc.get_node(&FRAME).unwrap().clone();
        assert!(!screen.hand.has("Across") && !screen.hand.has("Hug") && !screen.hand.has("Stroke Side"));
        screen.click("Column");
        screen.show(vec![]);
        let layout = |screen: &Screen| node(screen).auto_layout.unwrap();
        assert_eq!((layout(&screen).direction, node(&screen).width), (AutoLayoutDirection::Vertical, 208.0));
        assert!(!screen.hand.has("Baseline") && !screen.hand.has("Wrap"), "only a row has them");
        screen.click("Row");
        screen.click_in("Align", "Spread");
        screen.click_in("Across", "Center");
        screen.click("Wrap");
        let now = layout(&screen);
        assert_eq!((now.primary_align.as_deref(), now.counter_align.as_deref()), (Some("SPACE_BETWEEN"), Some("CENTER")));
        assert!(now.wrap);
        screen.click_in("Height", "Hug");
        assert_eq!((node(&screen).height, layout(&screen).hugs(1), layout(&screen).hugs(0)), (0.0, true, false));

        let clips = node(&screen).clips_content;
        screen.click("Clip Content");
        assert_eq!(node(&screen).clips_content, !clips);

        screen.app.typed.stroke = "#ff0000".into();
        screen.show(vec![]);
        screen.click("Apply Stroke");
        screen.show(vec![]);
        assert_eq!((node(&screen).strokes.len(), node(&screen).stroke_weight), (1, 1.0));
        screen.click_in("Stroke Side", "Outside");
        assert_eq!(node(&screen).stroke_align.as_deref(), Some("OUTSIDE"));
        screen.click("Remove Stroke");
        assert!(node(&screen).strokes.is_empty() && !screen.app.has_typing());

        screen.click_in("Auto-layout", "None");
        assert_eq!(node(&screen).auto_layout, None);
        while screen.app.doc.undo().is_some() {}
        assert!(!screen.app.doc.has_unsaved_edits());
    }

    #[test]
    fn a_text_is_styled_in_the_panel() {
        let mut screen = Screen::new("text-style", Node::new(2, Some(1), "TEXT").text("Words"));
        let size = TextSettings { font_size: Some(21.0), ..Default::default() };
        screen.app.doc.edit(&Edit::TextStyle { guid: FRAME, style: size }).unwrap();
        screen.show(vec![]);
        let style = |screen: &Screen| screen.app.doc.get_node(&FRAME).unwrap().text_style.clone().unwrap();
        screen.enter("21", "33");
        assert_eq!(style(&screen).font_size, Some(33.0));
        screen.enter("400", "700");
        assert_eq!((style(&screen).font_weight, style(&screen).font_style.as_deref()), (Some(700), Some("Bold")));
        assert_eq!(style(&screen).resolved_line_height_px(), None);
        screen.click_in("Line Height", "Auto");
        assert_eq!(style(&screen).resolved_line_height_px(), Some(40.0));
        screen.click_in("Align Text", "Center");
        screen.click_in("In Its Box", "Middle");
        let now = style(&screen);
        assert_eq!((now.align_horizontal.as_deref(), now.align_vertical.as_deref()), (Some("CENTER"), Some("CENTER")));
        // Each is one step, and the size from the start is another.
        for _ in 0..6 {
            assert_eq!(screen.app.doc.undo(), Some(FRAME));
        }
        assert!(!screen.app.doc.can_undo());
    }

    #[test]
    fn a_shader_is_applied_refused_undone_and_removed() {
        let mut screen = Screen::new("shader-field", Node::new(2, Some(1), "FRAME").grey(0.5));
        let shader = |screen: &Screen| match screen.app.doc.get_node(&FRAME).unwrap().fills.last() {
            Some(Paint::Shader { source, .. }) => Some(source.trim().to_string()),
            _ => None,
        };
        let white = "fn fill(at: vec2f, size: vec2f) -> vec4f { return vec4f(1); }";
        let old = Paint::Shader { source: white.into(), opacity: 1.0, visible: true };
        screen.app.doc.edit(&Edit::Fills { guid: FRAME, fills: vec![old] }).unwrap();
        // The section starts open for a layer that has a shader.
        screen.app.edit_node_guid = None;
        screen.hand.ctx = egui::Context::default();
        screen.show(vec![]);
        screen.show(vec![]);

        let half = white.replace("(1)", "(0.5)");
        screen.type_in(white, &half, Key::F1);
        assert_eq!(shader(&screen).unwrap(), white, "typing alone changes nothing");
        screen.click("Apply Shader");
        assert_eq!(shader(&screen).unwrap(), half);

        screen.type_in(&half, &white.replace("(1)", "(q)"), Key::F1);
        screen.click("Apply Shader");
        screen.show(vec![]);
        assert!(screen.hand.has("no definition in scope for identifier: `q`"), "{:?}", screen.hand.texts);
        assert_eq!(shader(&screen).unwrap(), half);

        screen.click("Undo");
        assert_eq!(shader(&screen).unwrap(), white);
        screen.show(vec![]);
        assert!(!screen.hand.has("no definition"));
        screen.type_in(white, "", Key::Backspace);
        screen.click("Apply Shader");
        assert_eq!(shader(&screen), None);
    }

    #[test]
    fn messages_do_not_cover_anything() {
        let mut screen = Screen::new("messages", Node::new(2, Some(1), "FRAME").grey(0.5));
        let long = format!("Save failed: {}", "a long reason ".repeat(30));
        for (width, message) in [(1440.0, "Saved the design"), (1440.0, &long), (960.0, &long)] {
            screen.hand.size.x = width;
            screen.app.status_msg = Some(message.into());
            screen.show(vec![]);
            screen.show(vec![]);
            let shown = screen.hand.find(message);
            assert!(shown.width() > 80.0 && shown.max.x <= width, "{shown:?}");
            let others = screen.hand.texts.iter().filter(|(text, _)| text != message);
            for (text, rect) in others {
                assert!(!rect.intersects(shown), "{text} at {rect:?} and the message at {shown:?}");
            }
        }
    }

    fn follow(typed: &str, from: &str, now: &str) -> (String, bool) {
        let (mut typed, mut from) = (typed.to_string(), from.to_string());
        let lost = follow_field(&mut typed, &mut from, now.to_string());
        assert!(from == now);
        (typed, lost)
    }

    #[test]
    fn typing_stays_until_the_same_property_changes() {
        assert_eq!(follow("mine", "old", "old"), ("mine".into(), false));
        assert_eq!(follow("old", "old", "theirs"), ("theirs".into(), false));
        assert_eq!(follow("mine", "old", "theirs"), ("theirs".into(), true));
        assert_eq!(follow("same", "old", "same"), ("same".into(), false));
    }
}
