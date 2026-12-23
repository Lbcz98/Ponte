//! Writing files that can be taken back in one step.

use std::collections::HashSet;
use std::path::Path;

use ponte_core::{PonteError, Result};
use serde::Serialize;

use crate::files::{self, Content};
use crate::{Checkpoint, Checkpoints, Restored, State};

/// The first word of the checkpoint of a write, and of the line that names the one before.
const WROTE: &str = "Wrote: ";
const BEFORE: &str = "Before: ";
/// The first word of the notes that a write is taken back now, and that it was.
const UNDOING: &str = "Undoing: ";
const UNDID: &str = "Undid: ";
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
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for text in texts {
            let content = self.as_read(text)?;
            new.push((text.path.to_string(), Some(Content { bytes: text.after.into(), executable: content.executable })));
            old.push((text.path.to_string(), Some(content)));
        }
        let (before, _) = self.save(&old, &format!("Before writing: {message}"), false)?;
        // Known before the first file is written, so that a write that is stopped halfway can be
        // undone, too.
        let (checkpoint, _) = self.save(&new, &format!("{WROTE}{message}\n\n{BEFORE}{}", before.id), true)?;
        let mut written = 0;
        let result = texts.iter().zip(&new).try_for_each(|(text, (_, new))| {
            self.as_read(text)?;
            new.iter().try_for_each(|new| files::write(&self.root.join(text.path), new))?;
            written += 1;
            Ok(())
        });
        let Err(why) = result else {
            return Ok(checkpoint);
        };
        let mut left = Vec::new();
        for ((path, old), (_, new)) in old.iter().zip(&new).take(written) {
            let full = self.root.join(path);
            // Someone else's work in the meantime stays.
            let is_ours = files::read(&full).is_ok_and(|now| now == *new);
            if !is_ours || old.iter().any(|old| files::write(&full, old).is_err()) {
                left.push(path.as_str());
            }
        }
        if left.is_empty() {
            self.note(UNDID, &checkpoint.id)?;
            return Err(why);
        }
        Err(PonteError::Git(format!(
            "{why}, and the old text could not be put back in {}. Checkpoint {} has it",
            left.join(", "),
            &before.id[..10]
        )))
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
        let (mut undone, mut started) = (HashSet::new(), HashSet::new());
        for checkpoint in self.list(MAX_UNDO)? {
            if let Some(id) = checkpoint.message.strip_prefix(UNDID) {
                undone.insert(id.trim().to_string());
            } else if let Some(id) = checkpoint.message.strip_prefix(UNDOING) {
                started.insert(id.trim().to_string());
            } else if let Some(write) = Write::of(&checkpoint).filter(|_| !undone.contains(&checkpoint.id))
                && let Some(done) = self.take_back(&checkpoint.id, &write, started.contains(&checkpoint.id))?
            {
                return Ok(done);
            }
        }
        Err(PonteError::InvalidArgument("there is nothing to undo".into()))
    }

    /// Takes one write back, whatever was written after it. `None` if none of it is in the files.
    pub fn undo_write(&self, id: &str) -> Result<Option<Undone>> {
        let checkpoint = self.describe(&self.resolve(id)?)?;
        let write = Write::of(&checkpoint)
            .ok_or_else(|| PonteError::InvalidArgument(format!("checkpoint {id} is not a write")))?;
        self.take_back(&checkpoint.id, &write, false)
    }

    /// `is_started` if an undo of it was stopped before it was done.
    fn take_back(&self, id: &str, write: &Write<'_>, is_started: bool) -> Result<Option<Undone>> {
        let (before, after) = (self.state(write.before)?, self.state(id)?);
        let now = self.read_files(&after.iter().map(|(path, _)| path.clone()).collect())?;
        // Some files are still as before if the write was stopped halfway.
        let is = |state: &State, (path, content): &(String, Option<Content>)| {
            state.iter().any(|(p, c)| p == path && c.as_ref().map(|c| &c.bytes) == content.as_ref().map(|c| &c.bytes))
        };
        if now.iter().all(|file| is(&before, file)) {
            // All files were back already, and only the note is missing.
            return is_started.then(|| self.done(id, write, now)).transpose();
        }
        let changed: Vec<&str> =
            now.iter().filter(|file| !is(&before, file) && !is(&after, file)).map(|(path, _)| path.as_str()).collect();
        if !changed.is_empty() {
            return Err(PonteError::InvalidArgument(format!(
                "\"{}\" cannot be undone, because its files were changed since: {}. Checkpoint {} has them as they were before",
                write.message,
                changed.join(", "),
                write.before.get(..10).unwrap_or(write.before)
            )));
        }
        self.note(UNDOING, id)?;
        self.done(id, write, now).map(Some)
    }

    fn done(&self, id: &str, write: &Write<'_>, now: State) -> Result<Undone> {
        let restored = self.restore_from(write.before, now)?;
        self.note(UNDID, id)?;
        Ok(Undone { message: write.message.into(), restored })
    }

    /// The contents of files alone do not tell what was undone: they are the same again after `a`, `b`
    /// and `a`.
    fn note(&self, what: &str, id: &str) -> Result<()> {
        self.save(&self.state(id)?, &format!("{what}{id}"), true).map(|_| ())
    }
}

/// What the message of a checkpoint says about a write.
struct Write<'a> {
    message: &'a str,
    /// The checkpoint with the old text.
    before: &'a str,
}

impl<'a> Write<'a> {
    fn of(checkpoint: &'a Checkpoint) -> Option<Self> {
        let (message, before) = checkpoint.message.strip_prefix(WROTE)?.rsplit_once(BEFORE)?;
        Some(Self { message: message.trim(), before: before.trim() })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// The state that is left when Ponte is killed in an undo: before the last file, or after it.
    #[test]
    fn an_undo_that_was_stopped_is_finished_and_takes_nothing_else_back() {
        for (i, left) in [["new", "old"], ["old", "old"]].into_iter().enumerate() {
            let dir = std::env::temp_dir().join(format!("ponte-git-undo-stopped-{i}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("project")).unwrap();
            let write = |path: &str, text: &str| fs::write(dir.join("project").join(path), text).unwrap();
            let read = || ["a.css", "b.css", "c.css"].map(|path| fs::read_to_string(dir.join("project").join(path)).unwrap());
            ["a.css", "b.css", "c.css"].iter().for_each(|path| write(path, "old"));
            let checkpoints = Checkpoints::open(&dir.join("project"), &dir.join("store")).unwrap();
            let new = |path| NewText { path, before: "old", after: "new" };
            let earlier = checkpoints.write(&[new("c.css")], "earlier").unwrap().id;
            let id = checkpoints.write(&[new("a.css"), new("b.css")], "both").unwrap().id;
            checkpoints.note(UNDOING, &id).unwrap();
            ["a.css", "b.css"].iter().zip(left).for_each(|(path, text)| write(path, text));

            assert_eq!(checkpoints.undo().unwrap().message, "both");
            assert_eq!(read(), ["old", "old", "new"]);
            assert_eq!(checkpoints.undo().unwrap().message, "earlier");
            assert_eq!(read(), ["old", "old", "old"]);
            assert!(checkpoints.undo().is_err());
            // Both notes are there. The newest is first.
            let notes: Vec<String> = checkpoints.list(9).unwrap().into_iter().map(|c| c.message).collect();
            let at = |what: &str| notes.iter().position(|note| *note == format!("{what}{earlier}")).unwrap();
            assert!(at(UNDID) < at(UNDOING), "{notes:?}");
            fs::remove_dir_all(&dir).unwrap();
        }
    }
}
