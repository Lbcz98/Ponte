use std::collections::HashMap;
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ponte_core::{PonteError, Result};
use ponte_shader::{draw, has_place, MAX_SIDE, NO_PLACE};
use skia_safe::{images, AlphaType, ColorType, Data, Image, ImageInfo};

const MAX_BYTES: usize = 256 * 1024 * 1024;
/// How long one that is drawn in the background waits for its turn.
const BACKGROUND_WAIT: Duration = Duration::from_secs(60);
/// For all the shaders of one render that waits for them.
const RENDER_BUDGET: Duration = Duration::from_secs(10);
/// What was not drawn for this many renders makes way. More than one, because the canvas and the
/// windows of the app take turns.
const KEPT_PASSES: u64 = 8;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    source: Arc<str>,
    /// In points, as the bits of the numbers.
    size: [u32; 2],
    pixels: (u32, u32),
}

impl Key {
    /// Zooming draws a new picture only at each doubling.
    fn new(source: &str, w: f32, h: f32, scale: f32) -> Option<Self> {
        let long = w.max(h);
        if !(w > 0.0 && h > 0.0 && long.is_finite() && scale > 0.0 && scale.is_finite()) {
            return None;
        }
        // A scale that is a hair over 1 is still 1.
        let step = (scale.log2() - 0.01).ceil().exp2().min(MAX_SIDE as f32 / long);
        let pixels = [w, h].map(|side| (side * step).round().clamp(1.0, MAX_SIDE as f32) as u32);
        Some(Self { source: source.into(), size: [w, h].map(f32::to_bits), pixels: (pixels[0], pixels[1]) })
    }

    /// `None` if other shaders took the time until then.
    fn draw(&self, until: Instant) -> Result<Option<Vec<u8>>> {
        let [w, h] = self.size.map(f32::from_bits);
        draw(&self.source, (w, h), self.pixels, until)
    }

    fn bytes(&self) -> usize {
        self.pixels.0 as usize * self.pixels.1 as usize * 4
    }
}

struct Entry {
    /// Or why there is none. Trying again would fail again, except after [`NO_PLACE`].
    picture: std::result::Result<Image, String>,
    /// The last render that wanted it.
    pass: u64,
}

impl Entry {
    fn had_no_place(&self) -> bool {
        self.picture.as_ref().is_err_and(|why| *why == PonteError::LimitExceeded(NO_PLACE.into()).to_string())
    }
}

struct Job {
    done: Receiver<(Key, Result<Option<Vec<u8>>>)>,
    /// Those that are not done.
    left: Vec<Key>,
}

/// The pictures of shader fills.
#[derive(Default)]
pub(crate) struct Shaders {
    entries: HashMap<Key, Entry>,
    wanted: Vec<Key>,
    job: Option<Job>,
    pass: u64,
    until: Option<Instant>,
    /// Why the current render lacks a shader, for the first one.
    pub problem: Option<String>,
}

impl Shaders {
    pub fn begin_pass(&mut self) {
        self.forget_those_without_a_place(has_place);
        self.pass += 1;
        self.wanted.clear();
        self.problem = None;
        self.until = Some(Instant::now() + RENDER_BUDGET);
    }

    pub fn end_pass(&mut self) {
        let oldest = self.pass.saturating_sub(KEPT_PASSES);
        self.entries.retain(|_, e| e.picture.is_ok() || e.pass >= oldest);
        if self.job.is_some() || self.wanted.is_empty() {
            return;
        }
        let left = std::mem::take(&mut self.wanted);
        // Goes on only when the pictures are taken in: a window that is not shown takes none.
        let (send, done) = sync_channel(1);
        let keys = left.clone();
        std::thread::spawn(move || {
            for key in keys {
                let drawn = key.draw(Instant::now() + BACKGROUND_WAIT);
                if send.send((key, drawn)).is_err() {
                    return;
                }
            }
        });
        self.job = Some(Job { done, left });
    }

    pub fn is_drawing(&self) -> bool {
        self.job.is_some()
    }

    /// Take in what was drawn in the background. Returns whether to draw the design again.
    pub fn new_pictures(&mut self) -> bool {
        let mut any = self.forget_those_without_a_place(has_place);
        let Some(mut job) = self.job.take() else { return any };
        loop {
            match job.done.try_recv() {
                Ok((key, drawn)) => {
                    job.left.retain(|k| *k != key);
                    // Without a turn, the next render asks for it again.
                    if let Some(drawn) = drawn.transpose() {
                        self.insert(key, drawn.map_err(|e| e.to_string()), KEPT_PASSES);
                    }
                    any = true;
                }
                Err(TryRecvError::Empty) => {
                    self.job = Some(job);
                    return any;
                }
                Err(TryRecvError::Disconnected) => {
                    for key in job.left {
                        self.insert(key, Err("drawing the shader failed".into()), KEPT_PASSES);
                    }
                    // The design may want others by now.
                    return true;
                }
            }
        }
    }

    /// Whether there are some that will be tried again once there is a place on the GPU.
    pub fn lacks_a_place(&self) -> bool {
        self.entries.values().any(Entry::had_no_place)
    }

    /// Once there is a place, so that they are tried again. Returns whether there were any.
    fn forget_those_without_a_place(&mut self, has_place: impl FnOnce() -> bool) -> bool {
        let is_over = self.lacks_a_place() && has_place();
        if is_over {
            self.entries.retain(|_, e| !e.had_no_place());
        }
        is_over
    }

    /// The picture of a fill of `w` x `h` points, shown at `scale` pixels per point. In the
    /// background, one of another size stands in until it is there.
    pub fn picture(&mut self, source: &str, (w, h): (f32, f32), scale: f32, background: bool) -> Option<Image> {
        let key = Key::new(source, w, h, scale)?;
        if !self.entries.contains_key(&key) {
            if background {
                if !self.wanted.contains(&key) {
                    self.wanted.push(key.clone());
                }
                let same = self.entries.iter_mut().filter(|(k, e)| k.source == key.source && e.picture.is_ok());
                let (_, entry) = same.max_by_key(|(_, e)| e.pass)?;
                entry.pass = self.pass;
                return entry.picture.clone().ok();
            }
            let until = self.until.unwrap_or_else(|| Instant::now() + RENDER_BUDGET);
            let Some(drawn) = key.draw(until).transpose() else {
                self.problem.get_or_insert_with(|| "other shaders took all the time there was: try again".into());
                return None;
            };
            // Nothing else is on screen here, only what this render draws.
            self.insert(key.clone(), drawn.map_err(|e| e.to_string()), 1);
        }
        let entry = self.entries.get_mut(&key)?;
        entry.pass = self.pass;
        match &entry.picture {
            Ok(image) => Some(image.clone()),
            Err(why) => {
                self.problem.get_or_insert_with(|| why.clone());
                None
            }
        }
    }

    /// Why the shader `source` is not shown, if it is not.
    pub fn problem_of(&self, source: &str) -> Option<&str> {
        let same = self.entries.iter().filter(|(k, _)| *k.source == *source);
        same.max_by_key(|(_, e)| e.pass)?.1.picture.as_ref().err().map(String::as_str)
    }

    /// What was drawn in the last `kept` renders stays.
    fn insert(&mut self, key: Key, drawn: std::result::Result<Vec<u8>, String>, kept: u64) {
        let mut picture = drawn.and_then(|rgba| {
            let size = (key.pixels.0 as i32, key.pixels.1 as i32);
            let info = ImageInfo::new(size, ColorType::RGBA8888, AlphaType::Premul, None);
            images::raster_from_data(&info, Data::new_copy(&rgba), key.pixels.0 as usize * 4)
                .ok_or_else(|| "there is no memory for the shader".to_string())
        });
        if picture.is_ok() && !self.make_room(key.bytes(), kept) {
            picture = Err("too many shaders to show at once".into());
        }
        self.entries.insert(key, Entry { picture, pass: self.pass });
    }

    /// Only what is not on screen makes way: anything else would be drawn again, without end.
    fn make_room(&mut self, bytes: usize, kept: u64) -> bool {
        loop {
            let pictures = self.entries.iter().filter(|(_, e)| e.picture.is_ok());
            if pictures.clone().map(|(k, _)| k.bytes()).sum::<usize>() + bytes <= MAX_BYTES {
                return true;
            }
            let oldest = pictures.min_by_key(|(_, e)| e.pass).filter(|(_, e)| e.pass + kept <= self.pass);
            let Some(oldest) = oldest.map(|(k, _)| k.clone()) else { return false };
            self.entries.remove(&oldest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shader_that_had_no_place_is_tried_again() {
        // This one fails for another reason once it is tried, with or without a GPU.
        let source = "nonsense";
        let had_no_place = || {
            let mut shaders = Shaders::default();
            shaders.begin_pass();
            let why = PonteError::LimitExceeded(NO_PLACE.into()).to_string();
            shaders.insert(Key::new(source, 9.0, 9.0, 1.0).unwrap(), Err(why), 1);
            assert!(shaders.picture(source, (9.0, 9.0), 1.0, false).is_none());
            assert!(shaders.problem.as_ref().unwrap().contains("restart Ponte"));
            shaders.end_pass();
            shaders
        };

        let mut shaders = had_no_place();
        shaders.begin_pass();
        shaders.picture(source, (9.0, 9.0), 1.0, false);
        assert!(shaders.problem.as_ref().unwrap().contains("line 1"), "{:?}", shaders.problem);

        // Nothing else would draw the canvas again.
        let mut shaders = had_no_place();
        assert!(shaders.lacks_a_place());
        assert!(shaders.new_pictures());
        assert!(!shaders.new_pictures(), "only once");
        assert!(!shaders.lacks_a_place());

        // Until then it stays as it is. Otherwise the canvas would be drawn again and again.
        let mut shaders = had_no_place();
        assert!(!shaders.forget_those_without_a_place(|| false));
        assert!(shaders.lacks_a_place());
    }
}
