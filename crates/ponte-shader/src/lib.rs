//! Fills written in WGSL: checks them, limits the work they can do, and draws them on the GPU.
//!
//! A design file can come from anyone, so its shaders are not trusted. They get no textures,
//! buffers or extensions, and [`limit`] puts a budget on their loops before a driver sees them.

mod gpu;
mod growth;
mod limit;
mod nesting;
mod turn;

use std::time::{Duration, Instant};

use ponte_core::{PonteError, Result};

/// The largest width or height of a picture, in pixels.
pub const MAX_SIDE: u32 = 2048;
/// Going through the deepest code allowed takes more than the 2 MB that threads normally have.
const STACK: usize = 128 * 1024 * 1024;

/// Whether `source` is a fill that Ponte can draw. The error says what is wrong, and where.
pub fn check(source: &str) -> Result<()> {
    with_stack(|| limit::limited(source).map(drop))
}

/// The time that a shader has to be compiled and drawn, once it is its turn on the GPU.
pub const DRAW_TIME: Duration = Duration::from_secs(3);

/// Why [`draw`] fails while others that are left behind take every place on the GPU. They may only be
/// slow, so this is over once there [is a place](has_place).
pub const NO_PLACE: &str = "too many shaders are stuck on the GPU: if this stays, restart Ponte";

/// Whether there is a place for another shader on the GPU, now or after the one whose turn it is.
pub fn has_place() -> bool {
    turn::has_place()
}

/// Draw a fill of `size` points as `pixels`, in RGBA with premultiplied alpha.
///
/// `None` if `until` passed first because of other shaders: it can be tried again.
///
/// Fails with [`PonteError::Unsupported`] without a GPU, [`PonteError::InvalidArgument`] if the
/// shader is wrong, and [`PonteError::LimitExceeded`] if it does too much, takes [`DRAW_TIME`], or has
/// [`NO_PLACE`].
pub fn draw(source: &str, size: (f32, f32), pixels: (u32, u32), until: Instant) -> Result<Option<Vec<u8>>> {
    let sides = 1..=MAX_SIDE;
    if !sides.contains(&pixels.0) || !sides.contains(&pixels.1) || !size.0.is_finite() || !size.1.is_finite() {
        return Err(PonteError::InvalidArgument("a shader cannot be drawn at this size".into()));
    }
    let module = with_stack(|| limit::limited(source))?;
    turn::draw(source, module, size, pixels, until)
}

/// Run `work` on a thread of its own. If it panics, that is an error like any other.
fn with_stack<T: Send>(work: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(STACK).spawn_scoped(scope, work)?;
        thread.join().unwrap_or_else(|_| Err(PonteError::Render("the shader could not be compiled".into())))
    })
}
