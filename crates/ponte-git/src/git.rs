//! Runs the `git` command on a bare repository of our own, cut off from the user's repository
//! and settings.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ponte_core::{PonteError, Result};

pub(crate) struct Git {
    dir: PathBuf,
}

impl Git {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn command<S: AsRef<OsStr>>(&self, args: &[S]) -> Command {
        let mut cmd = Command::new("git");
        // GIT_DIR and friends may point at the user's repository, for example inside a git hook.
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(name);
            }
        }
        cmd.env("GIT_DIR", &self.dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", null_device())
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_AUTHOR_NAME", "Ponte")
            .env("GIT_AUTHOR_EMAIL", "ponte@localhost")
            .env("GIT_COMMITTER_NAME", "Ponte")
            .env("GIT_COMMITTER_EMAIL", "ponte@localhost")
            .env("LC_ALL", "C")
            .args(["-c", "core.quotePath=false", "-c", "commit.gpgSign=false"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    /// Output of a git command, which must succeed.
    pub fn run<S: AsRef<OsStr>>(&self, args: &[S], input: &[u8]) -> Result<Vec<u8>> {
        finish(self.command(args), args, input)
    }

    /// Like [`Git::run`], with an index file that only this call uses.
    pub fn run_with_index<S: AsRef<OsStr>>(&self, index: &Path, args: &[S], input: &[u8]) -> Result<Vec<u8>> {
        let mut cmd = self.command(args);
        cmd.env("GIT_INDEX_FILE", index);
        finish(cmd, args, input)
    }

    /// The first line that a command prints.
    pub fn line<S: AsRef<OsStr>>(&self, args: &[S], input: &[u8]) -> Result<String> {
        Ok(first_line(&self.run(args, input)?))
    }
}

pub(crate) fn first_line(out: &[u8]) -> String {
    let text = String::from_utf8_lossy(out);
    text.lines().next().unwrap_or("").to_string()
}

fn null_device() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

fn finish<S: AsRef<OsStr>>(mut cmd: Command, args: &[S], input: &[u8]) -> Result<Vec<u8>> {
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            PonteError::Unsupported("checkpoints need the git command, which was not found".into())
        } else {
            PonteError::Io(e)
        }
    })?;
    let stdin = child.stdin.take();
    let output = std::thread::scope(|s| {
        // Written from another thread, so that neither side waits for a full pipe.
        s.spawn(move || {
            if let Some(mut stdin) = stdin {
                // A command that fails early closes its input; its exit status says why.
                let _ = stdin.write_all(input);
            }
        });
        child.wait_with_output()
    })?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let name = args.first().map(|a| a.as_ref().to_string_lossy().into_owned());
    Err(PonteError::Git(format!(
        "git {} failed: {}",
        name.unwrap_or_default(),
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}
