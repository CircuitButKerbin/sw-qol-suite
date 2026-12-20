//! The world's static scene objects with collision (`c_scene_object_physics_static` and
//! `c_scene_object_physics_mesh_static`, both `0x258` bytes): what a tile's XML places with a
//! `.phys` file. stormworks-internals `notes/tile-phys-null-crash.md`.
//!
//! Offsets are for 1.15.33 (unchanged from 1.15.32).

use crate::mem::{ok, rd};

pub mod off {
    /// Scene object: `mm_physics_scene*` it was added to (set by the add, null before).
    pub const SO_SCENE: usize = 0x200;
    /// Scene object: the physics loaded from its `.phys` file, or null when the file could not
    /// be read. `c_scene_object_physics_static`: one `mm_physics_scene_object_*`;
    /// `c_scene_object_physics_mesh_static`: a list of `mm_physics_scene_object_triangle_mesh`.
    pub const SO_PHYSICS: usize = 0x208;
    /// Scene object: `mm_string` path of its `.phys` file.
    pub const SO_PHYSICS_PATH: usize = 0x210;
}

/// Whether the scene object at `obj` has the physics its `.phys` file should have given it.
/// `false` for an object that can't be read.
///
/// # Safety
/// `obj` must be a live `c_scene_object_physics_static` or `c_scene_object_physics_mesh_static`
/// (as passed to the game's add-to-scene for it).
#[must_use]
pub unsafe fn has_physics(obj: usize) -> bool {
    ok(obj) && rd::<usize>(obj + off::SO_PHYSICS) != 0
}

/// The `.phys` path of the scene object at `obj`, for the log.
///
/// # Safety
/// As [`has_physics`].
#[must_use]
pub unsafe fn physics_path(obj: usize) -> Option<String> {
    if !ok(obj) {
        return None;
    }
    super::mm_string::read(obj + off::SO_PHYSICS_PATH, 1024)
}
