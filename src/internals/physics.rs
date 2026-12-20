//! The game's physics objects and the Bullet rigid bodies under them (double-precision Bullet,
//! statically linked). stormworks-internals `notes/physics.md` (the rigid body's fields) and
//! `notes/disabled-simulation.md` (activation states, why a body gets stuck).
//!
//! Offsets are for 1.15.32. The rigid body's are Bullet's own (`btCollisionObject` is `0x330`
//! bytes in this build), and only move if the game changes its Bullet version.

use crate::mem::{ok, rd, wr};

pub mod off {
    /// `mm_physics_scene::event*`: the physics object the event is about.
    pub const EVT_OBJECT: usize = 0x8;

    /// Physics object (`mm_physics_scene_object_*`): `btRigidBody*`, null until the physics
    /// step has created it.
    pub const OBJ_RIGID_BODY: usize = 0xb8;

    /// `btTransform` (3 rows of `f64 × 4`, then the origin as `f64 × 4`): where the body is.
    pub const RB_WORLD_TRANSFORM: usize = 0x10;
    /// `btTransform`: where it is between steps. Bullet sets it from the world transform and the
    /// velocities in each step it simulates the body.
    pub const RB_INTERPOLATION_TRANSFORM: usize = 0x90;
    /// `btVector3` (`f64 × 4`): linear velocity used with the interpolation transform.
    pub const RB_INTERPOLATION_LINEAR_VELOCITY: usize = 0x110;
    /// `btVector3`: angular velocity used with the interpolation transform.
    pub const RB_INTERPOLATION_ANGULAR_VELOCITY: usize = 0x130;
    /// `i32` collision flags; bit 0 static, bit 1 kinematic.
    pub const RB_COLLISION_FLAGS: usize = 0x1a0;
    /// `i32` activation state (see [`super::state`]).
    pub const RB_ACTIVATION_STATE: usize = 0x1b0;
    /// `f64` time the body has been still, towards going to sleep.
    pub const RB_DEACTIVATION_TIME: usize = 0x1b8;
    /// `btVector3`: linear velocity.
    pub const RB_LINEAR_VELOCITY: usize = 0x390;
    /// `btVector3`: angular velocity.
    pub const RB_ANGULAR_VELOCITY: usize = 0x3b0;
    /// `btVector3`: force accumulated for the next step.
    pub const RB_TOTAL_FORCE: usize = 0x460;
    /// `btVector3`: torque accumulated for the next step.
    pub const RB_TOTAL_TORQUE: usize = 0x480;
    /// `btVector3`: the solver's change to the linear velocity.
    pub const RB_DELTA_LINEAR_VELOCITY: usize = 0x520;
    /// `btVector3`: the solver's change to the angular velocity.
    pub const RB_DELTA_ANGULAR_VELOCITY: usize = 0x540;
    /// `btVector3`: split-impulse position correction, linear.
    pub const RB_PUSH_VELOCITY: usize = 0x5a0;
    /// `btVector3`: split-impulse position correction, angular.
    pub const RB_TURN_VELOCITY: usize = 0x5c0;
}

/// Bullet's activation states (`btCollisionObject::m_activationState1`), and the colour the
/// F3 physics debug render draws each in.
pub mod state {
    /// Simulated (white).
    pub const ACTIVE: i32 = 1;
    /// Simulated and never put to sleep (red): the game's character capsules.
    pub const DISABLE_DEACTIVATION: i32 = 4;
    /// Left out of the simulation (yellow). Bullet sets it when a body's bounding box overflows,
    /// which a NaN position does, and nothing in the game ever clears it.
    pub const DISABLE_SIMULATION: i32 = 5;
}

/// Collision flags that make a body static or kinematic: neither is simulated.
const STATIC_OR_KINEMATIC: i32 = 0b11;

/// The rigid body an `mm_physics_scene` event is about, if it has one yet.
///
/// # Safety
/// `event` must be a live `mm_physics_scene::event`.
#[must_use]
pub unsafe fn event_rigid_body(event: usize) -> Option<usize> {
    let object = rd::<usize>(event + off::EVT_OBJECT);
    if !ok(object) {
        return None;
    }
    let body = rd::<usize>(object + off::OBJ_RIGID_BODY);
    ok(body).then_some(body)
}

/// Whether `body` is a dynamic body Bullet took out of the simulation (an AABB overflow) and
/// that now has a finite place it could be simulated from.
///
/// # Safety
/// `body` must be a live `btRigidBody`.
#[must_use]
pub unsafe fn is_stuck_with_finite_transform(body: usize) -> bool {
    if rd::<i32>(body + off::RB_COLLISION_FLAGS) & STATIC_OR_KINEMATIC != 0
        || rd::<i32>(body + off::RB_ACTIVATION_STATE) != state::DISABLE_SIMULATION
    {
        return false;
    }
    // three basis rows and the origin, each x, y, z (the fourth double is padding)
    (0..4).all(|row| {
        let at = body + off::RB_WORLD_TRANSFORM + row * 0x20;
        (0..3).all(|i| rd::<f64>(at + i * 8).is_finite())
    })
}

/// Puts a body Bullet took out of the simulation back into it, at rest where it now is:
/// Bullet's `forceActivationState(ACTIVE_TAG)`, which nothing in the game calls, with every
/// velocity, accumulated force and correction cleared (they are what went NaN) and the
/// interpolation transform set to the world transform. The next step puts its new bounding box
/// into the broadphase.
///
/// # Safety
/// `body` must be a live, dynamic `btRigidBody` that the physics step isn't using at the same
/// time (call it from the physics thread, between steps, e.g. while it applies an event).
pub unsafe fn reactivate_at_rest(body: usize) {
    const ZERO: [f64; 4] = [0.0; 4];
    for at in [
        off::RB_INTERPOLATION_LINEAR_VELOCITY,
        off::RB_INTERPOLATION_ANGULAR_VELOCITY,
        off::RB_LINEAR_VELOCITY,
        off::RB_ANGULAR_VELOCITY,
        off::RB_TOTAL_FORCE,
        off::RB_TOTAL_TORQUE,
        off::RB_DELTA_LINEAR_VELOCITY,
        off::RB_DELTA_ANGULAR_VELOCITY,
        off::RB_PUSH_VELOCITY,
        off::RB_TURN_VELOCITY,
    ] {
        wr(body + at, ZERO);
    }
    let transform = rd::<[f64; 16]>(body + off::RB_WORLD_TRANSFORM);
    wr(body + off::RB_INTERPOLATION_TRANSFORM, transform);
    wr(body + off::RB_DEACTIVATION_TIME, 0.0_f64);
    wr(body + off::RB_ACTIVATION_STATE, state::ACTIVE);
}
