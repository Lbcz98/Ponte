//! The window that runs plugins: it shows what a plugin would change, and hands the edits to the app
//! when the user says so. The plugin runs in the background.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use egui::{Color32, RichText};
use ponte_agent::{parse_edits, review, Review};
use ponte_code::DesignSystemWorkspace;
use ponte_core::{
    printable, printable_lines, starts_new_line, ColorStop, DesignNode, Edit, Guid, LayoutDirection, LayoutSettings,
    LineHeight, Matrix2D, Paint, Result, Sizing, StrokeSettings, TextSettings,
};
use ponte_doc::Document;
use ponte_lint::{Finding, Severity};
use ponte_plugin::{Answer, Plugin, MAX_LAYERS};
use ponte_render::text_fit;
use serde_json::Value;

const RED: Color32 = Color32::from_rgb(248, 113, 113);
const GREEN: Color32 = Color32::from_rgb(74, 222, 128);
const AMBER: Color32 = Color32::from_rgb(251, 191, 36);
const GREY: Color32 = Color32::from_rgb(200, 200, 208);
const MAX_SHOWN_CHARS: usize = 60;
const MAX_ERROR_CHARS: usize = 500;

/// The app, as far as this window has to know.
pub struct Shown<'a> {
    pub doc: &'a mut Document,
    pub ws: &'a DesignSystemWorkspace,
    pub selected: &'a [Guid],
    pub page: Option<Guid>,
    /// Changes with every edit.
    pub edits: (u64, u64),
}

struct Job {
    edits: (u64, u64),
    done: Receiver<Result<Answer>>,
}

struct Proposal {
    /// The design that the plugin saw.
    seen: (u64, u64),
    edits: Vec<Edit>,
    can_apply: bool,
    lines: Vec<(Color32, String)>,
}

#[derive(Default)]
pub struct Plugins {
    pub is_open: bool,
    plugin: Option<PathBuf>,
    options: String,
    job: Option<Job>,
    /// What the plugin says.
    said: String,
    proposal: Option<Proposal>,
    message: Option<(Color32, String)>,
    /// The design right after the plugin's edits were made.
    applied: Option<(u64, u64)>,
}

impl Plugins {
    /// Returns the edits that the user wants to make.
    pub fn window(&mut self, ctx: &egui::Context, mut shown: Shown<'_>) -> Option<Vec<Edit>> {
        self.finish_job(&mut shown);
        // What the message says about Undo is only true until the next edit.
        if self.applied.is_some_and(|edits| edits != shown.edits) {
            (self.applied, self.message) = (None, None);
        }
        let (mut is_open, mut wanted) = (self.is_open, None);
        egui::Window::new("Plugins")
            .open(&mut is_open)
            // Beside the layers and below the bars.
            .default_pos([260.0, 90.0])
            .default_size([560.0, 420.0])
            .show(ctx, |ui| wanted = self.contents(ui, &shown));
        self.is_open = is_open;
        wanted
    }

    fn contents(&mut self, ui: &mut egui::Ui, shown: &Shown<'_>) -> Option<Vec<Edit>> {
        let is_idle = self.job.is_none();
        ui.horizontal(|ui| {
            if ui.add_enabled(is_idle, egui::Button::new("Choose plugin…")).clicked()
                && let Some(file) = rfd::FileDialog::new()
                    .set_title("Choose a plugin")
                    .add_filter("Plugins (.wasm)", &["wasm"])
                    .pick_file()
            {
                self.forget();
                self.plugin = Some(file);
            }
            match &self.plugin {
                Some(file) => {
                    let name = file.file_name().unwrap_or_default().to_string_lossy();
                    ui.add(egui::Label::new(name).truncate()).on_hover_text(file.display().to_string())
                }
                None => ui.label("No plugin yet. It is a .wasm file."),
            };
        });
        ui.small("A plugin sees only the layers it runs on. It cannot reach your files or the network, and changes nothing until you apply it.");
        ui.horizontal(|ui| {
            let label = ui.label("Options");
            let field = egui::TextEdit::singleline(&mut self.options).hint_text("Only if the plugin asks for some");
            ui.add_enabled(is_idle, field).labelled_by(label.id);
        });
        // With several layers, the page is not what the user means.
        let target = match shown.selected {
            [] => shown.page,
            [layer] => Some(*layer),
            _ => None,
        };
        let target = target.and_then(|guid| shown.doc.get_node(&guid));
        ui.horizontal(|ui| {
            let run = match (shown.selected, target) {
                ([_], Some(node)) => format!("Run on {}", shorten(&node.name, MAX_SHOWN_CHARS)),
                ([_, _, ..], _) => "Select only one layer to run on".into(),
                _ => "Run on the whole page".into(),
            };
            let can_run = is_idle && self.plugin.is_some() && target.is_some();
            if ui.add_enabled(can_run, egui::Button::new(run)).clicked()
                && let Some((plugin, target)) = self.plugin.clone().zip(target)
            {
                self.run(ui.ctx(), &plugin, target.guid, shown);
            }
            if !is_idle {
                ui.spinner();
            }
        });
        if let Some((color, message)) = &self.message {
            ui.colored_label(*color, message);
        }
        if !self.said.is_empty() {
            ui.label(format!("The plugin says: {}", self.said));
        }
        let proposal = self.proposal.as_ref()?;
        ui.separator();
        let is_current = proposal.seen == shown.edits;
        let mut is_wanted = false;
        ui.horizontal(|ui| {
            let count = proposal.edits.len();
            let apply = format!("Apply {count} {}", if count == 1 { "change" } else { "changes" });
            is_wanted = ui.add_enabled(is_current && proposal.can_apply, egui::Button::new(apply)).clicked();
            if !is_current {
                ui.colored_label(AMBER, "The design changed since. Run the plugin again.");
            } else if !proposal.can_apply {
                ui.colored_label(RED, "This cannot be applied.");
            }
        });
        let height = ui.text_style_height(&egui::TextStyle::Body);
        egui::ScrollArea::both().auto_shrink([false, false]).show_rows(ui, height, proposal.lines.len(), |ui, rows| {
            for (color, line) in &proposal.lines[rows] {
                ui.add(egui::Label::new(RichText::new(line).color(*color)).extend());
            }
        });
        if !is_wanted {
            return None;
        }
        self.proposal.take().map(|proposal| proposal.edits)
    }

    /// How the edits from [`Plugins::window`] went, and [`Shown::edits`] after them.
    pub fn applied(&mut self, error: Option<String>, edits: (u64, u64)) {
        self.said.clear();
        self.applied = error.is_none().then_some(edits);
        self.message = Some(match error {
            None => (GREEN, "Applied. One Undo takes all of it back.".into()),
            Some(e) => (RED, format!("Nothing was changed: {}", shorten(&e, MAX_ERROR_CHARS))),
        });
    }

    fn forget(&mut self) {
        (self.proposal, self.message, self.applied) = (None, None, None);
        self.said.clear();
    }

    fn run(&mut self, ctx: &egui::Context, plugin: &Path, target: Guid, shown: &Shown<'_>) {
        self.forget();
        let (send, done) = channel();
        let (ctx, plugin, options) = (ctx.clone(), plugin.to_path_buf(), self.options.clone());
        let layers = layers_in(shown.doc, target);
        std::thread::spawn(move || {
            let answer = Plugin::open(&plugin).and_then(|p| p.run(&[target], |guid| layers.get(guid), &options));
            let _ = send.send(answer);
            ctx.request_repaint();
        });
        self.job = Some(Job { edits: shown.edits, done });
    }

    fn finish_job(&mut self, shown: &mut Shown<'_>) {
        let Some(job) = &self.job else {
            return;
        };
        let answer = match job.done.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => None,
            Ok(answer) => Some(answer),
        };
        let seen = job.edits;
        self.job = None;
        let failed = |why: String| Some((RED, shorten(&why, MAX_ERROR_CHARS)));
        match answer {
            None => self.message = failed("The plugin could not be run.".into()),
            Some(Err(e)) => self.message = failed(e.to_string()),
            Some(Ok(answer)) => {
                self.said = printable(&answer.message);
                if answer.edits.is_empty() {
                    self.message = Some((GREY, "It changes nothing.".into()));
                    return;
                }
                let proposal = parse_edits(&Value::Array(answer.edits)).and_then(|edits| {
                    let review = review(shown.doc, shown.ws, &edits, &mut text_fit)?;
                    let lines = lines(shown.doc, &edits, &review);
                    Ok(Proposal { seen, can_apply: review.can_apply, edits, lines })
                });
                match proposal {
                    Ok(proposal) => self.proposal = Some(proposal),
                    Err(e) => self.message = failed(e.to_string()),
                }
            }
        }
    }
}

/// Copies for another thread. One more than a plugin gets is enough to be refused.
fn layers_in(doc: &Document, root: Guid) -> HashMap<Guid, DesignNode> {
    let mut layers = HashMap::new();
    let mut open = vec![root];
    while let Some(guid) = open.pop().filter(|_| layers.len() <= MAX_LAYERS) {
        if let Some(node) = doc.get_node(&guid).filter(|_| !layers.contains_key(&guid)) {
            open.extend(&node.children);
            layers.insert(guid, node.clone());
        }
    }
    layers
}

/// Each edit with what there is to say about it, then what is wrong with the layout.
fn lines(doc: &Document, edits: &[Edit], review: &Review) -> Vec<(Color32, String)> {
    let finding = |f: &Finding| {
        let color = if f.severity == Severity::Error { RED } else { AMBER };
        (color, format!("    {}", shorten(&f.message, MAX_ERROR_CHARS)))
    };
    let mut lines = Vec::new();
    for (i, edit) in edits.iter().enumerate() {
        let Some(node) = doc.get_node(&edit.guid()) else { continue };
        lines.push((GREY, format!("{}: {}", shorten(&node.name, MAX_SHOWN_CHARS), describe(edit, node))));
        lines.extend(details(edit, node).into_iter().map(|line| (GREY, format!("    {line}"))));
        for about in review.edits.iter().filter(|about| about.index == i) {
            lines.extend(about.findings.iter().map(finding));
            lines.extend(about.error.iter().map(|e| (RED, format!("    {}", shorten(e, MAX_ERROR_CHARS)))));
        }
    }
    let edited: HashSet<Guid> = edits.iter().map(Edit::guid).collect();
    let moved = review.layers_total.saturating_sub(edited.len());
    if moved > 0 {
        lines.push((GREY, format!("The layout changes {moved} more")));
    }
    if review.layout_findings_total > 0 {
        lines.push((AMBER, format!("New problems in the layout: {}", review.layout_findings_total)));
        lines.extend(review.layout_findings.iter().map(finding));
    }
    lines
}

fn describe(edit: &Edit, node: &DesignNode) -> String {
    match edit {
        Edit::Move { x, y, .. } => format!("move to {x}, {y}"),
        Edit::Resize { width, height, .. } => format!("size {width} × {height}"),
        Edit::Reorder { index, .. } => format!("move to place {}", index.saturating_add(1)),
        Edit::Text { text, .. } => {
            let before = node.text.as_deref().unwrap_or_default();
            let same = same_start(before, text);
            format!("text “{}” becomes “{}”", part(before, same), part(text, same))
        }
        Edit::Visible { visible: true, .. } => "show".into(),
        Edit::Visible { visible: false, .. } => "hide".into(),
        Edit::Opacity { opacity, .. } => format!("opacity {}%", (opacity * 100.0).round()),
        Edit::CornerRadius { radii, .. } => {
            let corners = [radii.top_left, radii.top_right, radii.bottom_right, radii.bottom_left];
            format!("corners {}", corners.map(|r| r.to_string()).join(", "))
        }
        Edit::Fills { fills, .. } => match &fills[..] {
            [] => "no fill".into(),
            [fill] => format!("fill {}", describe_fill(fill)),
            fills => format!("{} fills", fills.len()),
        },
        Edit::Spacing { spacing, .. } => format!("spacing {spacing}"),
        Edit::Padding { padding, .. } => format!("padding {}", padding.map(|p| p.to_string()).join(", ")),
        Edit::Boolean { operation, .. } => format!("combine: {operation:?}"),
        Edit::Name { name, .. } => format!("name “{}”", shorten(name, MAX_SHOWN_CHARS)),
        Edit::AutoLayout { layout, .. } => describe_layout(layout),
        Edit::Sizing { sizing, .. } => {
            let side = |name: &str, side: Option<Sizing>| side.map(|to| format!("{name} {}", lower(to.label())));
            list([side("width", sizing.width), side("height", sizing.height)])
        }
        Edit::Stroke { stroke, .. } => {
            let paints = stroke.paints.as_ref().map(|paints| match &paints[..] {
                [] => "no stroke".into(),
                [paint] => format!("stroke {}", describe_fill(paint)),
                paints => format!("{} strokes", paints.len()),
            });
            let weight = stroke.weight.map(|w| format!("stroke weight {w}"));
            list([paints, weight, stroke.align.map(|align| format!("stroke {}", lower(align.label())))])
        }
        Edit::Clip { clips: true, .. } => "cut off what is outside".into(),
        Edit::Clip { clips: false, .. } => "show what is outside".into(),
        Edit::TextStyle { style, .. } => list([
            style.font_family.as_ref().map(|font| format!("font {}", shorten(font, MAX_SHOWN_CHARS))),
            style.font_size.map(|size| format!("font size {size}")),
            style.font_weight.map(|weight| format!("font weight {weight}")),
            style.line_height.map(|height| match height {
                LineHeight::Auto => "line height auto".into(),
                LineHeight::Pixels(v) => format!("line height {v}"),
                LineHeight::Percent(v) => format!("line height {v}%"),
            }),
            style.align_horizontal.map(|to| format!("align {}", lower(to.label()))),
            style.align_vertical.map(|to| format!("align {}", lower(to.label()))),
        ]),
        // `parse_edits` refuses these for now.
        Edit::Place { component, parent, .. } => format!("copy of {component} in {parent}"),
        Edit::Create { layer, parent, .. } => format!("new {:?} in {parent}", layer.kind),
        Edit::Duplicate { of, .. } => format!("duplicate {of}"),
        Edit::Delete { .. } => "delete".into(),
        Edit::Reparent { parent, .. } => format!("move into {parent}"),
        Edit::Group { layers, operation: None, .. } => format!("group {} layers", layers.len()),
        Edit::Group { layers, operation: Some(to), .. } => format!("combine {} layers: {to:?}", layers.len()),
        Edit::Ungroup { .. } => "ungroup".into(),
    }
}

fn describe_layout(layout: &LayoutSettings) -> String {
    let direction = layout.direction.map(|to| match to {
        LayoutDirection::None => "no auto-layout".into(),
        to => format!("auto-layout in a {}", lower(to.label())),
    });
    list([
        direction,
        layout.primary_align.map(|to| format!("align {}", lower(to.label()))),
        layout.counter_align.map(|to| format!("align {} across", lower(to.label()))),
        layout.wrap.map(|wraps| if wraps { "wrap".into() } else { "do not wrap".into() }),
        layout.spacing.map(|v| format!("spacing {v}")),
        layout.counter_spacing.map(|v| format!("spacing {v} between lines")),
        layout.padding.map(|sides| format!("padding {}", sides.map(|p| p.to_string()).join(", "))),
    ])
}

fn lower(label: &str) -> String {
    label.to_lowercase()
}

fn list<const N: usize>(parts: [Option<String>; N]) -> String {
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    if parts.is_empty() { "nothing".into() } else { parts.join(", ") }
}

/// What does not fit in one line, so that nothing is applied unseen.
fn details(edit: &Edit, node: &DesignNode) -> Vec<String> {
    match edit {
        Edit::Name { name, .. } | Edit::TextStyle { style: TextSettings { font_family: Some(name), .. }, .. }
            if name.chars().count() > MAX_SHOWN_CHARS =>
        {
            std::iter::once("The whole name:".into()).chain(pieces(name)).collect()
        }
        Edit::Fills { fills, .. } | Edit::Stroke { stroke: StrokeSettings { paints: Some(fills), .. }, .. } => {
            let is_list = fills.len() > 1;
            fills.iter().flat_map(|fill| is_list.then(|| describe_fill(fill)).into_iter().chain(fill_details(fill))).collect()
        }
        Edit::Text { text, .. } => {
            let chars: Vec<char> = text.chars().collect();
            let same = same_start(node.text.as_deref().unwrap_or_default(), text);
            if chars.len() <= part_start(same) + MAX_SHOWN_CHARS {
                return Vec::new();
            }
            std::iter::once("The whole new text:".into()).chain(pieces(text)).collect()
        }
        _ => Vec::new(),
    }
}

/// The code of a shader, the colors of a gradient, or the file of a picture.
fn fill_details(fill: &Paint) -> Vec<String> {
    let placed = |transform: &Option<Matrix2D>| {
        transform.map(|t| format!("placed by {}, {}, {}, {}, {}, {}", t.m00, t.m01, t.m02, t.m10, t.m11, t.m12))
    };
    match fill {
        Paint::Shader { source, .. } => {
            let lines = source.split(starts_new_line).filter(|line| !line.trim().is_empty());
            // The rest of a long line is marked, or the rest of a comment would look like code.
            lines.flat_map(|line| {
                pieces(line).into_iter().enumerate().map(|(i, piece)| if i == 0 { piece } else { format!("  … {piece}") })
            }).collect()
        },
        Paint::GradientLinear { stops, transform, .. }
        | Paint::GradientRadial { stops, transform, .. }
        | Paint::GradientAngular { stops, transform, .. } => {
            let stop = |stop: &ColorStop| format!("{} at {}", stop.color.to_hex_rgba(), percent(stop.position));
            stops.iter().map(stop).chain(placed(transform)).collect()
        }
        Paint::Image { hash, scale_mode, transform, .. } | Paint::Video { hash, scale_mode, transform, .. } => {
            let hash = hash.iter().map(|hash| format!("file {}", shorten(hash, MAX_ERROR_CHARS)));
            let mode = scale_mode.iter().map(|mode| format!("scale mode {}", shorten(mode, MAX_SHOWN_CHARS)));
            hash.chain(mode).chain(placed(transform)).collect()
        }
        Paint::Solid { .. } | Paint::Other { .. } => Vec::new(),
    }
}

fn percent(part: f32) -> String {
    format!("{}%", (part * 1000.0).round() / 10.0)
}

/// A long text in lines that fit.
fn pieces(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars.chunks(100).map(|line| in_one_line(&line.iter().collect::<String>())).collect()
}

fn describe_fill(fill: &Paint) -> String {
    let (mut text, opacity, visible) = match fill {
        Paint::Solid { color, opacity, visible, blend_mode, variable_ref } => {
            let mut text = color.to_hex_rgba();
            if let Some(mode) = blend_mode {
                text += &format!(", blend mode {}", shorten(mode, MAX_SHOWN_CHARS));
            }
            if let Some(variable) = variable_ref {
                text += &format!(", variable {variable}");
            }
            (text, *opacity, *visible)
        }
        Paint::GradientLinear { opacity, visible, .. } => ("linear gradient".into(), *opacity, *visible),
        Paint::GradientRadial { opacity, visible, .. } => ("radial gradient".into(), *opacity, *visible),
        Paint::GradientAngular { opacity, visible, .. } => ("angular gradient".into(), *opacity, *visible),
        Paint::Image { opacity, visible, .. } => ("image".into(), *opacity, *visible),
        Paint::Video { opacity, visible, .. } => ("video".into(), *opacity, *visible),
        Paint::Shader { opacity, visible, .. } => ("with a shader".into(), *opacity, *visible),
        Paint::Other { paint_type, visible } => (shorten(paint_type, MAX_SHOWN_CHARS), 1.0, *visible),
    };
    if opacity != 1.0 {
        text += &format!(", opacity {}", percent(opacity));
    }
    if !visible {
        text += ", hidden";
    }
    text
}

fn same_start(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(a, b)| a == b).count()
}

fn part_start(changed: usize) -> usize {
    if changed < MAX_SHOWN_CHARS / 2 { 0 } else { changed - 10 }
}

fn in_one_line(text: &str) -> String {
    printable_lines(text).replace('\n', " / ").replace('\t', "    ")
}

/// A text around the first letter that changes, with every space that it has.
fn part(text: &str, changed: usize) -> String {
    let start = part_start(changed);
    let shown = in_one_line(&text.chars().skip(start).take(MAX_SHOWN_CHARS).collect::<String>());
    let is_cut = text.chars().nth(start + MAX_SHOWN_CHARS).is_some();
    format!("{}{shown}{}", if start > 0 { "…" } else { "" }, if is_cut { "…" } else { "" })
}

/// Names and texts are often long, and one of a plugin can be anything.
fn shorten(text: &str, max: usize) -> String {
    let start: String = text.chars().take(max + 1).collect();
    if start.chars().count() <= max {
        return printable(&start);
    }
    let cut: String = start.chars().take(max).collect();
    format!("{}…", printable(&cut))
}

#[cfg(test)]
mod tests {
    use ponte_fig::FigDocument;
    use ponte_render::SkiaTextMeasurer;

    use super::*;
    use crate::common::{self, design::{write_fig, Node}};
    use crate::testing::Hand;

    struct Demo {
        file: PathBuf,
        doc: Document,
        ws: DesignSystemWorkspace,
        edits: u64,
        selected: Vec<Guid>,
        plugins: Plugins,
        hand: Hand,
    }

    impl Drop for Demo {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.file);
        }
    }

    impl Demo {
        fn new(name: &str) -> Self {
            let file = common::temp_fig_path(name);
            let text = |id, text: &str| Node::new(id, Some(2), "TEXT").pair("size", 200.0, 40.0).text(text);
            let frame = Node::new(2, Some(1), "FRAME").pair("size", 400.0, 400.0);
            write_fig(&file, vec![Node::new(1, None, "CANVAS"), frame, text(3, "One"), text(4, "Two")]);
            let doc = Document::new(FigDocument::open(&file).unwrap(), Box::new(SkiaTextMeasurer));
            let plugins = Plugins { is_open: true, plugin: Some(file.clone()), ..Default::default() };
            let ws = DesignSystemWorkspace::new();
            Self { file, doc, ws, edits: 0, selected: Vec::new(), plugins, hand: Hand::new(1200.0, 900.0) }
        }

        /// As the app does it.
        fn show(&mut self, events: Vec<egui::Event>) {
            let Self { doc, ws, plugins, .. } = self;
            let (selected, edits, mut wanted) = (&self.selected[..], (self.edits, 0), None);
            self.hand.frame(events, |ui| {
                let shown = Shown { doc: &mut *doc, ws, selected, page: Some(Guid::new(1, 1)), edits };
                wanted = plugins.window(ui.ctx(), shown).or(wanted.take());
            });
            if let Some(edits) = wanted {
                let result = self.doc.edit_all(&edits);
                self.edits += 1;
                self.plugins.applied(result.err().map(|e| e.to_string()), (self.edits, 0));
            }
        }

        fn click(&mut self, text: &str) {
            self.hand.click(text).into_iter().for_each(|events| self.show(events));
            self.show(vec![]);
        }

        /// Runs a plugin with this answer.
        fn run(&mut self, answer: &str) {
            let wat = format!(
                r#"(module (memory (export "memory") 2) (data (i32.const 0) "{}")
                (func (export "alloc") (param i32) (result i32) (i32.const 65536))
                (func (export "run") (param i32 i32) (result i64) (i64.const {})))"#,
                answer.replace('\\', "\\\\").replace('"', "\\\""),
                answer.len()
            );
            std::fs::write(&self.file, wat::parse_str(wat).unwrap()).unwrap();
            self.show(vec![]);
            self.show(vec![]);
            self.click("Run on");
            for _ in 0..1000 {
                self.show(vec![]);
                if self.plugins.job.is_none() {
                    return self.show(vec![]);
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("still busy: {:?}", self.hand.texts);
        }

        fn text(&self, id: u32) -> &str {
            self.doc.get_node(&Guid::new(1, id)).unwrap().text.as_deref().unwrap()
        }
    }

    const BOTH: &str = r#"{"message":"Done","edits":[{"op":"text","guid":"1:3","text":"First"},{"op":"text","guid":"1:4","text":"Second"}]}"#;

    #[test]
    fn changes_are_shown_then_applied_and_undone_at_once() {
        let mut demo = Demo::new("plugin-apply");
        demo.run(BOTH);
        for text in ["The plugin says: Done", "text “One” becomes “First”", "text “Two” becomes “Second”"] {
            assert!(demo.hand.has(text), "{text}: {:?}", demo.hand.texts);
        }
        assert_eq!((demo.text(3), demo.doc.can_undo()), ("One", false));
        demo.click("Apply 2 changes");
        assert_eq!((demo.text(3), demo.text(4)), ("First", "Second"));
        demo.show(vec![]);
        assert!(demo.hand.has("Applied.") && !demo.hand.has("Apply 2"));
        demo.doc.undo();
        demo.edits += 1;
        demo.show(vec![]);
        assert!(!demo.hand.has("Applied."));
        assert_eq!((demo.text(3), demo.text(4), demo.doc.can_undo()), ("One", "Two", false));
    }

    #[test]
    fn a_changed_text_shows_what_changes() {
        let show = |before: &str, after: &str| {
            let mut node = DesignNode::empty(Guid::new(1, 3), "TEXT");
            node.text = Some(before.into());
            describe(&Edit::Text { guid: node.guid, text: after.into() }, &node)
        };
        assert_eq!(show("Get   started ", "Get started"), "text “Get   started ” becomes “Get started”");
        assert_eq!(show("a\nb\u{202e}", ""), "text “a / b\u{fffd}” becomes “”");
        let long = "word ".repeat(40);
        let (old, new) = (format!("{long}old {long}"), format!("{long}new"));
        let text = show(&old, &new);
        assert!(text.contains("“…word word old word") && text.ends_with("“…word word new”"), "{text}");
        assert!(text.chars().count() < 200, "{text}");
    }

    #[test]
    fn nothing_is_applied_unseen() {
        let mut node = DesignNode::empty(Guid::new(1, 3), "TEXT");
        let guid = node.guid;
        let fill = |edit: &str| describe_fill(&serde_json::from_str(&format!(r##"{{"kind":"solid",{edit}}}"##)).unwrap());
        let red = r#""color":{"r":1.0,"g":0.0,"b":0.0,"a":1.0}"#;
        assert_eq!(fill(&format!(r#"{red},"opacity":1.0,"visible":true"#)), "#ff0000");
        assert_eq!(
            fill(&format!(r#"{red},"opacity":0.0,"visible":false,"blend_mode":"MULTIPLY\nx""#)),
            "#ff0000, blend mode MULTIPLY x, opacity 0%, hidden"
        );
        let shader = Paint::Shader { source: String::new(), opacity: 0.5, visible: true };
        let fills = Edit::Fills { guid, fills: vec![shader.clone(), shader] };
        assert_eq!(details(&fills, &node), ["with a shader, opacity 50%"; 2]);
        let inside = |json: &str| fill_details(&serde_json::from_str(json).unwrap());
        let code = |source: String| fill_details(&Paint::Shader { source, opacity: 1.0, visible: true });
        for end in ["\n", "\r\n", "\r", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}"] {
            assert_eq!(code(format!("// a comment{end}{end}code")), ["// a comment", "code"], "{end:?}");
        }
        assert_eq!(code(format!("//{}code", " ".repeat(98))), [format!("//{}", " ".repeat(98)), "  … code".into()]);
        let gradient = format!(r#"{{"kind":"gradient_linear","opacity":1.0,"visible":true,"stops":[{{{red},"position":0.25}}]}}"#);
        assert_eq!(inside(&gradient), ["#ff0000 at 25%"]);
        let image = r#"{"kind":"image","opacity":1.0,"visible":true,"hash":"abc\nd","scale_mode":"FILL",
            "transform":{"m00":1.0,"m01":0.0,"m02":0.5,"m10":0.0,"m11":1.0,"m12":0.0}}"#;
        assert_eq!(inside(image), ["file abc d", "scale mode FILL", "placed by 1, 0, 0.5, 0, 1, 0"]);

        let long = "word ".repeat(40);
        node.text = Some(format!("old {long}"));
        let shown = details(&Edit::Text { guid, text: format!("new {long}surprise") }, &node).concat();
        assert!(shown.contains("surprise"), "{shown}");
        assert!(details(&Edit::Text { guid, text: "short".into() }, &node).is_empty());
        let last = Edit::Reorder { guid, index: usize::MAX };
        assert!(describe(&last, &node).starts_with("move to place"));
        assert!(shorten(&"x".repeat(99_000), MAX_ERROR_CHARS).len() < 600);
    }

    #[test]
    fn settings_are_told_one_by_one() {
        let node = DesignNode::empty(Guid::new(1, 3), "FRAME");
        for (edit, told) in [
            (r#""op":"name","name":"Card""#, "name “Card”"),
            (
                r#""op":"auto_layout","layout":{"direction":"vertical","counter_align":"center","wrap":false,"padding":[1,2,3,4]}"#,
                "auto-layout in a column, align center across, do not wrap, padding 1, 2, 3, 4",
            ),
            (r#""op":"auto_layout","layout":{"direction":"none"}"#, "no auto-layout"),
            (r#""op":"sizing","sizing":{"width":"fill","height":"hug"}"#, "width fill, height hug"),
            (r#""op":"stroke","stroke":{"paints":[],"weight":2,"align":"inside"}"#, "no stroke, stroke weight 2, stroke inside"),
            (r#""op":"clip","clips":true"#, "cut off what is outside"),
            (
                r#""op":"text_style","style":{"font_weight":700,"line_height":{"percent":150},"align_vertical":"center"}"#,
                "font weight 700, line height 150%, align middle",
            ),
            (r#""op":"sizing","sizing":{}"#, "nothing"),
        ] {
            let edit = serde_json::from_str(&format!(r#"{{"guid":"1:3",{edit}}}"#)).unwrap();
            assert_eq!(describe(&edit, &node), told);
        }
        let name = format!("{}hidden", "x".repeat(80));
        assert!(details(&Edit::Name { guid: node.guid, name }, &node).concat().contains("hidden"));
    }

    #[test]
    fn the_window_shows_long_texts_and_shaders_whole() {
        let mut demo = Demo::new("plugin-details");
        let long = "word ".repeat(40);
        demo.run(&format!(
            r#"{{"edits":[{{"op":"text","guid":"1:3","text":"{long}surprise"}},{{"op":"fills","guid":"1:2","fills":[{{"kind":"shader","opacity":1.0,"visible":true,"source":"fn fill(at: vec2f, size: vec2f) -> vec4f {{\n\n  return vec4f(1); // red\n}}"}}]}}]}}"#
        ));
        for text in ["The whole new text:", "surprise", "fill with a shader", "return vec4f(1); // red"] {
            assert!(demo.hand.has(text), "{text}: {:?}", demo.hand.texts);
        }
    }

    #[test]
    fn layers_that_only_move_are_counted() {
        let edit = |visible| Edit::Visible { guid: Guid::new(1, 3), visible };
        let demo = Demo::new("plugin-moved");
        let review = Review {
            proposal_id: None,
            can_apply: true,
            edits: vec![],
            layout_findings: vec![],
            layout_findings_total: 0,
            layers: vec![],
            layers_total: 4,
        };
        let lines = lines(&demo.doc, &[edit(false), edit(true), edit(false), edit(true)], &review);
        assert_eq!(lines.last().unwrap().1, "The layout changes 3 more");
    }

    #[test]
    fn changes_for_an_older_design_are_not_applied() {
        let mut demo = Demo::new("plugin-old");
        demo.run(BOTH);
        demo.doc.edit(&Edit::Visible { guid: Guid::new(1, 4), visible: false }).unwrap();
        demo.edits += 1;
        demo.show(vec![]);
        assert!(demo.hand.has("The design changed since"));
        demo.click("Apply 2 changes");
        assert_eq!(demo.text(3), "One");
    }

    #[test]
    fn what_cannot_be_applied_says_why() {
        let mut demo = Demo::new("plugin-wrong");
        demo.run(r#"{"edits":[{"op":"text","guid":"1:3","text":"First"},{"op":"opacity","guid":"1:4","opacity":7}]}"#);
        assert!(demo.hand.has("This cannot be applied."), "{:?}", demo.hand.texts);
        demo.click("Apply 2 changes");
        assert_eq!((demo.text(3), demo.doc.can_undo()), ("One", false));

        demo.run(r#"{"error":"Select a\u001b[2J table"}"#);
        assert!(demo.hand.has("the plugin says: Select a[2J table"), "{:?}", demo.hand.texts);
        assert!(!demo.hand.has("Apply"));
        demo.run("{}");
        assert!(demo.hand.has("It changes nothing."));
        // It only gets what is selected.
        demo.selected = vec![Guid::new(1, 3)];
        demo.run(BOTH);
        assert!(demo.hand.has("not for a layer that it was given"), "{:?}", demo.hand.texts);
    }
}
