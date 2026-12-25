//! Pipe networks (torque and fluid), exactly as the game builds them when the vehicle spawns
//! (`FUN_1404a3890`), including stretched / non-orthonormal (XML-edited) components.

use std::collections::{HashMap, HashSet, VecDeque};

use super::{voxel_arrow, Frame, Group, Layer, Opt};
use crate::i18n::mark;
use crate::internals::vehicle::{add, neg, xform, BodySnap, V3};
use crate::overlay::{hsv, Camera, MAGENTA, RED};
use crate::tweaks::Defaults;

static SHOW_NETWORKS: Opt = Opt::new(
    "show_pipe_networks",
    mark("Pipe Network"),
    Defaults::new(false, false),
    mark("Displays the vehicle's pipe networks on top of the vehicle, as the game builds them.\n\
     Fluid networks are blue, torque networks are orange."),
);
static NET_FLUID: Opt = Opt::sub("net_fluid", mark("Fluid networks"), mark("Show fluid networks (blue/green)."));
static NET_TORQUE: Opt = Opt::sub("net_torque", mark("Torque networks"), mark("Show torque networks (orange/yellow)."));
static NET_PIPES: Opt = Opt::sub("net_pipes", mark("Pipe segments"), mark("Lines between the voxels each network passes through."));
static NET_PORTS: Opt = Opt::sub(
    "net_ports",
    mark("Connected ports"),
    mark("A dot and an arrow at each port that belongs to a network with 2+ ports."),
);
static NET_LONE_PORTS: Opt = Opt::sub(
    "net_lone_ports",
    mark("Unconnected ports"),
    mark("Red ring and arrow at ports that aren't connected to anything."),
);
static NET_OPEN_ENDS: Opt =
    Opt::sub("net_open_ends", mark("Open pipe ends"), mark("Red arrow where a pipe segment leads nowhere."));
static NET_SKIPPED: Opt = Opt::sub(
    "net_skipped",
    mark("Skipped pipes"),
    mark("Magenta ring on pipes the game skips (reached from a side they don't accept first)."),
);

static GROUP: Group = Group {
    tab: mark("Pipe Network"),
    show: &SHOW_NETWORKS,
    options: &[&NET_FLUID, &NET_TORQUE, &NET_PIPES, &NET_PORTS, &NET_LONE_PORTS, &NET_OPEN_ENDS, &NET_SKIPPED],
};

#[derive(Default)]
struct Network {
    trans: i32,
    body: usize,
    ports: Vec<(V3, V3)>,
    edges: Vec<(V3, V3)>,
    /// steps that went nowhere: (from, step)
    open_ends: Vec<(V3, V3)>,
    /// pipes the game skips because the flood touched them from a side they
    /// don't accept before reaching them from one they do
    skipped: Vec<V3>,
}

/// `FUN_1404a3890`: one pass per trans type. Seeds are popped in order; each grows a
/// network by flooding through pipes, absorbing any other seed it reaches face to face.
fn build_networks(body: &BodySnap, bi: usize, out: &mut Vec<Network>) {
    for trans in [1, 2] {
        let mut seeds: Vec<(V3, V3)> = body
            .logic
            .iter()
            .flat_map(|&ci| body.comps[ci].seeds(trans).collect::<Vec<_>>())
            .collect();

        while !seeds.is_empty() {
            let seed = seeds.remove(0);
            let mut net = Network { trans, body: bi, ports: vec![seed], ..Default::default() };
            let mut queue = VecDeque::from([seed]);
            let mut visited: Vec<usize> = vec![];
            let mut accepted: HashSet<usize> = HashSet::new();

            while let Some((p, d)) = queue.pop_front() {
                let n = add(p, d);
                let Some(&pi) = body.vox.get(&n) else {
                    net.open_ends.push((p, d));
                    continue;
                };
                let pc = &body.comps[pi];
                if !pc.def.is_pipe() {
                    // a component's own port, at this voxel, facing back at us
                    if let Some(k) = seeds.iter().position(|s| s.0 == n && s.1 == neg(d)) {
                        net.ports.push(seeds.remove(k));
                        net.edges.push((p, n));
                    } else {
                        net.open_ends.push((p, d));
                    }
                    continue;
                }
                if visited.contains(&pi) {
                    // the game ignores re-visits; draw loops, flag the skip quirk
                    if accepted.contains(&pi) {
                        net.edges.push((p, n));
                    } else if pc.pipe_surface_facing(neg(d)).is_some() {
                        net.skipped.push(n);
                    }
                    continue;
                }
                // marked visited *before* checking that it accepts this direction
                visited.push(pi);
                let Some(k) = pc.pipe_surface_facing(neg(d)) else {
                    net.open_ends.push((p, d));
                    continue;
                };
                accepted.insert(pi);
                net.edges.push((p, n));
                for (j, s) in pc.def.surfs.iter().enumerate() {
                    if j != k && s.shape == 3 {
                        // every other connection leaves from the voxel we arrived at
                        queue.push_back((n, xform(&pc.m, s.normal_basis)));
                    }
                }
            }
            out.push(net);
        }
    }
}

fn network_color(trans: i32, i: usize, alpha: f32) -> [f32; 4] {
    // torque: warm, fluid: cool; golden-ratio hue steps keep neighbours distinct
    #[allow(clippy::cast_precision_loss)]
    let t = (i as f32 * 0.618_034).fract();
    let (h, s, v) = if trans == 1 { (0.0 + t * 0.16, 0.85, 1.0) } else { (0.45 + t * 0.25, 0.75, 1.0) };
    let (r, g, b) = hsv(h, s, v);
    [r, g, b, alpha]
}

// ---------------------------------------------------------------------------------------
// overlapping networks
//
// Stretched pipes step several voxels at once, so two networks can run through the same
// voxels (two pairs of stretched corner pieces passing each other) and draw on top of each
// other. Networks that share a stretch of path, or where one turns or ends on the other's
// path, get lanes: each is drawn whole, moved a few pixels on screen, so its corners stay
// joined and the spacing is the same at any zoom. The direction is picked each frame so it
// separates the shared segments as seen from the camera.

/// Pixels between neighbouring lanes (the line is 3 px thick).
const LANE_SPACING: f32 = 8.0;
/// Directions tried for a group's offset, over half a turn.
const LANE_ANGLES: usize = 16;

/// One unit step of a path, its ends in a fixed order: `(body, a, b)`.
type Step = (usize, V3, V3);

/// Networks that overlap one another, directly or through each other.
struct Overlap {
    /// indices into `PipeNetwork::networks`, ascending
    members: Vec<usize>,
    /// unit steps where they overlap (shared, or meeting at a turn or an end), whose
    /// on-screen directions the offset has to cross
    steps: Vec<Step>,
}

fn gcd(a: i32, b: i32) -> i32 {
    let (mut a, mut b) = (a.unsigned_abs(), b.unsigned_abs());
    while b != 0 {
        (a, b) = (b, a % b);
    }
    i32::try_from(a).unwrap_or(i32::MAX)
}

/// The unit steps of the segment `a`-`b` (a stretched pipe's step covers several voxels;
/// one along a diagonal, from a non-orthonormal matrix, moves along more than one axis).
fn unit_steps(body: usize, a: V3, b: V3) -> impl Iterator<Item = Step> {
    let d = [b[0].wrapping_sub(a[0]), b[1].wrapping_sub(a[1]), b[2].wrapping_sub(a[2])];
    let g = gcd(gcd(d[0], d[1]), d[2]);
    // long steps only come from hand-edited matrices; past this they aren't worth splitting
    let g = if g > 256 { 0 } else { g };
    let u = if g == 0 { [0; 3] } else { [d[0] / g, d[1] / g, d[2] / g] };
    (0..g).map(move |i| {
        let p = add(a, [u[0] * i, u[1] * i, u[2] * i]);
        let q = add(p, u);
        if p <= q { (body, p, q) } else { (body, q, p) }
    })
}

fn link(a: usize, b: usize, neighbours: &mut [Vec<usize>], parent: &mut [usize]) {
    neighbours[a].push(b);
    neighbours[b].push(a);
    let (ra, rb) = (find(parent, a), find(parent, b));
    parent[ra] = rb;
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// For each network, the networks it overlaps (sorted), and the groups of overlapping networks.
fn overlaps(networks: &[Network]) -> (Vec<Vec<usize>>, Vec<Overlap>) {
    let n = networks.len();
    // which networks use each unit step, and which steps touch each point
    let mut by_step: HashMap<Step, Vec<usize>> = HashMap::new();
    let mut at_point: HashMap<(usize, V3), Vec<(usize, Step)>> = HashMap::new();
    for (ni, net) in networks.iter().enumerate() {
        for &(a, b) in &net.edges {
            for st in unit_steps(net.body, a, b) {
                let users = by_step.entry(st).or_default();
                if users.contains(&ni) {
                    continue;
                }
                users.push(ni);
                at_point.entry((st.0, st.1)).or_default().push((ni, st));
                at_point.entry((st.0, st.2)).or_default().push((ni, st));
            }
        }
    }

    let mut neighbours: Vec<Vec<usize>> = vec![vec![]; n];
    let mut parent: Vec<usize> = (0..n).collect();
    let mut steps: Vec<(usize, Step)> = vec![]; // (a member, step), grouped at the end

    // sharing a stretch of path
    for (&st, users) in &by_step {
        if users.len() < 2 {
            continue;
        }
        for (i, &a) in users.iter().enumerate() {
            for &b in &users[i + 1..] {
                link(a, b, &mut neighbours, &mut parent);
            }
        }
        steps.push((users[0], st));
    }
    // one network turning or ending on another's path (a plain crossing of two straight
    // runs reads fine as it is). Not at a component's port: networks meet there all the
    // time (a pump's inlet and outlet), and that is drawn right as it is.
    let ports: HashSet<(usize, V3)> =
        networks.iter().flat_map(|net| net.ports.iter().map(|&(at, _)| (net.body, at))).collect();
    for (ni, net) in networks.iter().enumerate() {
        let ends: HashSet<V3> = net.edges.iter().flat_map(|&(a, b)| [a, b]).collect();
        for v in ends.into_iter().filter(|&v| !ports.contains(&(net.body, v))) {
            let Some(here) = at_point.get(&(net.body, v)) else { continue };
            let others: HashSet<usize> = here.iter().map(|&(o, _)| o).filter(|&o| o != ni).collect();
            if others.is_empty() {
                continue;
            }
            for o in others {
                link(ni, o, &mut neighbours, &mut parent);
            }
            steps.extend(here.iter().map(|&(o, st)| (o, st)));
        }
    }

    for nb in &mut neighbours {
        nb.sort_unstable();
        nb.dedup();
    }
    let mut groups: HashMap<usize, Overlap> = HashMap::new();
    for i in (0..n).filter(|&i| !neighbours[i].is_empty()) {
        let r = find(&mut parent, i);
        groups.entry(r).or_insert_with(|| Overlap { members: vec![], steps: vec![] }).members.push(i);
    }
    for (m, st) in steps {
        let r = find(&mut parent, m);
        if let Some(g) = groups.get_mut(&r) {
            g.steps.push(st);
        }
    }
    let mut groups: Vec<Overlap> = groups.into_values().collect();
    for g in &mut groups {
        g.steps.sort_unstable();
        g.steps.dedup();
    }
    (neighbours, groups)
}

/// The on-screen direction (unit) that best separates segments with these directions: the
/// one at the widest angle from the closest of them.
fn lane_direction(dirs: &[[f32; 2]]) -> [f32; 2] {
    let mut best = (-1.0, [std::f32::consts::FRAC_1_SQRT_2; 2]);
    #[allow(clippy::cast_precision_loss)]
    for k in 0..LANE_ANGLES {
        // start off the axes: vertical and horizontal screen lines are common
        let a = (k as f32 + 0.5) * std::f32::consts::PI / LANE_ANGLES as f32;
        let o = [a.cos(), a.sin()];
        let score = dirs.iter().map(|d| (o[0] * d[1] - o[1] * d[0]).abs()).fold(1.0, f32::min);
        if score > best.0 {
            best = (score, o);
        }
    }
    best.1
}

/// The "Pipe Network" overlay.
#[derive(Default)]
pub(super) struct PipeNetwork {
    networks: Vec<Network>,
    /// for each network, the networks it overlaps
    neighbours: Vec<Vec<usize>>,
    overlaps: Vec<Overlap>,
    /// this frame's screen offset of each network
    offsets: Vec<[f32; 2]>,
}

impl PipeNetwork {
    /// Gives each shown network in an overlap a lane, and works out its offset this frame.
    fn place_lanes(&mut self, cam: &Camera, bodies: &[BodySnap]) {
        self.offsets.clear();
        self.offsets.resize(self.networks.len(), [0.0, 0.0]);
        let shown = |net: &Network| if net.trans == 1 { NET_TORQUE.get() } else { NET_FLUID.get() };
        let mut lane: HashMap<usize, usize> = HashMap::new();
        for g in &self.overlaps {
            lane.clear();
            // greedy colouring, among the shown networks only (hidden ones leave no gap)
            for &m in g.members.iter().filter(|&&m| shown(&self.networks[m])) {
                let taken: HashSet<usize> =
                    self.neighbours[m].iter().filter_map(|o| lane.get(o).copied()).collect();
                lane.insert(m, (0..=taken.len()).find(|l| !taken.contains(l)).unwrap_or(0));
            }
            let lanes = lane.values().max().map_or(0, |l| l + 1);
            if lanes < 2 {
                continue;
            }
            let dirs: Vec<[f32; 2]> = g
                .steps
                .iter()
                .filter_map(|&(b, p, q)| {
                    let body = bodies.get(b)?;
                    let (sa, sb) = cam.segment(body.world_i(p), body.world_i(q))?;
                    let (dx, dy) = (sb[0] - sa[0], sb[1] - sa[1]);
                    let l = (dx * dx + dy * dy).sqrt();
                    // seen end-on: any direction separates it
                    (l > 0.5).then_some([dx / l, dy / l])
                })
                .collect();
            let dir = lane_direction(&dirs);
            #[allow(clippy::cast_precision_loss)]
            for (&m, &l) in &lane {
                let k = (l as f32 - (lanes - 1) as f32 * 0.5) * LANE_SPACING;
                self.offsets[m] = [dir[0] * k, dir[1] * k];
            }
        }
    }
}

impl Layer for PipeNetwork {
    fn group(&self) -> &'static Group {
        &GROUP
    }

    unsafe fn rebuild(&mut self, bodies: &[BodySnap]) {
        self.networks.clear();
        for (bi, body) in bodies.iter().enumerate() {
            build_networks(body, bi, &mut self.networks);
        }
        (self.neighbours, self.overlaps) = overlaps(&self.networks);
    }

    unsafe fn draw(&mut self, frame: &mut Frame) {
        let p = frame.painter;
        self.place_lanes(&p.cam, frame.bodies);
        let (pipes, ports, lone, open_ends, skipped) =
            (NET_PIPES.get(), NET_PORTS.get(), NET_LONE_PORTS.get(), NET_OPEN_ENDS.get(), NET_SKIPPED.get());
        let mut colour_index = [0usize; 3];
        for (ni, net) in self.networks.iter().enumerate() {
            let shown = if net.trans == 1 { NET_TORQUE.get() } else { NET_FLUID.get() };
            if !shown {
                continue;
            }
            p.set_offset(self.offsets[ni]);
            let body = &frame.bodies[net.body];
            let real = net.ports.len() >= 2;
            let col = if real {
                let i = &mut colour_index[net.trans as usize];
                *i += 1;
                network_color(net.trans, *i, 0.95)
            } else {
                [0.6, 0.6, 0.6, 0.6]
            };
            for &(a, b) in net.edges.iter().filter(|_| pipes) {
                p.line(body.world_i(a), body.world_i(b), col, if real { 3.0 } else { 1.5 });
            }
            for &(at, step) in net.ports.iter().filter(|_| if real { ports } else { lone }) {
                let w = body.world_i(at);
                if real {
                    p.dot(w, col, 4.5, true);
                } else {
                    p.dot(w, RED, 5.0, false);
                }
                voxel_arrow(p, body, at, step, 0.45, if real { col } else { RED }, 1.5);
            }
            for &(from, step) in net.open_ends.iter().filter(|_| open_ends) {
                voxel_arrow(p, body, from, step, 0.4, RED, 1.5);
            }
            for &at in net.skipped.iter().filter(|_| skipped) {
                p.dot(body.world_i(at), MAGENTA, 6.0, false);
            }
        }
        p.set_offset([0.0, 0.0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(body: usize, edges: &[(V3, V3)], ports: &[V3]) -> Network {
        Network {
            trans: 2,
            body,
            ports: ports.iter().map(|&p| (p, [1, 0, 0])).collect(),
            edges: edges.to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn stretched_runs_through_the_same_voxels_overlap() {
        // two stretched steps along X that share voxels 1..3, from different ends
        let nets = [net(0, &[([0, 0, 0], [3, 0, 0])], &[]), net(0, &[([4, 0, 0], [1, 0, 0])], &[])];
        let (nb, groups) = overlaps(&nets);
        assert_eq!(nb, vec![vec![1], vec![0]]);
        assert_eq!(groups.len(), 1);
        // the shared steps 1-2 and 2-3, and those either side of where each ends on the other
        let x = |a: i32| (0, [a, 0, 0], [a + 1, 0, 0]);
        assert_eq!(groups[0].steps, vec![x(0), x(1), x(2), x(3)]);
    }

    #[test]
    fn other_bodies_and_plain_crossings_dont() {
        let nets = [
            net(0, &[([0, 0, 0], [4, 0, 0])], &[]),
            net(1, &[([0, 0, 0], [4, 0, 0])], &[]),
            // crosses the first straight through (2,0,0), turning nowhere near it
            net(0, &[([2, -2, 0], [2, 2, 0])], &[]),
        ];
        let (nb, groups) = overlaps(&nets);
        assert!(nb.iter().all(Vec::is_empty));
        assert!(groups.is_empty());
    }

    #[test]
    fn turning_on_another_path_overlaps_but_meeting_at_a_port_doesnt() {
        // the second turns at (2,0,0), on the first's straight run
        let turn = [net(0, &[([0, 0, 0], [4, 0, 0])], &[]), net(0, &[([2, 3, 0], [2, 0, 0]), ([2, 0, 0], [2, 0, 3])], &[])];
        assert_eq!(overlaps(&turn).0, vec![vec![1], vec![0]]);
        // a pump at (2,0,0): inlet network from -X, outlet network to +X
        let pump = [
            net(0, &[([2, 0, 0], [0, 0, 0])], &[[2, 0, 0]]),
            net(0, &[([2, 0, 0], [4, 0, 0])], &[[2, 0, 0]]),
        ];
        assert!(overlaps(&pump).1.is_empty());
    }

    #[test]
    fn diagonal_steps_split_along_the_diagonal() {
        let steps: Vec<Step> = unit_steps(0, [0, 0, 0], [2, 2, 0]).collect();
        assert_eq!(steps, vec![(0, [0, 0, 0], [1, 1, 0]), (0, [1, 1, 0], [2, 2, 0])]);
    }

    #[test]
    fn lane_direction_crosses_the_segments() {
        let d = lane_direction(&[[1.0, 0.0]]);
        assert!(d[1].abs() > 0.99);
        // an L on screen: both legs separated
        let d = lane_direction(&[[1.0, 0.0], [0.0, 1.0]]);
        assert!(d[0].abs() > 0.6 && d[1].abs() > 0.6);
    }
}
