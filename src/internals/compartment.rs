//! Compartments: the enclosed spaces of a body that hold fluid, worked out the way the game
//! does when it builds a vehicle (`FUN_140489520`, 1.15.27). The game's notes are in the shared
//! reverse-engineering repository (`notes/compartments.typ`); the short version:
//!
//! - Walls are the definitions' `<buoyancy_surfaces>` (a microcontroller's own list instead),
//!   placed and rotated like the component's voxels. A *flat* piece (a square or a triangle on a
//!   voxel face) seals that face completely, from both sides (`FUN_140483040` records it on both
//!   voxels). Its face is the first of x, y, z of the rotated normal that is exactly ±1, so a
//!   stretched component loses the walls along its stretched axis. A *sloped* piece cuts its
//!   voxel but seals no face.
//! - Doors are walls across their opening, as if closed: the door family from its definition's
//!   `door_*` rectangle, custom doors from the rectangle their frame encloses (`FUN_1404b76d0`).
//! - A compartment is a flood fill through unsealed faces. One that reaches the outside of the
//!   body isn't a compartment.
//! - Its capacity is counted in half voxels (`FUN_1402f81e0`): a voxel holding a slope whose
//!   normal has a vertical (z) part counts half, any other voxel whole; 1.5625 litres per voxel.
//!
//! Everything here works on a [`BodySnap`], in the body's voxel space.

#![allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]

use std::collections::{HashMap, HashSet, VecDeque};

use super::vehicle::{add, dir, mirror_signs, mul, xform, BodySnap, Comp, DoorRect, M3, V3};

fn min3(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i].min(b[i]))
}

fn max3(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i].max(b[i]))
}

/// Litres per voxel of compartment (0.015625 × 100, like a tank).
pub const LITRES_PER_VOXEL: f64 = 1.5625;

/// What a buoyancy surface can become (`FUN_140483460`), by shape. Every other shape adds
/// nothing to the face map.
enum Piece {
    /// Shapes 1, 4, 5 (squares) and 2 (a triangle): a wall on the face its orientation points at.
    Flat(i32),
    /// Shape 6: a slope across an edge (its normal has two ±1 parts).
    EdgeSlope,
    /// Shapes 7 and 8: a slope across a corner (three ±1 parts).
    CornerSlope,
}

fn piece(shape: i32, orient: i32) -> Option<Piece> {
    match shape {
        1 | 2 | 4 | 5 => Some(Piece::Flat(orient)),
        6 => Some(Piece::EdgeSlope),
        7 | 8 => Some(Piece::CornerSlope),
        _ => None,
    }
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
    /// voxel -> faces that are sealed (bit `d`: the face toward direction `d`)
    walls: HashMap<V3, u8>,
    /// voxel -> faces sealed by pieces placed in that voxel itself (all six: a solid block)
    own: HashMap<V3, u8>,
    /// voxels cut by a slope with a vertical part (count half)
    halves: HashSet<V3>,
    /// faces that are walls because a door closes them (voxel, direction), for drawing
    doors: HashSet<(V3, u8)>,
    lo: V3,
    hi: V3,
}

/// Longest side of a custom door looked for (the game has no limit; this only stops a frame that
/// isn't closed from being followed forever).
const MAX_DOOR_SIDE: i32 = 256;

impl FaceMap {
    #[must_use]
    pub fn build(body: &BodySnap) -> Self {
        let mut map = Self { lo: [i32::MAX; 3], hi: [i32::MIN; 3], ..Self::default() };
        for comp in &body.comps {
            for s in comp.buoy() {
                let Some(piece) = piece(s.shape, s.orient) else { continue };
                let p = comp.voxel(s.pos);
                map.grow(p);
                match piece {
                    Piece::Flat(o) => {
                        if let Some(d) = face_dir(xform(&comp.m, dir(o))) {
                            map.wall(p, d, true);
                        }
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
                            _ => ones == 3,
                        };
                        if valid && n[2] != 0 {
                            map.halves.insert(p);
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

    /// A wall on face `d` of `p`, and on the matching face of the voxel beyond it.
    fn wall(&mut self, p: V3, d: u8, own: bool) {
        *self.walls.entry(p).or_default() |= 1 << d;
        if own {
            *self.own.entry(p).or_default() |= 1 << d;
        }
        let q = add(p, step(d));
        *self.walls.entry(q).or_default() |= 1 << (d ^ 1);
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

    /// Custom doors: each frame corner (`custom_door_type` 1) has two frame arms; the opening is
    /// the rectangle they and the other frame pieces enclose, sealed toward the corner's local z
    /// (`FUN_1404b94d0` for the arms; the game pairs the corners in `FUN_1404b76d0`, here the
    /// rectangle is followed from each corner until it meets the frame again).
    fn custom_doors(&mut self, body: &BodySnap) {
        let frame: HashSet<V3> = body
            .comps
            .iter()
            .filter(|c| matches!(c.def.custom_door, Some(0 | 1)))
            .flat_map(|c| c.def.voxels.iter().map(move |&v| c.voxel(v)))
            .collect();
        let mut done: HashSet<(V3, V3)> = HashSet::new();
        for corner in body.comps.iter().filter(|c| c.def.custom_door == Some(1)) {
            let mirror = corner.def.mirror;
            let vec = |v: V3| xform(&corner.m, mirrored(v, mirror));
            // the arms run along −x and +y of the corner, its face along z
            let (arm_a, arm_b) = (vec([-1, 0, 0]), vec([0, 1, 0]));
            let Some(d) = face_dir(vec([0, 0, 1])) else { continue };
            let origin = add(corner.pos, add(arm_a, arm_b));
            let along = |from: V3, step: V3| (0..MAX_DOOR_SIDE).find(|&k| frame.contains(&add(from, mul(step, [k; 3]))));
            let (Some(w), Some(h)) = (along(origin, arm_a), along(origin, arm_b)) else { continue };
            if w == 0 || h == 0 {
                continue;
            }
            let cell = |i: i32, j: i32| add(origin, add(mul(arm_a, [i; 3]), mul(arm_b, [j; 3])));
            let closed = (0..w).all(|i| frame.contains(&cell(i, h))) && (0..h).all(|j| frame.contains(&cell(w, j)));
            if !closed {
                continue;
            }
            let (c0, c1) = (cell(0, 0), cell(w - 1, h - 1));
            let key = (min3(c0, c1), max3(c0, c1));
            if !done.insert(key) {
                continue;
            }
            for i in 0..w {
                for j in 0..h {
                    self.wall(cell(i, j), d, false);
                    self.doors.insert((cell(i, j), d));
                }
            }
        }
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

    /// Whether `p` is a solid block (walls of its own on all six faces).
    #[must_use]
    pub fn solid(&self, p: V3) -> bool {
        self.own.get(&p).is_some_and(|w| *w == 0x3f)
    }

    /// Whether `p` is within the body's walls' bounds (outside is open water or air).
    #[must_use]
    pub fn contains(&self, p: V3) -> bool {
        (0..3).all(|i| self.lo[i] <= p[i] && p[i] <= self.hi[i])
    }

    /// What a voxel adds to a compartment's capacity: 0.5 or 1.
    #[must_use]
    pub fn volume(&self, p: V3) -> f64 {
        if self.halves.contains(&p) { 0.5 } else { 1.0 }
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
    /// A compartment: its voxels and capacity (litres).
    Sealed { cells: HashSet<V3>, litres: f64 },
    /// Open to the outside. `holes` are the faces of the openings found (sealing them all would
    /// close it, if `closed`); `cells` and `litres` are what it would then hold. `cells` is empty when no
    /// wall could be told apart from open space along the way out (nothing like a hull).
    Open { holes: Vec<Hole>, closed: bool, cells: HashSet<V3>, litres: f64 },
}

/// One flood: the voxels reached, or the first way out (BFS, so the shortest).
struct Flood {
    parent: HashMap<V3, Option<Hole>>,
    escape: Option<Hole>,
    too_big: bool,
}

fn flood(map: &FaceMap, start: V3, plugged: &HashSet<Hole>, limit: usize) -> Flood {
    let mut parent = HashMap::new();
    parent.insert(start, None);
    let mut queue = VecDeque::from([start]);
    while let Some(p) = queue.pop_front() {
        for d in 0..6u8 {
            if map.sealed(p, d) || plugged.contains(&Hole { voxel: p, dir: d }) {
                continue;
            }
            let q = add(p, step(d));
            if !map.contains(q) {
                return Flood { parent, escape: Some(Hole { voxel: p, dir: d }), too_big: false };
            }
            if let std::collections::hash_map::Entry::Vacant(e) = parent.entry(q) {
                e.insert(Some(Hole { voxel: p, dir: d }));
                if parent.len() > limit {
                    return Flood { parent, escape: None, too_big: true };
                }
                queue.push_back(q);
            }
        }
    }
    Flood { parent, escape: None, too_big: false }
}

/// Most faces one opening may have (bigger, and it isn't a hole but open space).
const MAX_OPENING: usize = 4096;

/// The opening `h` is part of: the open faces in its plane (facing the same way) that join it,
/// if that plane is closed all round within the body (by walls or blocks). Following the way out
/// of a compartment, every plane inside the vehicle is closed and the plane outside isn't; the
/// last closed one is the hole: a missing block gives one face, a door left out its whole
/// rectangle.
fn opening(map: &FaceMap, plugged: &HashSet<Hole>, h: Hole) -> Option<Vec<Hole>> {
    let d = h.dir;
    let mut seen = HashSet::from([h.voxel]);
    let mut todo = vec![h.voxel];
    while let Some(p) = todo.pop() {
        for e in (0..6u8).filter(|&e| e >> 1 != d >> 1) {
            let n = add(p, step(e));
            if seen.contains(&n) || map.solid(n) || map.sealed(n, d) || plugged.contains(&Hole { voxel: n, dir: d }) {
                continue;
            }
            if !map.contains(n) || seen.len() >= MAX_OPENING {
                return None;
            }
            seen.insert(n);
            todo.push(n);
        }
    }
    Some(seen.into_iter().map(|voxel| Hole { voxel, dir: d }).collect())
}

fn litres(map: &FaceMap, cells: &HashSet<V3>) -> f64 {
    cells.iter().map(|&p| map.volume(p)).sum::<f64>() * LITRES_PER_VOXEL
}

/// The compartment `start` is in. With `max_holes` > 0, an open one is searched for up to that
/// many openings: each time, the way out is followed and the last closed plane along it (see
/// [`opening`]) is taken as a hole and plugged, until nothing gets out.
#[must_use]
pub fn fill(map: &FaceMap, start: V3, max_holes: usize, limit: usize) -> Fill {
    if map.solid(start) {
        return Fill::Solid;
    }
    if !map.contains(start) {
        return Fill::Outside;
    }
    let mut plugged: HashSet<Hole> = HashSet::new();
    let mut holes = vec![];
    let mut rounds = 0;
    loop {
        let f = flood(map, start, &plugged, limit);
        if f.too_big {
            return Fill::TooBig;
        }
        let Some(escape) = f.escape else {
            let cells: HashSet<V3> = f.parent.into_keys().collect();
            let litres = litres(map, &cells);
            return if holes.is_empty() {
                Fill::Sealed { cells, litres }
            } else {
                Fill::Open { holes, closed: true, cells, litres }
            };
        };
        if rounds >= max_holes {
            return Fill::Open { holes, closed: false, cells: HashSet::new(), litres: 0.0 };
        }
        // the faces crossed on the way out, from the inside to the last one
        let mut path = vec![escape];
        let mut at = escape.voxel;
        while let Some(Some(h)) = f.parent.get(&at) {
            path.push(*h);
            at = h.voxel;
        }
        path.reverse();
        // the last closed plane on the way out
        let Some(found) = path.iter().rev().find_map(|&h| opening(map, &plugged, h)) else {
            // nothing along the way is a hole in a wall: not inside anything
            return Fill::Open { holes, closed: false, cells: HashSet::new(), litres: 0.0 };
        };
        for h in found {
            holes.push(h);
            plugged.insert(h);
            plugged.insert(Hole { voxel: add(h.voxel, step(h.dir)), dir: h.dir ^ 1 });
        }
        rounds += 1;
    }
}
