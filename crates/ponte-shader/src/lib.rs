//! Fills written in WGSL: checks them, limits the work they can do, and draws them on the GPU.
//!
//! A design file can come from anyone, so its shaders are not trusted. They get no textures,
//! buffers or extensions, and [`limit`] puts a budget on their loops before a driver sees them.

mod gpu;
mod growth;
mod limit;
mod nesting;

use std::time::Instant;

use ponte_core::{PonteError, Result};

/// The largest width or height of a picture, in pixels.
pub const MAX_SIDE: u32 = 2048;
/// Going through the deepest code allowed takes more than the 2 MB that threads normally have.
const STACK: usize = 128 * 1024 * 1024;

/// Whether `source` is a fill that Ponte can draw. The error says what is wrong, and where.
pub fn check(source: &str) -> Result<()> {
    with_stack(|| limit::limited(source).map(drop))
}

/// Draw a fill of `size` points as `pixels`, in RGBA with premultiplied alpha.
///
/// Fails with [`PonteError::Unsupported`] without a GPU, [`PonteError::InvalidArgument`] if the
/// shader is wrong, and [`PonteError::LimitExceeded`] if it does too much or `until` has passed.
pub fn draw(source: &str, size: (f32, f32), pixels: (u32, u32), until: Instant) -> Result<Vec<u8>> {
    with_stack(|| gpu::draw(source, size, pixels, until))
}

/// Run `work` on a thread of its own. If it panics, that is an error like any other.
fn with_stack<T: Send>(work: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(STACK).spawn_scoped(scope, work)?;
        thread.join().unwrap_or_else(|_| Err(PonteError::Render("the shader could not be compiled".into())))
    })
}
