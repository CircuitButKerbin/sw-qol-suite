//! Which room (compartment) a point in the world is in, as the game finds it for characters and
//! other objects. Build 1.15.33.
//!
//! Each tick the world update thread looks up which room things are in with
//! `FUN_1404f34d0(system, &point, &out, &index)`: inside an object's update, the room a character
//! breathes from (a point on the character; a miss is the outside air, at altitude thin and cold),
//! and after it, the room every object is in (`FUN_140598080`). That lookup doesn't use the body's pose but a copy,
//! [`off::SYS_FORWARD`] and its inverse [`off::SYS_INVERSE`], which the body step job writes on
//! a worker thread with no ordering against the update thread. So the object's new position is
//! sometimes placed with the body's pose of the tick before, a tick's travel off. See
//! stormworks-internals `notes/tick-order-seated-character.md`.

use super::vehicle;
use super::vehicle::off::BODY_SYSTEM;
use crate::mem::{ok, rd};

/// Offsets.
pub mod off {
    /// System: `f64` 4 × 4, column-major, body space (m) → world: the body's pose when the body
    /// step last copied it (`FUN_1404f0410`).
    pub const SYS_FORWARD: usize = 0x508;
    /// System: its inverse, what the lookup places points with.
    pub const SYS_INVERSE: usize = 0x588;
    /// [`super::super::aob::CHARACTER_ROOM_CALL`]: where its `call` is.
    pub const CHARACTER_ROOM_CALL_AT: usize = 0x13;
}

/// `point` moved so that the lookup's copy of the body's pose places it where the body's
/// current pose does: `forward(copy) · current⁻¹ · point`. `None` when either can't be read or
/// isn't a rigid transform (the point is then left alone).
///
/// # Safety
/// `system` must be a body's system, called on the world update thread (which writes the
/// body's current pose).
#[must_use]
pub unsafe fn place_with_current_pose(system: usize, point: [f64; 3]) -> Option<[f64; 3]> {
    // called for every lookup the fix changes (objects × bodies, every tick): no system calls
    if !ok(system) {
        return None;
    }
    let body = system.checked_sub(BODY_SYSTEM)?;
    let now = vehicle::body_to_world_live(body)?;
    let copy: [f64; 16] = rd(system + off::SYS_FORWARD);
    if !copy.iter().all(|x| x.is_finite()) || !rigid(&now) {
        return None;
    }
    // into body space with the current pose (its rotation's inverse is its transpose)
    let d = [0, 1, 2].map(|i| point[i] - now[12 + i]);
    let local = [0, 1, 2].map(|k| now[k * 4] * d[0] + now[k * 4 + 1] * d[1] + now[k * 4 + 2] * d[2]);
    // and out again with the copy
    Some([0, 1, 2].map(|i| copy[i] * local[0] + copy[4 + i] * local[1] + copy[8 + i] * local[2] + copy[12 + i]))
}

/// Whether `m`'s rotation is orthonormal (a body's pose has no scale).
fn rigid(m: &[f64; 16]) -> bool {
    (0..3).all(|a| {
        (0..3).all(|b| {
            let dot: f64 = (0..3).map(|i| m[a * 4 + i] * m[b * 4 + i]).sum();
            (dot - if a == b { 1.0 } else { 0.0 }).abs() < 1e-3
        })
    })
}

#[cfg(test)]
mod tests {
    use super::rigid;

    #[test]
    fn a_rotation_is_rigid_and_a_scale_is_not() {
        let (c, s) = (0.6, 0.8);
        let rot = [c, 0.0, -s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 5.0, 6.0, 7.0, 1.0];
        assert!(rigid(&rot));
        let mut scaled = rot;
        scaled[0] *= 2.0;
        assert!(!rigid(&scaled));
    }
}
