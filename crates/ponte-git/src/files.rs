//! Reading and writing the files of a checkpoint without leaving its folder.

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use ponte_core::{lock_folder, PonteError, Result};

/// Larger files are most likely exports or media, not something to keep copies of.
pub const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(PartialEq, Eq)]
pub(crate) struct Content {
    pub bytes: Vec<u8>,
    pub executable: bool,
}

/// The path of a file relative to `root`, with `/` between folders. `root` must be canonical.
///
/// Fails for anything outside `root`, also when a link leads there, and for git's own files.
pub(crate) fn relative(root: &Path, path: &Path) -> Result<String> {
    let refuse = |why: &str| Err(PonteError::InvalidArgument(format!("{}: {why}", path.display())));
    if path.components().any(|c| c == Component::ParentDir) {
        return refuse("'..' is not allowed in a checkpoint path");
    }
    let full = root.join(path);
    // The file, and the folders around it, may not exist yet.
    let mut existing = full.parent().unwrap_or(root);
    while !existing.exists() {
        match existing.parent() {
            Some(p) => existing = p,
            None => return refuse("no such folder"),
        }
    }
    let rest = full.strip_prefix(existing).unwrap_or(&full);
    let real = existing.canonicalize()?.join(rest);
    let Ok(inside) = real.strip_prefix(root) else {
        return refuse("not inside the checkpoint folder");
    };
    let mut parts = Vec::new();
    for c in inside.components() {
        let Component::Normal(name) = c else {
            return refuse("not a file path");
        };
        let Some(name) = name.to_str().filter(|n| !n.contains(['\0', '\\'])) else {
            return refuse("this file name is not supported");
        };
        if name.eq_ignore_ascii_case(".git") {
            return refuse("git's own files are never part of a checkpoint");
        }
        parts.push(name);
    }
    if parts.is_empty() {
        return refuse("not a file");
    }
    Ok(parts.join("/"))
}

/// `None` when there is no such file.
pub(crate) fn read(path: &Path) -> Result<Option<Content>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() {
        return Err(PonteError::InvalidArgument(format!(
            "{}: only regular files can be part of a checkpoint",
            path.display()
        )));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(PonteError::LimitExceeded(format!(
            "{} is larger than {} MB",
            path.display(),
            MAX_FILE_BYTES / 1024 / 1024
        )));
    }
    Ok(Some(Content {
        bytes: fs::read(path)?,
        executable: is_executable(&meta),
    }))
}

/// Replaces a file in one step, or removes it for `None`, but only if it is still `expected`. A program
/// that locks the folder while it saves, as Ponte does, cannot save between the comparison and the
/// replacement. For any other, that moment is as short as possible.
pub(crate) fn replace(path: &Path, expected: Option<&Content>, content: Option<&Content>) -> Result<()> {
    let is_as_expected = || match read(path)?.as_ref() == expected {
        true => Ok(()),
        false => Err(PonteError::InvalidArgument("it has changed in the meantime".into())),
    };
    if content == expected {
        return is_as_expected();
    }
    let Some(content) = content else {
        let _lock = lock_folder(path)?;
        is_as_expected()?;
        return Ok(fs::remove_file(path)?);
    };
    fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    let temporary = temporary(path);
    let result = (|| {
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
        file.write_all(&content.bytes)?;
        file.sync_all()?;
        let _lock = lock_folder(path)?;
        is_as_expected()?;
        set_mode(&temporary, path, content.executable)?;
        Ok(fs::rename(&temporary, path)?)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn temporary(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}.ponte-{}.tmp", std::process::id()))
}

#[cfg(unix)]
fn is_executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &fs::Metadata) -> bool {
    false
}

/// Gives `file` the permissions of `like`, except for the right to execute it.
#[cfg(unix)]
fn set_mode(file: &Path, like: &Path, executable: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(like).map_or(0o644, |m| m.permissions().mode() & 0o777);
    let mode = if executable { mode | ((mode & 0o444) >> 2) } else { mode & !0o111 };
    fs::set_permissions(file, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: &Path, _: bool) -> std::io::Result<()> {
    Ok(())
}
