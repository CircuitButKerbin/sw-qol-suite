//! Compartments: the enclosed spaces of a body that hold fluid, worked out the way the game
//! does when it builds a vehicle (`FUN_140489520`, 1.15.27). The game's notes are in the shared
//! reverse-engineering repository (`notes/compartments.typ`); the short version:
//!
//! - Walls are the definitions' `<buoyancy_surfaces>` (a microcontroller's own list instead),
//!   placed and rotated like the component's voxels, as the game's pieces: a square covers a
//!   voxel face, a triangle (shape 2) the half of it at the corner `−(row0 + row2)` of its basis
//!   (two of the face's four quarter pieces), an edge slope (shape 6) the plane through the
//!   voxel's centre and two opposite edges, and a corner slope the triangle cutting off one corner
//!   (shape 7 the corner its normal points away from, shape 8 the one it points to). A flat
//!   piece's face is the first of x, y, z of the rotated normal that is exactly ±1, so a
//!   stretched component loses the walls along its stretched axis.
//! - The game records every piece on both sides (`FUN_140483040`) and builds a room by crawling
//!   from piece to piece over shared edges, the tightest turn round each (`FUN_1404ec650`, the
//!   shape table `FUN_140355a20`). With every piece two-sided, that crawl bounds exactly the
//!   space the pieces enclose, so here a compartment is a flood through that space: whole voxels
//!   where nothing cuts them (through any uncovered quarter of a face), and a grid of
//!   [`SAMPLES`]³ points in a voxel a slope cuts, which the slope's plane separates.
//! - Only components whose matrix is a rotation (a signed permutation, `FUN_14038bcc0`) give
//!   walls at all (1.15.33): a stretched, sheared or collapsed part adds nothing.
//! - Doors are walls across their opening, as if closed: the door family from its definition's
//!   `door_*` rectangle, custom doors from the rectangle the game's frame trace gives
//!   ([`super::joint::trace`], `FUN_140519d80`). A custom frame's opening is left open when a piece
//!   already in the face map has a corner strictly inside it (`FUN_1404e9c00`).
//! - One that reaches the outside of the body isn't a compartment.
//! - Its capacity isn't its volume: the game counts half voxels up each z column, between the
//!   pieces that face up and those that face down (`FUN_14035b1a0`, 1.15.33; see [`units`]). A
//!   voxel cut by a slope without a z part counts whole, and a piece covering only part of a
//!   z face still ends the column there, however much room there is beyond it. 1.5625 units per
//!   voxel (15.625 litres as the game shows it, see `vehicle::water::LITRES_PER_UNIT`).
//!
//! Everything here works on a [`BodySnap`], in the body's voxel space.

#![allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::OnceLock;

use super::joint::{self, Opening, Trace};
use super::vehicle::{add, dir, mirror_signs, mul, xform, BodySnap, Comp, DoorRect, M3, V3};

fn min3(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i].min(b[i]))
}

fn max3(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i].max(b[i]))
}

/// Capacity per voxel of compartment, in the game's fluid units (0.015625 × 100, like a tank).
pub const UNITS_PER_VOXEL: f64 = 1.5625;

/// Area (m²) of each kind of face-map piece, as the game gives it to the air and water forces
/// (`FUN_140351f00`, 1.15.28): a voxel face, a quarter triangle of one, an edge slope (wedge)
/// and a corner slope (pyramid).
pub const AREA_SQUARE: f64 = 0.0625;
pub const AREA_QUARTER: f64 = 0.015625;
pub const AREA_EDGE_SLOPE: f64 = 0.125;
pub const AREA_CORNER_SLOPE: f64 = 0.088_388_347_648_318_44; // √0.25 · √0.125 · 0.5

/// A sloped piece: the voxel it cuts, its (rounded) normal and its plane (see [`Cut`]).
struct Slope {
    voxel: V3,
    normal: V3,
    at: f64,
    area: f64,
}

/// A wall piece of the body's outer skin, which the game's air and water forces act on.
#[derive(Debug, Clone, Copy)]
pub struct SkinPiece {
    /// centre, in body voxel space
    pub pos: [f64; 3],
    /// outward unit normal, in body voxel space
    pub normal: [f64; 3],
    /// m²
    pub area: f64,
}

/// The voxel whose column the game's skin search scans (`FUN_1404e5800`, `system+0x608`): that of
/// the first piece facing −z put in the face map, parts in body order and each part's surfaces in
/// order, a piece before its match on the other side. `None` when no part has one.
#[must_use]
pub fn skin_scan_voxel(body: &BodySnap) -> Option<V3> {
    for comp in body.comps.iter().filter(|c| joint::is_plain(&c.m)) {
        for s in comp.buoy() {
            let Some(piece) = piece(s.shape, s.orient) else { continue };
            let p = comp.voxel(s.pos);
            match piece {
                Piece::Square(o) | Piece::Triangle(o) => match face_dir(xform(&comp.m, dir(o))) {
                    Some(5) => return Some(p),
                    // its match, facing −z, on the voxel beyond
                    Some(4) => return Some(add(p, step(4))),
                    _ => {},
                },
                slope => {
                    let k = slope_coefficients(&slope);
                    let b = s.basis.map(|x| x as f32);
                    let local: [f32; 3] = std::array::from_fn(|i| k[0] * b[i] + k[1] * b[3 + i] + k[2] * b[6 + i]);
                    let n = round_normal(xform_f(&comp.m, local));
                    let ones = n.iter().filter(|c| c.abs() == 1).count();
                    let zeros = n.iter().filter(|&&c| c == 0).count();
                    let valid = match slope {
                        Piece::EdgeSlope => ones == 2 && zeros == 1,
                        Piece::CornerSlope { .. } => ones == 3,
                        _ => false,
                    };
                    if valid && n[2] != 0 {
                        return Some(p);
                    }
                },
            }
        }
    }
    None
}

/// Most voxels the outside of a body may have before [`FaceMap::skin`] gives up.
pub const MAX_OUTSIDE_VOXELS: usize = 4_000_000;

/// What a buoyancy surface can become (`FUN_140483460`), by shape. Every other shape adds
/// nothing to the face map.
enum Piece {
    /// Shapes 1, 4, 5: a square on the face its orientation points at.
    Square(i32),
    /// Shape 2: a triangle, half of that face.
    Triangle(i32),
    /// Shape 6: a slope across an edge (its normal has two ±1 parts).
    EdgeSlope,
    /// Shapes 7 and 8: a slope across a corner (three ±1 parts); 8 is an inverted pyramid's.
    CornerSlope { inverted: bool },
}

fn piece(shape: i32, orient: i32) -> Option<Piece> {
    match shape {
        1 | 4 | 5 => Some(Piece::Square(orient)),
        2 => Some(Piece::Triangle(orient)),
        6 => Some(Piece::EdgeSlope),
        7 => Some(Piece::CornerSlope { inverted: false }),
        8 => Some(Piece::CornerSlope { inverted: true }),
        _ => None,
    }
}

/// All four quarters of a face.
const FULL: u8 = 0xf;

/// The quarters of face `d` (as [`quarter_at`] numbers them) a triangle with its right angle at
/// `corner` covers: the two along the face edges that meet there. `None` if `corner` isn't a
/// corner of that face (a component matrix that isn't a rotation).
fn triangle_quarters(d: u8, corner: V3) -> Option<u8> {
    let a = usize::from(d >> 1);
    let (u, v) = (corner[(a + 1) % 3], corner[(a + 2) % 3]);
    if corner[a] != 0 || u.abs() != 1 || v.abs() != 1 {
        return None;
    }
    Some((if u > 0 { 1 } else { 2 }) | (if v > 0 { 4 } else { 8 }))
}

/// The quarter of a face of axis `a` that the point `x` (voxel-local, centre 0) lies over: bit 0
/// along the `+u` edge, 1 `−u`, 2 `+v`, 3 `−v`, with `u` the axis after `a` and `v` the one after
/// that.
fn quarter_at(a: usize, x: [f64; 3]) -> u8 {
    let (u, v) = (x[(a + 1) % 3], x[(a + 2) % 3]);
    if u.abs() > v.abs() {
        if u > 0.0 { 1 } else { 2 }
    } else if v > 0.0 {
        4
    } else {
        8
    }
}

/// A plane cutting a voxel: the points `x` (voxel-local, centre 0, side 1) with `normal·x = at`.
/// An edge slope's passes through the centre (`at` 0); a corner slope's cuts off the corner at
/// distance `at = ∓0.5` along its normal (− for a pyramid, + for an inverted one).
#[derive(Clone, Copy)]
struct Cut {
    normal: [f64; 3],
    at: f64,
}

impl Cut {
    fn side(&self, x: [f64; 3]) -> bool {
        self.normal[0] * x[0] + self.normal[1] * x[1] + self.normal[2] * x[2] > self.at
    }
}

/// Points per side of a voxel a slope cuts.
pub const SAMPLES: usize = 4;
/// Where the points sit off the regular grid (voxel units), so that none lies on a piece's plane
/// (`x = ±y`, `±x ± y ± z = ±0.5`, ...).
const JITTER: [f64; 3] = [0.0123, 0.0071, 0.0167];
/// A node that stands for a whole voxel nothing cuts.
const WHOLE: u8 = u8::MAX;

/// The voxel-local position of sample `i`.
fn sample_pos(i: u8) -> [f64; 3] {
    let idx = sample_idx(i);
    std::array::from_fn(|a| (f64::from(idx[a]) + 0.5) / SAMPLES as f64 - 0.5 + JITTER[a])
}

/// Sample `i`'s position in the grid, per axis.
fn sample_idx(i: u8) -> [u8; 3] {
    let n = SAMPLES as u8;
    [i % n, i / n % n, i / (n * n)]
}

fn sample_of(idx: [u8; 3]) -> u8 {
    let n = SAMPLES as u8;
    idx[0] + n * idx[1] + n * n * idx[2]
}

/// The sample next to `i` along `d`, if still in the voxel.
fn sample_step(i: u8, d: u8) -> Option<u8> {
    let mut idx = sample_idx(i);
    let a = usize::from(d >> 1);
    idx[a] = if d & 1 == 0 { idx[a] + 1 } else { idx[a].checked_sub(1)? };
    (usize::from(idx[a]) < SAMPLES).then(|| sample_of(idx))
}

/// The sample across the face toward `d` in the neighbouring voxel (the layer on that side).
fn sample_across(i: u8, d: u8) -> u8 {
    let mut idx = sample_idx(i);
    let a = usize::from(d >> 1);
    idx[a] = if d & 1 == 0 { 0 } else { SAMPLES as u8 - 1 };
    sample_of(idx)
}

/// Where sample `i` meets the face toward `d` (straight out along the face's axis).
fn on_face(i: u8, d: u8) -> [f64; 3] {
    let mut x = sample_pos(i);
    x[usize::from(d >> 1)] = if d & 1 == 0 { 0.5 } else { -0.5 };
    x
}

/// Whether nothing in `cuts` lies between sample `i` and its point on the face toward `d`.
fn reaches_face(cuts: &[Cut], i: u8, d: u8) -> bool {
    let (x, y) = (sample_pos(i), on_face(i, d));
    cuts.iter().all(|c| c.side(x) == c.side(y))
}

/// The samples of a voxel on its face toward `d`.
fn face_samples(d: u8) -> impl Iterator<Item = u8> {
    (0..(SAMPLES * SAMPLES * SAMPLES) as u8).filter(move |&i| sample_step(i, d).is_none())
}

/// A slope's normal in the surface's basis rows (`a·row0 + b·row1 + c·row2`, `FUN_1402f8d40`).
fn slope_coefficients(p: &Piece) -> [f32; 3] {
    match p {
        // the game's constant is 0.7071; only the direction matters here
        Piece::EdgeSlope => [0.0, std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2],
        _ => [-0.57735, 0.57735, 0.57735],
    }
}

/// `Mᵀ·v` for a float vector (see [`xform`]).
fn xform_f(m: &M3, v: [f32; 3]) -> [f32; 3] {
    let m = m.map(|x| x as f32);
    [
        m[0] * v[0] + m[3] * v[1] + m[6] * v[2],
        m[1] * v[0] + m[4] * v[1] + m[7] * v[2],
        m[2] * v[0] + m[5] * v[1] + m[8] * v[2],
    ]
}

/// The face a flat piece with (rotated) normal `n` goes on, as `FUN_140483460` picks it: the
/// first of x, y, z that is exactly ±1. So a normal stretched by the component's matrix (a 2
/// where a 1 would be) gives no wall at all, and a skewed one (`1, 0, 1`) gives the x face.
fn face_dir(n: V3) -> Option<u8> {
    match n {
        [1, _, _] => Some(0),
        [-1, _, _] => Some(1),
        [_, 1, _] => Some(2),
        [_, -1, _] => Some(3),
        [_, _, 1] => Some(4),
        [_, _, -1] => Some(5),
        _ => None,
    }
}

/// A rotated slope normal as `FUN_140483040` hands it on: divided by its first part strictly
/// between 0 and 1 (in size), then rounded.
fn round_normal(v: [f32; 3]) -> V3 {
    let k = v.iter().map(|c| c.abs()).find(|&a| a > 0.0 && a < 1.0).unwrap_or(1.0);
    v.map(|c| (c / k + 0.5).floor() as i32)
}

/// The step to the neighbour in direction `d`.
#[must_use]
pub fn step(d: u8) -> V3 {
    dir(i32::from(d))
}

/// `local` mirrored by a definition's mirror bits (x=1, y=2, z=4), as the door code does it.
fn mirrored(local: V3, mirror: u8) -> V3 {
    mul(local, mirror_signs(mirror))
}

/// The walls of one body.
#[derive(Default)]
pub struct FaceMap {
    /// voxel -> faces that are completely covered (bit `d`: the face toward direction `d`)
    walls: HashMap<V3, u8>,
    /// (voxel, direction) -> the quarters of that face covered by a piece (see [`quarter_at`];
    /// the same mask from both sides)
    quarters: HashMap<(V3, u8), u8>,
    /// voxel -> the quarters of each of its faces covered by pieces placed in that voxel itself
    /// (all six full: a solid block)
    own: HashMap<V3, [u8; 6]>,
    /// voxel -> the slopes cutting it
    cuts: HashMap<V3, Vec<Cut>>,
    /// the sloped pieces, each in the voxel it cuts
    slopes: Vec<Slope>,
    /// faces that are walls because a door closes them (voxel, direction), for drawing
    doors: HashSet<(V3, u8)>,
    lo: V3,
    hi: V3,
    /// the outside for each cube size from [`MIN_CUBE`], worked out the first time a hole is looked
    /// for (it doesn't depend on where from); `None` if the body is too big
    outsides: [OnceLock<Option<Outside>>; (MAX_CUBE - MIN_CUBE + 1) as usize],
}

/// Longest side of a custom door looked for (the game has no limit; this only stops a frame that
/// isn't closed from being followed forever).
const MAX_DOOR_SIDE: i32 = 256;

impl FaceMap {
    #[must_use]
    pub fn build(body: &BodySnap) -> Self {
        let mut map = Self { lo: [i32::MAX; 3], hi: [i32::MIN; 3], ..Self::default() };
        for comp in &body.comps {
            // the game leaves out every surface of a part whose matrix isn't a rotation
            let surfaces = if joint::is_plain(&comp.m) { comp.buoy() } else { &[] };
            for s in surfaces {
                let Some(piece) = piece(s.shape, s.orient) else { continue };
                let p = comp.voxel(s.pos);
                map.grow(p);
                match piece {
                    Piece::Square(o) => {
                        if let Some(d) = face_dir(xform(&comp.m, dir(o))) {
                            map.cover(p, d, FULL, true);
                        }
                    },
                    Piece::Triangle(o) => {
                        if let Some(d) = face_dir(xform(&comp.m, dir(o))) {
                            // the right angle is at −(row0 + row2) of the surface's basis
                            let b = s.basis;
                            let corner = xform(&comp.m, [-(b[0] + b[6]), -(b[1] + b[7]), -(b[2] + b[8])]);
                            // the game falls back to a fixed pair when the matrix isn't a rotation;
                            // which isn't known, so the whole face here
                            map.cover(p, d, triangle_quarters(d, corner).unwrap_or(FULL), true);
                        }
                    },
                    slope => {
                        let k = slope_coefficients(&slope);
                        let b = s.basis.map(|x| x as f32);
                        let local: [f32; 3] = std::array::from_fn(|i| k[0] * b[i] + k[1] * b[3 + i] + k[2] * b[6 + i]);
                        let n = round_normal(xform_f(&comp.m, local));
                        let ones = n.iter().filter(|c| c.abs() == 1).count();
                        let zeros = n.iter().filter(|&&c| c == 0).count();
                        let (valid, at) = match slope {
                            Piece::EdgeSlope => (ones == 2 && zeros == 1, 0.0),
                            Piece::CornerSlope { inverted } => (ones == 3, if inverted { 0.5 } else { -0.5 }),
                            _ => (false, 0.0),
                        };
                        if valid {
                            let area = if ones == 2 { AREA_EDGE_SLOPE } else { AREA_CORNER_SLOPE };
                            map.slopes.push(Slope { voxel: p, normal: n, at, area });
                            map.cuts.entry(p).or_default().push(Cut { normal: n.map(f64::from), at });
                        }
                    },
                }
            }
            if let Some(door) = comp.def.door {
                map.door(comp, &door);
            }
        }
        map.custom_doors(body);
        map
    }

    /// A whole wall on face `d` of `p` (a door's).
    fn wall(&mut self, p: V3, d: u8, own: bool) {
        self.cover(p, d, FULL, own);
    }

    /// Pieces covering `mask` quarters of face `d` of `p`, and so of the matching face of the
    /// voxel beyond it. `own`: placed by a component in `p`.
    fn cover(&mut self, p: V3, d: u8, mask: u8, own: bool) {
        self.cover_between(p, d, add(p, step(d)), mask, own);
    }

    /// As [`Self::cover`], with the matching piece on `q` (a door's goes on the cell plus its
    /// normal, whatever the normal is).
    fn cover_between(&mut self, p: V3, d: u8, q: V3, mask: u8, own: bool) {
        for (v, e) in [(p, d), (q, d ^ 1)] {
            let m = self.quarters.entry((v, e)).or_default();
            *m |= mask;
            if *m == FULL {
                *self.walls.entry(v).or_default() |= 1 << e;
            }
        }
        if own {
            self.own.entry(p).or_default()[usize::from(d)] |= mask;
        }
        self.grow(p);
        self.grow(q);
    }

    /// A door of the door family (hatches, sliding doors, dock hatches): its opening is a wall,
    /// as if closed (the game's frame record for it, `FUN_1404b76d0`, always is).
    fn door(&mut self, comp: &Comp, door: &DoorRect) {
        let mirror = comp.def.mirror;
        let vec = |v: V3| xform(&comp.m, mirrored(v, mirror));
        let (normal, side, up) = (vec(door.normal), vec(door.side), vec(door.up));
        let base = add(comp.pos, vec(door.base));
        let Some(d) = face_dir(normal) else { return };
        if !(0..MAX_DOOR_SIDE).contains(&door.side_dist) || !(0..MAX_DOOR_SIDE).contains(&door.up_dist) {
            return;
        }
        for i in 0..=door.side_dist {
            for j in 0..=door.up_dist {
                let c = add(base, add(mul(side, [i; 3]), mul(up, [j; 3])));
                self.wall(c, d, false);
                self.doors.insert((c, d));
            }
        }
    }

    /// Custom doors, as the game builds them when the vehicle spawns: from each frame corner
    /// (`custom_door_type` 1), in the body's order, the game's trace round the frame
    /// ([`joint::trace`]); corners a trace goes through start none of their own. Each closed
    /// trace's opening becomes walls ([`Self::custom_door`]). Door Hinge halves, which can stand
    /// in a frame, aren't followed here.
    fn custom_doors(&mut self, body: &BodySnap) {
        let ends = |ci: usize| {
            let c = body.comps.get(ci)?;
            joint::frame_ends(c.def.custom_door?, c.pos, &c.m, c.def.mirror)
        };
        let order: Vec<usize> = body.logic.iter().copied().chain(0..body.comps.len()).collect();
        let mut visited: HashSet<V3> = HashSet::new();
        let mut started: HashSet<usize> = HashSet::new();
        for ci in order {
            let Some(corner) = body.comps.get(ci) else { continue };
            if corner.def.custom_door != Some(joint::door::FRAME_CORNER)
                || visited.contains(&corner.pos)
                || !started.insert(ci)
            {
                continue;
            }
            let Some(start) = ends(ci) else { continue };
            let t = joint::trace(corner.pos, start, |v| {
                let &cj = body.vox.get(&v)?;
                Some((body.comps.get(cj)?.pos, ends(cj)?))
            });
            visited.extend(t.pieces.iter().copied());
            if let Trace::Closed(o) = t.end {
                self.custom_door(&o);
            }
        }
    }

    /// A custom frame's opening as walls (`FUN_1404e9c00`): every cell `base + i·side + j·up`
    /// gets the piece facing along the normal, and its match on the cell plus the normal. Unless
    /// a piece already in the face map, in one of those cells or the ones beyond, has a corner
    /// strictly inside the box from the base cell to the far cell plus the normal (half voxels):
    /// then the opening stays open.
    fn custom_door(&mut self, o: &Opening) {
        let Some(d) = face_dir(o.normal) else { return };
        if !(0..MAX_DOOR_SIDE).contains(&o.width) || !(0..MAX_DOOR_SIDE).contains(&o.height) {
            return;
        }
        let cell = |i: i32, j: i32| add(o.base, add(mul(o.side, [i; 3]), mul(o.up, [j; 3])));
        let far = add(cell(o.width, o.height), o.normal);
        let (lo, hi) = (min3(o.base, far).map(|c| c * 2), max3(o.base, far).map(|c| c * 2));
        let cells: Vec<V3> = (0..=o.width).flat_map(|i| (0..=o.height).map(move |j| (i, j))).map(|(i, j)| cell(i, j)).collect();
        let blocked = cells.iter().any(|&c| self.corner_inside(c, lo, hi) || self.corner_inside(add(c, o.normal), lo, hi));
        if blocked {
            return;
        }
        for c in cells {
            self.cover_between(c, d, add(c, o.normal), FULL, false);
            self.doors.insert((c, d));
        }
    }

    /// Whether a piece in voxel `v` has a corner strictly between `lo` and `hi` (half voxels): a
    /// face's corners (and its centre for a part of a face, which is made of quarter pieces), a
    /// slope's where its plane meets the voxel's edges.
    fn corner_inside(&self, v: V3, lo: V3, hi: V3) -> bool {
        let inside = |p: V3| (0..3).all(|k| lo[k] < 2 * v[k] + p[k] && 2 * v[k] + p[k] < hi[k]);
        for e in 0..6u8 {
            let mask = self.quarters.get(&(v, e)).copied().unwrap_or(0);
            if mask == 0 {
                continue;
            }
            let a = usize::from(e >> 1);
            let at = |u: i32, w: i32| {
                let mut p = [0; 3];
                p[a] = if e & 1 == 0 { 1 } else { -1 };
                p[(a + 1) % 3] = u;
                p[(a + 2) % 3] = w;
                p
            };
            let mut corners: Vec<V3> = vec![];
            if mask == FULL {
                corners.extend([at(1, 1), at(1, -1), at(-1, 1), at(-1, -1)]);
            } else {
                corners.push(at(0, 0));
                for (bit, pair) in [(1, [at(1, 1), at(1, -1)]), (2, [at(-1, 1), at(-1, -1)]), (4, [at(1, 1), at(-1, 1)]), (8, [at(1, -1), at(-1, -1)])] {
                    if mask & bit != 0 {
                        corners.extend(pair);
                    }
                }
            }
            if corners.into_iter().any(inside) {
                return true;
            }
        }
        self.cuts.get(&v).is_some_and(|cuts| {
            cuts.iter().any(|c| {
                // the plane through the voxel's edges, in half voxels: normal · p = 2·at
                (-1..=1).flat_map(|x| (-1..=1).flat_map(move |y| (-1..=1).map(move |z| [x, y, z]))).any(|p: V3| {
                    p.iter().any(|q| q.abs() == 1)
                        && (c.normal[0] * f64::from(p[0]) + c.normal[1] * f64::from(p[1]) + c.normal[2] * f64::from(p[2]) - 2.0 * c.at).abs() < 1e-6
                        && inside(p)
                })
            })
        })
    }

    /// The pieces of the outer skin: the walls the outside of the body reaches, through the same
    /// flood as a compartment's ([`fill`]) from beyond the body's bounds. A face piece counts with
    /// the quarters of it the outside meets, a slope on the side the outside meets (both, if both).
    /// The game builds its own skin in the same crawl as the compartments (`FUN_1404f0cc0`).
    /// `None` if the outside is bigger than [`MAX_OUTSIDE_VOXELS`].
    #[must_use]
    pub fn skin(&self) -> Option<Vec<SkinPiece>> {
        if self.lo[0] > self.hi[0] {
            return Some(vec![]);
        }
        let lo = self.lo.map(|c| c.saturating_sub(1));
        let hi = self.hi.map(|c| c.saturating_add(1));
        let f = flood(self, (lo, WHOLE), MAX_OUTSIDE_VOXELS, Some((lo, hi)));
        if f.too_big {
            return None;
        }
        // (voxel, direction) -> the covered quarters of that face the outside meets
        let mut met: HashMap<(V3, u8), u8> = HashMap::new();
        // voxel -> for each of its slopes, whether the outside meets its + and − side
        let mut sides: HashMap<V3, Vec<[bool; 2]>> = HashMap::new();
        for &(p, i) in &f.reached {
            if i == WHOLE {
                for d in 0..6u8 {
                    let m = self.quarters.get(&(p, d)).copied().unwrap_or(0);
                    if m != 0 {
                        *met.entry((p, d)).or_default() |= m;
                    }
                }
                continue;
            }
            let x = sample_pos(i);
            for d in 0..6u8 {
                if sample_step(i, d).is_none() {
                    let m = self.quarters.get(&(p, d)).copied().unwrap_or(0) & quarter_at(usize::from(d >> 1), x);
                    if m != 0 {
                        *met.entry((p, d)).or_default() |= m;
                    }
                }
            }
            if let Some(cuts) = self.cuts.get(&p) {
                let seen = sides.entry(p).or_insert_with(|| vec![[false; 2]; cuts.len()]);
                for (c, s) in cuts.iter().zip(seen.iter_mut()) {
                    s[usize::from(!c.side(x))] = true;
                }
            }
        }
        let centre = |p: V3| p.map(f64::from);
        let mut out = vec![];
        for ((p, d), m) in met {
            let n = step(d).map(|c| -f64::from(c));
            let c = centre(p);
            out.push(SkinPiece {
                pos: std::array::from_fn(|i| c[i] - 0.5 * n[i]),
                normal: n,
                area: f64::from(m.count_ones()) * AREA_QUARTER,
            });
        }
        let mut index: HashMap<V3, usize> = HashMap::new();
        for s in &self.slopes {
            let k = index.entry(s.voxel).or_insert(0);
            let seen = sides.get(&s.voxel).and_then(|v| v.get(*k)).copied().unwrap_or([false; 2]);
            *k += 1;
            let n = s.normal.map(f64::from);
            let len2 = n[0] * n[0] + n[1] * n[1] + n[2] * n[2];
            let len = len2.sqrt();
            let c = centre(s.voxel);
            // the piece's centre: on its plane, along the normal from the voxel's centre
            let pos = std::array::from_fn(|i| c[i] + n[i] * s.at / len2);
            for (side, sign) in [(seen[0], 1.0), (seen[1], -1.0)] {
                if side {
                    out.push(SkinPiece { pos, normal: n.map(|x| sign * x / len), area: s.area });
                }
            }
        }
        Some(out)
    }

    /// The bounds of every voxel holding a piece: the game's `system+0x618..0x62c`.
    #[must_use]
    pub fn bounds(&self) -> (V3, V3) {
        (self.lo, self.hi)
    }

    /// Whether `p` holds a piece facing −z, as the game's skin search looks for (`FUN_1404e9c00`):
    /// a face toward −z, or a slope with a z part (it lies on both sides of its voxel).
    #[must_use]
    pub fn faces_rear(&self, p: V3) -> bool {
        self.quarters.get(&(p, 5)).copied().unwrap_or(0) != 0
            || self.slopes.iter().any(|s| s.voxel == p && s.normal[2] != 0)
    }

    /// Whether face `d` of `p` is a wall only because a door closes it.
    #[must_use]
    pub fn is_door(&self, p: V3, d: u8) -> bool {
        self.doors.contains(&(p, d)) || self.doors.contains(&(add(p, step(d)), d ^ 1))
    }

    fn grow(&mut self, p: V3) {
        for i in 0..3 {
            self.lo[i] = self.lo[i].min(p[i]);
            self.hi[i] = self.hi[i].max(p[i]);
        }
    }

    /// Whether the face of `p` toward direction `d` is a wall.
    #[must_use]
    pub fn sealed(&self, p: V3, d: u8) -> bool {
        self.walls.get(&p).is_some_and(|w| w & (1 << d) != 0)
    }

    /// Whether `p` is a solid block (walls of its own covering all six faces).
    #[must_use]
    pub fn solid(&self, p: V3) -> bool {
        self.own.get(&p).is_some_and(|w| w.iter().all(|&m| m == FULL))
    }

    /// Whether a slope cuts `p` (so that it can hold more than one space).
    #[must_use]
    pub fn is_cut(&self, p: V3) -> bool {
        self.cuts.contains_key(&p)
    }

    /// Whether any piece covers part of face `d` of `p`.
    #[must_use]
    pub fn covered(&self, p: V3, d: u8) -> bool {
        self.quarters.get(&(p, d)).is_some_and(|&m| m != 0)
    }

    /// Whether `p` is within the body's walls' bounds (outside is open water or air).
    #[must_use]
    pub fn contains(&self, p: V3) -> bool {
        (0..3).all(|i| self.lo[i] <= p[i] && p[i] <= self.hi[i])
    }
}

/// A face that lets a compartment out: the face of `voxel` toward direction `dir`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Hole {
    pub voxel: V3,
    pub dir: u8,
}

/// What filling from a voxel finds.
pub enum Fill {
    /// The voxel is a solid block: in no compartment.
    Solid,
    /// The voxel is outside the body's walls.
    Outside,
    /// More than the limit of voxels: given up.
    TooBig,
    /// A compartment: its voxels and capacity (game fluid units).
    Sealed { cells: HashSet<V3>, units: f64 },
    /// Open to the outside. `holes` are the faces of the openings found (sealing them all would
    /// close it, if `closed`); `cells` and `units` are what it would then hold. `cells` is empty when no
    /// wall could be told apart from open space along the way out (nothing like a hull).
    Open { holes: Vec<Hole>, closed: bool, cells: HashSet<V3>, units: f64 },
}

/// A place the flood reaches: a voxel and one of its samples, or [`WHOLE`].
type Node = (V3, u8);

/// The places next to `node` and the face crossed to each (none within a voxel), with `None` for
/// leaving `inside`.
fn neighbours(map: &FaceMap, node: Node, inside: &dyn Fn(V3) -> bool, out: &mut Vec<(Option<Node>, Option<Hole>)>) {
    out.clear();
    let (voxel, sample) = node;
    if sample == WHOLE {
        for d in 0..6u8 {
            let mask = map.quarters.get(&(voxel, d)).copied().unwrap_or(0);
            if mask == FULL {
                continue;
            }
            let hole = Some(Hole { voxel, dir: d });
            let beyond = add(voxel, step(d));
            if !inside(beyond) {
                out.push((None, hole));
            } else if let Some(cuts) = map.cuts.get(&beyond) {
                // the samples beyond the face where it is open, with no slope in the way
                let a = usize::from(d >> 1);
                for j in face_samples(d ^ 1) {
                    if mask & quarter_at(a, sample_pos(j)) == 0 && reaches_face(cuts, j, d ^ 1) {
                        out.push((Some((beyond, j)), hole));
                    }
                }
            } else {
                out.push((Some((beyond, WHOLE)), hole));
            }
        }
        return;
    }
    let here = sample_pos(sample);
    let cuts = map.cuts.get(&voxel).map_or(&[][..], Vec::as_slice);
    for d in 0..6u8 {
        if let Some(j) = sample_step(sample, d) {
            let there = sample_pos(j);
            if cuts.iter().all(|c| c.side(here) == c.side(there)) {
                out.push((Some((voxel, j)), None));
            }
            continue;
        }
        let mask = map.quarters.get(&(voxel, d)).copied().unwrap_or(0);
        if mask & quarter_at(usize::from(d >> 1), here) != 0 || !reaches_face(cuts, sample, d) {
            continue;
        }
        let hole = Some(Hole { voxel, dir: d });
        let beyond = add(voxel, step(d));
        if !inside(beyond) {
            out.push((None, hole));
            continue;
        }
        match map.cuts.get(&beyond) {
            Some(cuts) => {
                let j = sample_across(sample, d);
                if reaches_face(cuts, j, d ^ 1) {
                    out.push((Some((beyond, j)), hole));
                }
            },
            None => out.push((Some((beyond, WHOLE)), hole)),
        }
    }
}

/// One flood: the nodes reached, and whether it got out of the body's bounds.
struct Flood {
    reached: HashSet<Node>,
    escape: bool,
    too_big: bool,
}

/// Floods from `start` through the space the pieces leave open, up to `limit` nodes. Without
/// `bounds`, it ends on leaving the body's bounds; with them, it stays within them.
fn flood(map: &FaceMap, start: Node, limit: usize, bounds: Option<(V3, V3)>) -> Flood {
    let inside = |p: V3| match bounds {
        Some((lo, hi)) => (0..3).all(|i| lo[i] <= p[i] && p[i] <= hi[i]),
        None => map.contains(p),
    };
    let mut f = Flood { reached: HashSet::from([start]), escape: false, too_big: false };
    let mut queue = VecDeque::from([start]);
    let mut next = Vec::with_capacity(SAMPLES * SAMPLES);
    while let Some(node) = queue.pop_front() {
        neighbours(map, node, &inside, &mut next);
        for &(n, _) in &next {
            let Some(n) = n else {
                if bounds.is_none() {
                    f.escape = true;
                    return f;
                }
                continue;
            };
            if f.reached.insert(n) {
                if f.reached.len() > limit {
                    f.too_big = true;
                    return f;
                }
                queue.push_back(n);
            }
        }
    }
    f
}

/// The node to start from in voxel `p`, at `at` within it (voxel-local, centre 0).
fn start_node(map: &FaceMap, p: V3, at: [f64; 3]) -> Node {
    if !map.is_cut(p) {
        return (p, WHOLE);
    }
    let dist = |i: u8| {
        let x = sample_pos(i);
        (0..3).map(|a| (x[a] - at[a]).powi(2)).sum::<f64>()
    };
    let best = (0..(SAMPLES * SAMPLES * SAMPLES) as u8).min_by(|&a, &b| dist(a).total_cmp(&dist(b))).unwrap_or(0);
    (p, best)
}

// ---------------------------------------------------------------------------------------
// holes

/// The narrowest and the widest cube the outside is taken to be: a hole is a gap in the walls
/// narrower than the cube (so up to `MAX_CUBE − 1` voxels across).
const MIN_CUBE: i32 = 2;
const MAX_CUBE: i32 = 6;
/// Most voxels in the box the outside is worked out over.
const MAX_GRID: usize = 32 << 20;

/// A dense box of voxels, `lo` its first corner and `n` its size.
struct Grid {
    lo: V3,
    n: [usize; 3],
}

impl Grid {
    fn len(&self) -> usize {
        self.n[0] * self.n[1] * self.n[2]
    }

    fn stride(&self, a: usize) -> usize {
        match a {
            0 => 1,
            1 => self.n[0],
            _ => self.n[0] * self.n[1],
        }
    }

    fn index(&self, v: V3) -> Option<usize> {
        let mut i = 0;
        for a in (0..3).rev() {
            let c = usize::try_from(v[a].wrapping_sub(self.lo[a])).ok().filter(|&c| c < self.n[a])?;
            i = i * self.n[a] + c;
        }
        Some(i)
    }

    fn voxel(&self, i: usize) -> V3 {
        let c = [i % self.n[0], i / self.n[0] % self.n[1], i / (self.n[0] * self.n[1])];
        std::array::from_fn(|a| self.lo[a].wrapping_add(i32::try_from(c[a]).unwrap_or(0)))
    }

    /// Calls `f` with the indices of each line of the box along axis `a`, in order.
    fn lines(&self, a: usize, mut f: impl FnMut(&mut dyn Iterator<Item = usize>)) {
        let (s, len) = (self.stride(a), self.n[a]);
        for i in 0..self.len() {
            // the first voxel of each line
            if i / s % len == 0 {
                f(&mut (0..len).map(|k| i + k * s));
            }
        }
    }

    /// `v[i]` becomes whether all of the `len` voxels from `i` up along `a` were.
    fn all_up(&self, v: &mut [bool], a: usize, len: usize) {
        self.lines(a, &mut |line: &mut dyn Iterator<Item = usize>| {
            let idx: Vec<usize> = line.collect();
            let mut run = 0;
            for &i in idx.iter().rev() {
                run = if v[i] { run + 1 } else { 0 };
                v[i] = run >= len;
            }
        });
    }

    /// `v[i]` becomes whether any of the `len` voxels from `i` down along `a` was.
    fn any_down(&self, v: &mut [bool], a: usize, len: usize) {
        self.lines(a, &mut |line: &mut dyn Iterator<Item = usize>| {
            let mut since = len;
            for i in line {
                since = if v[i] { 0 } else { since.saturating_add(1) };
                v[i] = since < len;
            }
        });
    }
}

/// Where a `k`×`k`×`k` cube of open space fits (never through a piece or a voxel a slope cuts),
/// by the cube's first corner, over a box `k` voxels bigger than the body all round.
struct Cubes {
    grid: Grid,
    k: usize,
    fits: Vec<bool>,
}

impl Cubes {
    /// The cubes that can get to one of `from` (a voxel at a time, only where `allowed`), by first
    /// corner.
    fn reach(&self, from: impl IntoIterator<Item = usize>, allowed: &dyn Fn(usize) -> bool) -> Vec<bool> {
        let mut reach = vec![false; self.grid.len()];
        let ok = |i: usize| self.fits.get(i).copied().unwrap_or(false) && allowed(i);
        let mut todo: Vec<usize> = from.into_iter().filter(|&i| ok(i)).collect();
        for &i in &todo {
            reach[i] = true;
        }
        while let Some(i) = todo.pop() {
            let v = self.grid.voxel(i);
            for d in 0..6u8 {
                if let Some(j) = self.grid.index(add(v, step(d))) {
                    if !reach[j] && ok(j) {
                        reach[j] = true;
                        todo.push(j);
                    }
                }
            }
        }
        reach
    }

    /// The voxels the cubes in `origins` cover.
    fn cover(&self, mut origins: Vec<bool>) -> Vec<bool> {
        for a in 0..3 {
            self.grid.any_down(&mut origins, a, self.k);
        }
        origins
    }

    /// The first corners of the cubes that would cover `v`.
    fn on(&self, v: V3) -> Vec<usize> {
        let k = i32::try_from(self.k).unwrap_or(1);
        let mut out = vec![];
        for x in 0..k {
            for y in 0..k {
                for z in 0..k {
                    out.extend(self.grid.index(add(v, [-x, -y, -z])));
                }
            }
        }
        out
    }
}

/// The cubes of size `k` for `map`. `None` if the box is too big.
fn cubes(map: &FaceMap, k: i32) -> Option<Cubes> {
    let lo = map.lo.map(|c| c.saturating_sub(k));
    let hi = map.hi.map(|c| c.saturating_add(k));
    let n: [usize; 3] = std::array::from_fn(|a| usize::try_from(hi[a].saturating_sub(lo[a]).saturating_add(1)).unwrap_or(0));
    let grid = Grid { lo, n };
    if n.contains(&0) || n.iter().try_fold(1usize, |acc, &c| acc.checked_mul(c)).is_none_or(|t| t > MAX_GRID) {
        return None;
    }
    let size = usize::try_from(k).ok()?;
    let blocked: Vec<bool> = (0..grid.len())
        .map(|i| {
            let v = grid.voxel(i);
            map.is_cut(v) || map.solid(v)
        })
        .collect();
    // where a cube may sit: along each axis, every pair of neighbours in it open to each other
    let mut fits = vec![true; grid.len()];
    for a in 0..3 {
        let s = grid.stride(a);
        let mut link: Vec<bool> = (0..grid.len())
            .map(|i| {
                let v = grid.voxel(i);
                i / s % grid.n[a] + 1 < grid.n[a]
                    && !blocked[i]
                    && !blocked[i + s]
                    && map.quarters.get(&(v, 2 * a as u8)).is_none_or(|&m| m == 0)
            })
            .collect();
        for b in 0..3 {
            grid.all_up(&mut link, b, if b == a { size - 1 } else { size });
        }
        for (f, l) in fits.iter_mut().zip(&link) {
            *f &= *l;
        }
    }
    Some(Cubes { grid, k: size, fits })
}

/// The outside for one cube size: the cubes, those that get there from beyond the body (by first
/// corner), and the voxels those cover.
struct Outside {
    cubes: Cubes,
    from_out: Vec<bool>,
    out: Vec<bool>,
}

impl Outside {
    fn new(map: &FaceMap, k: i32) -> Option<Self> {
        let cubes = cubes(map, k)?;
        let from_out = cubes.reach([0], &|_| true);
        let out = cubes.cover(from_out.clone());
        Some(Self { cubes, from_out, out })
    }

    fn is_out(&self, v: V3) -> bool {
        self.cubes.grid.index(v).is_some_and(|i| self.out[i])
    }
}

impl FaceMap {
    /// The outside for cubes of size `k` (from [`MIN_CUBE`] to [`MAX_CUBE`]), worked out once.
    fn outside(&self, k: i32) -> Option<&Outside> {
        let slot = self.outsides.get(usize::try_from(k - MIN_CUBE).ok()?)?;
        slot.get_or_init(|| Outside::new(self, k)).as_ref()
    }
}

/// The pieces of a voxel's column that a compartment meets there, by the way they face.
#[derive(Clone, Copy, Default)]
#[allow(clippy::struct_excessive_bools)] // four independent pieces, not a state
struct Column {
    /// a piece on the voxel's −z face (facing up, into it)
    floor: bool,
    /// a slope facing down
    slope_down: bool,
    /// a slope facing up
    slope_up: bool,
    /// a piece on the voxel's +z face (facing down, into it)
    ceiling: bool,
}

/// The capacity (game fluid units) of the compartment made of `nodes`, with `holes` closed, the
/// way the game counts it (`FUN_14035b1a0`, 1.15.33): up each z column, a floor or a slope facing up
/// turns "inside" on, a slope facing down or a ceiling turns it off, and each half voxel passed
/// while inside counts. Any piece on a z face does, even a triangle over half of it, so a column
/// that goes on through the other half isn't counted from there to its next floor. That is less than
/// the compartment holds, but it is what the game goes by.
fn units(map: &FaceMap, nodes: impl IntoIterator<Item = Node>, holes: &HashSet<Hole>) -> f64 {
    let mut columns: HashMap<(i32, i32), BTreeMap<i32, Column>> = HashMap::new();
    // the last voxel the game looks at: one past the compartment's bounds, its walls included
    let mut last = i32::MIN;
    for (p, i) in nodes {
        let cuts = map.cuts.get(&p).map_or(&[][..], Vec::as_slice);
        // whether a piece on the face toward `d` is met from here
        let met = |d: u8| {
            let mask = map.quarters.get(&(p, d)).copied().unwrap_or(0);
            if i == WHOLE {
                return mask != 0 || holes.contains(&Hole { voxel: p, dir: d });
            }
            sample_step(i, d).is_none()
                && reaches_face(cuts, i, d)
                && (mask & quarter_at(usize::from(d >> 1), sample_pos(i)) != 0 || holes.contains(&Hole { voxel: p, dir: d }))
        };
        let c = columns.entry((p[0], p[1])).or_default().entry(p[2]).or_default();
        c.floor |= met(5);
        c.ceiling |= met(4);
        if i != WHOLE {
            for cut in cuts {
                // which way the side of the slope seen from here faces
                let up = (cut.normal[2] > 0.0) == cut.side(sample_pos(i));
                c.slope_up |= cut.normal[2] != 0.0 && up;
                c.slope_down |= cut.normal[2] != 0.0 && !up;
            }
        }
        last = last.max(p[2].saturating_add(if c.ceiling { 2 } else { 1 }));
    }
    let mut halves = 0_u64;
    for column in columns.values() {
        let mut inside = false;
        let mut z = i32::MIN;
        for (&at, c) in column {
            // voxels skipped since the last one the compartment reaches
            if inside {
                halves += 2 * u64::from(at.abs_diff(z));
            }
            inside |= c.floor;
            halves += u64::from(inside);
            inside = (inside && !c.slope_down) || c.slope_up;
            halves += u64::from(inside);
            inside &= !c.ceiling;
            z = at.saturating_add(1);
        }
        if inside {
            halves += 2 * u64::try_from(i64::from(last) - i64::from(z) + 1).unwrap_or(0);
        }
    }
    halves as f64 * 0.5 * UNITS_PER_VOXEL
}

/// The compartment `start` is in. `limit` counts places reached (a voxel, or one of the
/// [`SAMPLES`]³ points of a voxel a slope cuts).
///
/// With `find_holes`, an open one is looked at again to find its holes: the outside is taken to be
/// where a cube of open space can get to from beyond the body, starting at 2 voxels and growing
/// (to 6) until it no longer reaches `start`. The compartment is what `start` reaches without
/// going there, and its holes the faces it would go there by. So a missing block is the face it
/// leaves open, a door left out its opening, wherever in the compartment `start` is.
#[must_use]
pub fn fill(map: &FaceMap, start: V3, find_holes: bool, limit: usize) -> Fill {
    fill_at(map, start, [0.0; 3], find_holes, limit)
}

/// [`fill`] from the point `at` of voxel `start` (voxel-local, centre 0), which matters in a voxel
/// a slope cuts: the space on the point's side of it.
#[must_use]
pub fn fill_at(map: &FaceMap, start: V3, at: [f64; 3], find_holes: bool, limit: usize) -> Fill {
    if map.solid(start) {
        return Fill::Solid;
    }
    if !map.contains(start) {
        return Fill::Outside;
    }
    let open = Fill::Open { holes: vec![], closed: false, cells: HashSet::new(), units: 0.0 };
    // where the biggest cube gets to from outside, every smaller one does: open space, without
    // flooding (the common case for a camera outside the vehicle, so worth the lookup)
    if find_holes && map.outside(MAX_CUBE).is_some_and(|o| o.is_out(start)) {
        return open;
    }
    let first = start_node(map, start, at);
    let f = flood(map, first, limit, None);
    if f.too_big {
        return Fill::TooBig;
    }
    if !f.escape {
        let cells: HashSet<V3> = f.reached.iter().map(|&(p, _)| p).collect();
        // a space closed within the one voxel a slope cuts: inside a part, not a room
        if cells.len() == 1 && map.is_cut(start) {
            return Fill::Solid;
        }
        let units = units(map, f.reached, &HashSet::new());
        return Fill::Sealed { cells, units };
    }
    if !find_holes {
        return open;
    }
    // the smallest cube that leaves `first` a core of its own; failing that, `first` alone
    let mut fallback = None;
    for k in MIN_CUBE..=MAX_CUBE {
        let Some(o) = map.outside(k) else { break };
        if o.is_out(start) {
            continue;
        }
        let (cubes, is_out) = (&o.cubes, |v: V3| o.is_out(v));
        let inner = |i: usize| !o.from_out[i];
        match cut(map, cubes, &inner, &is_out, first, limit, true) {
            Parted::Done(fill) => return fill,
            Parted::TooBig => return Fill::TooBig,
            Parted::NoCore => {
                if fallback.is_none() {
                    fallback = match cut(map, cubes, &inner, &is_out, first, limit, false) {
                        Parted::Done(fill) => Some(fill),
                        _ => None,
                    };
                }
            },
        }
    }
    if let Some(fill) = fallback {
        return fill;
    }
    open
}

/// Most faces a compartment's holes may have in all (more, and it is taken to be open space).
const MAX_HOLE_FACES: usize = 1024;

/// A link of a [`Graph`]: to another place (or [`TO_OUTSIDE`]), over a face (or [`NO_FACE`],
/// within a voxel) crossed in its positive (1) or negative (−1) direction.
#[derive(Clone, Copy)]
struct Link {
    to: u32,
    face: u32,
    sign: i8,
}

const TO_OUTSIDE: u32 = u32::MAX;
const NO_FACE: u32 = u32::MAX;

/// What a place reaches short of the outside, as a graph: its places (the first is where it
/// starts) and their links, faces numbered.
struct Graph {
    nodes: Vec<Node>,
    links: Vec<Vec<Link>>,
    faces: usize,
}

impl Graph {
    /// From `first`, stopping at the voxels `is_out` says are outside. `None` if more than
    /// `limit` places.
    fn build(map: &FaceMap, is_out: &dyn Fn(V3) -> bool, first: Node, limit: usize) -> Option<Self> {
        let inside = |p: V3| map.contains(p);
        let mut buf = Vec::with_capacity(SAMPLES * SAMPLES);
        let mut index: HashMap<Node, u32> = HashMap::from([(first, 0)]);
        let mut g = Graph { nodes: vec![first], links: vec![], faces: 0 };
        let mut faces: HashMap<(V3, u8), u32> = HashMap::new();
        while g.links.len() < g.nodes.len() {
            neighbours(map, g.nodes[g.links.len()], &inside, &mut buf);
            let mut out = Vec::with_capacity(buf.len());
            for &(next, hole) in &buf {
                let (face, sign) = match hole {
                    Some(h) => {
                        // the face by its lower voxel and axis
                        let (low, sign) = if h.dir & 1 == 0 { (h.voxel, 1) } else { (add(h.voxel, step(h.dir)), -1) };
                        let fresh = u32::try_from(faces.len()).ok()?;
                        (*faces.entry((low, h.dir >> 1)).or_insert(fresh), sign)
                    },
                    None => (NO_FACE, 0),
                };
                let to = match next {
                    Some(n) if !is_out(n.0) => {
                        let fresh = u32::try_from(g.nodes.len()).ok()?;
                        let to = *index.entry(n).or_insert(fresh);
                        if to == fresh {
                            g.nodes.push(n);
                            if g.nodes.len() > limit {
                                return None;
                            }
                        }
                        to
                    },
                    _ => TO_OUTSIDE,
                };
                out.push(Link { to, face, sign });
            }
            g.links.push(out);
        }
        g.faces = faces.len();
        Some(g)
    }

    /// The places where the cubes get to from the nearest place one fits (not one the outside
    /// gets to), and the first place; `None` if no cube fits anywhere it reaches.
    fn core(&self, cubes: &Cubes, inner: &dyn Fn(usize) -> bool) -> Option<Vec<bool>> {
        let mut seen = vec![false; self.nodes.len()];
        seen[0] = true;
        let mut queue = VecDeque::from([0usize]);
        let mut seeds = vec![];
        while let Some(i) = queue.pop_front() {
            seeds = cubes.on(self.nodes[i].0).into_iter().filter(|&c| cubes.fits[c] && inner(c)).collect();
            if !seeds.is_empty() {
                break;
            }
            for l in &self.links[i] {
                if l.to != TO_OUTSIDE && !seen[l.to as usize] {
                    seen[l.to as usize] = true;
                    queue.push_back(l.to as usize);
                }
            }
        }
        if seeds.is_empty() {
            return None;
        }
        let cover = cubes.cover(cubes.reach(seeds, inner));
        let mut core: Vec<bool> = self.nodes.iter().map(|n| cubes.grid.index(n.0).is_some_and(|i| cover[i])).collect();
        core[0] = true;
        Some(core)
    }

    /// Whether `l` can carry more flow its way.
    fn open(l: &Link, flow: &[i8]) -> bool {
        l.face == NO_FACE || flow[l.face as usize] * l.sign < 1
    }

    /// The maximum flow from `core` to the outside, each face carrying one either way. `None` if
    /// more than [`MAX_HOLE_FACES`].
    fn max_flow(&self, core: &[bool]) -> Option<Vec<i8>> {
        let n = self.nodes.len();
        let mut flow = vec![0i8; self.faces];
        for _ in 0..=MAX_HOLE_FACES {
            // a shortest way out through faces with room left
            let mut prev: Vec<Option<(usize, usize)>> = vec![None; n];
            let mut seen = core.to_vec();
            let mut queue: VecDeque<usize> = (0..n).filter(|&i| core[i]).collect();
            let mut end = None;
            'search: while let Some(i) = queue.pop_front() {
                for (k, l) in self.links[i].iter().enumerate() {
                    if !Self::open(l, &flow) {
                        continue;
                    }
                    if l.to == TO_OUTSIDE {
                        end = Some((i, k));
                        break 'search;
                    }
                    let j = l.to as usize;
                    if !seen[j] {
                        seen[j] = true;
                        prev[j] = Some((i, k));
                        queue.push_back(j);
                    }
                }
            }
            let Some(mut at) = end else { return Some(flow) };
            loop {
                let l = self.links[at.0][at.1];
                if l.face != NO_FACE {
                    flow[l.face as usize] += l.sign;
                }
                match prev[at.0] {
                    Some(p) => at = p,
                    None => break,
                }
            }
        }
        None
    }

    /// The places that can still get to the outside under `flow`: those beyond the cut nearest it.
    fn beyond(&self, flow: &[i8]) -> Vec<bool> {
        let mut beyond = vec![false; self.nodes.len()];
        let mut queue = VecDeque::new();
        for (i, links) in self.links.iter().enumerate() {
            if links.iter().any(|l| l.to == TO_OUTSIDE && Self::open(l, flow)) {
                beyond[i] = true;
                queue.push_back(i);
            }
        }
        // links go both ways: `l.to` gets here where the link back is open
        while let Some(i) = queue.pop_front() {
            for l in &self.links[i] {
                if l.to == TO_OUTSIDE || beyond[l.to as usize] {
                    continue;
                }
                if Self::open(&Link { to: 0, face: l.face, sign: -l.sign }, flow) {
                    beyond[l.to as usize] = true;
                    queue.push_back(l.to as usize);
                }
            }
        }
        beyond
    }
}

/// How [`cut`] went.
enum Parted {
    Done(Fill),
    /// no cube fits anywhere the place reaches short of the outside
    NoCore,
    TooBig,
}

/// The compartment `first` is in and its holes, with `is_out` the outside the cubes get to and
/// `inner` the cubes it doesn't (see [`fill`]); with `core` false, `first` alone is the core.
///
/// The holes are the fewest faces that part the compartment's core from the outside (a minimum
/// cut, every face counting one). The core is where the cubes get to from the nearest place a cube
/// fits. Of the cuts with fewest faces, the one nearest the outside, so that the holes are in the
/// hull and the compartment is all that the core reaches short of them.
fn cut(map: &FaceMap, cubes: &Cubes, inner: &dyn Fn(usize) -> bool, is_out: &dyn Fn(V3) -> bool, first: Node, limit: usize, core: bool) -> Parted {
    let Some(g) = Graph::build(map, is_out, first, limit) else { return Parted::TooBig };
    let core = if core {
        match g.core(cubes, inner) {
            Some(c) => c,
            None => return Parted::NoCore,
        }
    } else {
        let mut c = vec![false; g.nodes.len()];
        c[0] = true;
        c
    };
    let Some(flow) = g.max_flow(&core) else {
        return Parted::Done(Fill::Open { holes: vec![], closed: false, cells: HashSet::new(), units: 0.0 });
    };
    let beyond = g.beyond(&flow);
    let inside = |p: V3| map.contains(p);
    let mut buf = Vec::with_capacity(SAMPLES * SAMPLES);
    let mut holes: HashSet<Hole> = HashSet::new();
    let mut cells: HashSet<V3> = HashSet::new();
    for (i, &node) in g.nodes.iter().enumerate().filter(|&(i, _)| !beyond[i]) {
        cells.insert(node.0);
        // the same order `Graph::build` made the links in
        neighbours(map, node, &inside, &mut buf);
        for (&(_, h), l) in buf.iter().zip(&g.links[i]) {
            if l.to == TO_OUTSIDE || beyond[l.to as usize] {
                holes.extend(h);
            }
        }
    }
    let kept = g.nodes.iter().zip(&beyond).filter(|&(_, &b)| !b).map(|(&n, _)| n);
    let units = units(map, kept, &holes);
    let mut holes: Vec<Hole> = holes.into_iter().collect();
    holes.sort_unstable_by_key(|h| (h.voxel, h.dir));
    Parted::Done(Fill::Open { holes, closed: true, cells, units })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use super::*;
    use crate::internals::vehicle::{DefInfo, Surf};

    /// A surface's basis from its orientation and rotation, as the game builds it
    /// (`FUN_14035d080`, 1.15.33).
    fn basis(o: i32, rot: i32) -> M3 {
        let c = |k: i32| [1, 0, -1, 0][k.rem_euclid(4).unsigned_abs() as usize];
        let s = |k: i32| [0, 1, 0, -1][k.rem_euclid(4).unsigned_abs() as usize];
        // orientations 0, 1, 3 turn about z (by −1, 1, 2 quarters), 4 and 5 about x, 2 not at all
        let (v3, v4, v9, v1, v2, v8, v12) = match o {
            0 | 1 | 3 => {
                let k = match o {
                    0 => -1,
                    1 => 1,
                    _ => 2,
                };
                (c(k), s(k), -s(k), 1, 0, 0, c(k))
            },
            4 | 5 => {
                let k = if o == 4 { 1 } else { -1 };
                (1, 0, 0, c(k), s(k), -s(k), c(k))
            },
            _ => (1, 0, 0, 1, 0, 0, 1),
        };
        // then `rot` quarter turns about the normal
        let (v5, v11, v6) = if (1..=3).contains(&rot) { (s(rot), -s(rot), c(rot)) } else { (0, 0, 1) };
        [v6 * v3, v6 * v4 + v8 * v11, v1 * v11, v9, v12, v2, v3 * v5, v5 * v4 + v8 * v6, v1 * v6]
    }

    fn surf(orient: i32, rot: i32, shape: i32) -> Surf {
        let b = basis(orient, rot);
        Surf { pos: [0; 3], orient, normal_basis: [b[3], b[4], b[5]], basis: b, shape, trans: 0 }
    }

    fn def(name: &str, buoy: Vec<Surf>) -> Arc<DefInfo> {
        Arc::new(DefInfo {
            name: name.to_owned(),
            ty: 0,
            flags: 0,
            mirror: 0,
            surfs: vec![],
            nodes: vec![],
            couplings: vec![],
            voxels: vec![[0; 3]],
            buoy,
            sample: [0; 3],
            door: None,
            custom_door: None,
        })
    }

    /// `01_block`: six squares.
    fn block() -> Arc<DefInfo> {
        def("01_block", (0..6).map(|o| surf(o, 0, 1)).collect())
    }

    /// `02_wedge`: solid where `y < z`; squares on +z and −y, triangles on ±x, the slope.
    fn wedge() -> Arc<DefInfo> {
        def("02_wedge", vec![surf(5, 0, 6), surf(4, 0, 1), surf(3, 0, 1), surf(0, 2, 2), surf(1, 1, 2)])
    }

    const ID: M3 = [1, 0, 0, 0, 1, 0, 0, 0, 1];

    /// A shell of blocks round the 5×5×5 voxels with every part ≤ 2, with `swap` in place of some.
    fn shell(swap: &[(V3, Arc<DefInfo>, M3)]) -> BodySnap {
        let mut comps = vec![];
        for x in -3..=3 {
            for y in -3..=3 {
                for z in -3..=3 {
                    let p = [x, y, z];
                    if p.iter().map(|c: &i32| c.abs()).max() != Some(3) {
                        continue;
                    }
                    let (d, m) = swap.iter().find(|s| s.0 == p).map_or((block(), ID), |s| (s.1.clone(), s.2));
                    comps.push(Comp { addr: 0, pos: p, m, def: d, own_buoy: None });
                }
            }
        }
        BodySnap { addr: 0, index: 0, body_tf: [0.0; 16], vehicle_tf: [0.0; 16], comps, logic: vec![], vox: HashMap::new() }
    }

    /// `door_frame_corner`: an L of three voxels with its real buoyancy surfaces.
    fn frame_corner() -> Arc<DefInfo> {
        let at = |pos: V3, o: i32| Surf { pos, ..surf(o, 0, 1) };
        let s = [
            ([0, 1, 0], 5), ([0, 0, 0], 5), ([-1, 0, 0], 5), ([-1, 0, 0], 1), ([-1, 0, 0], 4), ([0, 0, 0], 4),
            ([0, 1, 0], 4), ([0, 1, 0], 2), ([0, 1, 0], 0), ([0, 0, 0], 0), ([0, 0, 0], 3), ([-1, 0, 0], 3),
            ([0, 1, 0], 1), ([-1, 0, 0], 2),
        ];
        frame_piece("door_frame_corner", s.iter().map(|&(p, o)| at(p, o)).collect(), vec![[0, 0, 0], [-1, 0, 0], [0, 1, 0]], 1)
    }

    fn frame_straight() -> Arc<DefInfo> {
        frame_piece("door_frame_straight", (0..6).map(|o| surf(o, 0, 1)).collect(), vec![[0; 3]], 0)
    }

    fn frame_piece(name: &str, buoy: Vec<Surf>, voxels: Vec<V3>, kind: i32) -> Arc<DefInfo> {
        Arc::new(DefInfo {
            name: name.to_owned(),
            ty: 30,
            flags: 0,
            mirror: 0,
            surfs: vec![],
            nodes: vec![],
            couplings: vec![],
            voxels,
            buoy,
            sample: [0; 3],
            door: None,
            custom_door: Some(kind),
        })
    }

    /// The vehicle `compartment_test`: a box (x −4..1, y 11..14, z 34..37, open at z = 37) under a
    /// custom door frame at z = 38 whose corner at (−1, 11) has a sheared matrix, so it gives no
    /// walls, while its leg at (0, 12) lies inside the opening.
    fn compartment_test(sheared: M3) -> BodySnap {
        let mut comps = vec![];
        for x in -4..=1 {
            for y in 11..=14 {
                for z in 34..=37 {
                    if z == 34 || x == -4 || x == 1 || y == 11 || y == 14 {
                        comps.push(Comp { addr: 0, pos: [x, y, z], m: ID, def: block(), own_buoy: None });
                    }
                }
            }
        }
        let flip = [-1, 0, 0, 0, 1, 0, 0, 0, -1];
        let lid: [(V3, Arc<DefInfo>, M3); 10] = [
            ([-4, 11, 38], frame_corner(), flip),
            ([-4, 14, 38], frame_corner(), [0, 1, 0, 1, 0, 0, 0, 0, -1]),
            ([-1, 11, 38], frame_corner(), sheared),
            ([0, 11, 38], block(), flip),
            ([1, 11, 38], block(), flip),
            ([1, 12, 38], block(), flip),
            ([2, 14, 38], frame_corner(), [1, 0, 0, -1, -1, 0, 0, 0, -1]),
            ([0, 14, 38], frame_straight(), [1, 0, 0, 0, -1, 0, 0, 0, -1]),
            ([-1, 14, 38], frame_straight(), [1, 0, 0, 0, -1, 0, 0, 0, -1]),
            ([-2, 14, 38], frame_straight(), [1, 0, 0, 0, -1, 0, 0, 0, -1]),
        ];
        comps.extend(lid.into_iter().map(|(pos, def, m)| Comp { addr: 0, pos, m, def, own_buoy: None }));
        let mut vox = HashMap::new();
        for (i, c) in comps.iter().enumerate() {
            for &v in &c.def.voxels {
                vox.entry(c.voxel(v)).or_insert(i);
            }
        }
        BodySnap { addr: 0, index: 0, body_tf: [0.0; 16], vehicle_tf: [0.0; 16], comps, logic: vec![], vox }
    }

    #[test]
    fn compartment_test_is_sealed_by_its_frame() {
        // the sheared corner adds no walls, so nothing stops the frame's opening (x −3..0,
        // y 12..13) from closing the box, as the game has it
        let map = FaceMap::build(&compartment_test([-1, -1, 0, -1, 0, 0, 0, 0, -1]));
        let Fill::Sealed { cells, .. } = fill(&map, [-2, 12, 36], false, 10_000) else { panic!("not sealed") };
        assert_eq!(cells.len(), 4 * 2 * 3);
    }

    #[test]
    fn a_piece_inside_a_frame_keeps_it_open() {
        // the same corner as a plain part: its leg now gives walls inside the opening (and the
        // trace no longer goes round the same way), so the opening stays open
        let map = FaceMap::build(&compartment_test([0, -1, 0, -1, 0, 0, 0, 0, -1]));
        assert!(matches!(fill(&map, [-2, 12, 36], false, 10_000), Fill::Open { .. }));
    }

    #[test]
    fn a_part_that_isnt_a_rotation_gives_no_walls() {
        // stretched along x: the game leaves out all of its surfaces, the y and z faces too
        let map = FaceMap::build(&shell(&[([0, 3, 0], block(), [2, 0, 0, 0, 1, 0, 0, 0, 1])]));
        assert!(matches!(fill(&map, [0; 3], false, 10_000), Fill::Open { .. }));
    }

    #[test]
    fn closed_box() {
        let map = FaceMap::build(&shell(&[]));
        let Fill::Sealed { cells, .. } = fill(&map, [0; 3], false, 10_000) else { panic!("not sealed") };
        assert_eq!(cells.len(), 125);
    }

    #[test]
    fn missing_block_opens_it() {
        let mut body = shell(&[]);
        body.comps.retain(|c| c.pos != [0, 3, 0]);
        assert!(matches!(fill(&FaceMap::build(&body), [0; 3], false, 10_000), Fill::Open { .. }));
    }

    #[test]
    fn a_missing_block_is_one_hole_wherever_you_look_from() {
        let mut body = shell(&[]);
        body.comps.retain(|c| c.pos != [0, 3, 0]);
        let map = FaceMap::build(&body);
        for from in [[0, 0, 0], [2, 2, 2], [-2, -2, 1], [0, 2, 0]] {
            let Fill::Open { holes, closed: true, cells, .. } = fill(&map, from, true, 10_000) else { panic!("no holes from {from:?}") };
            assert_eq!(holes, vec![Hole { voxel: [0, 3, 0], dir: 2 }], "from {from:?}");
            assert_eq!(cells.len(), 126, "from {from:?}");
        }
    }

    #[test]
    fn a_missing_wall_patch_is_its_faces() {
        let mut body = shell(&[]);
        body.comps.retain(|c| !(c.pos[0] == 3 && (0..2).contains(&c.pos[1]) && (0..2).contains(&c.pos[2])));
        let map = FaceMap::build(&body);
        let Fill::Open { holes, closed: true, .. } = fill(&map, [0; 3], true, 10_000) else { panic!("no holes") };
        assert_eq!(holes.len(), 4);
        assert!(holes.iter().all(|h| h.voxel[0] == 3 && h.dir == 0));
    }

    #[test]
    fn wedge_open_side_inward_seals_with_half_voxel() {
        // turned 180° about x: solid toward +y (out), its empty half open to the room below
        let map = FaceMap::build(&shell(&[([0, 3, 0], wedge(), [1, 0, 0, 0, -1, 0, 0, 0, -1])]));
        let Fill::Sealed { cells, units } = fill(&map, [0; 3], false, 10_000) else { panic!("not sealed") };
        assert_eq!(cells.len(), 126);
        assert!((units - 125.5 * UNITS_PER_VOXEL).abs() < 1e-9);
    }

    #[test]
    fn a_triangle_across_a_column_ends_it() {
        // wedges lying along z on the floor, from the middle of the room to its +z wall: their open
        // halves are part of the room, but the first one's triangle faces −z, so the game stops
        // counting the column there
        let lying = [0, 0, 1, 0, 1, 0, -1, 0, 0];
        let mut body = shell(&[]);
        body.comps.extend((0..=2).map(|z| Comp { addr: 0, pos: [0, -2, z], m: lying, def: wedge(), own_buoy: None }));
        let Fill::Sealed { cells, units } = fill(&FaceMap::build(&body), [0; 3], false, 10_000) else { panic!("not sealed") };
        assert_eq!(cells.len(), 125);
        assert!((units - 122.0 * UNITS_PER_VOXEL).abs() < 1e-9);
    }

    #[test]
    fn a_vertical_slope_counts_whole() {
        // the same wedges the whole length of the room: the end wall is each column's floor
        let lying = [0, 0, 1, 0, 1, 0, -1, 0, 0];
        let mut body = shell(&[]);
        body.comps.extend((-2..=2).map(|z| Comp { addr: 0, pos: [0, -2, z], m: lying, def: wedge(), own_buoy: None }));
        let Fill::Sealed { cells, units } = fill(&FaceMap::build(&body), [0; 3], false, 10_000) else { panic!("not sealed") };
        assert_eq!(cells.len(), 125);
        assert!((units - 125.0 * UNITS_PER_VOXEL).abs() < 1e-9);
    }

    #[test]
    fn triangle_leaves_half_a_face_open() {
        // in the +x wall: its triangles cover the solid half of the ±x faces only, so the room
        // gets into the empty half through the inner face and out through the outer one
        let map = FaceMap::build(&shell(&[([3, 0, 0], wedge(), ID)]));
        assert!(matches!(fill(&map, [0; 3], false, 10_000), Fill::Open { .. }));
    }

    #[test]
    fn inside_a_wedge_is_solid() {
        let body = BodySnap {
            addr: 0,
            index: 0,
            body_tf: [0.0; 16],
            vehicle_tf: [0.0; 16],
            comps: vec![Comp { addr: 0, pos: [0; 3], m: ID, def: wedge(), own_buoy: None }],
            logic: vec![],
            vox: HashMap::new(),
        };
        let map = FaceMap::build(&body);
        // the solid half (y < z) is closed all round; the other half is open
        assert!(matches!(fill_at(&map, [0; 3], [0.0, -0.3, 0.3], false, 10_000), Fill::Solid));
        assert!(matches!(fill_at(&map, [0; 3], [0.0, 0.3, -0.3], false, 10_000), Fill::Open { .. }));
    }

    /// A body from a dump: `C x y z m0..m8` per component, then `S orient rot shape x y z b0..b8`
    /// per buoyancy surface of it.
    fn load(path: &str) -> BodySnap {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let mut comps: Vec<Comp> = vec![];
        let mut surfs: Vec<Vec<Surf>> = vec![];
        for line in text.lines() {
            let mut it = line.split_whitespace();
            let tag = it.next();
            let n: Vec<i32> = it.filter_map(|x| x.parse().ok()).collect();
            match (tag, n.len()) {
                (Some("C"), 12) => {
                    comps.push(Comp {
                        addr: 0,
                        pos: [n[0], n[1], n[2]],
                        m: std::array::from_fn(|i| n[3 + i]),
                        def: block(),
                        own_buoy: None,
                    });
                    surfs.push(vec![]);
                },
                (Some("S"), 15) => {
                    let b: M3 = std::array::from_fn(|i| n[6 + i]);
                    if let Some(v) = surfs.last_mut() {
                        v.push(Surf { pos: [n[3], n[4], n[5]], orient: n[0], normal_basis: [b[3], b[4], b[5]], basis: b, shape: n[2], trans: 0 });
                    }
                },
                _ => {},
            }
        }
        for (c, s) in comps.iter_mut().zip(surfs) {
            c.own_buoy = Some(s);
        }
        BodySnap { addr: 0, index: 0, body_tf: [0.0; 16], vehicle_tf: [0.0; 16], comps, logic: vec![], vox: HashMap::new() }
    }

    /// Fills a dumped vehicle (`SWQOL_DUMP`) from the voxels in `SWQOL_AT` (`x,y,z;x,y,z`) and
    /// prints what it finds. For looking at a real vehicle; run with `--ignored --nocapture`.
    #[test]
    #[ignore = "needs a dump of a vehicle (SWQOL_DUMP)"]
    fn dump() {
        let Ok(path) = std::env::var("SWQOL_DUMP") else { return };
        let map = FaceMap::build(&load(&path));
        for at in std::env::var("SWQOL_AT").unwrap_or_default().split(';') {
            let coords: Vec<i32> = at.split(',').filter_map(|c| c.trim().parse().ok()).collect();
            let [px, py, pz] = coords[..] else { continue };
            let t = std::time::Instant::now();
            let what = match fill(&map, [px, py, pz], true, 300_000) {
                Fill::Solid => "solid".to_owned(),
                Fill::Outside => "outside".to_owned(),
                Fill::TooBig => "too big".to_owned(),
                Fill::Sealed { cells, units } => format!("sealed, {} voxels, {} L", cells.len(), units * 10.0),
                Fill::Open { holes, closed, cells, .. } => {
                    let mut h: Vec<_> = holes.iter().map(|h| (h.voxel, h.dir)).collect();
                    h.sort_unstable();
                    format!("open, closed {closed}, {} voxels, {} holes {h:?}", cells.len(), holes.len())
                },
            };
            println!("{at}: {what} ({:?})", t.elapsed());
        }
    }

    #[test]
    fn skin_of_a_block() {
        let body = BodySnap {
            addr: 0,
            index: 0,
            body_tf: [0.0; 16],
            vehicle_tf: [0.0; 16],
            comps: vec![Comp { addr: 0, pos: [0; 3], m: ID, def: block(), own_buoy: None }],
            logic: vec![],
            vox: HashMap::new(),
        };
        let skin = FaceMap::build(&body).skin().unwrap_or_default();
        assert_eq!(skin.len(), 6);
        assert!(skin.iter().all(|p| (p.area - AREA_SQUARE).abs() < 1e-12));
    }
}
