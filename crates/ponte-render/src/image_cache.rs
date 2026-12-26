use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use ponte_core::{PonteError, Result};
use ponte_fig::FigArchive;
use skia_safe::{Data, Image};

use crate::shader::Shaders;
use crate::video::{find_ffmpeg, first_frame, Limits, Worker};

const DEFAULT_MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_IMAGE_DIM: i32 = 16_384;
const MAX_IMAGE_PIXELS: u64 = 64_000_000;
/// For all the videos of one render that waits for them, so that none can hold it for long.
const RENDER_BUDGET: Duration = Duration::from_secs(10);

struct CacheEntry {
    image: Image,
    bytes: usize,
    last_used: u64,
    /// The last render that drew it. Only kept up to date for videos.
    pass: u64,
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
    /// Frames have a budget of their own, so that images cannot push them out.
    videos: HashMap<String, CacheEntry>,
    video_bytes: usize,
    pass: u64,
    /// Frames that did not fit beside those on screen, with their size. Reading one again before
    /// there is room would start a loop that never ends.
    left_out: HashMap<String, usize>,
    /// Those of them that the current render drew.
    wanted: Vec<(PathBuf, String)>,
    out_of_room: bool,
    /// Videos that the current render drew as a stand-in.
    stand_ins: usize,
    missing: HashSet<String>,
    /// When the current render has no time left for videos that it waits for.
    budget: Option<Instant>,
    shaders: Shaders,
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
            videos: HashMap::new(),
            video_bytes: 0,
            pass: 0,
            left_out: HashMap::new(),
            wanted: Vec::new(),
            out_of_room: false,
            stand_ins: 0,
            missing: HashSet::new(),
            budget: None,
            shaders: Shaders::default(),
        }
    }

    /// Do not wait for shaders and the frames of videos: draw a stand-in until [`ImageCache::new_frames`].
    pub fn read_videos_in_background(mut self) -> Self {
        self.read_in_background = true;
        self
    }

    /// Wait for shaders and videos, or draw a stand-in until they are there. An export waits.
    pub fn set_videos_in_background(&mut self, background: bool) {
        self.read_in_background = background;
    }

    /// How many videos the last render drew as a stand-in.
    pub(crate) fn stand_ins(&self) -> usize {
        self.stand_ins
    }

    /// Whether a video was drawn as a stand-in because ffmpeg is not installed.
    pub fn needs_ffmpeg(&self) -> bool {
        self.needs_ffmpeg
    }

    /// Whether frames are still being read in the background.
    pub fn is_reading_videos(&self) -> bool {
        self.worker.as_ref().is_some_and(Worker::is_busy)
    }

    /// Whether shaders are still being drawn in the background.
    pub fn is_drawing_shaders(&self) -> bool {
        self.shaders.is_drawing()
    }

    /// Whether shaders wait until others, which take every place on the GPU, are done. Then
    /// [`ImageCache::new_frames`] has the design drawn again.
    pub fn shaders_lack_a_place(&self) -> bool {
        self.shaders.lacks_a_place()
    }

    /// Why the last render lacks a shader fill, if it does.
    pub fn shader_problem(&self) -> Option<&str> {
        self.shaders.problem.as_deref()
    }

    /// Why the shader fill `source` is not shown, if it is not.
    pub fn problem_of_shader(&self, source: &str) -> Option<&str> {
        self.shaders.problem_of(source)
    }

    /// See [`Shaders::picture`].
    pub(crate) fn shader(&mut self, source: &str, size: (f32, f32), scale: f32) -> Option<Image> {
        self.shaders.picture(source, size, scale, self.read_in_background)
    }

    /// Whether a video on screen is a stand-in because the others leave no memory for it.
    pub fn out_of_room(&self) -> bool {
        self.out_of_room
    }

    pub(crate) fn begin_pass(&mut self) {
        self.pass += 1;
        self.wanted.clear();
        self.out_of_room = false;
        self.stand_ins = 0;
        self.missing.clear();
        self.budget = Some(Instant::now() + RENDER_BUDGET);
        self.shaders.begin_pass();
    }

    /// Now that everything on screen is known, read the frames that there is room for again.
    pub(crate) fn end_pass(&mut self) {
        self.shaders.end_pass();
        // Videos that are no longer on screen do not hold up those that are.
        if self.read_in_background
            && let Some(worker) = &mut self.worker
        {
            worker.keep_only(&self.missing);
        }
        for (archive, hash) in std::mem::take(&mut self.wanted) {
            let bytes = self.left_out.get(&hash).copied().unwrap_or(0);
            if !self.has_room(bytes) {
                self.out_of_room = true;
            } else if let Some(worker) = &mut self.worker {
                worker.request(&archive, &hash);
            }
        }
    }

    /// Whether `bytes` fit beside the frames that the last render drew.
    fn has_room(&self, bytes: usize) -> bool {
        let shown = self.videos.values().filter(|e| e.pass == self.pass);
        shown.map(|e| e.bytes).fold(bytes, usize::saturating_add) <= self.max_bytes
    }

    /// Take in the frames and shaders that were made in the background. Returns whether there were any, and
    /// the design should be drawn again.
    pub fn new_frames(&mut self) -> bool {
        let done = self.worker.as_mut().map(Worker::finished).unwrap_or_default();
        let mut any = self.shaders.new_pictures();
        for (hash, frame) in done {
            let Some((image, len)) = self.decode_frame(&hash, frame) else {
                continue;
            };
            let bytes = image_bytes(&image, len);
            if self.has_room(bytes) {
                self.insert_video(hash, image, bytes);
                any = true;
            } else {
                // No redraw: that is what would ask for it again.
                self.left_out.insert(hash, bytes);
                self.out_of_room = true;
            }
        }
        any
    }

    /// The first frame of a video, if it is known or can be read now.
    pub fn video_frame(&mut self, hash: &str, archive: Option<&mut FigArchive>) -> Option<Image> {
        let frame = self.known_or_read_frame(hash, archive);
        if frame.is_none() {
            self.stand_ins += 1;
        }
        frame
    }

    fn known_or_read_frame(&mut self, hash: &str, archive: Option<&mut FigArchive>) -> Option<Image> {
        let key = video_key(hash);
        let (tick, pass) = (self.next_tick(), self.pass);
        if let Some(entry) = self.videos.get_mut(hash) {
            (entry.last_used, entry.pass) = (tick, pass);
            return Some(entry.image.clone());
        }
        if self.decode_failures.contains(&key) {
            return None;
        }
        let (archive, local) = archive?.media_source(hash).filter(|(a, key)| a.videos.contains_key(*key))?;
        let Some(ffmpeg) = &self.ffmpeg else {
            self.needs_ffmpeg = true;
            return None;
        };
        if self.read_in_background {
            self.missing.insert(hash.to_string());
            let worker = self.worker.get_or_insert_with(|| Worker::start(ffmpeg.clone()));
            if self.left_out.contains_key(hash) {
                self.wanted.push((archive.path.clone(), hash.to_string()));
            } else {
                worker.request(&archive.path, hash);
            }
            return None;
        }
        // The caller waits for this frame and does not draw again, so there is no loop to avoid.
        let limits = Limits { budget: self.budget, cancel: &AtomicBool::new(false) };
        let frame = first_frame(ffmpeg, archive, local, &limits);
        let (image, len) = self.decode_frame(hash, frame)?;
        let bytes = image_bytes(&image, len);
        self.insert_video(hash.to_string(), image.clone(), bytes);
        Some(image)
    }

    /// The frame and the length of its PNG.
    fn decode_frame(&mut self, hash: &str, png: Result<Vec<u8>>) -> Option<(Image, usize)> {
        // A full disk or a lack of time may pass: the next render tries again.
        if matches!(png, Err(PonteError::Io(_))) {
            return None;
        }
        let frame = png.ok().and_then(|png| Some((decode(&png)?, png.len())));
        match frame {
            Some(_) => self.decoded_count += 1,
            // Trying again would take as long and fail again.
            None => {
                self.decode_failures.insert(video_key(hash));
            }
        }
        frame
    }

    /// Frames that were drawn least recently make way.
    fn insert_video(&mut self, hash: String, image: Image, bytes: usize) {
        self.left_out.remove(&hash);
        let entry = CacheEntry {
            image,
            bytes,
            last_used: self.next_tick(),
            pass: self.pass,
        };
        if let Some(old) = self.videos.insert(hash, entry) {
            self.video_bytes = self.video_bytes.saturating_sub(old.bytes);
        }
        self.video_bytes = self.video_bytes.saturating_add(bytes);
        while self.video_bytes > self.max_bytes {
            let oldest = self.videos.iter().min_by_key(|(_, e)| e.last_used);
            let Some(oldest) = oldest.map(|(k, _)| k.clone()) else {
                break;
            };
            if let Some(removed) = self.videos.remove(&oldest) {
                self.video_bytes = self.video_bytes.saturating_sub(removed.bytes);
            }
        }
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
        let bytes = image_bytes(&image, encoded_len);
        let tick = self.next_tick();
        if let Some(old) = self.entries.insert(
            key,
            CacheEntry {
                image,
                bytes,
                last_used: tick,
                pass: 0,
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

fn image_bytes(image: &Image, encoded_len: usize) -> usize {
    let pixels = (image.width().max(0) as usize)
        .saturating_mul(image.height().max(0) as usize)
        .saturating_mul(4);
    encoded_len.max(pixels).max(1)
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
    // Skia would otherwise decode the file again each time the image is drawn.
    fits.then(|| img.make_raster_image(None, None).unwrap_or(img))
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
    fn images_are_decoded_once_and_look_the_same() {
        let mut surface = surfaces::raster_n32_premul((64, 64)).unwrap();
        let mut paint = skia_safe::Paint::default();
        for i in 0..64u8 {
            paint.set_color(SkColor::from_argb(255 - 3 * i, 4 * i, 90, 200));
            surface.canvas().draw_rect(skia_safe::Rect::from_xywh(i.into(), 0.0, 1.0, f32::from(i)), &paint);
        }
        let png = surface.image_snapshot().encode(None, skia_safe::EncodedImageFormat::PNG, None).unwrap();
        let png = png.as_bytes().to_vec();
        let cut_off = png[..png.len() * 3 / 4].to_vec();
        let drawn = |image: &Image| {
            let mut surface = surfaces::raster_n32_premul((40, 40)).unwrap();
            let to = skia_safe::Rect::from_wh(40.0, 40.0);
            surface.canvas().draw_image_rect(image, None, to, &skia_safe::Paint::default());
            surface.image_snapshot().peek_pixels().unwrap().bytes().unwrap().to_vec()
        };
        for (name, bytes) in [("png", png), ("cut off", cut_off)] {
            let image = decode(&bytes).unwrap();
            assert!(!image.is_lazy_generated(), "{name} would be decoded each time it is drawn");
            let lazy = Image::from_encoded(Data::new_copy(&bytes)).unwrap();
            assert!(drawn(&image) == drawn(&lazy), "{name}");
        }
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
