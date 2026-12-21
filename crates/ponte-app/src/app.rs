use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::PathBuf;

use egui::{
    Color32, ColorImage, CornerRadius, FontId, Key, Painter, Pos2, Rect as EguiRect, Sense, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use ponte_code::{
    generate_node_snippets, parse_color, resolve_component_for_file, DesignSystemWorkspace,
    NodeCodeSnippets,
};
use ponte_core::{
    Color, ComponentMatch, CssBaseline, DesignNode, Guid, Matrix2D, Paint, Rect, TokenMatchVerdict,
};
use ponte_fig::{
    export_node_svg, FigArchive, FigDocument, LibraryIndex, ResolvedInstance, VariableValue,
};
use ponte_render::{
    hit_test_with_slop, render_node_to_png, render_viewport_rgba, Camera2D, GlyphPathCache,
    ImageCache,
};

use crate::history::{EditCommand, UndoStack};
use crate::redline::compute_redlines;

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

struct DragState {
    guid: Guid,
    start_world: (f32, f32),
    orig_x: f32,
    orig_y: f32,
    current_x: f32,
    current_y: f32,
    parent_xf: Matrix2D,
    current_world_dx: f32,
    current_world_dy: f32,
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

pub struct PonteApp {
    doc: FigDocument,
    archive: FigArchive,
    lib_idx: LibraryIndex,
    ws: DesignSystemWorkspace,
    image_cache: ImageCache,
    glyph_cache: GlyphPathCache,
    history: UndoStack,
    history_gen: u64,

    mode: AppMode,
    code_tab: CodeTab,
    current_page: Option<Guid>,
    selected_mode: Option<String>,
    available_modes: Vec<String>,
    selected: Option<Guid>,
    hovered: Option<Guid>,
    expanded: HashSet<Guid>,
    layer_search: String,

    camera: Camera2D,
    canvas_size_px: [u32; 2],
    canvas_dpr: f32,
    canvas_tex: Option<TextureHandle>,
    dirty: bool,
    fitted_once: bool,
    last_draw_ms: u64,
    last_nodes_drawn: usize,
    render_error: Option<String>,

    inspector_cache: Option<InspectorCache>,
    drag_move: Option<DragState>,
    edit_gesture_open: Option<(Guid, &'static str)>,
    edit_node_guid: Option<Guid>,
    edit_text_buf: String,
    edit_fill_buf: String,
    status_msg: Option<String>,
}

impl PonteApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        doc: FigDocument,
        archive: FigArchive,
        lib_idx: LibraryIndex,
        ws: DesignSystemWorkspace,
    ) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(30, 30, 32);
        visuals.window_fill = Color32::from_rgb(34, 34, 38);
        visuals.extreme_bg_color = Color32::from_rgb(20, 20, 22);
        cc.egui_ctx.set_visuals(visuals);
        // Reserve Cmd/Ctrl +/-/0 for canvas zoom rather than scaling the entire UI.
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);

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
        let selected_mode = available_modes.first().cloned();

        Self {
            doc,
            archive,
            lib_idx,
            ws,
            image_cache: ImageCache::new(),
            glyph_cache: GlyphPathCache::default(),
            history: UndoStack::new(),
            history_gen: 0,
            mode: AppMode::Inspect,
            code_tab: CodeTab::Css,
            current_page,
            selected_mode,
            available_modes,
            selected: None,
            hovered: None,
            expanded: HashSet::new(),
            layer_search: String::new(),
            camera: Camera2D::default(),
            canvas_size_px: [800, 600],
            canvas_dpr: 1.0,
            canvas_tex: None,
            dirty: true,
            fitted_once: false,
            last_draw_ms: 0,
            last_nodes_drawn: 0,
            render_error: None,
            inspector_cache: None,
            drag_move: None,
            edit_gesture_open: None,
            edit_node_guid: None,
            edit_text_buf: String::new(),
            edit_fill_buf: String::new(),
            status_msg: None,
        }
    }

    fn select_node(&mut self, guid: Option<Guid>) {
        self.selected = guid;
        self.edit_gesture_open = None;
        self.sync_edit_buffers(guid);
        if let Some(mut cur) = guid {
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

    fn finish_history_step(&mut self, guid: Guid, verb: &str) {
        self.history_gen = self.history_gen.wrapping_add(1);
        self.edit_gesture_open = None;
        self.dirty = true;
        self.edit_node_guid = None;
        if let Some(page_name) = self.doc.page_of(&guid)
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
        self.select_node(Some(guid));
        let label = self
            .doc
            .get_node(&guid)
            .map(|n| {
                if n.name.is_empty() {
                    n.node_type.as_str()
                } else {
                    n.name.as_str()
                }
            })
            .unwrap_or("layer");
        self.status_msg = Some(format!("{verb} {label} (0 tokens)"));
    }

    fn perform_undo(&mut self) {
        if self.drag_move.is_some() {
            return;
        }
        if let Some(guid) = self.history.undo_guid(&mut self.doc) {
            self.finish_history_step(guid, "Undid");
        }
    }

    fn perform_redo(&mut self) {
        if self.drag_move.is_some() {
            return;
        }
        if let Some(guid) = self.history.redo_guid(&mut self.doc) {
            self.finish_history_step(guid, "Redid");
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

    fn fit_current_page(&mut self, view_w: f32, view_h: f32) {
        if let Some(pg) = self.current_page {
            let b = self.page_bounds(pg);
            self.camera = Camera2D::fit_rect(b, view_w.max(100.0), view_h.max(100.0), 48.0);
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
        match render_viewport_rgba(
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
        self.edit_text_buf.clear();
        self.edit_fill_buf.clear();
        if let Some(g) = guid
            && let Some(node) = self.doc.get_node(&g)
        {
            self.edit_text_buf = node.text.clone().unwrap_or_default();
            if let Some(Paint::Solid { color, .. }) = node.fills.first() {
                self.edit_fill_buf = color.to_hex_rgba();
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let (undo_pressed, redo_pressed, zoom_in, zoom_out, zoom_fit) = ctx.input(|i| {
            let cmd = i.modifiers.command || i.modifiers.ctrl;
            let z = i.key_pressed(Key::Z);
            (
                cmd && z && !i.modifiers.shift,
                cmd && z && i.modifiers.shift,
                cmd && (i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals)),
                cmd && i.key_pressed(Key::Minus),
                cmd && i.key_pressed(Key::Num0),
            )
        });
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

    fn top_toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;

            ui.selectable_value(&mut self.mode, AppMode::Inspect, "Inspect");
            ui.selectable_value(&mut self.mode, AppMode::Edit, "Edit (0 tokens)");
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
                            self.selected = None;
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
                .add_enabled(self.history.can_undo(), egui::Button::new("Undo"))
                .clicked()
            {
                self.perform_undo();
            }
            if ui
                .add_enabled(self.history.can_redo(), egui::Button::new("Redo"))
                .clicked()
            {
                self.perform_redo();
            }

            ui.separator();

            let (baseline_label, badge_color) = match self.ws.platform.css_baseline {
                CssBaseline::Legacy => ("Legacy CSS", Color32::from_rgb(245, 158, 11)),
                CssBaseline::Modern => ("Modern CSS", Color32::from_rgb(52, 211, 153)),
            };
            ui.colored_label(badge_color, baseline_label);

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "{} ms · {} nodes",
                        self.last_draw_ms, self.last_nodes_drawn
                    ))
                    .small()
                    .color(Color32::from_rgb(160, 160, 170)),
                );
                if let Some(ref msg) = self.status_msg {
                    ui.colored_label(Color32::from_rgb(125, 211, 252), msg);
                }
            });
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
                        let name = if node.name.is_empty() {
                            node.node_type.as_str()
                        } else {
                            node.name.as_str()
                        };
                        let label = format!("{}  {}", short_type_tag(&node.node_type), name);
                        let resp = ui.selectable_label(self.selected == Some(g), label);
                        if resp.clicked() {
                            self.select_node(Some(g));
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
        let name = if node.name.is_empty() {
            node.node_type.clone()
        } else {
            node.name.clone()
        };
        let label = format!("{}  {}", short_type_tag(&node.node_type), name);
        let is_selected = self.selected == Some(guid);
        let mut fit_target = None;

        ui.horizontal(|ui| {
            ui.add_space((depth as f32) * 12.0);
            if has_children {
                let arrow = if is_expanded { "▾" } else { "▸" };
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
                self.select_node(Some(guid));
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

        // Click selection (Cmd/Ctrl+Click deep-selects).
        if response.clicked()
            && let Some(pos) = response.interact_pointer_pos()
            && let Some(pg) = self.current_page
        {
            let (wx, wy) = self.camera.screen_to_world(pos.x - rect.min.x, pos.y - rect.min.y);
            let picked = hit_test_with_slop(&self.doc, pg, wx, wy, cmd_down, hit_slop);
            self.select_node(picked);
        }

        // Drag: pan with middle/space or in Inspect mode; move selected node in Edit mode.
        let middle_drag = response.dragged_by(egui::PointerButton::Middle);
        if response.drag_started()
            && self.mode == AppMode::Edit
            && !space_down
            && !middle_drag
            && let Some(pos) = response.interact_pointer_pos()
            && let Some(sel) = self.selected
            && let Some(node) = self.doc.get_node(&sel)
        {
            let (wx, wy) = self.camera.screen_to_world(pos.x - rect.min.x, pos.y - rect.min.y);
            let b = node.abs_bounds;
            if wx >= b.x - hit_slop
                && wx <= b.right() + hit_slop
                && wy >= b.y - hit_slop
                && wy <= b.bottom() + hit_slop
            {
                let parent_xf = parent_world_transform(&self.doc, sel);
                self.drag_move = Some(DragState {
                    guid: sel,
                    start_world: (wx, wy),
                    orig_x: node.transform.m02,
                    orig_y: node.transform.m12,
                    current_x: node.transform.m02,
                    current_y: node.transform.m12,
                    parent_xf,
                    current_world_dx: 0.0,
                    current_world_dy: 0.0,
                });
            }
        }

        if response.dragged() {
            if let Some(ref mut drag) = self.drag_move
                && let Some(pos) = response.interact_pointer_pos()
            {
                let (wx, wy) =
                    self.camera.screen_to_world(pos.x - rect.min.x, pos.y - rect.min.y);
                let total_wdx = wx - drag.start_world.0;
                let total_wdy = wy - drag.start_world.1;
                let step_wdx = total_wdx - drag.current_world_dx;
                let step_wdy = total_wdy - drag.current_world_dy;
                let (local_dx, local_dy) =
                    world_delta_to_parent_local(drag.parent_xf, total_wdx, total_wdy);
                let new_x = drag.orig_x + local_dx;
                let new_y = drag.orig_y + local_dy;
                drag.current_x = new_x;
                drag.current_y = new_y;
                drag.current_world_dx = total_wdx;
                drag.current_world_dy = total_wdy;
                if let Some(&idx) = self.doc.guid_to_idx.get(&drag.guid) {
                    self.doc.nodes[idx].transform.m02 = new_x;
                    self.doc.nodes[idx].transform.m12 = new_y;
                    shift_node_bounds_preview(&mut self.doc, drag.guid, step_wdx, step_wdy);
                    self.dirty = true;
                }
            } else {
                let d = response.drag_delta();
                self.camera.pan_x += d.x;
                self.camera.pan_y += d.y;
                self.dirty = true;
            }
        }

        if response.drag_stopped()
            && let Some(drag) = self.drag_move.take()
        {
            // Always restore original coords first so micro-drags don't leak untracked mutations.
            if let Some(&idx) = self.doc.guid_to_idx.get(&drag.guid) {
                self.doc.nodes[idx].transform.m02 = drag.orig_x;
                self.doc.nodes[idx].transform.m12 = drag.orig_y;
                shift_node_bounds_preview(
                    &mut self.doc,
                    drag.guid,
                    -drag.current_world_dx,
                    -drag.current_world_dy,
                );
            }
            if drag.current_world_dx.abs() > 0.25 || drag.current_world_dy.abs() > 0.25 {
                self.history.push_and_apply(
                    &mut self.doc,
                    EditCommand::MoveNode {
                        guid: drag.guid,
                        old_x: drag.orig_x,
                        old_y: drag.orig_y,
                        new_x: drag.current_x,
                        new_y: drag.current_y,
                    },
                );
                self.history_gen = self.history_gen.wrapping_add(1);
                self.status_msg = Some("Moved layer (0 tokens)".into());
            }
            self.dirty = true;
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

        // Paint selection, hover, and Alt redline overlays.
        let painter = ui.painter().with_clip_rect(rect);
        if let Some(hov) = self.hovered
            && Some(hov) != self.selected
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

        if let Some(sel) = self.selected
            && let Some(node) = self.doc.get_node(&sel)
        {
            let sr = self.world_rect_to_screen(rect.min, node.abs_bounds);
            let sel_blue = Color32::from_rgb(13, 153, 255);
            painter.rect_stroke(
                sr,
                CornerRadius::ZERO,
                Stroke::new(1.5, sel_blue),
                StrokeKind::Outside,
            );
            let size_label = format!("{:.0} × {:.0}", node.width, node.height);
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
                && hov != sel
                && let Some(target) = self.doc.get_node(&hov)
            {
                let segs = compute_redlines(
                    node.abs_bounds,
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

    fn world_rect_to_screen(&self, origin: Pos2, r: Rect) -> EguiRect {
        let (x0, y0) = self.camera.world_to_screen(r.x, r.y);
        let (x1, y1) = self.camera.world_to_screen(r.right(), r.bottom());
        EguiRect::from_min_max(
            Pos2::new(origin.x + x0, origin.y + y0),
            Pos2::new(origin.x + x1, origin.y + y1),
        )
    }

    fn right_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(sel) = self.selected else {
            ui.heading("Inspector");
            ui.label("Click any layer or frame on the canvas.");
            ui.separator();
            ui.small("Shortcuts:\n• Cmd/Ctrl+Click: deep select\n• Alt/Option+Hover: redline gaps\n• Cmd/Ctrl+Scroll: zoom\n• Cmd/Ctrl+Z: undo");
            return;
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
            let snippets = generate_node_snippets(node, comp_match.as_ref(), &self.ws);
            let mut resolved_vars = Vec::new();
            for (field, vid) in &node.bound_variables {
                if let Some(val) = self.doc.variables.resolve(vid, self.selected_mode.as_deref()) {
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
                ui.colored_label(Color32::from_rgb(251, 191, 36), format!("⚠ {warn}"));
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
        if ui.button("Copy Snippet").clicked() {
            ctx.copy_text(code_text.to_string());
            self.status_msg = Some("Copied snippet".into());
        }
        ui.separator();

        // Exports
        ui.horizontal(|ui| {
            if ui.button("Export SVG").clicked() {
                match export_node_svg(&self.doc, &node.guid) {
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
                match render_node_to_png(
                    &self.doc,
                    Some(&mut self.archive),
                    &mut self.image_cache,
                    &mut self.glyph_cache,
                    node.guid,
                    2.0,
                    Color::new(0.0, 0.0, 0.0, 0.0),
                ) {
                    Ok((png, stats)) => {
                        let out = export_path(node.guid, "png");
                        match safe_write_export(&out, &png) {
                            Ok(()) => {
                                let warn_total = stats.nodes_skipped_depth
                                    + stats.missing_symbols
                                    + stats.paint_failures
                                    + stats.glyph_failures
                                    + stats.dropped_vectors;
                                if warn_total > 0 {
                                    self.status_msg = Some(format!(
                                        "Saved {} ({warn_total} render issue(s): skip={} miss_sym={} paint={} glyph={} drop={})",
                                        out.display(),
                                        stats.nodes_skipped_depth,
                                        stats.missing_symbols,
                                        stats.paint_failures,
                                        stats.glyph_failures,
                                        stats.dropped_vectors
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

        let mut x = node.transform.m02;
        let mut y = node.transform.m12;
        ui.horizontal(|ui| {
            ui.label("X");
            let rx = ui.add(egui::DragValue::new(&mut x).speed(1.0));
            ui.label("Y");
            let ry = ui.add(egui::DragValue::new(&mut y).speed(1.0));
            if rx.changed() || ry.changed() {
                let merge = self.edit_gesture_open == Some((node.guid, "pos"));
                self.history.push_or_merge(
                    &mut self.doc,
                    EditCommand::MoveNode {
                        guid: node.guid,
                        old_x: node.transform.m02,
                        old_y: node.transform.m12,
                        new_x: x,
                        new_y: y,
                    },
                    merge,
                );
                self.edit_gesture_open = Some((node.guid, "pos"));
                self.history_gen = self.history_gen.wrapping_add(1);
                self.dirty = true;
            }
            if (rx.drag_stopped() || rx.lost_focus() || ry.drag_stopped() || ry.lost_focus())
                && self.edit_gesture_open == Some((node.guid, "pos"))
            {
                self.edit_gesture_open = None;
            }
        });

        let mut opacity = node.opacity;
        let ro = ui.add(egui::Slider::new(&mut opacity, 0.0..=1.0).text("Opacity"));
        if ro.changed() {
            let merge = self.edit_gesture_open == Some((node.guid, "opacity"));
            self.history.push_or_merge(
                &mut self.doc,
                EditCommand::SetOpacity {
                    guid: node.guid,
                    old: node.opacity,
                    new: opacity,
                },
                merge,
            );
            self.edit_gesture_open = Some((node.guid, "opacity"));
            self.history_gen = self.history_gen.wrapping_add(1);
            self.dirty = true;
        }
        if (ro.drag_stopped() || ro.lost_focus())
            && self.edit_gesture_open == Some((node.guid, "opacity"))
        {
            self.edit_gesture_open = None;
        }

        let mut radius = node.corner_radii.top_left;
        let rr = ui.add(egui::Slider::new(&mut radius, 0.0..=128.0).text("Radius"));
        if rr.changed() {
            let merge = self.edit_gesture_open == Some((node.guid, "radius"));
            self.history.push_or_merge(
                &mut self.doc,
                EditCommand::SetCornerRadius {
                    guid: node.guid,
                    old: node.corner_radii,
                    new: ponte_core::CornerRadii::uniform(radius),
                },
                merge,
            );
            self.edit_gesture_open = Some((node.guid, "radius"));
            self.history_gen = self.history_gen.wrapping_add(1);
            self.dirty = true;
        }
        if (rr.drag_stopped() || rr.lost_focus())
            && self.edit_gesture_open == Some((node.guid, "radius"))
        {
            self.edit_gesture_open = None;
        }

        if node.node_type == "TEXT" {
            ui.separator();
            ui.label("Text");
            ui.text_edit_multiline(&mut self.edit_text_buf);
            if ui.button("Apply Text").clicked() {
                self.edit_gesture_open = None;
                self.history.push_and_apply(
                    &mut self.doc,
                    EditCommand::SetText {
                        guid: node.guid,
                        old_text: node.text.clone(),
                        new_text: self.edit_text_buf.clone(),
                        old_glyphs: node.derived_glyphs.clone(),
                    },
                );
                self.history_gen = self.history_gen.wrapping_add(1);
                self.dirty = true;
                self.status_msg = Some("Updated text (0 tokens)".into());
            }
        }

        ui.separator();
        ui.label("Primary Solid Fill (Hex)");
        ui.horizontal(|ui| {
            ui.text_edit_singleline(&mut self.edit_fill_buf);
            if ui.button("Apply Fill").clicked() {
                if let Some(c) = parse_color(&self.edit_fill_buf)
                    .filter(|c| c.r.is_finite() && c.g.is_finite() && c.b.is_finite() && c.a.is_finite())
                {
                    self.edit_gesture_open = None;
                    let mut new_fills = node.fills.clone();
                    if let Some(existing) = new_fills
                        .iter_mut()
                        .rev()
                        .find(|p| matches!(p, Paint::Solid { visible: true, .. }))
                    {
                        if let Paint::Solid { color, .. } = existing {
                            *color = c;
                        }
                    } else {
                        new_fills.push(Paint::Solid {
                            color: c,
                            opacity: 1.0,
                            visible: true,
                            blend_mode: None,
                            variable_ref: None,
                        });
                    }
                    self.history.push_and_apply(
                        &mut self.doc,
                        EditCommand::SetSolidFill {
                            guid: node.guid,
                            old_fills: node.fills.clone(),
                            new_fills,
                        },
                    );
                    self.history_gen = self.history_gen.wrapping_add(1);
                    self.dirty = true;
                    self.status_msg = Some("Updated fill (0 tokens)".into());
                } else {
                    self.status_msg =
                        Some("Invalid color (use #RGB, #RRGGBB, or rgba(...))".into());
                }
            }
        });
    }
}

impl eframe::App for PonteApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_shortcuts(&ctx);

        egui::Panel::top("ponte_top_bar")
            .exact_size(40.0)
            .show(ui, |ui| {
                ui.centered_and_justified(|ui| self.top_toolbar(ui));
            });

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

        if self.dirty {
            ctx.request_repaint();
        }
    }
}

fn parent_world_transform(doc: &FigDocument, guid: Guid) -> Matrix2D {
    let mut chain = Vec::new();
    let mut cur = doc.get_node(&guid).and_then(|n| n.parent);
    for _ in 0..256 {
        let Some(pg) = cur else {
            break;
        };
        let Some(node) = doc.get_node(&pg) else {
            break;
        };
        if node.node_type == "CANVAS" || node.parent == Some(pg) {
            break;
        }
        chain.push(node.transform);
        cur = node.parent;
    }
    let mut world = Matrix2D::identity();
    for xf in chain.into_iter().rev() {
        world = world.multiply(xf);
    }
    world
}

fn world_delta_to_parent_local(parent_xf: Matrix2D, dwx: f32, dwy: f32) -> (f32, f32) {
    let det = parent_xf.m00 * parent_xf.m11 - parent_xf.m01 * parent_xf.m10;
    if det.abs() < 1e-6 || !det.is_finite() {
        return (dwx, dwy);
    }
    let inv = 1.0 / det;
    let dlx = (parent_xf.m11 * dwx - parent_xf.m01 * dwy) * inv;
    let dly = (-parent_xf.m10 * dwx + parent_xf.m00 * dwy) * inv;
    (dlx, dly)
}

fn shift_node_bounds_preview(doc: &mut FigDocument, guid: Guid, dx: f32, dy: f32) {
    let mut visited = std::collections::HashSet::new();
    let mut stack = vec![guid];
    while let Some(g) = stack.pop() {
        if !visited.insert(g) {
            continue;
        }
        let Some(&idx) = doc.guid_to_idx.get(&g) else {
            continue;
        };
        let node = &mut doc.nodes[idx];
        node.abs_bounds.x += dx;
        node.abs_bounds.y += dy;
        stack.extend(node.children.iter().copied());
    }
}

fn draw_pill(painter: &Painter, center: Pos2, text: &str, bg: Color32) {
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

fn short_type_tag(node_type: &str) -> &'static str {
    match node_type {
        "FRAME" => "[F]",
        "GROUP" => "[G]",
        "INSTANCE" => "[I]",
        "SYMBOL" => "[C]",
        "TEXT" => "[T]",
        "VECTOR" => "[V]",
        "ELLIPSE" => "[O]",
        "RECTANGLE" => "[R]",
        "SECTION" => "[S]",
        _ => "[-]",
    }
}
