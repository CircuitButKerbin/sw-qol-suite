//! The game's voxel trees: sparse octrees that find what is in a body's (or the editor's) voxel
//! by its integer position. Build 1.15.33.
//!
//! The lookup `FUN_140944be0(tree, &pos, &node, &origin, size) -> slot` (pos and origin
//! `i32 × 3`) descends from a node covering the cube of `size` voxels at `origin`, halving it
//! each level until `size` is 1. Callers start at one of eight root cubes of 256 voxels
//! (origin 0 or −256 on each axis, picked by the position's signs). It never checks that the
//! position is inside the cube: one past the edge (y = 256) takes the upper half at every level
//! and comes out at the last voxel (y = 255). A lookup there finds whatever is at the edge.
//! See stormworks-internals `notes/track-grid-edge-hang.md`.

/// The size of a root cube, in voxels.
pub const ROOT_SIZE: i32 = 256;

/// Offsets into a voxel position (`i32 × 3`).
pub mod off {
    /// `i32`: x, y and z, one after the other.
    pub const POS_X: usize = 0x0;
    pub const POS_Y: usize = 0x4;
    pub const POS_Z: usize = 0x8;
}

/// Reads a voxel position (`i32 × 3`), or `None` if `addr` can't be a pointer.
///
/// # Safety
/// `addr`, if it passes [`crate::mem::ok`], must point to 12 readable bytes.
#[must_use]
pub unsafe fn read_pos(addr: usize) -> Option<[i32; 3]> {
    use crate::mem::{ok, rd};
    if !ok(addr) {
        return None;
    }
    // SAFETY: the caller's contract.
    unsafe { Some([rd(addr + off::POS_X), rd(addr + off::POS_Y), rd(addr + off::POS_Z)]) }
}

/// Whether `pos` lies in the cube of `size` voxels at `origin`.
#[must_use]
pub fn in_cube(pos: [i32; 3], origin: [i32; 3], size: i32) -> bool {
    pos.iter()
        .zip(origin)
        .all(|(&p, o)| i64::from(p) >= i64::from(o) && i64::from(p) < i64::from(o) + i64::from(size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_past_the_edge_is_outside() {
        assert!(in_cube([-65, 255, -133], [-256, 0, -256], ROOT_SIZE));
        assert!(!in_cube([-65, 256, -133], [-256, 0, -256], ROOT_SIZE));
        assert!(!in_cube([-257, 10, -1], [-256, 0, -256], ROOT_SIZE));
        assert!(!in_cube([0, i32::MAX, 0], [0, 0, 0], ROOT_SIZE));
    }
}
