use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use ponte_core::{DesignNode, Paint, PonteError, Result};
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FigMeta {
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub exported_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaEntry {
    pub path: String,
    pub hash: String,
    pub size_bytes: u64,
    pub compressed_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MediaStats {
    pub images_total: usize,
    pub images_referenced: usize,
    pub images_total_bytes: u64,
    pub images_referenced_bytes: u64,
    pub videos_total: usize,
    pub videos_referenced: usize,
    pub videos_total_bytes: u64,
    pub videos_referenced_bytes: u64,
}

/// Streaming `.fig` ZIP wrapper that NEVER buffers the full archive in memory.
pub struct FigArchive {
    pub path: PathBuf,
    archive: ZipArchive<File>,
    pub images: BTreeMap<String, MediaEntry>,
    pub videos: BTreeMap<String, MediaEntry>,
}

impl FigArchive {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path_buf = path.as_ref().to_path_buf();
        let file = File::open(&path_buf)?;
        let mut archive = ZipArchive::new(file)
            .map_err(|e| PonteError::FigArchive(format!("{}: {e}", path_buf.display())))?;

        let mut images = BTreeMap::new();
        let mut videos = BTreeMap::new();
        for i in 0..archive.len() {
            let entry = archive
                .by_index_raw(i)
                .map_err(|e| PonteError::FigArchive(format!("ZIP entry error: {e}")))?;
            let name = entry
                .name()
                .map_err(|e| PonteError::FigArchive(format!("ZIP entry name error: {e}")))?
                .into_owned();
            if let Some(hash) = name.strip_prefix("images/") {
                if !hash.is_empty() {
                    let hash_owned = hash.to_string();
                    images.insert(
                        hash_owned.clone(),
                        MediaEntry {
                            path: name,
                            hash: hash_owned,
                            size_bytes: entry.size(),
                            compressed_bytes: entry.compressed_size(),
                        },
                    );
                }
            } else if let Some(hash) = name.strip_prefix("videos/")
                && !hash.is_empty()
            {
                let hash_owned = hash.to_string();
                videos.insert(
                    hash_owned.clone(),
                    MediaEntry {
                        path: name,
                        hash: hash_owned,
                        size_bytes: entry.size(),
                        compressed_bytes: entry.compressed_size(),
                    },
                );
            }
        }

        Ok(Self {
            path: path_buf,
            archive,
            images,
            videos,
        })
    }

    pub fn read_meta(&mut self) -> Result<FigMeta> {
        match self.archive.by_name("meta.json") {
            Ok(mut entry) => {
                let mut text = String::new();
                entry.read_to_string(&mut text)?;
                Ok(serde_json::from_str(&text)?)
            }
            Err(_) => Ok(FigMeta {
                file_name: self
                    .path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned()),
                exported_at: None,
            }),
        }
    }

    pub fn read_canvas_fig(&mut self) -> Result<Vec<u8>> {
        let mut entry = self
            .archive
            .by_name("canvas.fig")
            .map_err(|e| PonteError::FigArchive(format!("Missing canvas.fig: {e}")))?;
        let mut buf = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut buf)?;
        Ok(buf)
    }

    pub fn extract_media(&mut self, hash_or_path: &str) -> Result<(String, Vec<u8>)> {
        let key = hash_or_path
            .strip_prefix("images/")
            .or_else(|| hash_or_path.strip_prefix("videos/"))
            .unwrap_or(hash_or_path);
        let entry_path = if let Some(img) = self.images.get(key) {
            img.path.clone()
        } else if let Some(vid) = self.videos.get(key) {
            vid.path.clone()
        } else {
            return Err(PonteError::AssetNotFound(format!(
                "Media hash '{hash_or_path}' not found in {}",
                self.path.display()
            )));
        };
        let mut entry = self
            .archive
            .by_name(&entry_path)
            .map_err(|e| PonteError::AssetNotFound(format!("{entry_path}: {e}")))?;
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut bytes)?;
        Ok((entry_path, bytes))
    }

    pub fn compute_media_stats(&self, nodes: &[DesignNode]) -> MediaStats {
        let mut img_refs = HashSet::new();
        let mut vid_refs = HashSet::new();
        for node in nodes {
            for paint in node.fills.iter().chain(node.strokes.iter()) {
                match paint {
                    Paint::Image { hash: Some(h), .. } => {
                        img_refs.insert(h.as_str());
                    }
                    Paint::Video { hash: Some(h), .. } => {
                        vid_refs.insert(h.as_str());
                    }
                    _ => {}
                }
            }
        }
        MediaStats {
            images_total: self.images.len(),
            images_referenced: img_refs.len(),
            images_total_bytes: self.images.values().map(|e| e.size_bytes).sum(),
            images_referenced_bytes: self
                .images
                .iter()
                .filter(|(k, _)| img_refs.contains(k.as_str()))
                .map(|(_, e)| e.size_bytes)
                .sum(),
            videos_total: self.videos.len(),
            videos_referenced: vid_refs.len(),
            videos_total_bytes: self.videos.values().map(|e| e.size_bytes).sum(),
            videos_referenced_bytes: self
                .videos
                .iter()
                .filter(|(k, _)| vid_refs.contains(k.as_str()))
                .map(|(_, e)| e.size_bytes)
                .sum(),
        }
    }
}
