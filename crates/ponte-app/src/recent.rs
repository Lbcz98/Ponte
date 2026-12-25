//! The designs and projects opened last.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

const MAX: usize = 8;

/// A list that forgets silently: it is a convenience, and must never keep a design from opening.
#[derive(Debug, Default)]
pub struct Recent {
    file: Option<PathBuf>,
    paths: Vec<PathBuf>,
}

impl Recent {
    pub fn load() -> Self {
        ponte_core::data_dir().map(|dir| Self::load_from(dir.join("recent.json"))).unwrap_or_default()
    }

    fn load_from(file: PathBuf) -> Self {
        Self {
            paths: read(&file),
            file: Some(file),
        }
    }

    /// Those that still exist, latest first.
    pub fn existing(&self) -> Vec<PathBuf> {
        let mut seen = Vec::new();
        let is_new = |p: &&PathBuf| {
            // A link and what it leads to are one design.
            let Ok(file) = fs::canonicalize(p) else {
                return false;
            };
            let is_new = !seen.contains(&file);
            seen.push(file);
            is_new
        };
        self.paths.iter().filter(is_new).cloned().collect()
    }

    pub fn add(&mut self, path: &Path) {
        let Ok(path) = std::path::absolute(path) else {
            return;
        };
        // Another window may have added to the file since it was read.
        if let Some(file) = &self.file {
            let mut saved = read(file);
            saved.extend(self.paths.drain(..).filter(|p| !saved.contains(p)).collect::<Vec<_>>());
            self.paths = saved;
        }
        let file = fs::canonicalize(&path).ok();
        self.paths.retain(|p| *p != path && (file.is_none() || fs::canonicalize(p).ok() != file));
        self.paths.insert(0, path);
        self.paths.truncate(MAX);
        if let Some(file) = &self.file {
            write(file, &self.paths);
        }
    }
}

/// The list in the file, without entries that are not paths.
fn read(file: &Path) -> Vec<PathBuf> {
    let entries: Vec<serde_json::Value> = fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let mut paths: Vec<PathBuf> = Vec::new();
    for path in entries.iter().filter_map(|e| e.as_str()).map(PathBuf::from) {
        if paths.len() < MAX && !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

/// Replace the file, readable by its owner only.
fn write(file: &Path, paths: &[PathBuf]) {
    // A path that is not UTF-8 cannot be written, and must not lose the others.
    let paths: Vec<&str> = paths.iter().filter_map(|p| p.to_str()).collect();
    let (Some(dir), Ok(json)) = (file.parent(), serde_json::to_vec_pretty(&paths)) else {
        return;
    };
    let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
    let _ = fs::create_dir_all(dir);
    let _ = fs::remove_file(&temporary);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options
        .open(&temporary)
        .and_then(|mut f| f.write_all(&json))
        .and_then(|()| fs::rename(&temporary, file));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_latest_designs_that_exist() {
        let dir = std::env::temp_dir().join(format!("ponte-recent-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sub/recent.json");
        let mut recent = Recent::load_from(file.clone());
        assert!(recent.existing().is_empty());
        let paths: Vec<_> = (0..10).map(|i| dir.join(format!("{i}.fig"))).collect();
        for p in &paths {
            fs::write(p, "").unwrap();
            recent.add(p);
        }
        recent.add(&paths[5]);
        fs::remove_file(&paths[9]).unwrap();
        let expected: Vec<_> = [5, 8, 7, 6, 4, 3, 2].map(|i| paths[i].clone()).into();
        assert_eq!(Recent::load_from(file.clone()).existing(), expected);
        fs::write(&file, "broken").unwrap();
        assert!(Recent::load_from(file).existing().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_design_opened_through_a_link_is_listed_once() {
        let dir = std::env::temp_dir().join(format!("ponte-recent-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let [design, link] = ["design.fig", "link.fig"].map(|name| dir.join(name));
        fs::write(&design, "").unwrap();
        std::os::unix::fs::symlink(&design, &link).unwrap();
        let mut recent = Recent::load_from(dir.join("recent.json"));
        recent.add(&design);
        recent.add(&link);
        assert_eq!(recent.existing(), std::slice::from_ref(&link));
        // As an earlier version saved it.
        fs::write(dir.join("recent.json"), serde_json::json!([design, link]).to_string()).unwrap();
        assert_eq!(Recent::load_from(dir.join("recent.json")).existing(), [design]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn two_windows_keep_each_others_designs() {
        let dir = std::env::temp_dir().join(format!("ponte-recent-two-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("recent.json");
        fs::write(&file, r#"[5, "/a.fig", "/a.fig"]"#).unwrap();
        let (mut one, mut two) = (Recent::load_from(file.clone()), Recent::load_from(file.clone()));
        assert_eq!(one.paths, [PathBuf::from("/a.fig")]);
        one.add(Path::new("/b.fig"));
        two.add(Path::new("/c.fig"));
        let expected = ["/c.fig", "/b.fig", "/a.fig"].map(PathBuf::from);
        assert_eq!(Recent::load_from(file.clone()).paths, expected);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
