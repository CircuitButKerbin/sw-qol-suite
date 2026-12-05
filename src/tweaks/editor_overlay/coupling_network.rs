//! Modular-engine coupling links, as the game's greedy coupling pass (`FUN_1404b5bb0`) makes
//! them when the vehicle spawns.

use std::collections::{HashMap, HashSet, VecDeque};

use super::{voxel_arrow, Frame, Group, Layer, Opt};
use crate::i18n::mark;
use crate::internals::vehicle::{add, dir, mirror_signs, mul, neg, read_bodies, xform, BodySnap, Comp, V3};
use crate::overlay::{GREEN, RED};
use crate::tweaks::Defaults;

static SHOW_COUPLINGS: Opt = Opt::new(
    "show_couplings",
    mark("Coupling Network"),
    Defaults::new(false, false),
    mark("Displays block couplings (what the modular engine components use)."),
);
static CPL_LINKED: Opt = Opt::sub("cpl_linked", mark("Linked couplings"), mark("Green line between linked couplings."));
static CPL_UNLINKED: Opt = Opt::sub("cpl_unlinked", mark("Unlinked couplings"), mark("Red arrow at couplings with no partner."));

static GROUP: Group =
    Group { tab: mark("Couplings"), show: &SHOW_COUPLINGS, options: &[&CPL_LINKED, &CPL_UNLINKED] };

struct CouplingLink {
    body: usize,
    from: V3,
    to: V3,
    linked: bool,
}

/// A coupling of a placed component, in its body's voxel space.
pub(super) struct WorldCoupling {
    pub(super) at: V3,
    pub(super) reach: V3,
    align: V3,
    c: usize,
}

pub(super) fn coupling_world(comp: &Comp, ci: usize) -> WorldCoupling {
    let c = &comp.def.couplings[ci];
    let s = mirror_signs(comp.def.mirror);
    WorldCoupling {
        at: comp.voxel(mul(s, c.pos)),
        reach: xform(&comp.m, mul(s, dir(c.orient))),
        align: xform(&comp.m, mul(s, dir(c.align))),
        c: ci,
    }
}

/// Whether coupling `a` of `ca` and coupling `b` of `cb` link (`FUN_1404b5bb0`).
pub(super) fn couplings_link(ca: &Comp, a: &WorldCoupling, cb: &Comp, b: &WorldCoupling) -> bool {
    let (da, db) = (&ca.def.couplings[a.c], &cb.def.couplings[b.c]);
    if da.ty != db.ty {
        return false;
    }
    if b.at != add(a.at, a.reach) || add(b.at, b.reach) != a.at {
        return false;
    }
    if da.align_required || db.align_required {
        if da.bipolar || db.bipolar {
            a.align == b.align || a.align == neg(b.align)
        } else {
            a.align == b.align
        }
    } else {
        true
    }
}

/// The game's greedy coupling pass (`FUN_1404b5bb0`): for each component in `+0x408` order and
/// each of its unlinked couplings, link the first matching unlinked coupling of the component
/// it reaches. Returns `(component, coupling, other component, other coupling)` per link.
fn link_couplings(body: &BodySnap) -> Vec<(usize, usize, usize, usize)> {
    let mut linked: HashSet<(usize, usize)> = HashSet::new();
    let mut links = vec![];
    for &ci in &body.logic {
        let comp = &body.comps[ci];
        for k in 0..comp.def.couplings.len() {
            if linked.contains(&(ci, k)) {
                continue;
            }
            let a = coupling_world(comp, k);
            let target = add(a.at, a.reach);
            if let Some(&oi) = body.vox.get(&target).filter(|&&oi| oi != ci) {
                let other = &body.comps[oi];
                for j in 0..other.def.couplings.len() {
                    if linked.contains(&(oi, j)) {
                        continue;
                    }
                    let b = coupling_world(other, j);
                    if couplings_link(comp, &a, other, &b) {
                        linked.insert((ci, k));
                        linked.insert((oi, j));
                        links.push((ci, k, oi, j));
                        break;
                    }
                }
            }
        }
    }
    links
}

/// Every component joined to `start` through linked couplings (`start` included), as the
/// spawned vehicle would link them. Reads the editor vehicle fresh; empty if `start` isn't in it.
pub(crate) unsafe fn coupled_components(editor: usize, start: usize) -> Vec<usize> {
    let mut defs = HashMap::new();
    for body in read_bodies(editor, &mut defs) {
        let Some(si) = body.comps.iter().position(|c| c.addr == start) else { continue };
        let links = link_couplings(&body);
        let mut seen = vec![si];
        let mut queue = VecDeque::from([si]);
        while let Some(ci) = queue.pop_front() {
            for &(a, _, b, _) in &links {
                let other = if a == ci {
                    b
                } else if b == ci {
                    a
                } else {
                    continue;
                };
                if !seen.contains(&other) {
                    seen.push(other);
                    queue.push_back(other);
                }
            }
        }
        return seen.into_iter().map(|i| body.comps[i].addr).collect();
    }
    vec![]
}

fn build_couplings(body: &BodySnap, bi: usize, out: &mut Vec<CouplingLink>) {
    let mut linked: HashSet<(usize, usize)> = HashSet::new();
    for (ci, k, oi, j) in link_couplings(body) {
        linked.insert((ci, k));
        linked.insert((oi, j));
        let a = coupling_world(&body.comps[ci], k);
        out.push(CouplingLink { body: bi, from: a.at, to: add(a.at, a.reach), linked: true });
    }
    // everything that never linked
    for &ci in &body.logic {
        let comp = &body.comps[ci];
        for k in 0..comp.def.couplings.len() {
            if !linked.contains(&(ci, k)) {
                let a = coupling_world(comp, k);
                out.push(CouplingLink { body: bi, from: a.at, to: add(a.at, a.reach), linked: false });
            }
        }
    }
}

/// The "Coupling Network" overlay.
#[derive(Default)]
pub(super) struct CouplingNetwork {
    links: Vec<CouplingLink>,
}

impl Layer for CouplingNetwork {
    fn group(&self) -> &'static Group {
        &GROUP
    }

    unsafe fn rebuild(&mut self, bodies: &[BodySnap]) {
        self.links.clear();
        for (bi, body) in bodies.iter().enumerate() {
            build_couplings(body, bi, &mut self.links);
        }
    }

    unsafe fn draw(&mut self, frame: &mut Frame) {
        let p = frame.painter;
        for link in &self.links {
            if !(if link.linked { CPL_LINKED.get() } else { CPL_UNLINKED.get() }) {
                continue;
            }
            let body = &frame.bodies[link.body];
            if link.linked {
                p.line(body.world_i(link.from), body.world_i(link.to), GREEN, 2.5);
            } else {
                voxel_arrow(p, body, link.from, add(link.to, neg(link.from)), 0.45, RED, 1.5);
            }
        }
    }
}
