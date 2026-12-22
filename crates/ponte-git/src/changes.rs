//! Writing files that can be taken back in one step.

use std::path::Path;

use ponte_core::{PonteError, Result};
use serde::Serialize;

use crate::files::{self, Content};
use crate::{Checkpoint, Checkpoints, Restored};

/// The first word of a checkpoint made after a write, and of the line that names the one before.
const WROTE: &str = "Wrote: ";
const BEFORE: &str = "Before: ";
/// How far back an undo looks for writes.
const MAX_UNDO: usize = 500;

/// New text for a file.
#[derive(Debug, Clone, Copy)]
pub struct NewText<'a> {
    /// Relative to the folder.
    pub path: &'a str,
    /// The text that it has now, as far as the caller knows.
    pub before: &'a str,
    pub after: &'a str,
}

/// A write that was taken back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Undone {
    pub message: String,
    pub restored: Restored,
}

impl Checkpoints {
    /// Writes files and keeps their old text, for [`Checkpoints::undo`]. Nothing is written if one
    /// of them is no longer as the caller read it.
    pub fn write(&self, texts: &[NewText<'_>], message: &str) -> Result<Checkpoint> {
        let paths: Vec<&str> = texts.iter().map(|t| t.path).collect();
        let mut old = Vec::new();
        for text in texts {
            old.push(self.as_read(text)?);
        }
        let (before, _) = self.create(&paths, &format!("Before writing: {message}"))?;
        let mut written = 0;
        let result = texts.iter().zip(&old).try_for_each(|(text, old)| {
            self.as_read(text)?;
            let new = Content { bytes: text.after.into(), executable: old.executable };
            files::write(&self.root.join(text.path), &new)?;
            written += 1;
            Ok(())
        });
        // Without its checkpoint a write could not be undone.
        let done = result.and_then(|()| self.create(&paths, &format!("{WROTE}{message}\n\n{BEFORE}{}", before.id)));
        match done {
            Ok((checkpoint, _)) => Ok(checkpoint),
            Err(why) => {
                for (text, old) in texts.iter().zip(&old).take(written) {
                    files::write(&self.root.join(text.path), old).map_err(|e| {
                        PonteError::Git(format!("{}: {why}, and the old text could not be put back: {e}. Restore {}", text.path, &before.id[..10]))
                    })?;
                }
                Err(why)
            }
        }
    }

    fn as_read(&self, text: &NewText<'_>) -> Result<Content> {
        if files::relative(&self.root, Path::new(text.path))? != text.path {
            return Err(PonteError::InvalidArgument(format!("{}: a folder in this path is a link", text.path)));
        }
        let content = files::read(&self.root.join(text.path))?;
        content.filter(|c| c.bytes == text.before.as_bytes()).ok_or_else(|| {
            PonteError::InvalidArgument(format!("{} has changed in the meantime. Nothing was written", text.path))
        })
    }

    /// Takes the latest write back that is still in the files. Fails if they were changed since, so
    /// that no other work is lost.
    pub fn undo(&self) -> Result<Undone> {
        for checkpoint in self.list(MAX_UNDO)? {
            let Some(rest) = checkpoint.message.strip_prefix(WROTE) else {
                continue;
            };
            let Some((message, before)) = rest.rsplit_once(BEFORE) else {
                continue;
            };
            let message = message.trim().to_string();
            if self.diff(&checkpoint.id)?.is_empty() {
                return Ok(Undone { message, restored: self.restore(before.trim())? });
            }
            // Already taken back.
            if self.diff(before.trim())?.is_empty() {
                continue;
            }
            let (files, _) = self.files(&checkpoint.id)?;
            return Err(PonteError::InvalidArgument(format!(
                "\"{message}\" cannot be undone, because its files were changed since: {}. Checkpoint {} has them as they were before",
                files.join(", "),
                before.trim().get(..10).unwrap_or(before)
            )));
        }
        Err(PonteError::InvalidArgument("there is nothing to undo".into()))
    }
}
