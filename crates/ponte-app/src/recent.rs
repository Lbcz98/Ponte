//! The designs opened last.

use std::fs;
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
        let paths = fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            file: Some(file),
            paths,
        }
    }

    /// Those that still exist, latest first.
    pub fn existing(&self) -> Vec<PathBuf> {
        self.paths.iter().filter(|p| p.is_file()).cloned().collect()
    }

    pub fn add(&mut self, path: &Path) {
        let Ok(path) = std::path::absolute(path) else {
            return;
        };
        self.paths.retain(|p| *p != path);
        self.paths.insert(0, path);
        self.paths.truncate(MAX);
        if let Some(file) = &self.file
            && let Some(dir) = file.parent()
            && let Ok(json) = serde_json::to_vec_pretty(&self.paths)
        {
            let _ = fs::create_dir_all(dir);
            let _ = fs::write(file, json);
        }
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
}
