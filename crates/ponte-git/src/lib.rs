//! Checkpoints of files that Ponte or an agent is about to change.
//!
//! They live in a bare git repository of their own, outside the user's project. Only low-level
//! git commands on that repository are used, and none of them knows the project folder, so the
//! user's repository, index, branches, hooks and settings are neither read nor changed.

mod changes;
mod files;
mod git;

use std::collections::BTreeSet;
use std::fs::{self, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use ponte_core::{PonteError, Result};
use serde::Serialize;

use files::Content;
use git::{first_line, Git};

pub use changes::{NewText, Undone};
pub use files::MAX_FILE_BYTES;

const REF: &str = "refs/heads/checkpoints";
/// How often to try again when another process gets there first.
const MAX_ATTEMPTS: u64 = 20;
/// Names the project folder inside the store.
const ROOT_FILE: &str = "ponte-root";
/// Locked inside the store while files are written.
const LOCK_FILE: &str = "ponte-lock";
/// How long to wait for another process that writes files. It normally takes less than a second.
const MAX_WAIT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });

/// A saved state of some files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Checkpoint {
    pub id: String,
    /// Seconds since 1970.
    pub time: i64,
    pub message: String,
}

/// What a restore did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Restored {
    /// The state from just before, to undo the restore with.
    pub before: Checkpoint,
    pub written: Vec<String>,
    pub removed: Vec<String>,
}

/// A file with its content. `None` for one that does not exist.
type File = (String, Option<Content>);
type State = Vec<File>;

/// The checkpoints of one project folder.
pub struct Checkpoints {
    root: PathBuf,
    git: Git,
}

impl Checkpoints {
    /// Opens the checkpoints of the folder `root`, kept in a subfolder of `store`. Nothing is
    /// created before the first checkpoint.
    pub fn open(root: &Path, store: &Path) -> Result<Self> {
        let root = root.canonicalize()?;
        let name = root.to_str().ok_or_else(|| {
            PonteError::InvalidArgument(format!("{}: this folder name is not supported", root.display()))
        })?;
        let dir = std::path::absolute(store)?.join(format!("{:016x}.git", fnv1a(name.as_bytes())));
        match fs::read_to_string(dir.join(ROOT_FILE)) {
            Ok(owner) if owner != name => {
                return Err(PonteError::Git(format!(
                    "{} belongs to another folder: {owner}",
                    dir.display()
                )));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Ok(Self {
            root,
            git: Git::new(dir),
        })
    }

    /// Where checkpoints go by default: `PONTE_DATA_DIR`, or the user's folder for app data.
    pub fn default_store() -> Result<PathBuf> {
        Ok(ponte_core::data_dir()?.join("checkpoints"))
    }

    /// Saves the current state of exactly these files. One that does not exist is remembered as
    /// missing, so that a restore removes it again. The latest checkpoint is returned as it is,
    /// with `false`, when nothing has changed since.
    pub fn create<P: AsRef<Path>>(&self, paths: &[P], message: &str) -> Result<(Checkpoint, bool)> {
        let paths: BTreeSet<String> = paths
            .iter()
            .map(|p| files::relative(&self.root, p.as_ref()))
            .collect::<Result<_>>()?;
        if paths.is_empty() {
            return Err(PonteError::InvalidArgument("a checkpoint needs at least one file".into()));
        }
        if let Some(word) = changes::NOTES.iter().find(|word| message.trim().starts_with(*word)) {
            return Err(PonteError::InvalidArgument(format!(
                "the message of a checkpoint cannot start with \"{word}\", which Ponte needs for undo: choose another"
            )));
        }
        self.save(&self.read_files(&paths)?, message, false)
    }

    /// Saves files with this content. `always` adds a checkpoint even if it is like the latest one.
    fn save(&self, state: &State, message: &str, always: bool) -> Result<(Checkpoint, bool)> {
        self.ensure_store()?;
        let tree = self.write_tree(state)?;
        // Another process may add a checkpoint at the same moment: then this one goes on top.
        let mut attempt = 0;
        loop {
            let head = self.head()?;
            if let Some(head) = &head
                && !always
                && self.git.line(&["rev-parse", &format!("{head}^{{tree}}")], b"")? == tree
            {
                return Ok((self.describe(head)?, false));
            }
            let mut args = vec!["commit-tree", &tree];
            if let Some(head) = &head {
                args.extend(["-p", head]);
            }
            let id = self.git.line(&args, message.trim().as_bytes())?;
            // Fails if another process has added a checkpoint in the meantime.
            let none = "0".repeat(id.len());
            match self.git.run(&["update-ref", REF, &id, head.as_deref().unwrap_or(&none)], b"") {
                Ok(_) => return Ok((self.describe(&id)?, true)),
                Err(e) if attempt == MAX_ATTEMPTS => return Err(e),
                Err(_) => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(10 * attempt));
                }
            }
        }
    }

    /// The latest checkpoints, newest first.
    pub fn list(&self, limit: usize) -> Result<Vec<Checkpoint>> {
        match self.head()? {
            Some(head) => self.log(&head, limit),
            None => Ok(Vec::new()),
        }
    }

    /// The files of a checkpoint: those it saved, and those that were missing.
    pub fn files(&self, id: &str) -> Result<(Vec<String>, Vec<String>)> {
        let id = self.resolve(id)?;
        let saved = self.entries(&id)?.into_iter().map(|e| e.path).collect();
        Ok((saved, self.missing(&id)?))
    }

    /// What has changed in the files of a checkpoint since, as a unified text diff. Empty when
    /// they are the same.
    pub fn diff(&self, id: &str) -> Result<String> {
        let id = self.resolve(id)?;
        let paths = self.paths(&id)?;
        let now = self.write_tree(&self.read_files(&paths)?)?;
        let options = ["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--no-renames"];
        let trees = [format!("{id}:files"), format!("{now}:files")];
        let args: Vec<&str> = options.into_iter().chain(trees.iter().map(String::as_str)).collect();
        Ok(String::from_utf8_lossy(&self.git.run(&args, b"")?).into_owned())
    }

    /// Brings the files of a checkpoint back to how they were. Their current state is saved
    /// first. Other files are left alone.
    pub fn restore(&self, id: &str) -> Result<Restored> {
        let id = self.resolve(id)?;
        let _lock = self.lock()?;
        let now = self.read_files(&self.paths(&id)?)?;
        self.restore_from(&id, self.state(&id)?, now)
    }

    /// Waits until no other process writes the files of this folder, but not forever: that one may be
    /// paused. The lock is gone with the result, or with the process.
    fn lock(&self) -> Result<fs::File> {
        self.ensure_store()?;
        let file = fs::OpenOptions::new().create(true).append(true).open(self.git.dir().join(LOCK_FILE))?;
        let since = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::Error(why)) => return Err(why.into()),
                Err(TryLockError::WouldBlock) if since.elapsed() >= MAX_WAIT => {
                    return Err(PonteError::Git(format!(
                        "Another Ponte is writing files in {} and does not finish. Nothing was changed. Close it if it is \
                         paused or stuck, and try again",
                        self.root.display()
                    )));
                }
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    /// The files of a checkpoint as they were.
    fn state(&self, id: &str) -> Result<State> {
        let id = self.resolve(id)?;
        let mut state: State = self.missing(&id)?.into_iter().map(|path| (path, None)).collect();
        for e in self.entries(&id)? {
            let content = Content { bytes: self.git.run(&["cat-file", "blob", &e.blob], b"")?, executable: e.executable };
            state.push((e.path, Some(content)));
        }
        Ok(state)
    }

    /// Writes the files `saved` of the checkpoint `id`. `now` is how the caller has read them. One that
    /// is different by now is not replaced.
    fn restore_from(&self, id: &str, saved: State, now: State) -> Result<Restored> {
        let (before, _) = self.save(&now, &format!("Before restoring {}", id.get(..10).unwrap_or(id)), false)?;
        let is_as_read = |path: &str| -> Result<()> {
            let read = now.iter().find(|(p, _)| p == path).and_then(|(_, content)| content.as_ref());
            if files::read(&self.root.join(path))?.as_ref() == read {
                return Ok(());
            }
            Err(PonteError::InvalidArgument("it has changed in the meantime".into()))
        };

        let mut done = Restored {
            before,
            written: Vec::new(),
            removed: Vec::new(),
        };
        let undo = done.before.id[..10].to_string();
        let explain = |path: &str, e: PonteError| {
            PonteError::Git(format!(
                "the restore stopped at {path}: {e}. Restore {undo} to go back to the state before it"
            ))
        };
        for (path, content) in saved {
            is_as_read(&path).map_err(|e| explain(&path, e))?;
            let full = self.root.join(&path);
            let Some(content) = content else {
                match fs::remove_file(&full) {
                    Ok(()) => done.removed.push(path),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(explain(&path, e.into())),
                }
                continue;
            };
            if files::read(&full)?.as_ref() != Some(&content) {
                files::write(&full, &content).map_err(|e| explain(&path, e))?;
                done.written.push(path);
            }
        }
        Ok(done)
    }

    fn read_files(&self, paths: &BTreeSet<String>) -> Result<State> {
        paths
            .iter()
            .map(|p| {
                // A folder on the way may have become a link since the checkpoint.
                if files::relative(&self.root, Path::new(p))? != *p {
                    return Err(PonteError::InvalidArgument(format!("{p}: a folder in this path is a link")));
                }
                Ok((p.clone(), files::read(&self.root.join(p))?))
            })
            .collect()
    }

    fn ensure_store(&self) -> Result<()> {
        let dir = self.git.dir();
        if dir.join(ROOT_FILE).exists() {
            return Ok(());
        }
        // The copies must be as private as the files.
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(dir)?;
        self.git.run(&["init", "--quiet", "--bare", "--template="], b"")?;
        fs::write(dir.join(ROOT_FILE), self.root.to_string_lossy().as_bytes())?;
        Ok(())
    }

    /// Stores files as a tree with a folder `files` and a list `missing`.
    fn write_tree(&self, current: &State) -> Result<String> {
        let mut index = Vec::new();
        let mut missing = Vec::new();
        for (path, content) in current {
            let Some(content) = content else {
                missing.push(path);
                continue;
            };
            let blob = self.blob(&content.bytes)?;
            let mode = if content.executable { "100755" } else { "100644" };
            index.extend_from_slice(format!("{mode} {blob}\t{path}\0").as_bytes());
        }
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let file = self.git.dir().join(format!("index-{}-{n}", std::process::id()));
        let result = self
            .git
            .run_with_index(&file, &["update-index", "-z", "--add", "--index-info"], &index)
            .and_then(|_| self.git.run_with_index(&file, &["write-tree"], b""));
        let _ = fs::remove_file(&file);
        let files = first_line(&result?);
        let missing = self.blob(&serde_json::to_vec(&missing)?)?;
        let tree = format!("040000 tree {files}\tfiles\n100644 blob {missing}\tmissing\n");
        self.git.line(&["mktree"], tree.as_bytes())
    }

    fn blob(&self, bytes: &[u8]) -> Result<String> {
        self.git.line(&["hash-object", "-w", "--no-filters", "--stdin"], bytes)
    }

    fn head(&self) -> Result<Option<String>> {
        if !self.git.dir().join(ROOT_FILE).exists() {
            return Ok(None);
        }
        let id = self.git.line(&["for-each-ref", "--format=%(objectname)", REF], b"")?;
        Ok(Some(id).filter(|id| !id.is_empty()))
    }

    /// The full id of a checkpoint in the history.
    fn resolve(&self, id: &str) -> Result<String> {
        let unknown = || PonteError::InvalidArgument(format!("there is no checkpoint {id}"));
        if id.len() < 4 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(unknown());
        }
        let head = self.head()?.ok_or_else(unknown)?;
        let known = self.git.run(&["rev-list", &head], b"")?;
        let known = String::from_utf8_lossy(&known);
        let id = id.to_ascii_lowercase();
        let mut matches = known.lines().filter(|k| k.starts_with(&id));
        match (matches.next(), matches.next()) {
            (Some(full), None) => Ok(full.to_string()),
            (Some(_), Some(_)) => Err(PonteError::InvalidArgument(format!(
                "more than one checkpoint starts with {id}"
            ))),
            _ => Err(unknown()),
        }
    }

    fn describe(&self, id: &str) -> Result<Checkpoint> {
        let found = self.log(id, 1)?.pop();
        found.ok_or_else(|| PonteError::Internal(format!("checkpoint {id} cannot be read")))
    }

    fn log(&self, from: &str, limit: usize) -> Result<Vec<Checkpoint>> {
        let limit = format!("--max-count={limit}");
        let out = self.git.run(&["log", "-z", "--format=%H%n%ct%n%B", &limit, from], b"")?;
        let text = String::from_utf8_lossy(&out);
        Ok(text
            .split('\0')
            .filter_map(|entry| {
                let mut parts = entry.splitn(3, '\n');
                Some(Checkpoint {
                    id: parts.next().filter(|id| !id.is_empty())?.to_string(),
                    time: parts.next()?.parse().ok()?,
                    message: parts.next().unwrap_or("").trim().to_string(),
                })
            })
            .collect())
    }

    fn entries(&self, id: &str) -> Result<Vec<Entry>> {
        let out = self.git.run(&["ls-tree", "-r", "-z", &format!("{id}:files")], b"")?;
        let text = String::from_utf8_lossy(&out);
        text.split('\0')
            .filter(|line| !line.is_empty())
            .map(|line| {
                // <mode> blob <id>\t<path>
                let (meta, path) = line.split_once('\t')?;
                let mut meta = meta.split(' ');
                Some(Entry {
                    executable: meta.next()? == "100755",
                    blob: meta.nth(1)?.to_string(),
                    path: path.to_string(),
                })
            })
            .collect::<Option<_>>()
            .ok_or_else(|| PonteError::Internal(format!("checkpoint {id} cannot be read")))
    }

    fn missing(&self, id: &str) -> Result<Vec<String>> {
        let out = self.git.run(&["cat-file", "blob", &format!("{id}:missing")], b"")?;
        Ok(serde_json::from_slice(&out)?)
    }

    fn paths(&self, id: &str) -> Result<BTreeSet<String>> {
        let saved = self.entries(id)?.into_iter().map(|e| e.path);
        Ok(saved.chain(self.missing(id)?).collect())
    }
}

struct Entry {
    path: String,
    blob: String,
    executable: bool,
}

/// A hash that stays the same between versions. The store names its folder, so that two folders
/// with the same hash are noticed.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}
