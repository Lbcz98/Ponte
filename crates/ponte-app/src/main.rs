mod app;
mod redline;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use ponte_code::{
    load_chroma, load_code_connect, load_generic_repo, load_storybook, DesignSystemWorkspace,
};
use ponte_core::Result;
use ponte_doc::{Document, Opened};
use ponte_fig::{FigDocument, LibraryIndex};
use ponte_render::SkiaTextMeasurer;

#[derive(Parser)]
#[command(
    name = "ponte-app",
    version,
    about = "Ponte native desktop canvas, zero-paywall Dev Mode, and zero-token editor"
)]
struct Args {
    /// Path to a .fig design file, or a .ponte document with edits to one
    file: PathBuf,
    /// .fig file to use with a .ponte document, if it moved or was exported again
    #[arg(long)]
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

fn load_inputs(args: &Args) -> Result<(Opened, LibraryIndex, DesignSystemWorkspace)> {
    let opened = Document::open(&args.file, args.fig.as_deref(), Box::new(SkiaTextMeasurer))?;
    let mut lib_idx = LibraryIndex::new();
    for p in &args.libs {
        let lib_doc = FigDocument::open(p)?;
        lib_idx.add_library(&lib_doc);
    }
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
    Ok((opened, lib_idx, ws))
}

fn main() -> ExitCode {
    let args = Args::parse();
    let (opened, lib_idx, ws) = match load_inputs(&args) {
        Ok(loaded) => loaded,
        Err(err) => {
            eprintln!("error [{}]: {}", err.code(), err);
            if let Some(hint) = err.hint() {
                eprintln!("hint: {hint}");
            }
            return ExitCode::FAILURE;
        }
    };

    let Opened {
        document: doc,
        archive,
        missing,
    } = opened;
    let name = doc.meta.file_name.as_deref().unwrap_or(&doc.path);
    let title = format!("Ponte — {name}");
    let notice = (!missing.is_empty()).then(|| {
        format!(
            "{} edited layer(s) are not in this .fig; their edits are kept in the .ponte file",
            missing.len()
        )
    });
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([960.0, 600.0])
            .with_title(title),
        ..Default::default()
    };

    let res = eframe::run_native(
        "Ponte",
        options,
        Box::new(move |cc| Ok(Box::new(app::PonteApp::new(
                cc, doc, archive, lib_idx, ws, notice,
            )))),
    );
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("failed to launch Ponte window: {err}");
            ExitCode::FAILURE
        }
    }
}
