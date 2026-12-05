//! Pipe networks (torque and fluid), exactly as the game builds them when the vehicle spawns
//! (`FUN_1404a3890`), including stretched / non-orthonormal (XML-edited) components.

use std::collections::{HashSet, VecDeque};

use super::{voxel_arrow, Frame, Group, Layer, Opt};
use crate::i18n::mark;
use crate::internals::vehicle::{add, neg, xform, BodySnap, V3};
use crate::overlay::{hsv, MAGENTA, RED};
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

/// The "Pipe Network" overlay.
#[derive(Default)]
pub(super) struct PipeNetwork {
    networks: Vec<Network>,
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
    }

    unsafe fn draw(&mut self, frame: &mut Frame) {
        let p = frame.painter;
        let (pipes, ports, lone, open_ends, skipped) =
            (NET_PIPES.get(), NET_PORTS.get(), NET_LONE_PORTS.get(), NET_OPEN_ENDS.get(), NET_SKIPPED.get());
        let mut colour_index = [0usize; 3];
        for net in &self.networks {
            let shown = if net.trans == 1 { NET_TORQUE.get() } else { NET_FLUID.get() };
            if !shown {
                continue;
            }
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
    }
}
