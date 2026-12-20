//! Stops a character's momentum when it is respawned or teleported.
//!
//! A respawn or teleport moves a character's three physics bodies (`event_set_transform`) but
//! keeps their velocity, so a character flung fast enough flies on from the spawn point. When the
//! character's set-position moves its sphere more than [`respawn::TELEPORT_DISTANCE`] from where
//! the body is, the game's own zero-velocity events are queued for the bodies right after their
//! new transforms.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::internals::{aob, respawn};
use crate::mem::{ok, rd, readable, FnSlot};
use crate::tweaks::settings::toggle::ToggleBuilder;

/// A character's set-position: `(character, world, &f64×3)`.
type SetPositionFn = extern "system" fn(usize, usize, usize);
static SET_POSITION_FN: FnSlot<SetPositionFn> = FnSlot::new();

/// The game's velocity event creators: `(world, physics object, &f32×3)`.
type SetVelocityFn = extern "system" fn(usize, usize, *const [f32; 3]);
static SET_LINEAR_FN: FnSlot<SetVelocityFn> = FnSlot::new();
static SET_ANGULAR_FN: FnSlot<SetVelocityFn> = FnSlot::new();

/// Characters stopped since the game started (for the log).
static STOPPED: AtomicU32 = AtomicU32::new(0);

extern "system" fn set_position_hook(character: usize, world: usize, position: usize) {
    let teleport = ok(position) && readable(position, 24) && {
        // SAFETY: the game's new position for this call, checked readable; the character is
        // the one the game is moving, so it is live for the call.
        let (to, from) = unsafe { (rd::<[f64; 3]>(position), respawn::sphere_position(character)) };
        respawn::is_teleport(from, to)
    };
    SET_POSITION_FN.get()(character, world, position);
    if !teleport || !ok(world) {
        return;
    }
    let (Some(linear), Some(angular)) = (SET_LINEAR_FN.try_get(), SET_ANGULAR_FN.try_get()) else { return };
    let zero = [0.0f32; 3];
    // SAFETY: as above; the events go on the same world's queue as the transforms the game just
    // queued, from the same thread, so they are applied right after them.
    for obj in unsafe { respawn::bodies(character) } {
        linear(world, obj, &raw const zero);
        angular(world, obj, &raw const zero);
    }
    let count = STOPPED.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    if count <= 20 {
        crate::log::line(&format!("Invalid Position Fixes: stopped a teleported character ({count} so far)"));
    }
}

pub(super) fn patch<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> anyhow::Result<ToggleBuilder<'b, 'r>> {
    let region = toggle.builder().region;
    // SAFETY: the patterns match the entries of the two velocity event creators,
    // `(world, object, &f32×3)`.
    unsafe {
        SET_LINEAR_FN.set(aob::PHYSICS_SET_LINEAR_VELOCITY.find(region)?);
        SET_ANGULAR_FN.set(aob::PHYSICS_SET_ANGULAR_VELOCITY.find(region)?);
    }
    let set_position = aob::CHARACTER_SET_POSITION.find(region)?;
    // SAFETY: the pattern matches the entry of the character's set-position,
    // `(character, world, &f64×3)`.
    let detour = unsafe { SET_POSITION_FN.detour(set_position, set_position_hook)? };
    Ok(toggle.detour(detour, false))
}
