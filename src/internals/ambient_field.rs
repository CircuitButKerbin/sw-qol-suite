//! The field of drifting records the world keeps in a box around the player (`scene+0x5d8`):
//! three lists of points that move with a velocity each world step (`FUN_14032e9d0`) and are
//! then wrapped back into the box (`FUN_14032f1b0`), one box size at a time. stormworks-internals
//! `notes/far-position-hangs.md`.
//!
//! Offsets are for 1.15.33.

use crate::mem::{ok, rd, readable, wr};

pub mod off {
    /// The three record lists: `{ data: *rec, _, count: u32 }`, data at these offsets and the
    /// count 0x10 after each.
    pub const LISTS: [usize; 3] = [0x38, 0x60, 0x88];
    /// `u32` count of a list, after its data pointer.
    pub const LIST_COUNT: usize = 0x10;
    /// Record: `f64 × 3` position (x, y, z) at its start.
    pub const REC_STRIDE: usize = 0x28;
    /// `f32` the box's side in metres (75 in the field seen); the wrap keeps a record within
    /// half of it of the centre on each axis.
    pub const BOX_SIZE: usize = 0x13c;
}

/// More records than any list was seen to hold; a larger count is taken as garbage.
const MAX_RECORDS: usize = 1 << 16;

/// Where the game's wrap of one coordinate ends, worked out at once instead of a box size at a
/// time.
///
/// The game (`FUN_14032f1b0`) does, with `half = f64(size · 0.5f)` and `step = f64(size)`:
/// `while centre + half < v { v -= step }`, then `while v < centre − half { v += step }`. Far
/// from the origin that takes ~`|centre − v| / step` passes (10²⁰ at 10²¹ m), and past ~10¹⁸ m
/// a step no longer changes `v` at all: the world step hangs.
///
/// The result always passes both of the game's tests, so its loops then do nothing: the stepped
/// value when that lands inside at `f64` precision, else the centre itself (for which
/// `centre + half < centre` and `centre < centre − half` are both false). `None` when the game's
/// loops would not run anyway (inside already, or a NaN, which fails every comparison).
#[must_use]
pub fn snap(v: f64, centre: f64, half: f64, step: f64) -> Option<f64> {
    let (hi, lo) = (centre + half, centre - half);
    if !(hi < v || v < lo) {
        return None;
    }
    let stepped = if !(v.is_finite() && step > 0.0 && step.is_finite()) {
        centre
    } else if hi < v {
        v - ((v - hi) / step).ceil() * step
    } else {
        v + ((lo - v) / step).ceil() * step
    };
    Some(if hi < stepped || stepped < lo { centre } else { stepped })
}

/// Snaps every record of the field at `field` into its box around `centre` (`f64 × 3`), the
/// way the game's wrap would leave them. Does nothing for an unreadable field.
///
/// # Safety
/// `field` must be the field object the game is about to wrap (`FUN_14032f1b0`'s first
/// argument), not being changed by another thread.
pub unsafe fn snap_all(field: usize, centre: [f64; 3]) {
    if !ok(field) || !readable(field, off::BOX_SIZE + 4) {
        return;
    }
    // SAFETY: checked readable above.
    let size = unsafe { rd::<f32>(field + off::BOX_SIZE) };
    let (half, step) = (f64::from(size * 0.5), f64::from(size));
    for list in off::LISTS {
        // SAFETY: inside the object checked above.
        let (data, count) = unsafe { (rd::<usize>(field + list), rd::<u32>(field + list + off::LIST_COUNT) as usize) };
        if count == 0 || count > MAX_RECORDS || !ok(data) || !readable(data, count * off::REC_STRIDE) {
            continue;
        }
        for i in 0..count {
            for (axis, &c) in centre.iter().enumerate() {
                let at = data + i * off::REC_STRIDE + axis * 8;
                // SAFETY: inside the list checked readable above; the game writes these same
                // fields from this thread.
                unsafe {
                    if let Some(v) = snap(rd::<f64>(at), c, half, step) {
                        wr::<f64>(at, v);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The game's loops, for comparison (only where they end quickly).
    fn game(mut v: f64, c: f64, half: f64, step: f64) -> f64 {
        while c + half < v {
            v -= step;
        }
        while v < c - half {
            v += step;
        }
        v
    }

    #[test]
    fn matches_the_game_near_the_origin() {
        for &(v, c) in &[(1000.0, 0.0), (-1000.0, 3.5), (37.5, 0.0), (37.6, 0.0), (-37.5, 0.0), (-112.6, 0.0), (5.0, 1e6)] {
            let want = game(v, c, 37.5, 75.0);
            let got = snap(v, c, 37.5, 75.0).unwrap_or(v);
            assert!((want - got).abs() < 1e-6, "v {v} c {c}: game {want}, snap {got}");
        }
    }

    #[test]
    fn far_out_lands_inside() {
        // the values read from the hung game
        let (c, v) = (9.325_031_089_638_986e21, 5_501_387_744_925.314);
        let got = snap(v, c, 37.5, 75.0).unwrap();
        assert!(!(c + 37.5 < got) && !(got < c - 37.5));
    }

    #[test]
    fn untouched_cases() {
        assert_eq!(snap(10.0, 0.0, 37.5, 75.0), None);
        assert_eq!(snap(f64::NAN, 0.0, 37.5, 75.0), None);
        assert_eq!(snap(10.0, f64::NAN, 37.5, 75.0), None);
    }

    #[test]
    fn infinities_end_at_the_centre() {
        assert_eq!(snap(f64::INFINITY, 5.0, 37.5, 75.0), Some(5.0));
        assert_eq!(snap(0.0, f64::INFINITY, 37.5, 75.0), Some(f64::INFINITY));
    }
}
