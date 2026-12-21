mod app;
mod history;
mod redline;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use ponte_code::{
    load_chroma, load_code_connect, load_generic_repo, load_storybook, DesignSystemWorkspace,
};
use ponte_core::Result;
use ponte_fig::{FigDocument, LibraryIndex};

#[derive(Parser)]
#[command(
    name = "ponte-app",
    version,
    about = "Ponte native desktop canvas, zero-paywall Dev Mode, and zero-token editor"
)]
struct Args {
    /// Path to a .fig design file to open
    file: PathBuf,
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

fn load_inputs(args: &Args) -> Result<(FigDocument, ponte_fig::FigArchive, LibraryIndex, DesignSystemWorkspace)> {
    let (doc, archive) = FigDocument::open_with_archive(&args.file)?;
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
    Ok((doc, archive, lib_idx, ws))
}

fn main() -> ExitCode {
    let args = Args::parse();
    let (doc, archive, lib_idx, ws) = match load_inputs(&args) {
        Ok(loaded) => loaded,
        Err(err) => {
            eprintln!("error [{}]: {}", err.code(), err);
            if let Some(hint) = err.hint() {
                eprintln!("hint: {hint}");
            }
            return ExitCode::FAILURE;
        }
    };

    let title = format!(
        "Ponte — {}",
        doc.meta.file_name.as_deref().unwrap_or(&doc.path)
    );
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
        Box::new(move |cc| Ok(Box::new(app::PonteApp::new(cc, doc, archive, lib_idx, ws)))),
    );
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("failed to launch Ponte window: {err}");
            ExitCode::FAILURE
        }
    }
}
