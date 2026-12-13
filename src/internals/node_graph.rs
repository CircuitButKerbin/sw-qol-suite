//! The graph of nodes `load_save` builds while a world loads, and the game's pass over it that
//! merges nodes lying within a metre of each other (`FUN_140293340`,
//! [`crate::internals::aob::MERGE_CLOSE_NODES`]). 1.15.32 (unchanged since 1.15.27).
//!
//! The graph is a ring of nodes, each with a position and a ring of edges; an edge names its
//! target by index into the ring of nodes.
//!
//! The game's pass compares every pair of nodes (31 000 nodes: half a billion comparisons)
//! and, for every merge, walks every edge of every node. [`merge_close`] gets the same result
//! from a grid of the nodes and a reverse index of the edges. What the game does, which this
//! reproduces:
//!
//! 1. For each node `i` in order, for each later node `j` in order: if they are close, `j` is
//!    merged into `i`. Every edge to `j` is pointed at `i` instead, and `i` gets an edge back to
//!    that edge's owner; `i`'s own edges to `j` are dropped; `j` and its edges are removed (and
//!    every index above `j` moves down by one).
//! 2. In each node, edges to a target an earlier edge of that node already has are dropped.

use std::collections::HashMap;

use super::ring::{self, Ring};
use crate::mem::{rd, wr};

/// Offsets (1.15.32, unchanged since 1.15.27).
pub mod off {
    pub const NODE_SIZE: usize = 0x40;
    pub const NODE_POS: usize = 0x8; // f64x3
    pub const NODE_EDGES: usize = 0x20; // ring<edge>
    pub const EDGE_SIZE: usize = 0x14;
    pub const EDGE_TARGET: usize = 0x0; // u32, index into the ring of nodes
    pub const EDGE_REST: usize = 0x4; // 16 bytes this code only carries along (zero in edges the merge adds)
    /// In `FUN_140293340`: its `CALL` to the edge ring's set-capacity (`FUN_1408e3c40(ring, cap)`).
    pub const MERGE_SET_EDGE_CAP_CALL: usize = 0x18d;
    /// In `FUN_140293340`: its `CALL` to the allocator's free (`FUN_1409b6ac0(ptr)`), on a
    /// merged node's edge storage.
    pub const MERGE_FREE_CALL: usize = 0x238;
}

/// Nodes closer than this are merged: the square of it is what the game compares with
/// (`DAT_140bb434c`, 1.0).
const MERGE_DISTANCE_SQ: f32 = 1.0;
/// Smallest capacity the game gives a ring that has to grow.
const MIN_CAP: u32 = 0x20;
/// More nodes or edges per node than this and the graph isn't what we think it is.
const MAX_NODES: u32 = 1 << 20;
const MAX_EDGES: u32 = 1 << 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    pub target: u32,
    pub rest: [u8; 16],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub pos: [f64; 3],
    pub edges: Vec<Edge>,
}

/// A node that is left after merging.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    /// Where the node was before the merge.
    pub from: u32,
    /// Its edges now, with targets as indices into the merged graph.
    pub edges: Vec<Edge>,
}

/// The game's test, to the bit: the squared distance in doubles, rounded to a float, less than
/// one.
fn close(a: &[f64; 3], b: &[f64; 3]) -> bool {
    let (dx, dy, dz) = (b[0] - a[0], b[1] - a[1], b[2] - a[2]);
    #[allow(clippy::cast_possible_truncation)]
    let d = ((dx * dx + dy * dy) + dz * dz) as f32;
    MERGE_DISTANCE_SQ > d
}

/// The grid cell (cells are 1 unit wide) of a position; `None` for one that can't be close to
/// anything (not finite), or is so far out that its cell can't be told from its neighbours.
fn cell(pos: &[f64; 3]) -> Option<[i64; 3]> {
    let mut c = [0i64; 3];
    for (c, &p) in c.iter_mut().zip(pos) {
        if !p.is_finite() || p.abs() > 1e15 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation)]
        {
            *c = p.floor() as i64;
        }
    }
    Some(c)
}

/// What the game's merge pass leaves of `nodes`: the nodes that are kept, in order, with their
/// edges. `None` if the graph has something the game's pass handles in a way this doesn't
/// reproduce (an edge to the node it is in, or to a node that doesn't exist, or a far-out
/// position): the game's own pass has to be used then.
#[must_use]
pub fn merge_close(nodes: &[Node]) -> Option<Vec<Kept>> {
    let n = nodes.len();
    for (k, node) in nodes.iter().enumerate() {
        if node.edges.iter().any(|e| e.target as usize >= n || e.target as usize == k) {
            return None;
        }
    }
    let mut edges: Vec<Vec<Edge>> = nodes.iter().map(|node| node.edges.clone()).collect();
    let mut alive = vec![true; n];
    // incoming[j]: nodes that have (or had) an edge to j
    let mut incoming: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (k, list) in edges.iter().enumerate() {
        for e in list {
            incoming[e.target as usize].push(u32::try_from(k).ok()?);
        }
    }
    let mut grid: HashMap<[i64; 3], Vec<u32>> = HashMap::new();
    let mut cells = Vec::with_capacity(n);
    for (i, node) in nodes.iter().enumerate() {
        let c = cell(&node.pos);
        if node.pos.iter().all(|p| p.is_finite()) && c.is_none() {
            return None;
        }
        if let Some(c) = c {
            grid.entry(c).or_default().push(u32::try_from(i).ok()?);
        }
        cells.push(c);
    }

    let mut candidates: Vec<u32> = Vec::new();
    for i in 0..n {
        let Some(c) = cells[i].filter(|_| alive[i]) else { continue };
        candidates.clear();
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(list) = grid.get(&[c[0] + dx, c[1] + dy, c[2] + dz]) {
                        candidates.extend(list.iter().filter(|&&j| j as usize > i && alive[j as usize]));
                    }
                }
            }
        }
        candidates.sort_unstable();
        for &j in &candidates {
            let j = j as usize;
            if !close(&nodes[i].pos, &nodes[j].pos) {
                continue;
            }
            // merge j into i
            let mut owners = std::mem::take(&mut incoming[j]);
            owners.sort_unstable();
            owners.dedup();
            for k in owners {
                let ku = k as usize;
                if !alive[ku] || ku == j {
                    continue;
                }
                if ku == i {
                    edges[i].retain(|e| e.target as usize != j);
                    continue;
                }
                let mut moved = 0;
                for e in edges[ku].iter_mut().filter(|e| e.target as usize == j) {
                    e.target = u32::try_from(i).ok()?;
                    moved += 1;
                }
                for _ in 0..moved {
                    edges[i].push(Edge { target: k, rest: [0; 16] });
                }
                if moved != 0 {
                    incoming[i].push(k);
                    incoming[ku].push(u32::try_from(i).ok()?);
                }
            }
            alive[j] = false;
        }
    }

    // new index of each node that is left
    let mut index = vec![u32::MAX; n];
    let mut next = 0;
    for (i, _) in alive.iter().enumerate().filter(|(_, a)| **a) {
        index[i] = next;
        next += 1;
    }
    let mut kept = Vec::with_capacity(next as usize);
    for i in (0..n).filter(|&i| alive[i]) {
        let mut out: Vec<Edge> = Vec::with_capacity(edges[i].len());
        for e in &edges[i] {
            // an edge to a merged node would mean the reasoning above is wrong: leave it to the game
            let target = index[e.target as usize];
            if target == u32::MAX {
                return None;
            }
            if !out.iter().any(|o| o.target == target) {
                out.push(Edge { target, rest: e.rest });
            }
        }
        kept.push(Kept { from: u32::try_from(i).ok()?, edges: out });
    }
    Some(kept)
}

/// The graph in the ring of nodes at `nodes`; `None` if it doesn't look like one.
///
/// # Safety
/// `nodes` must be the ring the game passes to `FUN_140293340`, and not be changing.
#[must_use]
pub unsafe fn read(nodes: usize) -> Option<Vec<Node>> {
    let ring = Ring::at(nodes).filter(|r| r.len() <= MAX_NODES)?;
    let mut out = Vec::with_capacity(ring.len() as usize);
    for node in ring.elems(off::NODE_SIZE) {
        let edges = Ring::at(node + off::NODE_EDGES).filter(|r| r.len() <= MAX_EDGES)?;
        out.push(Node {
            pos: rd(node + off::NODE_POS),
            edges: edges
                .elems(off::EDGE_SIZE)
                .map(|e| Edge { target: rd(e + off::EDGE_TARGET), rest: rd(e + off::EDGE_REST) })
                .collect(),
        });
    }
    Some(out)
}

/// Game functions [`write`] needs.
#[derive(Clone, Copy)]
pub struct Allocator {
    /// `FUN_1408e3c40(ring, cap)`: gives a ring of edges storage for `cap` of them, keeping
    /// what is in it.
    pub set_edge_cap: extern "system" fn(usize, u32),
    /// `FUN_1409b6ac0(ptr)`: frees ring storage.
    pub free: extern "system" fn(usize),
}

/// Makes the ring of nodes at `nodes` what [`merge_close`] worked out (`kept`) from what
/// [`read`] gave: frees the edges of the nodes that were merged away, rewrites the edges of
/// the rest and moves them together.
///
/// # Safety
/// As for [`read`], and the graph must not have changed since it; `alloc` must be the game's
/// functions.
pub unsafe fn write(nodes: usize, kept: &[Kept], alloc: Allocator) {
    let Some(ring) = Ring::at(nodes) else { return };
    let node_at = |i: u32| ring.elem(i, off::NODE_SIZE);

    // merged nodes: what the game does to one before removing it
    let mut next_kept = kept.iter().map(|k| k.from).peekable();
    for i in 0..ring.len() {
        if next_kept.peek() == Some(&i) {
            next_kept.next();
            continue;
        }
        let edges = node_at(i) + off::NODE_EDGES;
        if rd::<u32>(edges + ring::off::CAP) != 0 {
            (alloc.free)(rd(edges + ring::off::DATA));
            wr::<usize>(edges + ring::off::DATA, 0);
            wr::<u32>(edges + ring::off::CAP, 0);
        }
        wr::<u32>(edges + ring::off::START, 0);
        wr::<u32>(edges + ring::off::COUNT, 0);
    }

    for k in kept {
        let edges = node_at(k.from) + off::NODE_EDGES;
        let Ok(len) = u32::try_from(k.edges.len()) else { continue };
        let mut cap: u32 = rd(edges + ring::off::CAP);
        if len > cap {
            // grown the way the game grows it: doubled, 0x20 at least
            while cap < len {
                cap = cap.saturating_mul(2).max(MIN_CAP);
            }
            (alloc.set_edge_cap)(edges, cap);
            cap = rd(edges + ring::off::CAP);
            if len > cap {
                continue;
            }
        }
        let (data, start): (usize, u32) = (rd(edges + ring::off::DATA), rd(edges + ring::off::START));
        for (x, e) in (0u32..).zip(&k.edges) {
            let at = data + (start.wrapping_add(x) % cap.max(1)) as usize * off::EDGE_SIZE;
            wr(at + off::EDGE_TARGET, e.target);
            wr(at + off::EDGE_REST, e.rest);
        }
        wr(edges + ring::off::COUNT, len);
    }

    // close the gaps; `from` only ever moves down, so in order nothing is overwritten early
    for (to, k) in (0u32..).zip(kept) {
        if k.from != to {
            std::ptr::copy(node_at(k.from) as *const u8, node_at(to) as *mut u8, off::NODE_SIZE);
        }
    }
    if let Ok(count) = u32::try_from(kept.len()) {
        wr(nodes + ring::off::COUNT, count);
    }
}
