use std::path::PathBuf;

use crate::error::{PonteError, Result};

/// Where Ponte keeps its own files: `PONTE_DATA_DIR`, or the user's folder for app data.
pub fn data_dir() -> Result<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let home = |name| {
        var(name).ok_or_else(|| {
            PonteError::InvalidArgument(
                "no home folder is set: name a folder in PONTE_DATA_DIR".into(),
            )
        })
    };
    Ok(if let Some(dir) = var("PONTE_DATA_DIR") {
        dir
    } else if cfg!(target_os = "macos") {
        home("HOME")?.join("Library/Application Support/Ponte")
    } else if cfg!(windows) {
        home("LOCALAPPDATA")?.join("Ponte")
    } else if let Some(dir) = var("XDG_DATA_HOME").filter(|d| d.is_absolute()) {
        dir.join("ponte")
    } else {
        home("HOME")?.join(".local/share/ponte")
    })
}
