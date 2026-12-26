use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use ponte_core::{DesignNode, Paint, PonteError, Result};
use serde::{Deserialize, Serialize};
use zip::read::ZipFile;
use zip::result::{ZipError, ZipResult};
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

const MAX_VIDEO_BYTES: u64 = 512 * 1024 * 1024;

fn missing_video(hash: &str) -> PonteError {
    PonteError::AssetNotFound(format!("video '{hash}'"))
}

/// Streaming `.fig` ZIP wrapper that NEVER buffers the full archive in memory.
pub struct FigArchive {
    pub path: PathBuf,
    /// `None` for a design that has no `.fig`.
    archive: Option<ZipArchive<File>>,
    libraries: BTreeMap<u32, FigArchive>,
    pub images: BTreeMap<String, MediaEntry>,
    pub videos: BTreeMap<String, MediaEntry>,
}

fn is_unsafe_entry_path(rel: &str) -> bool {
    if rel.starts_with('/') || rel.starts_with('\\') || rel.contains('\0') {
        return true;
    }
    rel.split(['/', '\\']).any(|seg| seg == ".." || seg == ".")
}

impl FigArchive {
    /// The archive of a design that has no `.fig`, and so no pictures either.
    pub fn none() -> Self {
        Self { path: PathBuf::new(), archive: None, libraries: BTreeMap::new(), images: BTreeMap::new(), videos: BTreeMap::new() }
    }

    fn entry(&mut self, name: &str) -> ZipResult<ZipFile<'_, File>> {
        self.archive.as_mut().ok_or(ZipError::FileNotFound)?.by_name(name)
    }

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
                if !hash.is_empty() && !is_unsafe_entry_path(hash) {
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
                && !is_unsafe_entry_path(hash)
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
            archive: Some(archive),
            libraries: BTreeMap::new(),
            images,
            videos,
        })
    }

    /// Only decoded library paints carry this prefix. Raw Figma hashes are hexadecimal.
    pub fn mount(&mut self, session: u32, library: FigArchive) {
        self.libraries.insert(session, library);
    }

    pub fn media_source<'a, 'b>(&'a mut self, key: &'b str) -> Option<(&'a mut Self, &'b str)> {
        if let Some(tagged) = key.strip_prefix('@') {
            let (session, hash) = tagged.split_once(':')?;
            return Some((self.libraries.get_mut(&session.parse().ok()?)?, hash));
        }
        Some((self, key))
    }

    pub fn has_videos(&self) -> bool {
        !self.videos.is_empty() || self.libraries.values().any(|a| !a.videos.is_empty())
    }

    pub fn read_meta(&mut self) -> Result<FigMeta> {
        const MAX_META_BYTES: u64 = 16 * 1024 * 1024;
        const MAX_META_PREALLOC: usize = 256 * 1024;
        let stem = self.path.file_stem().map(|s| s.to_string_lossy().into_owned());
        match self.entry("meta.json") {
            Ok(entry) => {
                let cap = (entry.size() as usize).min(MAX_META_PREALLOC);
                let mut buf = Vec::with_capacity(cap);
                entry.take(MAX_META_BYTES + 1).read_to_end(&mut buf)?;
                if buf.len() as u64 > MAX_META_BYTES {
                    return Err(PonteError::LimitExceeded(format!(
                        "meta.json exceeds {MAX_META_BYTES} byte limit"
                    )));
                }
                let text = String::from_utf8(buf).map_err(|e| {
                    PonteError::FigArchive(format!("meta.json is not valid UTF-8: {e}"))
                })?;
                Ok(serde_json::from_str(&text)?)
            }
            Err(ZipError::FileNotFound) => Ok(FigMeta {
                file_name: stem,
                exported_at: None,
            }),
            Err(e) => Err(PonteError::FigArchive(format!("Failed reading meta.json: {e}"))),
        }
    }

    /// CRC-32 of `canvas.fig` from the archive index, which identifies a revision of the design
    /// without reading it.
    pub fn canvas_crc32(&mut self) -> Result<u32> {
        let entry = self
            .entry("canvas.fig")
            .map_err(|e| PonteError::FigArchive(format!("Missing canvas.fig: {e}")))?;
        Ok(entry.crc32())
    }

    pub fn read_canvas_fig(&mut self) -> Result<Vec<u8>> {
        const MAX_CANVAS_FIG_BYTES: u64 = 512 * 1024 * 1024;
        const MAX_ZIP_PREALLOC: usize = 4 * 1024 * 1024;
        let entry = self
            .entry("canvas.fig")
            .map_err(|e| PonteError::FigArchive(format!("Missing canvas.fig: {e}")))?;
        let cap = (entry.size() as usize).min(MAX_ZIP_PREALLOC);
        let mut buf = Vec::with_capacity(cap);
        entry.take(MAX_CANVAS_FIG_BYTES + 1).read_to_end(&mut buf)?;
        if buf.len() as u64 > MAX_CANVAS_FIG_BYTES {
            return Err(PonteError::LimitExceeded(format!(
                "canvas.fig exceeds {MAX_CANVAS_FIG_BYTES} byte limit"
            )));
        }
        Ok(buf)
    }

    pub fn extract_media(&mut self, hash_or_path: &str) -> Result<(String, Vec<u8>)> {
        if hash_or_path.starts_with('@') {
            let (archive, hash) = self.media_source(hash_or_path)
                .filter(|(_, hash)| !hash.starts_with('@'))
                .ok_or_else(|| PonteError::AssetNotFound(hash_or_path.into()))?;
            return archive.extract_media(hash);
        }
        const MAX_MEDIA_BYTES: u64 = 256 * 1024 * 1024;
        const MAX_ZIP_PREALLOC: usize = 4 * 1024 * 1024;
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
        let entry = self
            .entry(&entry_path)
            .map_err(|e| PonteError::AssetNotFound(format!("{entry_path}: {e}")))?;
        let cap = (entry.size() as usize).min(MAX_ZIP_PREALLOC);
        let mut bytes = Vec::with_capacity(cap);
        entry.take(MAX_MEDIA_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_MEDIA_BYTES {
            return Err(PonteError::LimitExceeded(format!(
                "Media entry '{entry_path}' exceeds {MAX_MEDIA_BYTES} byte limit"
            )));
        }
        Ok((entry_path, bytes))
    }

    /// The first bytes of an embedded video, which tell what it is. Refuses one whose declared
    /// size is too large to unpack, so that nothing is written for it.
    pub fn video_start(&mut self, hash: &str) -> Result<Vec<u8>> {
        let (path, size, compressed) = self.video(hash)?;
        // Video is compressed already: what shrinks this much is padding meant to fill a disk.
        let padding = size > 16 * 1024 * 1024 && size / compressed.max(1) > 100;
        if size > MAX_VIDEO_BYTES || padding {
            return Err(PonteError::LimitExceeded(format!("video '{hash}' is too large to unpack")));
        }
        let entry = self.entry(&path).map_err(|_| missing_video(hash))?;
        let mut start = Vec::new();
        entry.take(16).read_to_end(&mut start)?;
        Ok(start)
    }

    /// Write an embedded video to `out` without holding it in memory.
    pub fn copy_video(&mut self, hash: &str, out: &mut impl std::io::Write) -> Result<()> {
        let (path, size, _) = self.video(hash)?;
        let entry = self.entry(&path).map_err(|_| missing_video(hash))?;
        // The declared size was checked, so no more than that is written.
        let limit = size.min(MAX_VIDEO_BYTES);
        let copied = std::io::copy(&mut entry.take(limit + 1), out)?;
        if copied > limit {
            return Err(PonteError::LimitExceeded(format!(
                "video '{hash}' is larger than it says"
            )));
        }
        Ok(())
    }

    fn video(&self, hash: &str) -> Result<(String, u64, u64)> {
        let video = self.videos.get(hash).ok_or_else(|| missing_video(hash))?;
        Ok((video.path.clone(), video.size_bytes, video.compressed_bytes))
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
            images_total_bytes: self.images.values().map(|e| e.size_bytes).fold(0, u64::saturating_add),
            images_referenced_bytes: self
                .images
                .iter()
                .filter(|(k, _)| img_refs.contains(k.as_str()))
                .map(|(_, e)| e.size_bytes)
                .fold(0, u64::saturating_add),
            videos_total: self.videos.len(),
            videos_referenced: vid_refs.len(),
            videos_total_bytes: self.videos.values().map(|e| e.size_bytes).fold(0, u64::saturating_add),
            videos_referenced_bytes: self
                .videos
                .iter()
                .filter(|(k, _)| vid_refs.contains(k.as_str()))
                .map(|(_, e)| e.size_bytes)
                .fold(0, u64::saturating_add),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_path_traversal_media_entry_names() {
        assert!(is_unsafe_entry_path("../../etc/passwd"));
        assert!(is_unsafe_entry_path("/etc/passwd"));
        assert!(is_unsafe_entry_path("a/../b"));
        assert!(is_unsafe_entry_path("a/./b"));
        assert!(is_unsafe_entry_path("abc\0def"));
        assert!(!is_unsafe_entry_path("0123456789abcdef"));
    }
}
