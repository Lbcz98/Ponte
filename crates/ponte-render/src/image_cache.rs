use std::collections::{HashMap, HashSet};

use ponte_fig::FigArchive;
use skia_safe::{Data, Image};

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
        }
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
        if self.entries.contains_key(hash) {
            let tick = self.next_tick();
            if let Some(entry) = self.entries.get_mut(hash) {
                entry.last_used = tick;
                return Some(entry.image.clone());
            }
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
        let data = Data::new_copy(&bytes);
        let Some(img) = Image::from_encoded(data) else {
            self.decode_failures.insert(hash.to_string());
            return None;
        };
        let w = img.width();
        let h = img.height();
        let pixels = (w.max(0) as u64).saturating_mul(h.max(0) as u64);
        if w <= 0 || h <= 0 || w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM || pixels > MAX_IMAGE_PIXELS {
            self.decode_failures.insert(hash.to_string());
            return None;
        }
        self.decoded_count += 1;
        self.insert_image(hash.to_string(), img.clone(), encoded_len);
        Some(img)
    }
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
