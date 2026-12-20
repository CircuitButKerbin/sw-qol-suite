//! Stops the game crashing or hanging when something is very far out.
//!
//! The game's map lookup at a world point (fish spawning, and six other callers) reads the
//! 2×2 half-tiles around the point into a 4-entry array and interpolates between them. It
//! works out the tile with 32-bit integers, so for a point more than about 2.1e9 m out the
//! index overflows: the in-tile fraction comes out as garbage, is clamped to 1.0, and with
//! both axes there the lookup reads past the end of its array and crashes (read of 0x5 at
//! `+0x326dcf`). A player flung that far below the 100 m line where fish spawn takes the game
//! down. Here the lookup returns 0 (sea level) for such points instead of looking. See
//! stormworks-internals `notes/fish-spawn-crash.md`.
//!
//! The map screen hangs the game the same way: its grid steps across the view in an `f32`, and
//! with the map centred on a player that far out (about 4e11 m) the step is below the `f32`
//! precision there, so the loop never ends. Here the grid is left out of any frame whose loops
//! would not end ([`map::grid_lines`]).
//!
//! The world step hangs too: it keeps a field of drifting records in a 75 m box around the
//! player and moves each one back into the box a box size at a time, which takes forever (and
//! past ~10¹⁸ m never ends) once the player is far out. Here each record is put where those
//! steps would leave it in one go before the game's wrap runs ([`ambient_field::snap`]), so the
//! field keeps working at any distance.
//!
//! And the renderer hangs once the camera is ~10¹⁷ m out: it fits a sphere around the view's 8
//! corners (Ritter's algorithm, restarting after each growth), and when the corners are only a
//! few doubles apart a growth no longer moves the sphere. There the sphere is worked out here
//! in one pass instead ([`bounding_sphere::game_fit_ends`]); nearer in, the game's own fit runs.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::internals::{aob, ambient_field, bounding_sphere, map};
use crate::mem::{ok, rd, readable, wr, FnSlot};
use crate::tweaks::settings::toggle::ToggleBuilder;

/// Farthest a point can be from the origin on x or z for the lookup to be safe, with a margin:
/// the tile (`floor(x / 1000 + 0.5)`) times 1000 has to fit in an `i32`.
const SAFE_LIMIT: f64 = 2.0e9;

/// The map lookup: `(x, z, tiles) -> height`.
type SampleFn = extern "system" fn(f64, f64, usize) -> f32;
static SAMPLE_FN: FnSlot<SampleFn> = FnSlot::new();

/// Whether a lookup was skipped yet this run (it is logged once).
static LOGGED: AtomicBool = AtomicBool::new(false);

extern "system" fn sample_hook(x: f64, z: f64, tiles: usize) -> f32 {
    // false for NaN too
    if x.abs() < SAFE_LIMIT && z.abs() < SAFE_LIMIT {
        return SAMPLE_FN.get()(x, z, tiles);
    }
    if !LOGGED.swap(true, Ordering::Relaxed) {
        crate::log::line(&format!(
            "Invalid Position Fixes: skipped the map lookup at x {x:e}, z {z:e} (and any after it this run)"
        ));
    }
    0.0
}

/// Most grid lines drawn in a frame before the grid counts as hung: a normal map draws a few
/// dozen.
const MAX_GRID_LINES: usize = 10_000;

/// The map grid: `(map, _, _, camera, scale)`.
type GridFn = extern "system" fn(usize, f32, f32, usize, f32);
static GRID_FN: FnSlot<GridFn> = FnSlot::new();

/// Whether the grid was left out yet this run (it is logged once).
static GRID_LOGGED: AtomicBool = AtomicBool::new(false);

extern "system" fn grid_hook(map_obj: usize, a: f32, b: f32, cam: usize, scale: f32) {
    let Some(view) = map::read_view(cam) else {
        return GRID_FN.get()(map_obj, a, b, cam, scale);
    };
    if map::grid_lines(&view, MAX_GRID_LINES).is_some() {
        return GRID_FN.get()(map_obj, a, b, cam, scale);
    }
    if !GRID_LOGGED.swap(true, Ordering::Relaxed) {
        crate::log::line(&format!(
            "Invalid Position Fixes: left out the map grid at x {:e}, z {:e}, view {}..{} by {}..{} \
             (and any time after it this run)",
            view.x, view.z, view.left, view.right, view.bottom, view.top
        ));
    }
}

/// The drifting field's wrap: `(field, &centre)`, centre `f64 × 3`.
type FieldWrapFn = extern "system" fn(usize, usize);
static FIELD_WRAP_FN: FnSlot<FieldWrapFn> = FnSlot::new();

extern "system" fn field_wrap_hook(field: usize, centre: usize) {
    if ok(centre) {
        // SAFETY: `centre` is the game's `f64 × 3` position for this call; `field` is the field
        // it is wrapping, on this (the world step's) thread.
        unsafe {
            let c = [rd::<f64>(centre), rd::<f64>(centre + 8), rd::<f64>(centre + 0x10)];
            ambient_field::snap_all(field, c);
        }
    }
    FIELD_WRAP_FN.get()(field, centre);
}

/// The view's bounding sphere: `(points, _, out)`.
type SphereFn = extern "system" fn(usize, usize, usize);
static SPHERE_FN: FnSlot<SphereFn> = FnSlot::new();

/// Whether the sphere was worked out here yet this run (it is logged once).
static SPHERE_LOGGED: AtomicBool = AtomicBool::new(false);

extern "system" fn sphere_hook(points: usize, unused: usize, out: usize) {
    use bounding_sphere::off;
    if !ok(points)
        || !readable(points, bounding_sphere::POINTS_SIZE)
        || !ok(out)
        || !readable(out, off::OUT_RADIUS + 4)
    {
        return SPHERE_FN.get()(points, unused, out);
    }
    let mut p: bounding_sphere::Points = [[0.0; 3]; bounding_sphere::POINT_COUNT];
    for (i, q) in p.iter_mut().enumerate() {
        for (a, c) in q.iter_mut().enumerate() {
            // SAFETY: inside the 8 points checked readable above.
            *c = unsafe { rd::<f64>(points + i * 24 + a * 8) };
        }
    }
    if bounding_sphere::game_fit_ends(&p) {
        return SPHERE_FN.get()(points, unused, out);
    }
    let (centre, radius) = bounding_sphere::enclosing_sphere(&p);
    // SAFETY: `out` is the game's result for this call, checked readable above; the game
    // writes exactly these fields there.
    unsafe {
        for (a, &c) in centre.iter().enumerate() {
            wr::<f64>(out + off::OUT_CENTRE + a * 8, c);
        }
        wr::<f32>(out + off::OUT_RADIUS, radius);
    }
    if !SPHERE_LOGGED.swap(true, Ordering::Relaxed) {
        crate::log::line(&format!(
            "Invalid Position Fixes: fitted the view's bounding sphere here at {:e}, {:e}, {:e} \
             (and any time after it this run)",
            centre[0], centre[1], centre[2]
        ));
    }
}

pub(super) fn patch<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> anyhow::Result<ToggleBuilder<'b, 'r>> {
    let region = toggle.builder().region;
    let addr = aob::MAP_SAMPLE.find(region)?;
    // SAFETY: the pattern matches the entry of the map lookup, `(f64, f64, ptr) -> f32`.
    let detour = unsafe { SAMPLE_FN.detour(addr, sample_hook)? };
    let grid_addr = aob::MAP_GRID.find(region)?;
    // SAFETY: the pattern matches the entry of the map grid, `(ptr, f32, f32, ptr, f32)`.
    let grid_detour = unsafe { GRID_FN.detour(grid_addr, grid_hook)? };
    let field_addr = aob::AMBIENT_FIELD_WRAP.find(region)?;
    // SAFETY: the pattern matches the entry of the field's wrap, `(ptr, ptr)`.
    let field_detour = unsafe { FIELD_WRAP_FN.detour(field_addr, field_wrap_hook)? };
    let sphere_addr = aob::VIEW_BOUNDING_SPHERE.find(region)?;
    // SAFETY: the pattern matches the entry of the view's bounding sphere, `(ptr, _, ptr)`.
    let sphere_detour = unsafe { SPHERE_FN.detour(sphere_addr, sphere_hook)? };
    Ok(toggle
        .detour(detour, false)
        .detour(grid_detour, false)
        .detour(field_detour, false)
        .detour(sphere_detour, false))
}
