//! What respawning a character touches: the character's set-position, which moves its physics
//! bodies but keeps their velocity, and the backlog of addon events a stalled respawn leaves
//! behind. stormworks-internals `notes/respawn-stall.md`.
//!
//! Offsets are for 1.15.33.

use super::physics;
use crate::mem::{ok, rd, readable};

pub mod off {
    /// Character (`c_scene_object_character`): its three physics objects, the upper capsule, the
    /// lower capsule and the foot sphere (`mm_physics_scene_object_*`).
    pub const CHAR_CAPSULE: usize = 0x478;
    pub const CHAR_CAPSULE_LOW: usize = 0x480;
    pub const CHAR_SPHERE: usize = 0x488;
    /// Physics object (`mm_physics_scene_object_*`): `f32 × 3`, the linear velocity the game
    /// last set (`event_set_linear_velocity` writes it; the gravity field reads it).
    pub const OBJ_LINEAR_VELOCITY: usize = 0x98;
    /// `btRigidBody`: `f64 × 3`, the origin of its world transform (the transform's rows are
    /// three `f64 × 4`, then the origin).
    pub const RB_ORIGIN: usize = super::physics::off::RB_WORLD_TRANSFORM + 0x60;

    /// Record in a group the addon/mission code moves (`FUN_1406408f0`'s loop): pointer to the
    /// thing that owns the record's physics, or null when it has none.
    pub const MOVE_RECORD_OWNER: usize = 0xe0;
    /// That owner: pointer to the object the move is applied to (`FUN_14052d4e0`'s first
    /// argument).
    pub const MOVE_OWNER_OBJECT: usize = 0x8;
    /// How much of that object `FUN_14052d4e0` touches: it adds the offset to the `f64`s at
    /// `+0x1f0..+0x200` and `+0x270..+0x280`, then walks a list whose `u32` count is at `+0x10`
    /// (so an all-zero object is moved without effect).
    pub const MOVE_OBJECT_SIZE: usize = 0x290;
}

/// How far a set-position must move a character's sphere from where its body is for it to count
/// as a teleport (a respawn, a Lua `setPlayerPos`, the server moving a client), not the game
/// keeping the character with something that moves it (a seat, a ladder) a step at a time.
/// A seat in the fastest vehicle moves a few metres a step.
pub const TELEPORT_DISTANCE: f64 = 100.0;

/// The three physics objects of `character` (upper capsule, lower capsule, foot sphere), those
/// that exist.
///
/// # Safety
/// `character` must be a live `c_scene_object_character`.
#[must_use]
pub unsafe fn bodies(character: usize) -> Vec<usize> {
    if !ok(character) || !readable(character, off::CHAR_SPHERE + 8) {
        return vec![];
    }
    [off::CHAR_CAPSULE, off::CHAR_CAPSULE_LOW, off::CHAR_SPHERE]
        .into_iter()
        // SAFETY: inside the character checked readable above.
        .map(|o| unsafe { rd::<usize>(character + o) })
        .filter(|&obj| ok(obj))
        .collect()
}

/// Where `character`'s foot sphere body is now, if it has one with a finite position. This is
/// where it really is: the character's own position (`+0x68`) is set before the physics has
/// moved the body there.
///
/// # Safety
/// `character` must be a live `c_scene_object_character`. The body's origin is read while the
/// physics thread may be stepping it; a torn read only matters to [`is_teleport`]'s margin.
#[must_use]
pub unsafe fn sphere_position(character: usize) -> Option<[f64; 3]> {
    if !ok(character) || !readable(character, off::CHAR_SPHERE + 8) {
        return None;
    }
    // SAFETY: checked readable above.
    let obj = unsafe { rd::<usize>(character + off::CHAR_SPHERE) };
    if !ok(obj) || !readable(obj, physics::off::OBJ_RIGID_BODY + 8) {
        return None;
    }
    // SAFETY: checked readable above.
    let rb = unsafe { rd::<usize>(obj + physics::off::OBJ_RIGID_BODY) };
    if !ok(rb) || !readable(rb, off::RB_ORIGIN + 24) {
        return None;
    }
    // SAFETY: checked readable above.
    let p: [f64; 3] = unsafe { rd(rb + off::RB_ORIGIN) };
    p.iter().all(|c| c.is_finite()).then_some(p)
}

/// Whether moving a character whose body is at `from` (if known) to `to` is a teleport. A body
/// whose position isn't known or isn't finite (NaN after a fling) counts as far away.
#[must_use]
pub fn is_teleport(from: Option<[f64; 3]>, to: [f64; 3]) -> bool {
    if !to.iter().all(|c| c.is_finite()) {
        return false; // the game refuses these itself
    }
    let Some(from) = from else { return true };
    let d2: f64 = (0..3).map(|a| (to[a] - from[a]).powi(2)).sum();
    // both points are finite here (`to` checked above, `from` by `sphere_position`)
    d2 > TELEPORT_DISTANCE * TELEPORT_DISTANCE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teleports() {
        // the respawn seen: body ~1e13 m out, sent to the spawn point
        assert!(is_teleport(Some([-9.7e12, 2.5e10, -8.3e12]), [191_943.4, 24.9, -0.5]));
        assert!(is_teleport(None, [0.0, 0.0, 0.0]));
        assert!(is_teleport(Some([0.0, 0.0, 0.0]), [150.0, 0.0, 0.0]));
    }

    #[test]
    fn ordinary_moves() {
        assert!(!is_teleport(Some([1000.0, 20.0, 5.0]), [1003.0, 20.0, 5.0]));
        assert!(!is_teleport(Some([0.0, 0.0, 0.0]), [f64::NAN, 0.0, 0.0]));
    }
}
