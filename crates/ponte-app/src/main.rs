mod agents;
mod app;
#[cfg(test)]
#[path = "../../ponte-fig/tests/common/mod.rs"]
mod common;
mod clipboard;
mod components;
mod drag;
mod draw;
mod live;
mod plugin;
mod project;
mod recent;
mod redline;
mod select;
mod send;
#[cfg(test)]
mod testing;
mod window;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use ponte_code::{
    load_chroma, load_generic_repo, load_storybook, read_code_connect, DesignSystemWorkspace,
};
use ponte_core::Result;
use ponte_doc::{Document, Opened};
use ponte_fig::{FigArchive, LibraryIndex};
use ponte_render::SkiaTextMeasurer;

use app::PonteApp;
use live::LiveSettings;
use recent::Recent;
use send::SendSettings;
use window::Window;

#[derive(Parser)]
#[command(
    name = "ponte-app",
    version,
    about = "Ponte native desktop canvas, zero-paywall Dev Mode, and zero-token editor"
)]
struct Args {
    /// Path to a .fig design file, or a .ponte document. Without it, the window shows the start screen
    file: Option<PathBuf>,
    /// .fig file to use with a .ponte document, if it moved or was exported again
    #[arg(long, requires = "file")]
    fig: Option<PathBuf>,
    /// Optional attached .fig library file (repeatable)
    #[arg(long = "lib")]
    libs: Vec<PathBuf>,
    /// Optional Chroma design system workspace path
    #[arg(long)]
    chroma: Option<PathBuf>,
    /// Optional Storybook repository path
    #[arg(long)]
    storybook: Option<PathBuf>,
    /// Optional generic design repo path
    #[arg(long)]
    repo: Option<PathBuf>,
    /// Optional Open Code Connect mapping JSON file
    #[arg(long = "code-connect")]
    code_connect: Option<PathBuf>,
    /// Show the real components from this Storybook: a running one on this machine, such as
    /// http://localhost:6006, or the folder that `storybook build` makes
    #[arg(long, value_name = "URL or FOLDER")]
    live: Option<String>,
}

/// What the options say besides the design. It stays the same when another design is opened.
#[derive(Clone)]
struct DesignSystem {
    /// The folder of the open project. Its code counts instead of `repo`.
    project: Option<PathBuf>,
    libs: Vec<PathBuf>,
    chroma: Option<PathBuf>,
    repo: Option<PathBuf>,
    storybook: Option<PathBuf>,
    live: LiveSettings,
    send: SendSettings,
}

impl DesignSystem {
    /// Also tells what is wrong with the code of the project, which does not keep a design from opening.
    fn load(&self, doc: &mut Document, archive: &mut FigArchive) -> Result<(LibraryIndex, DesignSystemWorkspace, Option<String>)> {
        let mut lib_idx = LibraryIndex::new();
        doc.index_attachments(&mut lib_idx);
        for p in &self.libs {
            doc.attach_library(archive, &mut lib_idx, p)?;
        }
        let mut ws = DesignSystemWorkspace::new();
        if let Some(ref c) = self.chroma {
            load_chroma(c, &mut ws)?;
        }
        let mut problem = None;
        if let Some(project) = &self.project {
            let mut with_code = ws.clone();
            match load_generic_repo(project, &mut with_code) {
                Ok(()) => ws = with_code,
                Err(e) => problem = Some(format!("Can't read the code of this project: {e}")),
            }
        } else if let Some(ref r) = self.repo {
            load_generic_repo(r, &mut ws)?;
        }
        if let Some(ref s) = self.storybook {
            load_storybook(s, &mut ws)?;
        }
        Ok((lib_idx, ws, problem))
    }
}

/// Open a design.
fn open_design(file: &Path, fig: Option<&Path>, system: &DesignSystem) -> Result<PonteApp> {
    let Opened {
        document: mut doc,
        mut archive,
        missing,
        ..
    } = Document::open(file, fig, Box::new(SkiaTextMeasurer))?;
    let (lib_idx, ws, problem) = system.load(&mut doc, &mut archive)?;
    let is_new = doc.has_no_fig();
    let notice = (!missing.is_empty()).then(|| {
        format!(
            "{} edited layer(s) are not in this .fig; their edits are kept in the .ponte file",
            missing.len()
        )
    });
    let mut app = PonteApp::new(doc, archive, lib_idx, ws, system.live.clone(), system.send.clone(), notice.or(problem));
    if is_new {
        app.start_drawing();
    }
    Ok(app)
}

/// Start a design from an empty page. It is written to `file` when it is saved, or the user is asked
/// where to.
fn new_design(file: Option<&Path>, system: &DesignSystem) -> Result<PonteApp> {
    let mut doc = Document::blank(file, Box::new(SkiaTextMeasurer));
    let mut archive = FigArchive::none();
    let (lib_idx, ws, problem) = system.load(&mut doc, &mut archive)?;
    let (live, send) = (system.live.clone(), system.send.clone());
    let mut app = PonteApp::new(doc, archive, lib_idx, ws, live, send, problem);
    app.start_drawing();
    Ok(app)
}

fn main() -> ExitCode {
    let args = Args::parse();
    if let Some(Err(err)) = args.code_connect.as_deref().map(read_code_connect) {
        eprintln!("error [{}]: {err}", err.code());
        return ExitCode::FAILURE;
    }
    // Only a suggestion: the window shows it, and nothing is written before the user says so.
    let send = SendSettings { folder: args.repo.as_deref().and_then(|repo| std::path::absolute(repo).ok()), ..Default::default() };
    let system = DesignSystem {
        project: None,
        send,
        libs: args.libs,
        chroma: args.chroma,
        repo: args.repo,
        storybook: args.storybook,
        live: LiveSettings {
            start: args.live.is_some(),
            from: args.live.unwrap_or_else(|| "http://localhost:6006".into()),
            links: args.code_connect,
        },
    };
    let mut recent = Recent::load();
    let mut title = "Ponte".to_string();
    let mut design = None;
    let mut blocked = None;
    if let Some(file) = &args.file {
        match open_design(file, args.fig.as_deref(), &system) {
            Ok(app) => {
                recent.add(file);
                title = app.title();
                design = Some(app);
            }
            Err(err) => {
                // The window can ask which design to use.
                blocked = window::Blocked::from(file, None, &err).filter(|_| args.fig.is_none());
                if blocked.is_none() {
                    eprintln!("error [{}]: {}", err.code(), err);
                    if let Some(hint) = err.hint() {
                        eprintln!("hint: {hint}");
                    }
                    return ExitCode::FAILURE;
                }
            }
        }
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([960.0, 600.0])
        .with_title(title);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let res = eframe::run_native(
        "Ponte",
        options,
        Box::new(move |cc| {
            window::set_style(&cc.egui_ctx);
            Ok(Box::new(Window::new(design, system, recent, blocked)))
        }),
    );
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("failed to launch Ponte window: {err}");
            ExitCode::FAILURE
        }
    }
}
