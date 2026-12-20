//! Puts a physics body back into the simulation when the game moves it somewhere valid after it
//! went NaN.
//!
//! When a body's position goes NaN (a player flung by a glitch, say), Bullet's
//! `updateSingleAabb` sees a bounding box it can't handle and sets the body to
//! `DISABLE_SIMULATION` ("Overflow in AABB, object removed from simulation"). Every way the
//! game has of waking a body is Bullet's `setActivationState`, which by design never leaves
//! that state, and respawning or teleporting a character only gives its bodies new transforms.
//! So the player's sphere stays out of the simulation for good: the player floats, falls very
//! slowly and moves slowly, and the F3 physics render draws the sphere yellow instead of white.
//! See stormworks-internals `notes/disabled-simulation.md`.
//!
//! The hook runs after `event_set_transform` is applied (on the physics thread, between
//! steps). If the body was taken out of the simulation and its new transform is finite, it is
//! put back in, at rest. Nothing in the game takes a body out of the simulation on purpose, so
//! no other body is affected.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::internals::{aob, physics};
use crate::mem::FnSlot;
use crate::tweaks::settings::toggle::ToggleBuilder;

/// `event_set_transform`'s apply: `(event, scene)`.
type ApplyFn = extern "system" fn(usize, usize);
static APPLY_FN: FnSlot<ApplyFn> = FnSlot::new();

/// Bodies put back into the simulation since the game started (for the log).
static RECOVERED: AtomicU32 = AtomicU32::new(0);

extern "system" fn apply_hook(event: usize, scene: usize) {
    APPLY_FN.get()(event, scene);
    // SAFETY: the physics step is applying this event, so the event and its object are live, and
    // it isn't using the body meanwhile (the game's own apply just wrote to it).
    unsafe {
        let Some(body) = physics::event_rigid_body(event) else { return };
        if !physics::is_stuck_with_finite_transform(body) {
            return;
        }
        physics::reactivate_at_rest(body);
    }
    let count = RECOVERED.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    crate::log::line(&format!(
        "Invalid Position Fixes: put a body back into the physics simulation ({count} so far)"
    ));
}

pub(super) fn patch<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> anyhow::Result<ToggleBuilder<'b, 'r>> {
    let addr = aob::PHYSICS_SET_TRANSFORM_APPLY.find(toggle.builder().region)?;
    // SAFETY: the pattern matches the entry of `event_set_transform`'s apply.
    let detour = unsafe { APPLY_FN.detour(addr, apply_hook)? };
    Ok(toggle.detour(detour, false))
}
