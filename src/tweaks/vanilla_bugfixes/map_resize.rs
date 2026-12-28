//! Makes the map screen follow the window when it is resized while the map is open.
//!
//! OpenGL keeps drawing into the area it was last told to (`glViewport`), whatever the window's
//! size becomes. The game only sets it to the window's size in the part of the frame that draws
//! the 3D scene, and it leaves that part out while the map covers it. So after a resize the map,
//! and the UI over it, are laid out for the window's new shape but still drawn into the old
//! area: stretched, and cut off or not filling the window, until the map is closed. Here the
//! area is set at the start of every frame, to the size the game itself keeps for the window.

use hudhook::windows::Win32::Graphics::OpenGL::glViewport;

use crate::internals::{aob, gl_window};
use crate::mem::FnSlot;
use crate::tweaks::settings::toggle::ToggleBuilder;

/// `render_frame_main`: `(simulation, window, _, _, _, _)`, on the render thread.
type RenderFrameFn = extern "system" fn(usize, usize, usize, usize, usize, usize);
static RENDER_FRAME_FN: FnSlot<RenderFrameFn> = FnSlot::new();

extern "system" fn render_frame_hook(sim: usize, gl: usize, a3: usize, a4: usize, a5: usize, a6: usize) {
    // SAFETY: `gl` is the window the game is about to draw this frame to; its OpenGL context is
    // the current one on this thread.
    unsafe {
        if let Some([width, height]) = gl_window::size(gl) {
            glViewport(0, 0, width, height);
        }
    }
    RENDER_FRAME_FN.get()(sim, gl, a3, a4, a5, a6);
}

pub(super) fn patch<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> anyhow::Result<ToggleBuilder<'b, 'r>> {
    let addr = aob::RENDER_FRAME.find(toggle.builder().region)?;
    // SAFETY: the pattern matches the entry of `render_frame_main`, which takes six
    // pointer-sized arguments and returns nothing.
    let detour = unsafe { RENDER_FRAME_FN.detour(addr, render_frame_hook)? };
    Ok(toggle.detour(detour, false))
}
