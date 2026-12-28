//! The game's window as its renderer sees it (the second argument of most render functions).
//!
//! Offsets are for 1.15.33.

use crate::mem::{ok, rd};

pub mod off {
    /// `u32` each: width and height of the window's client area in pixels, at least 1. Updated
    /// from `GetClientRect` when the window changes size (`0x14021e740`), along with the aspect
    /// ratio at `+0x2e0`.
    pub const GL_WIDTH: usize = 0x2d0;
    pub const GL_HEIGHT: usize = 0x2d4;
}

/// Width and height of the window `gl` in pixels, or `None` if they can't be a window's.
///
/// # Safety
/// `gl` must be the window the game is rendering to, during that render call.
#[must_use]
pub unsafe fn size(gl: usize) -> Option<[i32; 2]> {
    /// More than any window: OpenGL implementations stop at 16384 or 32768.
    const MAX: i32 = 1 << 16;
    if !ok(gl) {
        return None;
    }
    let size: [i32; 2] = [rd(gl + off::GL_WIDTH), rd(gl + off::GL_HEIGHT)];
    size.iter().all(|s| (1..=MAX).contains(s)).then_some(size)
}
