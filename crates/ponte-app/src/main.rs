mod app;
mod recent;
mod redline;
mod window;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use ponte_code::{
    load_chroma, load_code_connect, load_generic_repo, load_storybook, DesignSystemWorkspace,
};
use ponte_core::Result;
use ponte_doc::{Document, Opened};
use ponte_fig::{FigDocument, LibraryIndex};
use ponte_render::SkiaTextMeasurer;

use app::PonteApp;
use recent::Recent;
use window::Window;

#[derive(Parser)]
#[command(
    name = "ponte-app",
    version,
    about = "Ponte native desktop canvas, zero-paywall Dev Mode, and zero-token editor"
)]
struct Args {
    /// Path to a .fig design file, or a .ponte document with edits to one. Without it, the window
    /// asks for a design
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
}

/// What the options say besides the design. It stays the same when another design is opened.
struct DesignSystem {
    libs: Vec<PathBuf>,
    chroma: Option<PathBuf>,
    repo: Option<PathBuf>,
    storybook: Option<PathBuf>,
    code_connect: Option<PathBuf>,
}

impl DesignSystem {
    fn load(&self) -> Result<(LibraryIndex, DesignSystemWorkspace)> {
        let mut lib_idx = LibraryIndex::new();
        for p in &self.libs {
            lib_idx.add_library(&FigDocument::open(p)?);
        }
        let mut ws = DesignSystemWorkspace::new();
        if let Some(ref c) = self.chroma {
            load_chroma(c, &mut ws)?;
        }
        if let Some(ref r) = self.repo {
            load_generic_repo(r, &mut ws)?;
        }
        if let Some(ref s) = self.storybook {
            load_storybook(s, &mut ws)?;
        }
        if let Some(ref cc) = self.code_connect {
            load_code_connect(cc, &mut ws)?;
        }
        Ok((lib_idx, ws))
    }
}

/// Open a design. Returns the window's title with it.
fn open_design(file: &Path, fig: Option<&Path>, system: &DesignSystem) -> Result<(PonteApp, String)> {
    let Opened {
        document: doc,
        archive,
        missing,
        ..
    } = Document::open(file, fig, Box::new(SkiaTextMeasurer))?;
    let (lib_idx, ws) = system.load()?;
    let title = format!("Ponte — {}", doc.meta.file_name.as_deref().unwrap_or(&doc.path));
    let notice = (!missing.is_empty()).then(|| {
        format!(
            "{} edited layer(s) are not in this .fig; their edits are kept in the .ponte file",
            missing.len()
        )
    });
    Ok((PonteApp::new(doc, archive, lib_idx, ws, notice), title))
}

fn main() -> ExitCode {
    let args = Args::parse();
    let system = DesignSystem {
        libs: args.libs,
        chroma: args.chroma,
        repo: args.repo,
        storybook: args.storybook,
        code_connect: args.code_connect,
    };
    let mut recent = Recent::load();
    let mut title = "Ponte".to_string();
    let mut design = None;
    let mut blocked = None;
    if let Some(file) = &args.file {
        match open_design(file, args.fig.as_deref(), &system) {
            Ok((app, name)) => {
                recent.add(file);
                (design, title) = (Some(app), name);
            }
            Err(err) => {
                // The window can ask which design to use.
                blocked = window::Blocked::from(file, &err).filter(|_| args.fig.is_none());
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
