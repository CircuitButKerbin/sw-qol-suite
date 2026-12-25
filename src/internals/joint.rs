//! Where physical joints really connect: connectors, linear tracks and custom doors, worked out
//! the way the game does from each part's `r` matrix as stored (nothing is normalised, so a
//! hand-edited, stretched or sheared matrix moves and scales all of it). Build 1.15.33.
//!
//! See stormworks-internals `notes/joint-geometry.md` and `notes/track-grid-edge-hang.md`.
//! Every rule here is read from the game's code; the in-game consequences of a non-rotation
//! constraint frame are untested.

#![allow(clippy::must_use_candidate)]

use crate::internals::mm_string;
use crate::internals::vehicle::{self, add, neg, M3, V3};
use crate::mem::{ok, rd};

pub mod off {
    /// `i32` `connector_type` (type 17): 0 large magnet, 1 small magnet, 2 hinge, 3 fluid,
    /// 4 electric, 5 slider gripper, 6 slider track, 7 hardpoint A, 8 hardpoint B, 9 torque.
    pub const DEF_CONNECTOR_TYPE: usize = 0xe7c;
    /// `f32 × 3` `magnet_offset`: the connection point, local voxels.
    pub const DEF_MAGNET_OFFSET: usize = 0xe80;
    /// `f32 × 3` `connector_axis`.
    pub const DEF_CONNECTOR_AXIS: usize = 0xe90;
    /// `f32 × 3` `connector_up`.
    pub const DEF_CONNECTOR_UP: usize = 0xe9c;
    /// `mm_string`: the definition's file stem (`linear_compact_module`), shared by its mirror variants.
    pub const DEF_STEM: usize = 0x288;
    /// `mm_string` `extender_name` (multibody, type 7): the stem of the track's extension pieces.
    pub const DEF_EXTENDER: usize = 0x378;
    /// `i32` `custom_door_type`, also on the Door Hinge halves (multibody): 5 there.
    pub const DEF_CUSTOM_DOOR_TYPE: usize = 0xe08;
    /// `i32` `constraint_type` (multibody): 0 hinge, 1 slider (`FUN_1403bce60` builds nothing else).
    pub const DEF_CONSTRAINT_TYPE: usize = 0x33c;
    /// `f32 × 3` `constraint_pos_parent`: the joint's pivot on the parent, local metres.
    pub const DEF_PIVOT_PARENT: usize = 0x340;
    /// `f32 × 3` `constraint_pos_child`: the pivot on the child, local metres from the child's voxel,
    /// turned by the parent's matrix.
    pub const DEF_PIVOT_CHILD: usize = 0x34c;
    /// `i32 × 3` `voxel_location_child`: where the parent looks for its child, local voxels.
    pub const DEF_CHILD_OFFSET: usize = 0x358;
    /// `i32` `constraint_axis`: the parent's local axis (0 X, 1 Y, 2 Z) the joint turns about or slides along.
    pub const DEF_CONSTRAINT_AXIS: usize = 0x388;
    /// `f32` `constraint_range_of_motion`: a hinge's limit, in half turns each way.
    pub const DEF_RANGE: usize = 0x38c;
}

/// Multibody definition flags (`def+0x2b8`).
pub mod mb_flag {
    /// the parent half: it looks for its child and makes the joint
    pub const PARENT: u32 = 0x40;
    /// the child (moving) half
    pub const CHILD: u32 = 0x80;
    /// a hinge with limits (unless [`UNLIMITED`])
    pub const LIMITED: u32 = 0x100;
    pub const UNLIMITED: u32 = 0x200;
    /// the limits run from 0 instead of minus the range
    pub const FROM_ZERO: u32 = 0x2_0000;
}

/// Definition type of connectors.
pub const TYPE_CONNECTOR: i32 = 17;
/// Definition type of multibody parts (linear tracks' bases, the Door Hinge).
pub const TYPE_MULTIBODY: i32 = 7;

/// `connector_type` values.
pub mod kind {
    pub const LARGE_MAGNET: i32 = 0;
    pub const GRIPPER: i32 = 5;
    pub const TRACK: i32 = 6;
    pub const HARDPOINT_A: i32 = 7;
    pub const HARDPOINT_B: i32 = 8;
}

/// `custom_door_type` values.
pub mod door {
    pub const FRAME_EDGE: i32 = 0;
    pub const FRAME_CORNER: i32 = 1;
    pub const PANEL_EDGE: i32 = 2;
    pub const PANEL_CORNER: i32 = 3;
    pub const CONTROLLER: i32 = 4;
    pub const HINGE: i32 = 5;
}

/// Definition flag bits that let a Door Hinge half take part in a frame (0x40) or panel (0x80) trace.
pub const FLAG_HINGE_IN_FRAME: u32 = 0x40;
pub const FLAG_HINGE_IN_PANEL: u32 = 0x80;

/// Two hardpoint or large-magnet pins count as together within this distance (m):
/// `√(0.2 · 0.25²)`.
pub const PIN_TOLERANCE: f64 = 0.111_803_4;

/// What the joints need of a definition, beyond [`vehicle::DefInfo`].
#[derive(Debug, Clone, Default)]
pub struct JointDef {
    /// the definition shared by all mirror variants (pieces of one track must share it)
    pub base: usize,
    pub stem: String,
    pub connector: Option<ConnectorDef>,
    /// a linear track base's `extender_name`
    pub extender: Option<String>,
    /// a Door Hinge half's `custom_door_type` (5) and flags
    pub hinge: Option<u32>,
    /// a multibody part's joint
    pub multibody: Option<MultibodyDef>,
}

/// A multibody part's joint fields (`FUN_1403bce60`).
#[derive(Debug, Clone, Copy)]
pub struct MultibodyDef {
    pub flags: u32,
    pub constraint: i32,
    pub pivot_parent: [f32; 3],
    pub pivot_child: [f32; 3],
    pub child_offset: V3,
    pub axis: i32,
    pub range: f32,
}

/// What a multibody joint is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JointKind {
    Hinge,
    Slider,
}

impl MultibodyDef {
    pub fn is_parent(&self) -> bool {
        self.flags & mb_flag::PARENT != 0
    }

    pub fn is_child(&self) -> bool {
        self.flags & mb_flag::CHILD != 0
    }

    pub fn kind(&self) -> Option<JointKind> {
        match self.constraint {
            0 => Some(JointKind::Hinge),
            1 => Some(JointKind::Slider),
            _ => None,
        }
    }

    /// A hinge's limits in radians, `None` when it turns freely.
    pub fn limits(&self) -> Option<(f64, f64)> {
        if self.kind() != Some(JointKind::Hinge)
            || self.flags & mb_flag::LIMITED == 0
            || self.flags & mb_flag::UNLIMITED != 0
        {
            return None;
        }
        let hi = f64::from(self.range) * std::f64::consts::PI;
        Some((if self.flags & mb_flag::FROM_ZERO != 0 { 0.0 } else { -hi }, hi))
    }

    /// The voxel the parent at `pos` looks for its child in: `pos + Mᵀ·voxel_location_child`.
    pub fn child_voxel(&self, pos: V3, m: &M3) -> V3 {
        add(pos, vehicle::xform(m, self.child_offset))
    }

    /// The joint's pivot on the parent, in body voxels: `pos + Mᵀ·constraint_pos_parent·4`.
    pub fn parent_pivot(&self, pos: V3, m: &M3) -> [f64; 3] {
        let o = xform_f(m, v3f(self.pivot_parent));
        [0, 1, 2].map(|k| f64::from(pos[k]) + o[k] * VOXELS_PER_M)
    }

    /// The pivot on the child at `child_pos`, in body voxels: the parent's matrix `m` turns it.
    pub fn child_pivot(&self, child_pos: V3, m: &M3) -> [f64; 3] {
        let o = xform_f(m, v3f(self.pivot_child));
        [0, 1, 2].map(|k| f64::from(child_pos[k]) + o[k] * VOXELS_PER_M)
    }

    /// The direction the joint turns about or slides along: the parent's row `constraint_axis`,
    /// raw (a stretched row is a longer axis).
    pub fn axis_dir(&self, m: &M3) -> Option<V3> {
        rows(m).get(usize::try_from(self.axis).ok()?).copied()
    }
}

/// Voxels per metre.
const VOXELS_PER_M: f64 = 4.0;

#[derive(Debug, Clone, Copy)]
pub struct ConnectorDef {
    pub kind: i32,
    pub magnet: [f32; 3],
    pub axis: [f32; 3],
    pub up: [f32; 3],
}

/// The definition (mirror variant) of component `comp`, or 0.
///
/// # Safety
/// `comp` must be a live component.
pub unsafe fn definition(comp: usize) -> usize {
    // SAFETY: the caller's contract.
    let def: usize = unsafe { rd(comp + vehicle::off::COMP_DEF) };
    if ok(def) { def } else { 0 }
}

/// Longest name copied out of a definition.
const MAX_NAME: u32 = 256;

impl JointDef {
    /// Reads definition `def` (of type `ty`, flags `flags`), or `None` if it can't be read.
    ///
    /// # Safety
    /// `def` must be a live definition, as [`definition`] gives.
    pub unsafe fn read(def: usize, ty: i32, flags: u32) -> Option<Self> {
        // SAFETY: the caller's contract; each pointer is checked before it is followed.
        unsafe {
            if !ok(def) {
                return None;
            }
            let mut out = Self {
                base: rd(def + vehicle::off::DEF_VARIANTS),
                stem: mm_string::read(def + off::DEF_STEM, MAX_NAME).unwrap_or_default(),
                ..Self::default()
            };
            if ty == TYPE_CONNECTOR {
                out.connector = Some(ConnectorDef {
                    kind: rd(def + off::DEF_CONNECTOR_TYPE),
                    magnet: rd(def + off::DEF_MAGNET_OFFSET),
                    axis: rd(def + off::DEF_CONNECTOR_AXIS),
                    up: rd(def + off::DEF_CONNECTOR_UP),
                });
            } else if ty == TYPE_MULTIBODY {
                out.multibody = Some(MultibodyDef {
                    flags,
                    constraint: rd(def + off::DEF_CONSTRAINT_TYPE),
                    pivot_parent: rd(def + off::DEF_PIVOT_PARENT),
                    pivot_child: rd(def + off::DEF_PIVOT_CHILD),
                    child_offset: rd(def + off::DEF_CHILD_OFFSET),
                    axis: rd(def + off::DEF_CONSTRAINT_AXIS),
                    range: rd(def + off::DEF_RANGE),
                });
                out.extender = mm_string::read(def + off::DEF_EXTENDER, MAX_NAME).filter(|s| !s.is_empty());
                if rd::<i32>(def + off::DEF_CUSTOM_DOOR_TYPE) == door::HINGE {
                    out.hinge = Some(flags);
                }
            }
            Some(out)
        }
    }
}

// ---------------------------------------------------------------------------------------
// the matrix

/// The rows of `r`: where local X, Y and Z go.
pub fn rows(m: &M3) -> [V3; 3] {
    [[m[0], m[1], m[2]], [m[3], m[4], m[5]], [m[6], m[7], m[8]]]
}

fn signed(v: V3, negate: bool) -> V3 {
    if negate { neg(v) } else { v }
}

/// The rows the game uses, with the mirror bits (x=1, y=2, z=4) applied: `X'`, `Y'`, `Z'`.
pub fn mirrored_rows(m: &M3, mirror: u8) -> [V3; 3] {
    let [x, y, z] = rows(m);
    [signed(x, mirror & 1 != 0), signed(y, mirror & 2 != 0), signed(z, mirror & 4 != 0)]
}

/// Whether `m` is what the workbench makes: each row a different axis, ±1. Anything else
/// (stretched, sheared, collapsed, diagonal) is a custom transform.
pub fn is_plain(m: &M3) -> bool {
    let mut seen = [false; 3];
    for r in rows(m) {
        let nz: Vec<usize> = (0..3).filter(|&i| r[i] != 0).collect();
        let [i] = nz[..] else { return false };
        if r[i].abs() != 1 || seen[i] {
            return false;
        }
        seen[i] = true;
    }
    true
}

/// `Mᵀ·v` for a fractional local point or direction (voxels).
pub fn xform_f(m: &M3, v: [f64; 3]) -> [f64; 3] {
    let m = m.map(f64::from);
    [
        m[0] * v[0] + m[3] * v[1] + m[6] * v[2],
        m[1] * v[0] + m[4] * v[1] + m[7] * v[2],
        m[2] * v[0] + m[5] * v[1] + m[8] * v[2],
    ]
}

pub fn v3f(v: [f32; 3]) -> [f64; 3] {
    v.map(f64::from)
}

pub fn vf(v: V3) -> [f64; 3] {
    v.map(f64::from)
}

// ---------------------------------------------------------------------------------------
// connectors

/// Where a connector connects, in body voxels: `pos + Mᵀ·magnet_offset` (the scene step's
/// `+0x980`, and the link's pivot).
pub fn connection_point(pos: V3, m: &M3, c: &ConnectorDef) -> [f64; 3] {
    let o = xform_f(m, v3f(c.magnet));
    [f64::from(pos[0]) + o[0], f64::from(pos[1]) + o[1], f64::from(pos[2]) + o[2]]
}

/// The pins whose places must match the partner's (within [`PIN_TOLERANCE`]) for the link,
/// in body voxels: two for hardpoints, four for the large magnet, none for the rest.
pub fn pins(pos: V3, m: &M3, mirror: u8, c: &ConnectorDef) -> Vec<[f64; 3]> {
    let s = vehicle::mirror_signs(mirror).map(f64::from);
    let offsets: &[[f64; 3]] = match c.kind {
        kind::HARDPOINT_A | kind::HARDPOINT_B => &[[0.0, 0.0, 1.0], [0.0, 0.0, -1.0]],
        kind::LARGE_MAGNET => &[[0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [-1.0, 0.0, 0.0]],
        _ => &[],
    };
    let base = v3f(c.magnet);
    offsets
        .iter()
        .map(|o| {
            let local = [base[0] + s[0] * o[0], base[1] + s[1] * o[1], base[2] + s[2] * o[2]];
            let w = xform_f(m, local);
            [f64::from(pos[0]) + w[0], f64::from(pos[1]) + w[1], f64::from(pos[2]) + w[2]]
        })
        .collect()
}

// ---------------------------------------------------------------------------------------
// tracks

/// The voxel the game's lookup really finds for `v`: it never checks its 256-voxel cubes, so
/// past the grid's edge it finds the edge voxel (`voxel_tree`).
pub fn grid_alias(v: V3) -> V3 {
    v.map(|c| c.clamp(-256, 255))
}

/// How far a track walk got.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Walk {
    /// the pieces found forward and back from the start, in order
    pub fwd: Vec<V3>,
    pub back: Vec<V3>,
    /// the game would not stop: a zero step (for ever) or a track at the grid's edge
    /// (~2³¹ steps, minutes of freeze)
    pub endless: bool,
}

/// Most pieces a walk follows; nothing real comes near (the grid is 512 voxels across).
const MAX_WALK: usize = 1024;

/// Walks from `start` by `step` both ways, as the game does, while `continues(voxel)` (the
/// piece there matches). Stops (and marks it endless) where the game would never stop.
pub fn walk(start: V3, step: V3, continues: impl Fn(V3) -> bool) -> Walk {
    let mut out = Walk::default();
    if step == [0, 0, 0] {
        out.endless = continues(start);
        return out;
    }
    for (dir, list) in [(step, &mut out.fwd), (neg(step), &mut out.back)] {
        let mut p = start;
        loop {
            p = add(p, dir);
            let found = grid_alias(p);
            if !continues(found) {
                break;
            }
            if found != p || list.len() >= MAX_WALK {
                out.endless = true;
                break;
            }
            list.push(p);
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// custom doors

/// A door piece's two ends: the voxel at each end, the direction leaving it, and the normal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ends {
    pub a: V3,
    pub da: V3,
    pub b: V3,
    pub db: V3,
    pub normal: V3,
}

/// The ends of a frame piece (`FUN_14051bb80`), or `None` for a type that isn't one.
pub fn frame_ends(kind: i32, pos: V3, m: &M3, mirror: u8) -> Option<Ends> {
    let [_, y, z] = mirrored_rows(m, mirror);
    let sx = signed(rows(m)[0], mirror & 1 == 0);
    Some(match kind {
        door::FRAME_CORNER => Ends { a: add(pos, sx), da: sx, b: add(pos, y), db: y, normal: z },
        door::FRAME_EDGE => Ends { a: pos, da: sx, b: pos, db: neg(sx), normal: z },
        door::CONTROLLER => Ends { a: pos, da: neg(sx), b: add(pos, sx), db: sx, normal: z },
        door::HINGE => {
            let top = add(pos, y);
            Ends { a: add(top, neg(z)), da: neg(z), b: add(top, z), db: z, normal: neg(sx) }
        }
        _ => return None,
    })
}

/// The ends of a panel piece (`FUN_14051c020`), or `None` for a type that isn't one.
pub fn panel_ends(kind: i32, pos: V3, m: &M3, mirror: u8) -> Option<Ends> {
    let [_, y, z] = mirrored_rows(m, mirror);
    let sx = signed(rows(m)[0], mirror & 1 == 0);
    Some(match kind {
        door::PANEL_CORNER => Ends { a: pos, da: sx, b: pos, db: y, normal: z },
        door::PANEL_EDGE => Ends { a: pos, da: sx, b: pos, db: neg(sx), normal: z },
        door::HINGE => Ends { a: add(pos, neg(z)), da: neg(z), b: add(pos, z), db: z, normal: neg(sx) },
        _ => return None,
    })
}

/// The opening a closed trace makes: cells `base + i·side + j·up`, `i` in `0..=width`, `j`
/// in `0..=height` (the game's door record).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opening {
    pub normal: V3,
    pub side: V3,
    pub up: V3,
    pub base: V3,
    pub width: i32,
    pub height: i32,
}

impl Opening {
    /// Whether a panel's opening fits this frame's (`FUN_140527750`): the same as integers,
    /// side and up (with width and height) swapped or not.
    pub fn pairs_with(&self, o: &Self) -> bool {
        self.base == o.base
            && self.normal == o.normal
            && ((self.side == o.side && self.up == o.up && self.width == o.width && self.height == o.height)
                || (self.side == o.up && self.up == o.side && self.width == o.height && self.height == o.width))
    }
}

/// How a trace from a corner ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trace {
    Closed(Opening),
    /// it stopped at `at`, stepping out of `from` along `dir`
    Broken { from: V3, dir: V3, at: V3 },
}

/// A trace: the pieces it went through (positions) and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Traced {
    pub pieces: Vec<V3>,
    pub end: Trace,
}

fn dot(a: V3, b: V3) -> i32 {
    a[0].wrapping_mul(b[0]).wrapping_add(a[1].wrapping_mul(b[1])).wrapping_add(a[2].wrapping_mul(b[2]))
}

/// Traces a frame or panel from the corner at `start_pos` (`FUN_140519d80`): leave by end A,
/// step `end + dir`; the piece there must have an end at that voxel leaving opposite to the
/// step and exactly the corner's normal; go on from its other end until a step lands on the
/// corner's end B. `piece_at` gives the position and ends of the piece of the right family in
/// a voxel (`None` if there is none).
pub fn trace(start_pos: V3, start: Ends, piece_at: impl Fn(V3) -> Option<(V3, Ends)>) -> Traced {
    let mut lo = start_pos;
    let mut hi = start_pos;
    let mut grow = |v: V3| {
        for k in 0..3 {
            lo[k] = lo[k].min(v[k]);
            hi[k] = hi[k].max(v[k]);
        }
    };
    grow(start.a);
    grow(start.b);
    let mut pieces = vec![start_pos];
    let (mut cur, mut dir) = (start.a, start.da);
    for _ in 0..MAX_WALK {
        let next = add(cur, dir);
        if next == start.b {
            let (mut side, mut up) = (start.da, start.db);
            let span = [hi[0].wrapping_sub(lo[0]), hi[1].wrapping_sub(lo[1]), hi[2].wrapping_sub(lo[2])];
            let (mut width, mut height) = (dot(side, span), dot(up, span));
            if width < 0 {
                side = neg(side);
                width = width.wrapping_neg();
            }
            if height < 0 {
                up = neg(up);
                height = height.wrapping_neg();
            }
            let end = Trace::Closed(Opening {
                normal: start.normal,
                side,
                up,
                base: add(lo, add(side, up)),
                width: width.wrapping_sub(2),
                height: height.wrapping_sub(2),
            });
            return Traced { pieces, end };
        }
        let broken = Trace::Broken { from: cur, dir, at: next };
        let Some((pos, mut e)) = piece_at(next) else { return Traced { pieces, end: broken } };
        if e.b == next && dir == neg(e.db) {
            e = Ends { a: e.b, da: e.db, b: e.a, db: e.da, normal: e.normal };
        }
        if e.a != next || dir != neg(e.da) || e.normal != start.normal {
            return Traced { pieces, end: broken };
        }
        grow(e.a);
        grow(e.b);
        pieces.push(pos);
        (cur, dir) = (e.b, e.db);
    }
    Traced { pieces, end: Trace::Broken { from: cur, dir, at: add(cur, dir) } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const ID: M3 = [1, 0, 0, 0, 1, 0, 0, 0, 1];

    #[test]
    fn plain_matrices() {
        assert!(is_plain(&ID));
        assert!(is_plain(&[0, 0, -1, -1, 0, 0, 0, 1, 0]));
        assert!(!is_plain(&[2, 0, 0, 0, 1, 0, 0, 0, 1]));
        assert!(!is_plain(&[1, 1, 0, 0, 1, 0, 0, 0, 1]));
        assert!(!is_plain(&[1, 0, 0, 1, 0, 0, 0, 0, 1]));
    }

    #[test]
    fn a_stretched_hardpoint_moves_its_point() {
        let c = ConnectorDef { kind: kind::HARDPOINT_A, magnet: [0.0, 1.0, 0.0], axis: [0.0; 3], up: [0.0; 3] };
        assert_eq!(connection_point([0, 0, 0], &ID, &c), [0.0, 1.0, 0.0]);
        assert_eq!(connection_point([0, 0, 0], &[1, 0, 0, 0, 3, 0, 0, 0, 1], &c), [0.0, 3.0, 0.0]);
        assert_eq!(pins([0, 0, 0], &[1, 0, 0, 0, 1, 0, 0, 0, 2], 0, &c), vec![[0.0, 1.0, 2.0], [0.0, 1.0, -2.0]]);
    }

    /// `multibody_pivot_a`: pivot 0.25 m up, child two voxels up, its pivot 0.25 m down.
    const PIVOT: MultibodyDef = MultibodyDef {
        flags: mb_flag::PARENT | mb_flag::LIMITED,
        constraint: 0,
        pivot_parent: [0.0, 0.25, 0.0],
        pivot_child: [0.0, -0.25, 0.0],
        child_offset: [0, 2, 0],
        axis: 2,
        range: 0.5,
    };

    #[test]
    fn a_pivots_halves_meet() {
        let child = PIVOT.child_voxel([5, 0, 0], &ID);
        assert_eq!(child, [5, 2, 0]);
        assert_eq!(PIVOT.parent_pivot([5, 0, 0], &ID), [5.0, 1.0, 0.0]);
        assert_eq!(PIVOT.child_pivot(child, &ID), [5.0, 1.0, 0.0]);
        assert_eq!(PIVOT.axis_dir(&ID), Some([0, 0, 1]));
        let (lo, hi) = PIVOT.limits().expect("limited");
        assert!((hi - std::f64::consts::FRAC_PI_2).abs() < 1e-9 && (lo + hi).abs() < 1e-9);
    }

    #[test]
    fn a_stretched_pivot_moves_its_child_and_pivot() {
        let m = [1, 0, 0, 0, 3, 0, 0, 0, 1];
        let child = PIVOT.child_voxel([0, 0, 0], &m);
        assert_eq!(child, [0, 6, 0]);
        // both pivots move with the stretch and still meet
        assert_eq!(PIVOT.parent_pivot([0, 0, 0], &m), [0.0, 3.0, 0.0]);
        assert_eq!(PIVOT.child_pivot(child, &m), [0.0, 3.0, 0.0]);
    }

    #[test]
    fn walks_stop_where_the_game_does() {
        let track: Vec<V3> = (0..4).map(|i| [0, i * 2, 0]).collect();
        let w = walk([0, 2, 0], [0, 2, 0], |v| track.contains(&v));
        assert_eq!(w.fwd, vec![[0, 4, 0], [0, 6, 0]]);
        assert_eq!(w.back, vec![[0, 0, 0]]);
        assert!(!w.endless);
        // at the grid's top the edge piece finds itself
        let edge: Vec<V3> = (250..=255).map(|y| [0, y, 0]).collect();
        assert!(walk([0, 250, 0], [0, 1, 0], |v| edge.contains(&v)).endless);
        assert!(walk([0, 250, 0], [0, 0, 0], |v| edge.contains(&v)).endless);
    }

    /// Four frame corners (each an L of three voxels) at the corners of a square of side
    /// `3·k`, every matrix a quarter-turn times `k`, as the workbench would place them for k = 1.
    fn corner_ring(k: i32) -> HashMap<V3, (i32, M3)> {
        let rot = |turns: i32| -> M3 {
            let m: M3 = match turns {
                0 => ID,
                1 => [0, 1, 0, -1, 0, 0, 0, 0, 1],
                2 => [-1, 0, 0, 0, -1, 0, 0, 0, 1],
                _ => [0, -1, 0, 1, 0, 0, 0, 0, 1],
            };
            m.map(|c| c * k)
        };
        let n = 3 * k;
        // each L reaches along its -X and +Y rows
        [([n, 0, 0], 0), ([n, n, 0], 1), ([0, n, 0], 2), ([0, 0, 0], 3)]
            .into_iter()
            .map(|(p, t)| (p, (door::FRAME_CORNER, rot(t))))
            .collect()
    }

    /// Traces `pieces` from the corner at `start`, looking pieces up by any voxel they occupy
    /// (their position and both ends), as the game's voxel map does.
    fn trace_ring(pieces: &HashMap<V3, (i32, M3)>, start: V3) -> Traced {
        let ends_of = |p: V3| pieces.get(&p).and_then(|&(kd, m)| frame_ends(kd, p, &m, 0));
        let mut by_voxel: HashMap<V3, (V3, Ends)> = HashMap::new();
        for &p in pieces.keys() {
            let e = ends_of(p).expect("frame piece");
            for v in [e.a, e.b, p] {
                by_voxel.insert(v, (p, e));
            }
        }
        trace(start, ends_of(start).expect("corner"), |v| by_voxel.get(&v).copied())
    }

    #[test]
    fn a_plain_frame_closes_round_its_inside() {
        let t = trace_ring(&corner_ring(1), [3, 0, 0]);
        let Trace::Closed(o) = t.end else { panic!("{t:?}") };
        // the 2×2 inside of the 4×4 ring
        assert_eq!(
            o,
            Opening { normal: [0, 0, 1], side: [1, 0, 0], up: [0, 1, 0], base: [1, 1, 0], width: 1, height: 1 }
        );
        assert_eq!(t.pieces.len(), 4);
    }

    #[test]
    fn a_stretched_frame_opening_overshoots() {
        let t = trace_ring(&corner_ring(2), [6, 0, 0]);
        let Trace::Closed(o) = t.end else { panic!("{t:?}") };
        // the frame spans 0..=6, but the opening's cells run 2..=22 in steps of 2
        assert_eq!(
            o,
            Opening { normal: [0, 0, 2], side: [2, 0, 0], up: [0, 2, 0], base: [2, 2, 0], width: 10, height: 10 }
        );
    }

    #[test]
    fn a_missing_piece_breaks_the_trace() {
        let mut ring = corner_ring(1);
        ring.remove(&[0, 3, 0]);
        let t = trace_ring(&ring, [3, 0, 0]);
        assert!(matches!(t.end, Trace::Broken { at: [0, 2, 0], .. }), "{t:?}");
    }
}
