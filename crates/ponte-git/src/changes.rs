//! Writing files that can be taken back in one step.

use std::collections::HashSet;
use std::path::Path;

use ponte_core::{PonteError, Result};
use serde::Serialize;

use crate::files::{self, Content};
use crate::{Checkpoint, Checkpoints, File, Restored, State, REF};

/// The first word of the checkpoint of a write, and of the line that names the one before.
const WROTE: &str = "Wrote: ";
const BEFORE: &str = "Before: ";
/// The first word of the notes that a write is taken back now, and that it was.
const UNDOING: &str = "Undoing: ";
const UNDID: &str = "Undid: ";
/// Only Ponte starts the message of a checkpoint with these.
pub(crate) const NOTES: [&str; 3] = [WROTE, UNDOING, UNDID];
/// How far back an undo looks for writes.
const MAX_UNDO: usize = if cfg!(test) { 20 } else { 500 };

/// New text for a file.
#[derive(Debug, Clone, Copy)]
pub struct NewText<'a> {
    /// Relative to the folder.
    pub path: &'a str,
    /// The text that it has now, as far as the caller knows.
    pub before: &'a str,
    pub after: &'a str,
}

/// What a caller of [`Checkpoints::write_with_note`] wrote down.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    /// Whether Ponte took the write back.
    pub is_undone: bool,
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
        self.write_with_note(texts, message, None)
    }

    /// The same, with a note for [`Checkpoints::notes`].
    pub fn write_with_note(&self, texts: &[NewText<'_>], message: &str, note: Option<&str>) -> Result<Checkpoint> {
        let _lock = self.lock()?;
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for text in texts {
            let content = self.as_read(text)?;
            new.push((text.path.to_string(), Some(Content { bytes: text.after.into(), executable: content.executable })));
            old.push((text.path.to_string(), Some(content)));
        }
        let (before, _) = self.save(&old, &format!("Before writing: {message}"), false, None)?;
        // Known before the first file is written, so that a write that is stopped halfway can be
        // undone, too.
        let (checkpoint, _) = self.save(&new, &format!("{WROTE}{message}\n\n{BEFORE}{}", before.id), true, note)?;
        let mut written = 0;
        let result = texts.iter().zip(old.iter().zip(&new)).try_for_each(|(text, ((_, old), (_, new)))| {
            self.as_read(text)?;
            files::replace(&self.root.join(text.path), old.as_ref(), new.as_ref())
                .map_err(|e| PonteError::Git(format!("{}: {e}", text.path)))?;
            written += 1;
            Ok(())
        });
        let Err(why) = result else {
            return Ok(checkpoint);
        };
        let left = self.put_back(&old[..written], &new);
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

    /// The notes of all writes that have one, the oldest first.
    pub fn notes(&self) -> Result<Vec<Note>> {
        let all = self.list(i32::MAX as usize)?;
        let undone: HashSet<&str> = all.iter().filter_map(|c| c.message.strip_prefix(UNDID)).map(str::trim).collect();
        let writes: Vec<&str> = all.iter().rev().filter(|c| Write::of(c).is_some()).map(|c| c.id.as_str()).collect();
        if writes.is_empty() {
            return Ok(Vec::new());
        }
        let wanted: String = writes.iter().map(|id| format!("{id}:note\n")).collect();
        // All at once, because there can be many.
        let out = self.git.run(&["cat-file", "--batch"], wanted.as_bytes())?;
        let (mut rest, mut notes) = (out.as_slice(), Vec::new());
        let broken = || PonteError::Internal("the notes of the checkpoints cannot be read".into());
        for id in writes {
            let end = rest.iter().position(|b| *b == b'\n').ok_or_else(broken)?;
            let head = String::from_utf8_lossy(&rest[..end]).into_owned();
            rest = &rest[end + 1..];
            // Writes of earlier versions have none.
            if head.ends_with(" missing") {
                continue;
            }
            let length = head.rsplit(' ').next().and_then(|n| n.parse::<usize>().ok()).filter(|n| *n < rest.len());
            let length = length.ok_or_else(broken)?;
            notes.push(Note { text: String::from_utf8_lossy(&rest[..length]).into_owned(), is_undone: undone.contains(id) });
            rest = &rest[length + 1..];
        }
        Ok(notes)
    }

    /// Gives files their old text again. Returns those where that did not work.
    fn put_back<'a>(&self, old: &'a [File], new: &State) -> Vec<&'a str> {
        let mut left = Vec::new();
        for ((path, old), (_, new)) in old.iter().zip(new) {
            // Someone else's work in the meantime stays.
            if files::replace(&self.root.join(path), new.as_ref(), old.as_ref()).is_err() {
                left.push(path.as_str());
            }
        }
        left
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
        let nothing = || PonteError::InvalidArgument("there is nothing to undo".into());
        if self.head()?.is_none() {
            return Err(nothing());
        }
        let _lock = self.lock()?;
        let latest = self.list(MAX_UNDO)?;
        for checkpoint in &latest {
            if let Some(write) = Write::of(checkpoint)
                && let Some(done) = self.take_back(&checkpoint.id, &write, &latest)?
            {
                return Ok(done);
            }
        }
        Err(nothing())
    }

    /// Takes one write back, whatever was written after it. `None` if none of it is in the files, or if
    /// it was taken back before.
    pub fn undo_write(&self, id: &str) -> Result<Option<Undone>> {
        let checkpoint = self.describe(&self.resolve(id)?)?;
        let write = Write::of(&checkpoint)
            .ok_or_else(|| PonteError::InvalidArgument(format!("checkpoint {id} is not a write")))?;
        let _lock = self.lock()?;
        // The notes about it are newer than the write itself.
        let since = self.log(&format!("{}..{REF}", checkpoint.id), i32::MAX as usize)?;
        self.take_back(&checkpoint.id, &write, &since)
    }

    /// `latest` are the checkpoints with the notes about it.
    fn take_back(&self, id: &str, write: &Write<'_>, latest: &[Checkpoint]) -> Result<Option<Undone>> {
        let has = |note: &str| latest.iter().any(|c| c.message.strip_prefix(note).is_some_and(|of| of.trim() == id));
        if has(UNDID) {
            return Ok(None);
        }
        let (before, after) = (self.state(write.before)?, self.state(id)?);
        let now = self.read_files(&after.iter().map(|(path, _)| path.clone()).collect())?;
        // Some files are still as before if the write was stopped halfway.
        let is = |state: &State, (path, content): &File| {
            state.iter().any(|(p, c)| p == path && c.as_ref().map(|c| &c.bytes) == content.as_ref().map(|c| &c.bytes))
        };
        if now.iter().all(|file| is(&before, file)) {
            // If an undo was stopped, all files were back already, and only the note is missing.
            return has(UNDOING).then(|| self.done(id, write, before, now)).transpose();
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
        self.done(id, write, before, now).map(Some)
    }

    fn done(&self, id: &str, write: &Write<'_>, mut before: State, now: State) -> Result<Undone> {
        // Only the text was written, so the right to execute stays as it is now.
        for (path, content) in &mut before {
            let now = now.iter().find(|(p, _)| p == path).and_then(|(_, now)| now.as_ref());
            if let (Some(content), Some(now)) = (content, now) {
                content.executable = now.executable;
            }
        }
        let restored = self.restore_from(write.before, before, now)?;
        self.note(UNDID, id)?;
        Ok(Undone { message: write.message.into(), restored })
    }

    /// The contents of files alone do not tell what was undone: they are the same again after `a`, `b`
    /// and `a`.
    fn note(&self, what: &str, id: &str) -> Result<()> {
        self.save(&self.state(id)?, &format!("{what}{id}"), true, None).map(|_| ())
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

    /// A folder with a file `a.css`.
    fn folder(tag: &str) -> (std::path::PathBuf, Checkpoints) {
        let dir = std::env::temp_dir().join(format!("ponte-git-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("project")).unwrap();
        fs::write(dir.join("project/a.css"), "old").unwrap();
        let checkpoints = Checkpoints::open(&dir.join("project"), &dir.join("store")).unwrap();
        (dir, checkpoints)
    }

    /// Another process may be halfway with a write.
    #[test]
    fn only_one_at_a_time_writes_files() {
        let (dir, checkpoints) = folder("lock");
        let new = [NewText { path: "a.css", before: "old", after: "new" }];
        let id = checkpoints.write(&new, "first").unwrap().id;
        let open = || Checkpoints::open(&dir.join("project"), &dir.join("store")).unwrap();
        let again = [NewText { path: "a.css", before: "new", after: "newer" }];
        let all: [(&str, &(dyn Fn() -> bool + Sync)); 4] = [
            ("write", &|| open().write(&again, "second").is_ok()),
            ("undo", &|| open().undo().is_ok()),
            ("undo_write", &|| open().undo_write(&id).is_ok()),
            ("restore", &|| open().restore(&id).is_ok()),
        ];
        for (name, run) in all {
            let lock = checkpoints.lock().unwrap();
            std::thread::scope(|threads| {
                let running = threads.spawn(run);
                std::thread::sleep(std::time::Duration::from_millis(300));
                let is_waiting = !running.is_finished();
                drop(lock);
                assert!(running.join().unwrap(), "{name} failed");
                assert!(is_waiting, "{name} did not wait");
            });
        }

        // It may be paused, and not finish for hours.
        let notes = checkpoints.list(99).unwrap();
        let _lock = checkpoints.lock().unwrap();
        let all: [(&str, &(dyn Fn() -> Option<PonteError> + Sync)); 4] = [
            ("write", &|| open().write(&again, "third").err()),
            ("undo", &|| open().undo().err()),
            ("undo_write", &|| open().undo_write(&id).err()),
            ("restore", &|| open().restore(&id).err()),
        ];
        std::thread::scope(|threads| {
            for (name, running) in all.map(|(name, run)| (name, threads.spawn(run))) {
                let why = running.join().unwrap().unwrap_or_else(|| panic!("{name} worked")).to_string();
                assert!(why.contains("Another Ponte is writing files"), "{name}: {why}");
            }
        });
        assert_eq!(fs::read_to_string(dir.join("project/a.css")).unwrap(), "new");
        assert_eq!(checkpoints.list(99).unwrap(), notes);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The note that it was undone may be older than what an undo looks through.
    #[test]
    fn a_write_that_was_undone_long_ago_is_not_undone_again() {
        let (dir, checkpoints) = folder("long-ago");
        let write = || checkpoints.write(&[NewText { path: "a.css", before: "old", after: "new" }], "a").unwrap().id;
        let first = write();
        assert!(checkpoints.undo_write(&first).unwrap().is_some());
        for i in 0..MAX_UNDO {
            checkpoints.create(&["a.css"], &format!("checkpoint {i}")).unwrap();
            fs::write(dir.join("project/a.css"), format!("{i}")).unwrap();
        }
        fs::write(dir.join("project/a.css"), "old").unwrap();
        write();
        assert_eq!(checkpoints.undo_write(&first).unwrap(), None);
        assert_eq!(fs::read_to_string(dir.join("project/a.css")).unwrap(), "new");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_someone_else_wrote_in_the_meantime_stays() {
        let (dir, checkpoints) = folder("meantime");
        let read = || fs::read_to_string(dir.join("project/a.css")).unwrap();
        let state = |text: &str| vec![("a.css".to_string(), Some(Content { bytes: text.into(), executable: false }))];
        let id = checkpoints.create(&["a.css"], "mine").unwrap().0.id;
        fs::write(dir.join("project/a.css"), "someone").unwrap();
        // After a write that failed, and after the files of an undo were read.
        assert_eq!(checkpoints.put_back(&state("old"), &state("new")), ["a.css"]);
        assert_eq!(read(), "someone");
        assert!(checkpoints.restore_from(&id, state("old"), state("new")).is_err());
        assert!(checkpoints.restore_from(&id, state("old"), state("old")).is_err());
        assert_eq!(read(), "someone");
        assert!(checkpoints.put_back(&state("old"), &state("someone")).is_empty());
        assert_eq!(read(), "old");
        fs::remove_dir_all(&dir).unwrap();
    }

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
