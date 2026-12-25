//! Where the game starts a body's outer skin, and what it misses. Build 1.15.33.
//!
//! The game doesn't flood the outside to find the skin (what air and water forces act on, and
//! what decides which cells are inside the hull). It latches the voxel of the first piece facing
//! −z it puts in the face map ([`compartment::skin_scan_voxel`]), scans that voxel's column from
//! the bottom of the body for the first voxel holding a piece facing −z, and crawls from that
//! piece to every piece sharing an edge with one already reached. Whatever the crawl doesn't
//! reach gets no drag or lift, displaces no water, and the cells it encloses are in no room for
//! the parts that look them up (a fluid spawner then fills nothing). That happens when the start
//! lands on a part whose surface doesn't share an edge with the hull: a stray block in the first
//! part's column, for one. See stormworks-internals `notes/skin-crawl-start.md`.
//!
//! Here the skin is [`FaceMap::skin`] (the walls the outside reaches) and the crawl is its
//! pieces joined by shared voxel edges.

// voxel maths reads better with short names; positions are small voxel coordinates
#![allow(clippy::many_single_char_names, clippy::cast_possible_truncation)]

use std::collections::HashMap;

use super::compartment::{self, FaceMap, SkinPiece};
use super::vehicle::{BodySnap, V3};

/// What the game's skin crawl covers of a body.
pub struct SkinCheck {
    /// the voxel whose column is scanned (the first piece facing −z)
    pub latch: V3,
    /// the lowest z the scan starts from
    pub scan_from: i32,
    /// where the crawl starts (`None`: on nothing of the outer skin)
    pub start: Option<SkinPiece>,
    /// the outer skin the crawl reaches, and what it misses
    pub reached: Vec<SkinPiece>,
    pub missed: Vec<SkinPiece>,
}

/// Union-find over piece indices.
fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn round3(v: [f64; 3]) -> V3 {
    v.map(|c| c.round() as i32)
}

/// The voxel edges a skin piece has, as their midpoints in half voxels: a face's four, a slope's
/// whole edges that lie in its plane.
fn edges(p: &SkinPiece) -> Vec<V3> {
    let axes = (0..3).filter(|&k| p.normal[k].abs() > 0.1).collect::<Vec<_>>();
    if let [a] = axes[..] {
        let c = round3(p.pos.map(|x| x * 2.0));
        let mut out = vec![];
        for b in (0..3).filter(|&k| k != a) {
            for s in [-1, 1] {
                let mut m = c;
                m[b] += s;
                out.push(m);
            }
        }
        return out;
    }
    // a slope: its voxel, its integer normal and its plane `n·q = k` (half voxels from the centre)
    let v = round3(p.pos);
    let n: V3 = p.normal.map(|c| if c > 0.1 { 1 } else if c < -0.1 { -1 } else { 0 });
    let d: [f64; 3] = std::array::from_fn(|i| p.pos[i] - f64::from(v[i]));
    let k = (2.0 * (f64::from(n[0]) * d[0] + f64::from(n[1]) * d[1] + f64::from(n[2]) * d[2])).round() as i32;
    let on = |q: V3| n[0] * q[0] + n[1] * q[1] + n[2] * q[2] == k;
    let mut out = vec![];
    for e in 0..3 {
        let (b, c) = ((e + 1) % 3, (e + 2) % 3);
        for (sb, sc) in [(-1, -1), (-1, 1), (1, -1), (1, 1)] {
            let mut q1 = [0; 3];
            q1[b] = sb;
            q1[c] = sc;
            let (mut lo, mut hi) = (q1, q1);
            lo[e] = -1;
            hi[e] = 1;
            if on(lo) && on(hi) {
                out.push([0, 1, 2].map(|i| 2 * v[i] + q1[i]));
            }
        }
    }
    out
}

/// What the game's skin crawl covers of a body with face map `map`; `None` if its outside is
/// too big to work out.
#[must_use]
pub fn check(body: &BodySnap, map: &FaceMap) -> Option<SkinCheck> {
    let skin = map.skin()?;
    let latch = compartment::skin_scan_voxel(body)?;
    let (lo, hi) = map.bounds();
    let start_voxel = (lo[2]..=hi[2]).map(|z| [latch[0], latch[1], z]).find(|&v| map.faces_rear(v));
    // the start piece: the face under that voxel looking down, or a slope in it
    let start = start_voxel.and_then(|v| {
        let face = [f64::from(v[0]), f64::from(v[1]), f64::from(v[2]) - 0.5];
        skin.iter()
            .position(|p| (0..3).all(|k| (p.pos[k] - face[k]).abs() < 1e-6) && p.normal[2] < -0.9)
            .or_else(|| skin.iter().position(|p| p.normal[2].abs() < 0.99 && p.normal[2].abs() > 0.1 && round3(p.pos) == v))
    });

    let mut parent: Vec<usize> = (0..skin.len()).collect();
    let mut by_edge: HashMap<V3, usize> = HashMap::new();
    for (i, p) in skin.iter().enumerate() {
        for e in edges(p) {
            if let Some(&j) = by_edge.get(&e) {
                let (a, b) = (root(&mut parent, i), root(&mut parent, j));
                parent[a] = b;
            } else {
                by_edge.insert(e, i);
            }
        }
    }
    let group = start.map(|s| root(&mut parent, s));
    let (mut reached, mut missed) = (vec![], vec![]);
    for (i, p) in skin.iter().enumerate() {
        if group == Some(root(&mut parent, i)) {
            reached.push(*p);
        } else {
            missed.push(*p);
        }
    }
    Some(SkinCheck { latch, scan_from: lo[2], start: start.map(|i| skin[i]), reached, missed })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use super::*;
    use crate::internals::vehicle::{Comp, DefInfo, Surf, M3};

    const ID: M3 = [1, 0, 0, 0, 1, 0, 0, 0, 1];

    fn block() -> Arc<DefInfo> {
        let sq = |orient| Surf { pos: [0; 3], orient, normal_basis: [0; 3], basis: [0; 9], shape: 1, trans: 0 };
        Arc::new(DefInfo {
            name: "01_block".to_owned(),
            ty: 0,
            flags: 0,
            mirror: 0,
            surfs: vec![],
            nodes: vec![],
            couplings: vec![],
            voxels: vec![[0; 3]],
            buoy: (0..6).map(sq).collect(),
            sample: [0; 3],
            door: None,
            custom_door: None,
        })
    }

    fn body(cells: &[V3]) -> BodySnap {
        let comps = cells.iter().map(|&pos| Comp { addr: 0, pos, m: ID, def: block(), own_buoy: None }).collect();
        BodySnap { addr: 0, index: 0, body_tf: [0.0; 16], vehicle_tf: [0.0; 16], comps, logic: vec![], vox: HashMap::new() }
    }

    /// A 3×3×3 cube of blocks at z 2..=4, x and y −2..=0.
    fn cube() -> Vec<V3> {
        (-2..=0).flat_map(|x| (-2..=0).flat_map(move |y| (2..=4).map(move |z| [x, y, z]))).collect()
    }

    #[test]
    fn a_stray_first_block_takes_the_skin() {
        // `dragglitched`: the first part is a lone block at the origin, a voxel off the hull
        let mut cells = vec![[0, 0, 0]];
        cells.extend(cube());
        let b = body(&cells);
        let c = check(&b, &FaceMap::build(&b)).expect("small");
        // its +z face comes before its −z one, and that face's match above it faces −z
        assert_eq!(c.latch, [0, 0, 1]);
        assert_eq!(c.reached.len(), 6);
        assert_eq!(c.missed.len(), 6 * 9);
    }

    #[test]
    fn a_hull_block_first_is_fine() {
        let mut cells = cube();
        cells.push([0, 0, 0]);
        let b = body(&cells);
        let c = check(&b, &FaceMap::build(&b)).expect("small");
        // the stray block is now the one missed
        assert_eq!(c.missed.len(), 6);
        // touching the hull along an edge, it is reached (at a corner only, it isn't)
        let mut cells = cube();
        cells.push([1, 0, 1]);
        let b = body(&cells);
        let c = check(&b, &FaceMap::build(&b)).expect("small");
        assert!(c.missed.is_empty(), "{}", c.missed.len());
    }
}
