//! Shaders take turns on the GPU. A driver that compiles or draws cannot be interrupted, so a shader
//! that takes too long is left behind, with its connection to the GPU, and the next gets a new one.

use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use ponte_core::{PonteError, Result};

use crate::gpu::{open, Gpu, TOO_SLOW};
use crate::{DRAW_TIME, NO_PLACE, STACK};

/// How many shaders may be at work, with those left behind. They still take processor time, but the
/// others have to wait when there are too many.
const MAX_AT_WORK: usize = 8;
/// How long a slow shader is remembered once it is done: the machine may only have been busy.
const SLOW_FOR: Duration = Duration::from_secs(60);
/// One that is slow because it is large stops by itself after a square, and its connection stays.
const GRACE: Duration = Duration::from_millis(300);
/// How long after the last one began those that take every place count as stuck.
const STUCK_AFTER: Duration = Duration::from_secs(6);

struct Turns {
    is_taken: bool,
    at_work: usize,
    last_began: Option<Instant>,
    gpu: Option<Gpu>,
    /// Why there is no GPU. Not tried again: it would take as long and fail again.
    missing: Option<String>,
    /// Those left behind before they drew anything. At another size it would take as long.
    slow: Vec<Slow>,
}

struct Slow {
    source: String,
    /// When it was done, once it is.
    ended: Arc<OnceLock<Instant>>,
}

impl Slow {
    /// One that is still at work would only be left behind again, with another core and more memory.
    fn is_remembered(&self, now: Instant) -> bool {
        self.ended.get().is_none_or(|ended| now.duration_since(*ended) < SLOW_FOR)
    }
}

static TURNS: Mutex<Turns> =
    Mutex::new(Turns { is_taken: false, at_work: 0, last_began: None, gpu: None, missing: None, slow: Vec::new() });
static CHANGED: Condvar = Condvar::new();

fn turns() -> MutexGuard<'static, Turns> {
    TURNS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ends the turn when dropped, so that a panic does not keep it.
struct Turn;

impl Drop for Turn {
    fn drop(&mut self) {
        turns().is_taken = false;
        CHANGED.notify_all();
    }
}

/// Counts a shader at work until it is done, however that ends.
struct AtWork(Arc<OnceLock<Instant>>);

impl Drop for AtWork {
    fn drop(&mut self) {
        let _ = self.0.set(Instant::now());
        turns().at_work -= 1;
        CHANGED.notify_all();
    }
}

/// `None` if there was no turn before `until`. Fails if there may never be one.
fn wait_for_turn(until: Instant) -> Result<Option<Turn>> {
    let mut turns = turns();
    while turns.is_taken || turns.at_work >= MAX_AT_WORK {
        let now = Instant::now();
        let mut left = until.saturating_duration_since(now);
        // Without a turn, all of those at work were left behind.
        if let Some(began) = turns.last_began.filter(|_| !turns.is_taken) {
            let patience = (began + STUCK_AFTER).saturating_duration_since(now);
            if patience.is_zero() {
                return Err(PonteError::LimitExceeded(NO_PLACE.into()));
            }
            left = left.min(patience);
        }
        if now >= until {
            return Ok(None);
        }
        turns = CHANGED.wait_timeout(turns, left).unwrap_or_else(PoisonError::into_inner).0;
    }
    turns.is_taken = true;
    Ok(Some(Turn))
}

/// See [`crate::has_place`].
pub(crate) fn has_place() -> bool {
    turns().at_work < MAX_AT_WORK
}

/// See [`crate::draw`].
pub(crate) fn draw(
    source: &str,
    module: wgpu::naga::Module,
    size: (f32, f32),
    pixels: (u32, u32),
    until: Instant,
) -> Result<Option<Vec<u8>>> {
    take_turn(source, until, move |gpu, stop, has_begun| gpu.draw(module, size, pixels, stop, has_begun))
}

fn take_turn(
    source: &str,
    until: Instant,
    work: impl FnOnce(&Gpu, Instant, &AtomicBool) -> Result<Vec<u8>> + Send + 'static,
) -> Result<Option<Vec<u8>>> {
    let too_slow = || PonteError::LimitExceeded(TOO_SLOW.into());
    let Some(turn) = wait_for_turn(until)? else { return Ok(None) };
    let gpu = {
        let mut turns = turns();
        if let Some(why) = &turns.missing {
            return Err(PonteError::Unsupported(why.clone()));
        }
        let now = Instant::now();
        turns.slow.retain(|slow| slow.is_remembered(now));
        if turns.slow.iter().any(|slow| slow.source == source) {
            return Err(too_slow());
        }
        turns.gpu.take()
    };
    let gpu = match gpu.map_or_else(open, Ok) {
        Ok(gpu) => gpu,
        Err(why) => {
            turns().missing = Some(why.clone());
            return Err(PonteError::Unsupported(why));
        }
    };

    let end = Instant::now() + DRAW_TIME;
    let stop = end.min(until);
    let (send, done) = channel();
    let has_begun = Arc::new(AtomicBool::new(false));
    let begins = has_begun.clone();
    {
        let mut turns = turns();
        turns.at_work += 1;
        turns.last_began = Some(Instant::now());
    }
    let ended = Arc::new(OnceLock::new());
    let at_work = AtWork(ended.clone());
    std::thread::Builder::new().stack_size(STACK).spawn(move || {
        let at_work = at_work;
        let drawn = work(&gpu, stop, &begins);
        // One that has failed is not used again.
        let gpu = (!matches!(drawn, Err(PonteError::Unsupported(_)))).then_some(gpu);
        // First, so that it no longer counts when the next one looks.
        drop(at_work);
        let _ = send.send((gpu, drawn));
    })?;
    let drawn = match done.recv_timeout((stop + GRACE).saturating_duration_since(Instant::now())) {
        Ok((gpu, drawn)) => {
            turns().gpu = gpu;
            drawn
        }
        Err(RecvTimeoutError::Timeout) => {
            if stop == end && !has_begun.load(Ordering::Relaxed) {
                // They stay few: only so many are at work, and the others are soon forgotten.
                turns().slow.push(Slow { source: source.into(), ended });
            }
            Err(too_slow())
        }
        Err(RecvTimeoutError::Disconnected) => Err(PonteError::Render("the shader could not be compiled".into())),
    };
    drop(turn);
    match drawn {
        Ok(rgba) => Ok(Some(rgba)),
        // It did not have all of its time.
        Err(PonteError::LimitExceeded(why)) if why == TOO_SLOW && stop < end => Ok(None),
        // There is a GPU, only not for this shader.
        Err(PonteError::Unsupported(why)) => Err(PonteError::Render(why)),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(20)
    }

    /// Work that does not look at the time, as when a driver compiles.
    fn stuck(source: &str, has_drawn: bool, time: Duration) -> Result<Option<Vec<u8>>> {
        take_turn(source, soon(), move |_, _, has_begun| {
            has_begun.store(has_drawn, Ordering::Relaxed);
            std::thread::sleep(time);
            Ok(Vec::new())
        })
    }

    #[test]
    fn a_shader_that_is_stuck_is_left_behind() {
        let fine = |source: &str| take_turn(source, soon(), |_, _, _| Ok(vec![1]));
        match fine("first") {
            Err(PonteError::Unsupported(why)) => {
                assert!(std::env::var_os("PONTE_TEST_GPU").is_none(), "{why}");
                return eprintln!("skipped: {why}");
            }
            drawn => assert_eq!(drawn.unwrap(), Some(vec![1])),
        }

        let start = Instant::now();
        let long = Duration::from_secs(12);
        assert!(matches!(stuck("compiling", false, long), Err(PonteError::LimitExceeded(_))));
        assert!(start.elapsed() < DRAW_TIME + Duration::from_secs(1), "{:?}", start.elapsed());
        // It is still at work, and does not hold up the others.
        let start = Instant::now();
        assert_eq!(fine("another").unwrap(), Some(vec![1]));
        assert!(matches!(fine("compiling"), Err(PonteError::LimitExceeded(_))), "it was tried again");
        assert_eq!(turns().at_work, 1);
        let later = Instant::now() + SLOW_FOR;
        assert!(turns().slow[0].is_remembered(later), "it is still at work");
        // Only the size was too much for this one.
        assert!(matches!(stuck("large", true, long), Err(PonteError::LimitExceeded(_))));
        assert_eq!(fine("large").unwrap(), Some(vec![1]));
        assert!(start.elapsed() < long / 2, "{:?}", start.elapsed());

        // One without all of its time did nothing wrong.
        let hurried = take_turn("hurried", Instant::now() + Duration::from_millis(100), |_, _, _| {
            std::thread::sleep(Duration::from_secs(1));
            Ok(Vec::new())
        });
        assert_eq!(hurried.unwrap(), None);
        assert_eq!(fine("hurried").unwrap(), Some(vec![1]));
        // Nor do a panic or a lost connection end the turns.
        assert!(take_turn("panics", soon(), |_, _, _| panic!("on purpose")).is_err());
        let lost = take_turn("lost", soon(), |_, _, _| Err(PonteError::Unsupported("gone".into())));
        assert!(matches!(lost, Err(PonteError::Render(_))));
        assert_eq!(fine("last").unwrap(), Some(vec![1]));
        while turns().at_work > 0 {
            assert!(start.elapsed() < long * 3);
            std::thread::sleep(Duration::from_millis(50));
        }
        let is_remembered = |at| turns().slow[0].is_remembered(at);
        assert!(is_remembered(later), "the time counts from when it was done");
        assert!(!is_remembered(Instant::now() + SLOW_FOR));

        // When all places are taken for good, the others are told so instead of waiting each time.
        for i in 0..MAX_AT_WORK {
            let soon = Instant::now() + Duration::from_millis(10);
            let left = take_turn(&format!("place {i}"), soon, |_, _, _| {
                std::thread::sleep(STUCK_AFTER + Duration::from_secs(4));
                Ok(Vec::new())
            });
            assert_eq!(left.unwrap(), None);
        }
        let hurried = take_turn("hurried", Instant::now(), |_, _, _| Ok(Vec::new()));
        assert_eq!(hurried.unwrap(), None, "a place may still get free");
        let full = |drawn: Result<_>| matches!(drawn, Err(PonteError::LimitExceeded(why)) if why.contains("restart"));
        let start = Instant::now();
        assert!(full(fine("last")) && start.elapsed() < STUCK_AFTER + Duration::from_secs(1));
        let start = Instant::now();
        assert!(full(fine("last")) && start.elapsed() < Duration::from_secs(1));
        assert!(!has_place());
        while turns().at_work > 0 {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(has_place());
        assert_eq!(fine("last").unwrap(), Some(vec![1]));
    }
}
