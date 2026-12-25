/// `println!` for texts from designs, stories and source code, which may hold commands for a terminal.
macro_rules! say {
    ($($text:tt)*) => { println!("{}", ponte_core::printable_lines(&format!($($text)*))) };
}

/// The same for `eprintln!`.
macro_rules! warn {
    ($($text:tt)*) => { eprintln!("{}", ponte_core::printable_lines(&format!($($text)*))) };
}

mod code;
mod live;
mod plugin;
mod verify;

use std::collections::BTreeMap;
use std::fs;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand};
use ponte_code::{
    load_chroma, load_code_connect, load_generic_repo, load_storybook, match_color, match_dimension,
    parse_color, parse_dimension_px, DesignSystemWorkspace,
};
use ponte_core::{
    check_evidence_output, check_png_output, check_svg_output, own_layout, Color, DesignNode, Edit, Guid, LayoutMode,
    PonteError, Result, TokenCategory,
};
use ponte_doc::Document;
use ponte_fig::{
    diff_documents, export_chroma_evidence, FigArchive, FigDocument, LibraryIndex,
};
use ponte_git::Checkpoints;
use ponte_layout::{audit, auto_text_width, reflow, AuditMismatch, AuditReport, LayoutTree, TextMeasurer};
use ponte_lint::{lint_edit, lint_geometry, Finding, GeometryOptions, Rule, Severity};
use ponte_mcp::{call_tool, call_tool_unbounded, serve_http, serve_stdio, CodeOptions, McpOptions, McpState};
use ponte_render::{export_svg, font_installed, render_node_to_png, text_fit, GlyphPathCache, ImageCache, SkiaTextMeasurer};
use serde_json::json;

#[derive(Parser)]
#[command(name = "ponte", version, about = "Ponte headless .fig inspector, DS bridge, and MCP server")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Inspect, measure, render, diff, and export offline .fig files and .ponte documents
    Fig {
        #[command(subcommand)]
        action: FigCommands,
    },
    /// Inspect design-system workspaces and resolve nearest tokens
    Ds {
        #[command(subcommand)]
        action: DsCommands,
    },
    /// Show the real components of a Storybook on this machine next to the design
    Live {
        #[command(subcommand)]
        action: live::LiveCommands,
    },
    /// Find where the source code sets what a design shows
    Code {
        #[command(subcommand)]
        action: code::CodeCommands,
    },
    /// Run plugins, which propose edits to a design
    Plugin {
        #[command(subcommand)]
        action: plugin::PluginCommands,
    },
    /// Save files before a change, and bring them back
    Checkpoint {
        /// The project folder; file paths are relative to it
        #[arg(long, default_value = ".", global = true)]
        root: PathBuf,
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: CheckpointCommands,
    },
    /// Start the unlimited local MCP server (stdio by default, or --http)
    Mcp {
        /// A .fig design, or a .ponte document to read with its edits. Not needed with an --edits file
        /// that is there already, because it says which design it is for.
        #[arg(long, required_unless_present = "edits")]
        fig: Option<PathBuf>,
        /// Let the agent propose and apply design edits, kept in this .ponte file. It is created
        /// when needed, and the .fig is never changed. Without this, the server only reads.
        #[arg(long, value_name = "FILE.ponte")]
        edits: Option<PathBuf>,
        /// Use the --edits file although it was saved for an earlier export of the .fig. Saving
        /// then ties it to the new one
        #[arg(long = "accept-new-export", requires = "edits")]
        accept_new_export: bool,
        /// Let the agent propose changes to the source code in this folder, and write them. It gets
        /// texts, colors, corners and padding from the design. Nothing else is written, nothing is
        /// run or committed. Without this, the server changes no source code.
        #[arg(long = "write-code", value_name = "FOLDER")]
        write_code: Option<PathBuf>,
        #[arg(long = "lib")]
        libs: Vec<PathBuf>,
        #[command(flatten)]
        ds: DsArgs,
        #[arg(long)]
        http: Option<String>,
        #[arg(long = "export-dir")]
        export_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum CheckpointCommands {
    /// Save the current state of the named files, and of no others
    Save {
        #[arg(required = true)]
        files: Vec<PathBuf>,
        #[arg(long, short, default_value = "")]
        message: String,
    },
    /// List checkpoints, newest first
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show what has changed since a checkpoint
    Diff { id: String },
    /// Bring the files of a checkpoint back. Their current state is saved first
    Restore { id: String },
}

#[derive(Args, Clone, Default)]
struct DsArgs {
    #[arg(long)]
    chroma: Option<PathBuf>,
    #[arg(long)]
    storybook: Option<PathBuf>,
    #[arg(long)]
    repo: Option<PathBuf>,
    #[arg(long = "code-connect")]
    code_connect: Option<PathBuf>,
}

impl DsArgs {
    /// Everything that these arguments read.
    fn files(&self) -> impl Iterator<Item = &Path> {
        [&self.chroma, &self.storybook, &self.repo, &self.code_connect].into_iter().flatten().map(PathBuf::as_path)
    }
}

#[derive(Subcommand)]
enum FigCommands {
    /// Print structural, library, media, and timing summary for a design
    Summary {
        file: PathBuf,
        #[arg(long = "lib")]
        libs: Vec<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Print a bounded node outline
    Outline {
        file: PathBuf,
        #[arg(long)]
        page: Option<String>,
        #[arg(long)]
        node: Option<String>,
        #[arg(long, default_value_t = 2)]
        depth: usize,
        #[arg(long, default_value_t = 60)]
        limit: usize,
        #[arg(long = "lib")]
        libs: Vec<PathBuf>,
    },
    /// Inspect a single node GUID with token matching, drift warnings, and code snippets
    Inspect {
        file: PathBuf,
        guid: String,
        #[arg(long = "lib")]
        libs: Vec<PathBuf>,
        #[command(flatten)]
        ds: DsArgs,
        #[arg(long)]
        mode: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Render any node GUID to PNG via Skia
    Render {
        file: PathBuf,
        guid: String,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 1.0)]
        scale: f32,
        #[arg(long, default_value = "#141414")]
        bg: String,
    },
    /// Measure edge-to-edge redline distance between two node GUIDs
    Measure {
        file: PathBuf,
        guid_a: String,
        guid_b: String,
    },
    /// Export clean standalone SVG geometry for a vector/icon node
    ExportSvg {
        file: PathBuf,
        guid: String,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Export full offline .fig observations into Chroma Evidence v1 JSON
    ExportEvidence {
        file: PathBuf,
        #[arg(long, default_value = "figma")]
        id: String,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Re-solve every auto-layout container and compare the result with the geometry stored in the file
    ///
    /// Output contains only node GUIDs, layout settings and numbers, never names or text.
    LayoutCheck {
        file: PathBuf,
        /// Largest accepted difference in pixels
        #[arg(long, default_value_t = 0.5)]
        tolerance: f32,
        /// Number of mismatches to list, worst first
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Also list the children of each, where they are and where they should be
        #[arg(long)]
        children: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show the generated code, or your own page, in a real browser and compare every box
    ///
    /// Starts an installed Chrome, Chromium, Edge or Brave without a window. Output contains only
    /// node GUIDs and numbers, never layer names or text.
    Verify {
        #[command(flatten)]
        args: verify::VerifyArgs,
        #[command(flatten)]
        ds: DsArgs,
    },
    /// Report collapsed, overflowing, clipped and overlapping layers, and text that is hard to read
    ///
    /// With --edit, check proposed edits instead, without applying them. Output contains only node
    /// GUIDs, colors and numbers, never layer names or text.
    Lint {
        file: PathBuf,
        /// Check only this layer and what is in it
        #[arg(long)]
        node: Option<String>,
        /// Check the layout that a browser would produce instead of the one stored in the file
        #[arg(long = "css-native")]
        css_native: bool,
        /// Color behind the checked layers, for text without a background of its own
        #[arg(long)]
        backdrop: Option<String>,
        /// Edits as JSON, one or a list: '{"op":"spacing","guid":"1:2","spacing":16}'
        #[arg(long, conflicts_with_all = ["node", "css_native", "backdrop"])]
        edit: Option<String>,
        #[command(flatten)]
        ds: DsArgs,
        /// Number of findings to list per rule. Without --json, equal ones count as one
        #[arg(long, default_value_t = 10)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Diff two revisions of a design, or a .fig file and a .ponte document with edits of it
    Diff {
        old_file: PathBuf,
        new_file: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum DsCommands {
    /// Inspect connected Chroma, Storybook, and generic repo adapters
    Inspect {
        #[command(flatten)]
        ds: DsArgs,
        #[arg(long)]
        json: bool,
    },
    /// Find nearest semantic token for one or more raw color/dimension values
    Nearest {
        values: Vec<String>,
        #[command(flatten)]
        ds: DsArgs,
        #[arg(long, default_value = "spacing")]
        category: String,
    },
}

fn load_ds(args: &DsArgs) -> Result<DesignSystemWorkspace> {
    let mut ws = DesignSystemWorkspace::new();
    if let Some(ref c) = args.chroma {
        load_chroma(c, &mut ws)?;
    }
    if let Some(ref r) = args.repo {
        load_generic_repo(r, &mut ws)?;
    }
    if let Some(ref s) = args.storybook {
        load_storybook(s, &mut ws)?;
    }
    if let Some(ref cc) = args.code_connect {
        load_code_connect(cc, &mut ws)?;
    }
    Ok(ws)
}

/// A `.fig`, or a `.ponte` document with its edits.
fn open_design(path: &Path) -> Result<(Document, FigArchive)> {
    let opened = Document::open(path, None, Box::new(SkiaTextMeasurer))?;
    if !opened.missing.is_empty() {
        eprintln!("warning: {} edited layers are not in this design", opened.missing.len());
    }
    Ok((opened.document, opened.archive))
}

/// The same, for a tool of the MCP server that only reads.
fn serve_design(file: PathBuf, libs: LibraryIndex, ds: DesignSystemWorkspace) -> Result<Arc<McpState>> {
    let (edits, code, export_dir, checkpoint_store) = (None, None, None, None);
    McpState::open(McpOptions { fig: file, edits, accept_new_export: false, code, libs, ds, export_dir, checkpoint_store })
}

fn load_libs(paths: &[PathBuf]) -> Result<LibraryIndex> {
    let mut index = LibraryIndex::new();
    for p in paths {
        let doc = FigDocument::open(p)?;
        index.add_library(&doc);
    }
    Ok(index)
}

fn mb(bytes: u64) -> f64 {
    bytes as f64 / 1_000_000.0
}

/// How well this machine measures text, compared with the sizes that Figma stored.
#[derive(Default, serde::Serialize)]
struct TextCheck {
    /// Layers whose width follows their text.
    auto_width: usize,
    /// How many of those get exactly Figma's width.
    same_width: usize,
    /// Median and 95th percentile of the width difference, in percent of Figma's width.
    width_error_median: f32,
    width_error_p95: f32,
    /// Layers with a fixed width whose height follows their text.
    auto_height: usize,
    /// How many of those break into the same number of lines.
    same_lines: usize,
}

/// Results for text whose font is installed, and for text that uses a stand-in.
fn check_text(doc: &FigDocument) -> [TextCheck; 2] {
    let mut checks = [TextCheck::default(), TextCheck::default()];
    let mut errors = [Vec::new(), Vec::new()];
    for node in doc.nodes.iter().filter(|n| n.node_type == "TEXT") {
        let (Some(text), Some(style)) = (node.text.as_deref(), node.text_style.as_ref()) else {
            continue;
        };
        if text.is_empty() || node.width < 1.0 {
            continue;
        }
        let group = usize::from(!font_installed(style));
        match style.auto_resize.as_deref() {
            Some("WIDTH_AND_HEIGHT") => {
                let measured = SkiaTextMeasurer.measure(text, style, None);
                let error = (auto_text_width(measured.width) - node.width).abs();
                checks[group].same_width += usize::from(error < 0.01);
                errors[group].push(error / node.width * 100.0);
            }
            Some("HEIGHT") => {
                let line = SkiaTextMeasurer.measure("", style, None).height;
                let measured = SkiaTextMeasurer.measure(text, style, Some(node.width));
                checks[group].auto_height += 1;
                checks[group].same_lines +=
                    usize::from((measured.height - node.height).abs() < line * 0.5);
            }
            _ => {}
        }
    }
    for (check, errors) in checks.iter_mut().zip(&mut errors) {
        errors.sort_by(f32::total_cmp);
        let at = |q: f32| {
            let last = errors.len().saturating_sub(1) as f32;
            errors.get((last * q).round() as usize).copied().unwrap_or(0.0)
        };
        check.auto_width = errors.len();
        check.width_error_median = at(0.5);
        check.width_error_p95 = at(0.95);
    }
    checks
}

fn parse_edits(text: &str) -> Result<Vec<Edit>> {
    let value: serde_json::Value = serde_json::from_str(text)?;
    Ok(if value.is_array() {
        serde_json::from_value(value)?
    } else {
        vec![serde_json::from_value(value)?]
    })
}

fn lint_layers(
    doc: &FigDocument,
    node: Option<&str>,
    css_native: bool,
    backdrop: Option<Color>,
) -> Result<Vec<Finding>> {
    let roots = match node {
        Some(guid) => {
            let guid: Guid = guid.parse()?;
            doc.get_node(&guid)
                .ok_or_else(|| PonteError::NodeNotFound(guid.to_string()))?;
            vec![guid]
        }
        None => doc.visible_pages().iter().map(|p| p.guid).collect(),
    };
    let options = GeometryOptions {
        backdrop,
        ..GeometryOptions::default()
    };
    let mut findings = Vec::new();
    for root in roots {
        let solved = css_native.then(|| {
            let tree = LayoutTree::new(root, |g| doc.get_node(g));
            reflow(&tree, LayoutMode::CssNative, &[], &mut SkiaTextMeasurer)
        });
        findings.extend(lint_geometry(
            root,
            |g| doc.get_node(g),
            solved.as_ref(),
            &options,
            &mut text_fit,
        ));
    }
    Ok(findings)
}

fn run_checkpoint(root: &Path, action: CheckpointCommands, json: bool) -> Result<()> {
    let checkpoints = Checkpoints::open(root, &Checkpoints::default_store()?)?;
    let out = match action {
        CheckpointCommands::Save { files, message } => {
            // Named from the current folder, as in any other command.
            let files = files.iter().map(|f| from_here(f)).collect::<Result<Vec<_>>>()?;
            let (checkpoint, new) = checkpoints.create(&files, &message)?;
            if !json {
                let note = if new { "Saved" } else { "Nothing has changed since" };
                println!("{note} {}", &checkpoint.id[..10]);
            }
            json!({ "checkpoint": checkpoint, "new": new })
        }
        CheckpointCommands::List { limit } => {
            let list = checkpoints.list(limit)?;
            if !json && list.is_empty() {
                println!("No checkpoints.");
            }
            for c in list.iter().filter(|_| !json) {
                let title = ponte_core::printable(c.message.lines().next().unwrap_or(""));
                println!("{}  {}  {title}", &c.id[..10], ago(c.time));
            }
            json!({ "checkpoints": list })
        }
        CheckpointCommands::Diff { id } => {
            let diff = checkpoints.diff(&id)?;
            if !json {
                show(&diff);
            }
            json!({ "diff": diff })
        }
        CheckpointCommands::Restore { id } => {
            let done = checkpoints.restore(&id)?;
            if !json {
                for path in &done.written {
                    say!("restored  {path}");
                }
                for path in &done.removed {
                    say!("removed   {path}");
                }
                if done.written.is_empty() && done.removed.is_empty() {
                    println!("Nothing to restore.");
                } else {
                    println!("To undo this, restore {}", &done.before.id[..10]);
                }
            }
            serde_json::to_value(done)?
        }
    };
    if json {
        print_json(&out)?;
    }
    Ok(())
}

/// Prints a file or a diff. It stays exactly as it is, unless a terminal would show it.
fn show(text: &str) {
    print!("{}", shown(text, std::io::stdout().is_terminal()));
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    println!("{}", ponte_core::printable_json(&serde_json::to_string_pretty(value)?));
    Ok(())
}

fn shown(text: &str, on_terminal: bool) -> String {
    if on_terminal { ponte_core::printable_lines(text) } else { text.into() }
}

/// A full path without `..`. The file itself is not followed if it is a link.
fn from_here(file: &Path) -> Result<PathBuf> {
    let full = std::path::absolute(file)?;
    Ok(match (full.parent().map(Path::canonicalize), full.file_name()) {
        (Some(Ok(folder)), Some(name)) => folder.join(name),
        _ => full,
    })
}

/// How long ago a time in seconds since 1970 was, in one unit.
fn ago(time: i64) -> String {
    let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs() as i64);
    let seconds = (now - time).max(0);
    let (n, unit) = match seconds {
        0..60 => return "just now".into(),
        60..3600 => (seconds / 60, "min"),
        3600..86_400 => (seconds / 3600, "h"),
        _ => (seconds / 86_400, "d"),
    };
    format!("{n} {unit} ago")
}

/// Findings that say the same, most common first, with at most `limit` groups per rule.
fn group_findings(findings: &[Finding], limit: usize) -> Vec<Vec<&Finding>> {
    let mut groups: BTreeMap<(Severity, Rule, &str), Vec<&Finding>> = BTreeMap::new();
    for f in findings {
        groups.entry((f.severity, f.rule, &f.message)).or_default().push(f);
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    groups.sort_by_key(|g| (g[0].severity, g[0].rule, std::cmp::Reverse(g.len())));
    let mut listed: BTreeMap<Rule, usize> = BTreeMap::new();
    groups.retain(|g| {
        let n = listed.entry(g[0].rule).or_default();
        *n += 1;
        *n <= limit
    });
    groups
}

fn print_findings(mut findings: Vec<Finding>, limit: usize, json: bool) -> Result<()> {
    findings.sort_by_key(|f| (f.severity, f.rule));
    let mut counts: BTreeMap<Rule, usize> = BTreeMap::new();
    for f in &findings {
        *counts.entry(f.rule).or_default() += 1;
    }
    if json {
        let mut listed: BTreeMap<Rule, usize> = BTreeMap::new();
        findings.retain(|f| {
            let n = listed.entry(f.rule).or_default();
            *n += 1;
            *n <= limit
        });
        let out = json!({ "counts": counts, "findings": findings });
        print_json(&out)?;
        return Ok(());
    }
    if counts.is_empty() {
        println!("No findings.");
        return Ok(());
    }
    let name = |rule: Rule| -> Result<String> {
        Ok(serde_json::to_value(rule)?.as_str().unwrap_or_default().to_string())
    };
    for (rule, count) in &counts {
        println!("{:<16} {count}", name(*rule)?);
    }
    println!();
    for group in group_findings(&findings, limit) {
        let f = group[0];
        if group.len() == 1 {
            let related = f.related.map(|g| format!(" [{g}]")).unwrap_or_default();
            say!("{:<16} {:<12} {}{related}", name(f.rule)?, f.guid.to_string(), f.message);
            continue;
        }
        say!("{:<16} {:<12} {}", name(f.rule)?, format!("{} layers", group.len()), f.message);
        let guids: Vec<_> = group.iter().take(5).map(|f| f.guid.to_string()).collect();
        let more = if group.len() > 5 { ", ..." } else { "" };
        println!("{:<16} {:<12} {}{more}", "", "", guids.join(", "));
    }
    Ok(())
}

fn print_layout_check(doc: &FigDocument, tolerance: f32, limit: usize, children: bool, json: bool) -> Result<()> {
    let mut report = AuditReport {
        tolerance,
        ..AuditReport::default()
    };
    for page in doc.visible_pages() {
        let tree = LayoutTree::new(page.guid, |g| doc.get_node(g));
        report.merge(audit(&tree, tolerance, &mut SkiaTextMeasurer));
    }
    let total_mismatches = report.mismatches.len();
    report.mismatches.truncate(limit);
    if !children {
        report.mismatches.iter_mut().for_each(|m| m.children.clear());
    }

    let [installed, stand_in] = check_text(doc);

    if json {
        let mut out = serde_json::to_value(&report)?;
        out["text"] = json!({ "font_installed": installed, "font_missing": stand_in });
        out["mismatches_total"] = json!(total_mismatches);
        print_json(&out)?;
        return Ok(());
    }
    let percent = if report.containers > 0 {
        report.matched as f64 / report.containers as f64 * 100.0
    } else {
        100.0
    };
    println!("Figma-Exact layout check (tolerance {tolerance} px)");
    println!(
        "  Containers:  {} / {} match ({percent:.1}%)",
        report.matched, report.containers
    );
    println!("  Unsupported: {} grid containers", report.unsupported.len());
    println!("  No sizing mode in the file:");
    for (axis, n) in [
        ("main (hugs)", report.unspecified_main),
        ("cross (fixed)", report.unspecified_cross),
    ] {
        println!(
            "    {axis:<13}  {} axes: {} fit their content exactly, {} overflow",
            n.total, n.fitting_content, n.overflowing
        );
    }
    println!("  Text measured on this machine, compared with Figma:");
    for (label, t) in [("font installed", installed), ("font missing", stand_in)] {
        println!(
            "    {label:<14}  {} / {} auto-width layers have the same width; difference {:.1}% (median), {:.1}% (95th percentile); \
             {} / {} wrapped layers have the same number of lines",
            t.same_width, t.auto_width, t.width_error_median, t.width_error_p95, t.same_lines, t.auto_height
        );
    }
    if total_mismatches > 0 {
        println!("  Mismatches:  {total_mismatches} (worst {} shown)", report.mismatches.len());
    }
    for m in &report.mismatches {
        let layout = doc.get_node(&m.guid).and_then(|n| n.auto_layout.as_ref());
        println!(
            "    {}  size {:.2} px, children {:.2} px  {}",
            m.guid,
            m.size_delta,
            m.child_delta,
            ponte_core::printable_json(&serde_json::to_string(&layout)?)
        );
        if children {
            print_children(doc, m)?;
        }
    }
    Ok(())
}

/// What decides the layout of a container and of the layers in it, without their names.
fn print_children(doc: &FigDocument, mismatch: &AuditMismatch) -> Result<()> {
    let about = |node: &DesignNode| -> Result<String> {
        let inside = own_layout(node, |g| doc.get_node(g));
        let is_copy = node.node_type == "INSTANCE";
        let about = json!({
            "type": node.node_type,
            "visible": node.visible,
            "in_parent": node.layout_child,
            "own_layout": inside.filter(|_| is_copy || node.guid != mismatch.guid),
            "text_sizing": (node.node_type == "TEXT").then(|| format!("{:?}", node.text_sizing())),
            "stroke": node.stroke_inset(),
            "turned": !node.axis_aligned(),
        });
        Ok(ponte_core::printable_json(&about.to_string()))
    };
    let Some(node) = doc.get_node(&mismatch.guid) else { return Ok(()) };
    let [width, height] = mismatch.solved;
    println!("        itself   {} x {}, solved {width} x {height}  {}", node.width, node.height, about(node)?);
    for child in node.children.iter().filter_map(|c| doc.get_node(c)) {
        let place = match mismatch.children.iter().find(|c| c.guid == child.guid) {
            Some(c) => format!("{:?}, solved {:?}", c.stored, c.solved),
            None => format!("{:?}, not in the flow", [child.transform.m02, child.transform.m12, child.width, child.height]),
        };
        println!("        {:<8} {place}  {}", child.guid.to_string(), about(child)?);
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // It may name layers, stories and files.
            warn!("error [{}]: {err}", err.code());
            if let Some(hint) = err.hint() {
                eprintln!("hint: {hint}");
            }
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Live { action } => live::run(action)?,
        Commands::Code { action } => code::run(action)?,
        Commands::Plugin { action } => plugin::run(action)?,
        Commands::Fig { action } => match action {
            FigCommands::Summary { file, libs, json } => {
                let (doc, _) = open_design(&file)?;
                let lib_idx = load_libs(&libs)?;
                let (by_key, by_pid, by_pg, other) = lib_idx.summarize_matches(&doc);
                if json {
                    let out = json!({
                        "file": doc.meta.file_name,
                        "kiwi_version": doc.version,
                        "bytes_consumed": doc.bytes_consumed,
                        "total_msg_bytes": doc.total_msg_bytes,
                        "nodes": doc.nodes.len(),
                        "pages": doc.visible_pages().iter().map(|p| &p.name).collect::<Vec<_>>(),
                        "symbols": doc.symbols_count,
                        "state_groups": doc.state_groups_count,
                        "styles": doc.styles_count,
                        "variable_sets": doc.variables.sets.len(),
                        "variables": doc.variables.by_guid.len(),
                        "instances_total": doc.instances_count,
                        "instances_resolved_locally": doc.instances_resolved_locally,
                        "instances_via_internal_canvas": doc.instances_via_internal_canvas,
                        "lib_matches_component_key": by_key,
                        "lib_matches_publish_id": by_pid + by_pg,
                        "lib_matches_other": other,
                        "media": doc.media_stats,
                        "timings_ms": doc.load_timings,
                    });
                    print_json(&out)?;
                } else {
                    let name = doc.meta.file_name.as_deref().unwrap_or(&doc.path);
                    say!("{name} (fig-kiwi v{})", doc.version);
                    println!(
                        "  Open time: {} ms (zip {} ms | decompress {} ms | decode {} ms | index {} ms)",
                        doc.load_timings.total_ms,
                        doc.load_timings.zip_ms,
                        doc.load_timings.decompress_ms,
                        doc.load_timings.decode_ms,
                        doc.load_timings.index_ms
                    );
                    println!(
                        "  Decoded:   {} / {} bytes ({:.1}%)",
                        doc.bytes_consumed,
                        doc.total_msg_bytes,
                        if doc.total_msg_bytes > 0 {
                            (doc.bytes_consumed as f64 / doc.total_msg_bytes as f64) * 100.0
                        } else {
                            0.0
                        }
                    );
                    println!(
                        "  Graph:     {} nodes · {} pages · {} symbols · {} component sets · {} styles · {} var sets ({} vars)",
                        doc.nodes.len(),
                        doc.pages.len(),
                        doc.symbols_count,
                        doc.state_groups_count,
                        doc.styles_count,
                        doc.variables.sets.len(),
                        doc.variables.by_guid.len()
                    );
                    println!(
                        "  Instances: {}/{} resolved locally ({} via Internal Only Canvas)",
                        doc.instances_resolved_locally,
                        doc.instances_count,
                        doc.instances_via_internal_canvas
                    );
                    if !libs.is_empty() {
                        println!(
                            "  Libraries: {} attached ({} symbols) -> matched {} by componentKey, {} by publishID, {} other",
                            lib_idx.libraries.len(),
                            lib_idx.symbol_count(),
                            by_key,
                            by_pid + by_pg,
                            other
                        );
                    }
                    let m = &doc.media_stats;
                    println!(
                        "  Media:     images {}/{} referenced ({:.1} / {:.1} MB) · videos {}/{} referenced ({:.1} / {:.1} MB)",
                        m.images_referenced,
                        m.images_total,
                        mb(m.images_referenced_bytes),
                        mb(m.images_total_bytes),
                        m.videos_referenced,
                        m.videos_total,
                        mb(m.videos_referenced_bytes),
                        mb(m.videos_total_bytes)
                    );
                }
            }
            FigCommands::Outline {
                file,
                page,
                node,
                depth,
                limit,
                libs,
            } => {
                let state = serve_design(file, load_libs(&libs)?, DesignSystemWorkspace::new())?;
                let out = call_tool(
                    &state,
                    "ponte_get_outline",
                    &json!({
                        "page": page,
                        "node_id": node,
                        "depth": depth,
                        "limit": limit,
                    }),
                )?;
                say!("{out}");
            }
            FigCommands::Inspect {
                file,
                guid,
                libs,
                ds,
                mode,
                json: _json,
            } => {
                let state = serve_design(file, load_libs(&libs)?, load_ds(&ds)?)?;
                let out = call_tool_unbounded(
                    &state,
                    "ponte_get_node_spec",
                    &json!({
                        "node_id": guid,
                        "include_children_depth": 1,
                        "mode": mode,
                    }),
                )?;
                println!("{}", ponte_core::printable_json(&out));
            }
            FigCommands::Render {
                file,
                guid,
                out,
                scale,
                bg,
            } => {
                if !scale.is_finite() || scale <= 0.0 {
                    return Err(PonteError::InvalidArgument(format!(
                        "Invalid --scale {scale}: must be a finite positive number"
                    )));
                }
                let background =
                    parse_color(&bg).ok_or_else(|| PonteError::InvalidColor(bg.clone()))?;
                check_png_output(&out, [file.as_path()])?;
                let (doc, mut archive) = open_design(&file)?;
                let g: Guid = guid.parse()?;
                let mut cache = ImageCache::new();
                let mut glyph_cache = GlyphPathCache::default();
                let (png, stats) = render_node_to_png(
                    &doc,
                    Some(&mut archive),
                    &mut cache,
                    &mut glyph_cache,
                    g,
                    scale,
                    background,
                )?;
                fs::write(&out, &png)?;
                println!(
                    "Rendered {}x{} PNG ({} bytes) in {} ms ({} nodes, {} images) -> {}",
                    stats.width,
                    stats.height,
                    png.len(),
                    stats.draw_ms,
                    stats.nodes_drawn,
                    stats.images_decoded,
                    out.display()
                );
                if cache.needs_ffmpeg() {
                    eprintln!("warning: install ffmpeg to see videos");
                } else if stats.video_stand_ins > 0 {
                    eprintln!("warning: {} videos are stand-ins: they could not be read", stats.video_stand_ins);
                }
                if !stats.not_drawn.is_empty() {
                    eprintln!("warning: Ponte cannot draw these yet, so they are missing: {}", stats.not_drawn_list());
                }
                if stats.nodes_skipped_depth > 0
                    || stats.missing_symbols > 0
                    || stats.paint_failures > 0
                    || stats.glyph_failures > 0
                    || stats.dropped_vectors > 0
                {
                    eprintln!(
                        "warning: skipped_depth={} missing_symbols={} paint_failures={} glyph_failures={} dropped_vectors={}",
                        stats.nodes_skipped_depth,
                        stats.missing_symbols,
                        stats.paint_failures,
                        stats.glyph_failures,
                        stats.dropped_vectors
                    );
                }
            }
            FigCommands::Measure {
                file,
                guid_a,
                guid_b,
            } => {
                let (doc, _) = open_design(&file)?;
                let a: Guid = guid_a.parse()?;
                let b: Guid = guid_b.parse()?;
                print_json(&doc.measure(a, b)?)?;
            }
            FigCommands::ExportSvg { file, guid, out } => {
                if let Some(path) = &out {
                    check_svg_output(path, [file.as_path()])?;
                }
                let (doc, _) = open_design(&file)?;
                let g: Guid = guid.parse()?;
                let svg = export_svg(&doc, &g)?;
                if let Some(path) = out {
                    fs::write(&path, &svg)?;
                    println!("Saved SVG ({} bytes) to {}", svg.len(), path.display());
                } else {
                    show(&svg);
                }
            }
            FigCommands::ExportEvidence { file, id, out } => {
                if let Some(path) = &out {
                    check_evidence_output(path, [file.as_path()])?;
                }
                let (doc, _) = open_design(&file)?;
                let ev = export_chroma_evidence(&doc, &id);
                if let Some(path) = out {
                    fs::write(&path, serde_json::to_string_pretty(&ev)?)?;
                    println!(
                        "Exported {} observations ({} text styles, {} fonts) to {}",
                        ev.stats.observations,
                        ev.text_styles.len(),
                        ev.fonts.len(),
                        path.display()
                    );
                } else {
                    print_json(&ev)?;
                }
            }
            FigCommands::LayoutCheck {
                file,
                tolerance,
                limit,
                children,
                json,
            } => {
                if !tolerance.is_finite() || tolerance < 0.0 {
                    return Err(PonteError::InvalidArgument(format!(
                        "Invalid --tolerance {tolerance}: must be a finite number of pixels"
                    )));
                }
                let (doc, _) = open_design(&file)?;
                print_layout_check(&doc, tolerance, limit, children, json)?;
            }
            FigCommands::Verify { args, ds } => verify::run(&args, &load_ds(&ds)?)?,
            FigCommands::Lint {
                file,
                node,
                css_native,
                backdrop,
                edit,
                ds,
                limit,
                json,
            } => {
                let backdrop = match backdrop {
                    Some(ref value) => Some(parse_color(value).ok_or_else(|| {
                        PonteError::InvalidArgument(format!("Invalid --backdrop {value}"))
                    })?),
                    None => None,
                };
                let edits = edit.as_deref().map(parse_edits).transpose()?;
                let (doc, _) = open_design(&file)?;
                let findings = match edits {
                    Some(edits) => {
                        let ws = load_ds(&ds)?;
                        edits
                            .iter()
                            .flat_map(|e| lint_edit(e, |g| doc.get_node(g), |n| own_layout(n, |g| doc.get_node(g)).cloned(), &ws))
                            .collect()
                    }
                    None => lint_layers(&doc, node.as_deref(), css_native, backdrop)?,
                };
                print_findings(findings, limit, json)?;
            }
            FigCommands::Diff {
                old_file,
                new_file,
                json: _json,
            } => {
                let (a, _) = open_design(&old_file)?;
                let (b, _) = open_design(&new_file)?;
                let diff = diff_documents(&a, &b, 60);
                print_json(&diff)?;
            }
        },
        Commands::Ds { action } => match action {
            DsCommands::Inspect { ds, json } => {
                let ws = load_ds(&ds)?;
                let stats = ws.stats();
                if json {
                    print_json(&json!({
                        "sources": ws.sources,
                        "platform": ws.platform,
                        "stats": stats,
                        "storybook_files_scanned": ws.storybook_files_scanned,
                    }))?;
                } else {
                    println!("Design System Workspace");
                    say!("  Sources:     {}", ws.sources.join(", "));
                    println!(
                        "  Platform:    cssBaseline={:?} · rootFontSize={}px · unit={} · modes={:?}",
                        ws.platform.css_baseline,
                        ws.platform.root_font_size,
                        ws.platform.dimension_unit,
                        ws.platform.modes
                    );
                    println!(
                        "  Tokens:      {} total ({} core / {} semantic / {} component)",
                        stats.tokens_total,
                        stats.tokens_core,
                        stats.tokens_semantic,
                        stats.tokens_component
                    );
                    println!(
                        "  Components:  {} · {} stories ({} files scanned) · {} Figma links · {} patterns",
                        stats.components_total,
                        stats.stories_total,
                        ws.storybook_files_scanned,
                        stats.figma_links_total,
                        stats.patterns_total
                    );
                }
            }
            DsCommands::Nearest {
                values,
                ds,
                category,
            } => {
                let cat = match category.as_str() {
                    "spacing" => TokenCategory::Spacing,
                    "radius" => TokenCategory::Radius,
                    "fontSize" => TokenCategory::FontSize,
                    "borderWidth" => TokenCategory::BorderWidth,
                    "size" => TokenCategory::Size,
                    other => {
                        return Err(PonteError::InvalidArgument(format!(
                            "Invalid --category '{other}': expected spacing, radius, fontSize, borderWidth, or size"
                        )));
                    }
                };
                let ws = load_ds(&ds)?;
                let mut rows = Vec::new();
                for v in values {
                    if let Some(c) = parse_color(&v) {
                        rows.push(serde_json::to_value(match_color(&ws, c))?);
                    } else if let Some(px) = parse_dimension_px(&v, ws.platform.root_font_size) {
                        rows.push(serde_json::to_value(match_dimension(&ws, cat, px))?);
                    } else {
                        return Err(PonteError::InvalidColor(v));
                    }
                }
                print_json(&rows)?;
            }
        },
        Commands::Checkpoint { root, json, action } => run_checkpoint(&root, action, json)?,
        Commands::Mcp {
            fig,
            libs,
            ds,
            http,
            export_dir,
            edits,
            accept_new_export,
            write_code,
        } => {
            let libs = load_libs(&libs)?;
            let code_connect = ds.code_connect.clone();
            let code = write_code.map(|folder| CodeOptions { folder, code_connect, checkpoint_store: None });
            let ds = load_ds(&ds)?;
            let (symbols, tokens, components) = (libs.symbol_count(), ds.tokens.len(), ds.components.len());
            // Clap asks for one of them.
            let fig = fig.or_else(|| edits.clone()).unwrap_or_default();
            let state = McpState::open(McpOptions { fig, edits, accept_new_export, code, libs, ds, export_dir, checkpoint_store: None })?;
            {
                let doc = state.doc()?;
                warn!(
                    "ponte-mcp ready: {} ({} nodes, opened in {} ms), {symbols} lib symbols, {tokens} DS tokens, {components} DS components",
                    doc.meta.file_name.as_deref().unwrap_or(&doc.path),
                    doc.layer_count(),
                    doc.load_timings.total_ms,
                );
            }
            if let Some(addr) = http {
                serve_http(state, &addr).await?;
            } else {
                serve_stdio(state)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_diff_stays_exact_except_on_a_terminal() {
        let diff = "+a\u{1b}[2J\r\n+b\n";
        assert_eq!(shown(diff, false), diff);
        assert_eq!(shown(diff, true), "+a\u{fffd}[2J\n+b\n");
    }

    #[test]
    fn equal_findings_are_listed_once() {
        let finding = |n: u32, message: &str| Finding {
            rule: Rule::LowContrast,
            severity: Severity::Warning,
            guid: Guid::new(1, n),
            related: None,
            message: message.into(),
        };
        let all = [finding(1, "a"), finding(2, "b"), finding(3, "b"), finding(4, "c")];
        let sizes = |limit| group_findings(&all, limit).iter().map(Vec::len).collect::<Vec<_>>();
        assert_eq!(sizes(10), [2, 1, 1]);
        // The limit counts groups, and keeps the largest.
        assert_eq!(sizes(1), [2]);
    }
}
