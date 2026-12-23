//! Shaders take turns on the GPU. A driver that compiles or draws cannot be interrupted, so a shader
//! that takes too long is left behind, with its connection to the GPU, and the next gets a new one.

use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use ponte_core::{PonteError, Result};

use crate::gpu::{open, Gpu, TOO_SLOW};
use crate::{DRAW_TIME, STACK};

/// How many shaders may be at work, with those left behind. They still take processor time.
const MAX_AT_WORK: usize = 3;
/// How many slow shaders are remembered.
const MAX_SLOW: usize = 64;

struct Turns {
    is_taken: bool,
    at_work: usize,
    gpu: Option<Gpu>,
    /// Why there is no GPU. Not tried again: it would take as long and fail again.
    missing: Option<String>,
    /// Those left behind. At another size, compiling them would take as long.
    slow: Vec<String>,
}

static TURNS: Mutex<Turns> =
    Mutex::new(Turns { is_taken: false, at_work: 0, gpu: None, missing: None, slow: Vec::new() });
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
struct AtWork;

impl Drop for AtWork {
    fn drop(&mut self) {
        turns().at_work -= 1;
        CHANGED.notify_all();
    }
}

/// `None` if there was no turn before `until`.
fn wait_for_turn(until: Instant) -> Option<Turn> {
    let mut turns = turns();
    while turns.is_taken || turns.at_work >= MAX_AT_WORK {
        let left = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
        turns = CHANGED.wait_timeout(turns, left).unwrap_or_else(PoisonError::into_inner).0;
    }
    turns.is_taken = true;
    Some(Turn)
}

/// See [`crate::draw`].
pub(crate) fn draw(
    source: &str,
    module: wgpu::naga::Module,
    size: (f32, f32),
    pixels: (u32, u32),
    until: Instant,
) -> Result<Option<Vec<u8>>> {
    let too_slow = || PonteError::LimitExceeded(TOO_SLOW.into());
    let Some(turn) = wait_for_turn(until) else { return Ok(None) };
    let gpu = {
        let mut turns = turns();
        if let Some(why) = &turns.missing {
            return Err(PonteError::Unsupported(why.clone()));
        }
        if turns.slow.iter().any(|s| s == source) {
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
    turns().at_work += 1;
    let at_work = AtWork;
    std::thread::Builder::new().stack_size(STACK).spawn(move || {
        let _at_work = at_work;
        let drawn = gpu.draw(module, size, pixels, stop);
        // One that has failed is not used again.
        let gpu = (!matches!(drawn, Err(PonteError::Unsupported(_)))).then_some(gpu);
        let _ = send.send((gpu, drawn));
    })?;
    let drawn = match done.recv_timeout(stop.saturating_duration_since(Instant::now())) {
        Ok((gpu, drawn)) => {
            turns().gpu = gpu;
            drawn
        }
        Err(RecvTimeoutError::Timeout) => {
            if stop == end {
                let slow = &mut turns().slow;
                slow.truncate(MAX_SLOW - 1);
                slow.insert(0, source.into());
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
