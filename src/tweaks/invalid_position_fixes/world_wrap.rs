//! Stops the world wrapping back and forth for ever.
//!
//! The worlds wrap around, shifting everything the game tracks by a whole step when something
//! leaves a zone's central box. When the things it checks are spread across a zone's seam, no
//! shift fits them all and it shifts back and forth once a second for ever, carrying the player
//! (and, during a respawn, keeping it from finishing). A wrap that doesn't bring more things back
//! into place than it takes out is now cancelled, and so is every wrap while the world is paused
//! (the respawn screen). See stormworks-internals `notes/world-wrap.md`.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::internals::{aob, world_wrap};
use crate::mem::{ok, rd, readable, wr, FnSlot};
use crate::tweaks::settings::toggle::ToggleBuilder;

/// The wrap's application: nine pointer-sized arguments, the first the wrap's owner.
type WrapApplyFn = extern "system" fn(usize, usize, usize, usize, usize, usize, usize, usize, usize);
static WRAP_APPLY_FN: FnSlot<WrapApplyFn> = FnSlot::new();

/// Wraps cancelled since the game started (for the log).
static WRAPS_CANCELLED: AtomicU32 = AtomicU32::new(0);

#[allow(clippy::too_many_arguments)]
extern "system" fn wrap_apply_hook(
    owner: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
    a7: usize,
    a8: usize,
    a9: usize,
) {
    // SAFETY: `owner` is the game's wrap owner for this call, on the thread that owns it; every
    // read is checked, and the only write is a pending request's offset, which this call is about
    // to read.
    unsafe { cancel_useless_wraps(owner) };
    WRAP_APPLY_FN.get()(owner, a2, a3, a4, a5, a6, a7, a8, a9);
}

/// # Safety
/// `owner` must be `FUN_1406408f0`'s first argument, on the thread that calls it.
unsafe fn cancel_useless_wraps(owner: usize) {
    if !ok(owner) {
        return;
    }
    // SAFETY: as the caller's contract.
    let requests = unsafe { world_wrap::requests(owner) };
    if requests.is_empty() {
        return;
    }
    // SAFETY: as above; `game_of` checks the class before `simulating` reads it.
    let paused = unsafe { world_wrap::game_of(owner).is_some_and(|g| !world_wrap::simulating(g)) };
    let zones = unsafe { world_wrap::zones(owner) };
    for request in requests {
        let at = request + world_wrap::off::REQ_OFFSET;
        if !readable(at, 24) {
            continue;
        }
        // SAFETY: checked readable above.
        let offset: [f64; 3] = unsafe { rd(at) };
        // no shift (or one already cancelled): nothing to decide
        if offset.iter().all(|c| c.abs() < f64::MIN_POSITIVE) {
            continue;
        }
        let cancel = paused || {
            // SAFETY: `request` is one of the owner's pending requests.
            let positions = unsafe { world_wrap::record_positions(request) };
            !zones.is_empty() && !positions.is_empty() && !world_wrap::wrap_helps(&zones, &positions, offset)
        };
        if cancel {
            // SAFETY: the request's offset, checked readable above; nothing else reads it before
            // the game's apply, which runs right after on this thread.
            unsafe { wr::<[f64; 3]>(at, [0.0; 3]) };
            let n = WRAPS_CANCELLED.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            if n <= 10 || n.is_power_of_two() {
                crate::log::line(&format!(
                    "Invalid Position Fixes: cancelled a world wrap by ({}, {}, {}){} ({n} so far)",
                    offset[0],
                    offset[1],
                    offset[2],
                    if paused { " while the world is paused" } else { " that would not settle" }
                ));
            }
        }
    }
}

pub(super) fn patch<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> anyhow::Result<ToggleBuilder<'b, 'r>> {
    let addr = aob::WORLD_WRAP_APPLY.find(toggle.builder().region)?;
    // SAFETY: the pattern matches the entry of the wrap's application, nine pointer-sized
    // arguments.
    let detour = unsafe { WRAP_APPLY_FN.detour(addr, wrap_apply_hook)? };
    Ok(toggle.detour(detour, false))
}
