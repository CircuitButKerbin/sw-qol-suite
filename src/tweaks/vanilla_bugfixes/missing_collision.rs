//! Stops the game crashing when a world object's collision file
//! (`.phys`) could not be read.
//!
//! The static objects a tile places with collision load their `.phys` file when they are made,
//! and keep null instead of the collision when the file can't be read (missing, or a mod's tile
//! that names one it doesn't ship). Everything the game does with them later checks for that,
//! except adding them to the physics scene, which crashes (read of 0x20 at `+0x1ad592`). A
//! client hit it when the server's tile state activated such a tile. Here an object without
//! its collision is not added: it is there but nothing collides with it. See
//! stormworks-internals `notes/tile-phys-null-crash.md`.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::internals::{aob, scene_object};
use crate::mem::FnSlot;
use crate::tweaks::settings::toggle::ToggleBuilder;

/// Most skipped objects named in the log in one run.
const MAX_LOGGED: usize = 20;
/// How many objects were skipped this run.
static SKIPPED: AtomicUsize = AtomicUsize::new(0);

/// A scene object's add to the physics scene: `(object, scene)`.
type AddFn = extern "system" fn(usize, usize);
static ADD_MESH_STATIC_FN: FnSlot<AddFn> = FnSlot::new();
static ADD_STATIC_FN: FnSlot<AddFn> = FnSlot::new();

/// Whether `obj` can go to the game's add; logs it when not.
fn has_physics(obj: usize) -> bool {
    // SAFETY: `obj` is the scene object the game is adding, on this thread, of the class the
    // hooked add is for.
    if unsafe { scene_object::has_physics(obj) } {
        return true;
    }
    let n = SKIPPED.fetch_add(1, Ordering::Relaxed);
    if n < MAX_LOGGED {
        // SAFETY: as above.
        let path = unsafe { scene_object::physics_path(obj) }.unwrap_or_else(|| "?".into());
        crate::log::line(&format!(
            "Vanilla Bugfixes: left out the collision of an object whose file \"{path}\" did not load"
        ));
    } else if n == MAX_LOGGED {
        crate::log::line("Vanilla Bugfixes: (more left out this run, not logged)");
    }
    false
}

extern "system" fn add_mesh_static_hook(obj: usize, scene: usize) {
    if has_physics(obj) {
        ADD_MESH_STATIC_FN.get()(obj, scene);
    }
}

extern "system" fn add_static_hook(obj: usize, scene: usize) {
    if has_physics(obj) {
        ADD_STATIC_FN.get()(obj, scene);
    }
}

pub(super) fn patch<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> anyhow::Result<ToggleBuilder<'b, 'r>> {
    let region = toggle.builder().region;
    let mesh_addr = aob::SCENE_ADD_PHYSICS_MESH_STATIC.find(region)?;
    // SAFETY: the pattern matches the entry of the static mesh object's add, `(ptr, ptr)`.
    let mesh_detour = unsafe { ADD_MESH_STATIC_FN.detour(mesh_addr, add_mesh_static_hook)? };
    let static_addr = aob::SCENE_ADD_PHYSICS_STATIC.find(region)?;
    // SAFETY: the pattern matches the entry of the static object's add, `(ptr, ptr)`.
    let static_detour = unsafe { ADD_STATIC_FN.detour(static_addr, add_static_hook)? };
    Ok(toggle.detour(mesh_detour, false).detour(static_detour, false))
}
