//! Projects: folders with designs and often the code for them. One can come from a git repository.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;

/// Enough for any project, and quick enough to wait for.
const MAX_ENTRIES: usize = 50_000;
const MAX_DEPTH: usize = 5;

/// The designs in a folder, without those that are the source of a `.ponte` file next to them.
pub fn designs_in(folder: &Path) -> Vec<PathBuf> {
    let (mut designs, mut left) = (Vec::new(), MAX_ENTRIES);
    let mut folders = vec![(folder.to_path_buf(), 0)];
    while let Some((folder, depth)) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if left == 0 {
                break;
            }
            left -= 1;
            let (path, name) = (entry.path(), entry.file_name());
            let name = name.to_string_lossy();
            // The type of a link is not followed, so links to folders cannot go round in circles.
            let is_folder = entry.file_type().is_ok_and(|t| t.is_dir());
            if name.starts_with('.') {
                continue;
            }
            if is_folder {
                if depth < MAX_DEPTH && !matches!(&*name, "node_modules" | "target" | "dist" | "build") {
                    folders.push((path, depth + 1));
                }
            } else if is_design(&path) && path.is_file() {
                designs.push(path);
            }
        }
    }
    designs.sort();
    let all = designs.clone();
    designs.retain(|d| d.extension().is_some_and(|e| e.eq_ignore_ascii_case("ponte")) || !all.contains(&d.with_extension("ponte")));
    designs
}

pub fn is_design(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("fig") || e.eq_ignore_ascii_case("ponte"))
}

/// The file for the first design of a project.
pub fn first_design(folder: &Path) -> PathBuf {
    let name = folder.file_name().unwrap_or("design".as_ref()).to_string_lossy();
    folder.join(format!("{name}.ponte"))
}

/// Make the folder of a new project. One that is there is only taken if it is empty.
pub fn make_folder(folder: &Path) -> Result<(), String> {
    let told = |e: std::io::Error| format!("Can't make {}: {e}", folder.display());
    match std::fs::create_dir(folder) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let is_empty = std::fs::read_dir(folder).map_err(told)?.next().is_none();
            is_empty.then_some(()).ok_or(format!("{} is there already. Open it instead, or choose another name.", folder.display()))
        }
        made => made.map_err(told),
    }
}

/// The address to clone and the name of the folder for it. `owner/name` is a repository on GitHub.
pub fn repository(typed: &str) -> Result<(String, String), &'static str> {
    const WRONG: &str = "Type the address of a repository, such as https://github.com/owner/name or owner/name";
    let typed = typed.trim().trim_end_matches('/');
    let is_name = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    // Git takes what starts with a dash for an option, and `ext::` for a command to run.
    if typed.is_empty() || typed.starts_with('-') || typed.contains("::") || typed.contains(char::is_whitespace) {
        return Err(WRONG);
    }
    let address = match typed.split_once('/') {
        Some((owner, name)) if is_name(owner) && is_name(name) && !owner.contains('.') => {
            format!("https://github.com/{typed}")
        }
        _ if typed.starts_with("github.com/") => format!("https://{typed}"),
        _ if typed.starts_with("https://") || typed.starts_with("ssh://") => typed.to_string(),
        // As in git@github.com:owner/name.
        _ if typed.split_once(':').is_some_and(|(host, path)| host.contains('@') && !path.is_empty()) => typed.to_string(),
        _ => return Err(WRONG),
    };
    let last = address.rsplit(['/', ':']).next().unwrap_or_default();
    let name = last.strip_suffix(".git").unwrap_or(last);
    if !is_name(name) || name.starts_with('.') {
        return Err(WRONG);
    }
    let name = name.to_string();
    Ok((address, name))
}

/// A running `git clone`. It is stopped, and its folder removed, if this is dropped before the end.
pub struct Clone {
    child: Child,
    folder: PathBuf,
    errors: Option<JoinHandle<String>>,
    is_over: bool,
}

impl Clone {
    pub fn start(address: &str, folder: &Path) -> Result<Self, String> {
        make_folder(folder)?;
        let child = Command::new("git")
            .args(["clone", "--quiet", "--"])
            .arg(address)
            .arg(folder)
            // There is no terminal where anyone could answer.
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = child.map_err(|e| {
            let _ = std::fs::remove_dir(folder);
            format!("Can't start git: {e}")
        })?;
        let errors = child.stderr.take().map(|mut stderr| {
            std::thread::spawn(move || {
                let mut text = Vec::new();
                let _ = stderr.read_to_end(&mut text);
                String::from_utf8_lossy(&text).trim().to_string()
            })
        });
        Ok(Self { child, folder: folder.to_path_buf(), errors, is_over: false })
    }

    /// The folder once it is there, or why it is not. `None` while git works.
    pub fn result(&mut self) -> Option<Result<PathBuf, String>> {
        let status = match self.child.try_wait() {
            Ok(None) => return None,
            Ok(Some(status)) => status,
            Err(e) => return Some(Err(e.to_string())),
        };
        let errors = self.errors.take().and_then(|e| e.join().ok()).unwrap_or_default();
        if status.success() {
            self.is_over = true;
            return Some(Ok(self.folder.clone()));
        }
        Some(Err(match errors.is_empty() {
            true => format!("git stopped: {status}"),
            false => errors,
        }))
    }
}

impl Drop for Clone {
    fn drop(&mut self) {
        if self.is_over {
            return;
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        // It was made or empty before, so nothing in it is the user's.
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ponte-project-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn finds_the_designs_of_a_project() {
        let dir = folder("designs");
        for file in ["b.fig", "a.fig", "a.ponte", "design/c.PONTE", "node_modules/x/d.fig", ".git/e.fig", "src/f.tsx"] {
            fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
            fs::write(dir.join(file), "").unwrap();
        }
        let expected: Vec<_> = ["a.ponte", "b.fig", "design/c.PONTE"].map(|f| dir.join(f)).into();
        assert_eq!(designs_in(&dir), expected);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_new_project_never_takes_a_folder_that_is_in_use() {
        let dir = folder("new");
        assert!(make_folder(&dir.join("mine")).is_ok());
        assert!(make_folder(&dir.join("mine")).is_ok());
        fs::write(dir.join("mine/x"), "").unwrap();
        assert!(make_folder(&dir.join("mine")).is_err());
        assert_eq!(first_design(&dir.join("mine")), dir.join("mine/mine.ponte"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_addresses_of_repositories_are_cloned() {
        let ok = |typed: &str| repository(typed).unwrap();
        assert_eq!(ok("owner/name"), ("https://github.com/owner/name".into(), "name".into()));
        assert_eq!(ok(" https://github.com/o/n.git/ "), ("https://github.com/o/n.git".into(), "n".into()));
        assert_eq!(ok("git@github.com:o/n.git"), ("git@github.com:o/n.git".into(), "n".into()));
        for wrong in ["", "name", "--upload-pack=x/y", "ext::sh -c x", "ext::x/y", "https://x.com/..", "http://x.com/a", "/etc/x", "git@host:"] {
            assert!(repository(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_clone_that_fails_or_is_stopped_leaves_no_folder() {
        let dir = folder("clone");
        let run = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(&dir).status().unwrap().success());
        run(&["init", "-q", "from"]);
        run(&["-C", "from", "-c", "user.name=x", "-c", "user.email=x@x", "commit", "-q", "--allow-empty", "-m", "x"]);
        let wait = |clone: &mut Clone| loop {
            if let Some(result) = clone.result() {
                return result;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let from = dir.join("from");
        let mut clone = Clone::start(from.to_str().unwrap(), &dir.join("to")).unwrap();
        assert_eq!(wait(&mut clone), Ok(dir.join("to")));
        drop(clone);
        assert!(dir.join("to/.git").is_dir());

        let mut clone = Clone::start(dir.join("gone").to_str().unwrap(), &dir.join("no")).unwrap();
        assert!(wait(&mut clone).unwrap_err().contains("gone"));
        drop(clone);
        assert!(!dir.join("no").exists());

        drop(Clone::start(from.to_str().unwrap(), &dir.join("stopped")).unwrap());
        assert!(!dir.join("stopped").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
