use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use ponte_fig::FigArchive;
use skia_safe::{Data, Image};

use crate::video::{find_ffmpeg, first_frame, Worker};

const DEFAULT_MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_IMAGE_DIM: i32 = 16_384;
const MAX_IMAGE_PIXELS: u64 = 64_000_000;

struct CacheEntry {
    image: Image,
    bytes: usize,
    last_used: u64,
}

/// Lazily extracts and caches decoded Skia images from a `.fig` archive with LRU byte eviction.
pub struct ImageCache {
    entries: HashMap<String, CacheEntry>,
    decode_failures: HashSet<String>,
    total_bytes: usize,
    max_bytes: usize,
    tick: u64,
    pub decoded_count: usize,
    ffmpeg: Option<PathBuf>,
    /// Whether a video could not be shown because there is no ffmpeg.
    needs_ffmpeg: bool,
    read_in_background: bool,
    worker: Option<Worker>,
}

impl Default for ImageCache {
    fn default() -> Self {
        Self::with_max_bytes(DEFAULT_MAX_BYTES)
    }
}

impl ImageCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            decode_failures: HashSet::new(),
            total_bytes: 0,
            max_bytes: max_bytes.max(1),
            tick: 0,
            decoded_count: 0,
            ffmpeg: find_ffmpeg(),
            needs_ffmpeg: false,
            read_in_background: false,
            worker: None,
        }
    }

    /// Do not wait for the frames of videos: draw a stand-in until [`ImageCache::new_frames`].
    pub fn read_videos_in_background(mut self) -> Self {
        self.read_in_background = true;
        self
    }

    /// Whether a video was drawn as a stand-in because ffmpeg is not installed.
    pub fn needs_ffmpeg(&self) -> bool {
        self.needs_ffmpeg
    }

    /// Whether frames are still being read in the background.
    pub fn is_reading_videos(&self) -> bool {
        self.worker.as_ref().is_some_and(Worker::is_busy)
    }

    /// Take in the frames that were read in the background. Returns whether there were any, and
    /// the design should be drawn again.
    pub fn new_frames(&mut self) -> bool {
        let done = self.worker.as_mut().map(Worker::finished).unwrap_or_default();
        let mut any = false;
        for (hash, frame) in done {
            any |= self.insert_frame(&hash, frame.ok()).is_some();
        }
        any
    }

    /// The first frame of a video, if it is known or can be read now.
    pub fn video_frame(&mut self, hash: &str, archive: Option<&mut FigArchive>) -> Option<Image> {
        let key = video_key(hash);
        if let Some(image) = self.cached(&key) {
            return Some(image);
        }
        if self.decode_failures.contains(&key) {
            return None;
        }
        let archive = archive.filter(|a| a.videos.contains_key(hash))?;
        let Some(ffmpeg) = &self.ffmpeg else {
            self.needs_ffmpeg = true;
            return None;
        };
        if self.read_in_background {
            let worker = self.worker.get_or_insert_with(|| Worker::start(ffmpeg.clone()));
            worker.request(&archive.path, hash);
            return None;
        }
        let frame = first_frame(ffmpeg, archive, hash).ok();
        self.insert_frame(hash, frame)
    }

    fn insert_frame(&mut self, hash: &str, png: Option<Vec<u8>>) -> Option<Image> {
        let key = video_key(hash);
        let image = png.as_deref().and_then(decode);
        match (&image, png) {
            (Some(image), Some(png)) => {
                self.decoded_count += 1;
                self.insert_image(key, image.clone(), png.len());
            }
            // Trying again would take as long and fail again.
            _ => {
                self.decode_failures.insert(key);
            }
        }
        image
    }

    fn cached(&mut self, key: &str) -> Option<Image> {
        let tick = self.next_tick();
        let entry = self.entries.get_mut(key)?;
        entry.last_used = tick;
        Some(entry.image.clone())
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn insert_image(&mut self, key: String, image: Image, encoded_len: usize) {
        let pixels_bytes = (image.width().max(0) as usize)
            .saturating_mul(image.height().max(0) as usize)
            .saturating_mul(4);
        let bytes = encoded_len.max(pixels_bytes).max(1);
        let tick = self.next_tick();
        if let Some(old) = self.entries.insert(
            key,
            CacheEntry {
                image,
                bytes,
                last_used: tick,
            },
        ) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.evict_if_needed();
    }

    fn evict_if_needed(&mut self) {
        while self.total_bytes > self.max_bytes && !self.entries.is_empty() {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            }
        }
    }

    pub fn get_or_load(&mut self, hash: &str, archive: Option<&mut FigArchive>) -> Option<Image> {
        if let Some(image) = self.cached(hash) {
            return Some(image);
        }
        if self.decode_failures.contains(hash) {
            return None;
        }
        let archive = archive?;
        // Do NOT cache extract_media errors so transient I/O errors can be retried later.
        let Ok((_path, bytes)) = archive.extract_media(hash) else {
            return None;
        };
        let encoded_len = bytes.len();
        let Some(img) = decode(&bytes) else {
            self.decode_failures.insert(hash.to_string());
            return None;
        };
        self.decoded_count += 1;
        self.insert_image(hash.to_string(), img.clone(), encoded_len);
        Some(img)
    }
}

/// Images and videos are named by separate hashes.
fn video_key(hash: &str) -> String {
    format!("video:{hash}")
}

fn decode(bytes: &[u8]) -> Option<Image> {
    let img = Image::from_encoded(Data::new_copy(bytes))?;
    let (w, h) = (img.width(), img.height());
    let pixels = (w.max(0) as u64).saturating_mul(h.max(0) as u64);
    let fits = w > 0 && h > 0 && w <= MAX_IMAGE_DIM && h <= MAX_IMAGE_DIM && pixels <= MAX_IMAGE_PIXELS;
    fits.then_some(img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use skia_safe::{surfaces, Color as SkColor};

    fn solid_image(w: i32, h: i32) -> Image {
        let mut s = surfaces::raster_n32_premul((w, h)).unwrap();
        s.canvas().clear(SkColor::RED);
        s.image_snapshot()
    }

    #[test]
    fn evicts_least_recently_used_entries_under_byte_budget() {
        // Each 2x2 RGBA image is 16 bytes; budget 32 bytes fits at most 2 images.
        let mut cache = ImageCache::with_max_bytes(32);
        cache.insert_image("a".into(), solid_image(2, 2), 16);
        cache.insert_image("b".into(), solid_image(2, 2), 16);
        // Touch "a" so "b" becomes LRU.
        assert!(cache.get_or_load("a", None).is_some());
        cache.insert_image("c".into(), solid_image(2, 2), 16);

        assert!(cache.entries.contains_key("a"));
        assert!(!cache.entries.contains_key("b"));
        assert!(cache.entries.contains_key("c"));
        assert!(cache.total_bytes <= 32);
    }
}
