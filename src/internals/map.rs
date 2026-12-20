//! The map screen: its orthographic camera and the grid it draws under everything else.
//! stormworks-internals `notes/map-rendering.md`.
//!
//! Offsets are for 1.15.33.

use crate::mem::{ok, rd};

pub mod off {
    /// `mm_camera` (the map's, `map+0x5d8`): `f64 × 3`, the camera's world position (x, y, z),
    /// the translation of its world transform. The map looks down, so x and z are the point at the
    /// centre of the screen.
    pub const CAM_POS: usize = 0x68;
    /// `mm_camera`: `f32` orthographic extents, metres from the centre: left, right, bottom, top
    /// (bottom/top run along world z).
    pub const CAM_LEFT: usize = 0x278;
    pub const CAM_RIGHT: usize = 0x27c;
    pub const CAM_BOTTOM: usize = 0x280;
    pub const CAM_TOP: usize = 0x284;
}

/// The grid's first spacing in metres (`0x140c7d4d8`), halved until it is less than
/// [`GRID_SPACING_FRACTION`] of the view's height.
const GRID_FIRST_SPACING: f32 = 8000.0;
/// `0x140c7c618`.
const GRID_SPACING_FRACTION: f32 = 0.125;

/// What the map grid (`FUN_140711630`) is drawn from: the camera's centre and extents.
#[derive(Debug, Clone, Copy)]
pub struct MapView {
    pub x: f64,
    pub z: f64,
    pub left: f32,
    pub right: f32,
    pub bottom: f32,
    pub top: f32,
}

/// Reads the view of the map camera `cam` (the grid function's fourth argument), or `None` if
/// `cam` isn't a pointer.
#[must_use]
pub fn read_view(cam: usize) -> Option<MapView> {
    if !ok(cam) {
        return None;
    }
    // SAFETY: `cam` is the camera the game is drawing the map with, alive for the call.
    unsafe {
        Some(MapView {
            x: rd::<f64>(cam + off::CAM_POS),
            z: rd::<f64>(cam + off::CAM_POS + 0x10),
            left: rd::<f32>(cam + off::CAM_LEFT),
            right: rd::<f32>(cam + off::CAM_RIGHT),
            bottom: rd::<f32>(cam + off::CAM_BOTTOM),
            top: rd::<f32>(cam + off::CAM_TOP),
        })
    }
}

/// How many grid lines the game would draw for `view`, counting x and z lines, or `None` if
/// its loops would not end within `max_lines` lines.
///
/// The grid function first picks a spacing: [`GRID_FIRST_SPACING`] halved while it is at least
/// an eighth of the view's height (a loop that never ends for a height of 0 or less). Then for
/// each axis it draws a line every `spacing` from `floor((lo + centre) / spacing) · spacing` while
/// that is below `hi + centre`, keeping the position in an `f32`. Far from the origin the
/// spacing is smaller than the `f32` step there (about 32 km at 4e11 m), the position stops
/// moving, and the game hangs. This runs the same loops, without drawing.
#[must_use]
pub fn grid_lines(view: &MapView, max_lines: usize) -> Option<usize> {
    let threshold = (view.top - view.bottom) * GRID_SPACING_FRACTION;
    // Not finite, 0 or less: the game's spacing loop never ends (or, for NaN, draws nonsense).
    if !(threshold.is_finite() && threshold > 0.0) {
        return None;
    }
    let mut spacing = GRID_FIRST_SPACING;
    while spacing >= threshold {
        spacing *= 0.5;
    }
    let mut total = 0usize;
    for (lo, hi, centre) in [(view.left, view.right, view.x), (view.bottom, view.top, view.z)] {
        // the game: `(float)floor(((double)lo + centre) / (double)spacing) * spacing`
        let start = ((f64::from(lo) + centre) / f64::from(spacing)).floor();
        if !start.is_finite() {
            return None;
        }
        #[allow(clippy::cast_possible_truncation)]
        let mut pos = start as f32 * spacing;
        let end = f64::from(hi) + centre;
        while f64::from(pos) < end {
            let next = pos + spacing;
            // the spacing is positive, so a step that doesn't move forward is lost to rounding
            if next <= pos || total >= max_lines {
                return None;
            }
            pos = next;
            total += 1;
        }
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(x: f64, z: f64, half_w: f32, half_h: f32) -> MapView {
        MapView { x, z, left: -half_w, right: half_w, bottom: -half_h, top: half_h }
    }

    #[test]
    fn ordinary_view_draws() {
        // the view from the hang, centred near the origin
        let n = grid_lines(&view(1000.0, -2000.0, 32012.02, 12730.36), 10_000);
        assert!(matches!(n, Some(1..=100)), "{n:?}");
    }

    #[test]
    fn far_view_stalls() {
        // the values read from the hung game
        assert_eq!(grid_lines(&view(420_569_244_555.84, 417_545_045_454.93, 32012.02, 12730.36), 10_000), None);
    }

    #[test]
    fn degenerate_views() {
        assert_eq!(grid_lines(&view(0.0, 0.0, 100.0, 0.0), 10_000), None);
        assert_eq!(grid_lines(&view(f64::NAN, 0.0, 100.0, 100.0), 10_000), None);
        assert_eq!(grid_lines(&view(0.0, 0.0, f32::INFINITY, 100.0), 10_000), None);
    }
}
