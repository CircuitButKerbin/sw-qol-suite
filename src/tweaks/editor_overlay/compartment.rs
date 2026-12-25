//! "Compartment" overlay: the compartment the camera is in, as the game would build it when the
//! vehicle spawns (see [`crate::internals::compartment`]). Its walls are outlined; if it isn't
//! sealed, the holes that let it out are marked. Toggled with a key ([`TOGGLE_KEY`]) as well as
//! its checkbox.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};

use hudhook::imgui::{Key, Ui};

use super::{Frame, Group, Layer, Opt};
use crate::i18n::{mark, tr, trf};
use crate::internals::compartment::{self, step, FaceMap, Fill, Hole};
use crate::internals::editor;
use crate::internals::vehicle::{add, water, BodySnap, V3};
use crate::keybinds::{Chord, Keybind};
use crate::overlay::{Painter, CYAN, GREEN, ORANGE, RED};
use crate::tweaks::Defaults;

static SHOW: Opt = Opt::new(
    "show_compartment",
    mark("Compartment"),
    Defaults::new(false, false),
    mark(
        "Outlines the walls of the compartment the camera is in, the way the game builds\n\
         compartments from the blocks' buoyancy surfaces, and marks the holes if it isn't sealed.\n\
         Doors count as closed and are outlined in orange.",
    ),
);
static HOLES: Opt = Opt::sub(
    "compartment_holes",
    mark("Find holes"),
    mark(
        "If the compartment isn't sealed, look for the holes that let it out: gaps in its\n\
         walls up to 5 voxels across (slower).",
    ),
);
static GROUP: Group = Group { tab: mark("Compartment"), show: &SHOW, options: &[&HOLES] };

/// Shows and hides the overlay.
pub(crate) static TOGGLE_KEY: Keybind =
    Keybind::press("compartment_view_toggle", mark("Overlays"), mark("Show/Hide Compartment View"), Chord::key(Key::C).alt());

/// Most voxels a compartment may have before working it out is given up.
const MAX_VOXELS: usize = 300_000;

const WALL: [f32; 4] = [CYAN[0], CYAN[1], CYAN[2], 0.55];
/// Walls that are a door's opening (counted as closed).
const DOOR: [f32; 4] = [ORANGE[0], ORANGE[1], ORANGE[2], 0.8];

/// Flips the overlay when its key is pressed. Called every frame, whether or not it is shown.
pub(super) fn poll_key(ui: &Ui) {
    if TOGGLE_KEY.pressed(ui) {
        SHOW.set(!SHOW.get());
    }
}

/// What the overlay shows.
#[derive(Default)]
pub(super) struct CompartmentView {
    /// one per body, from the last rebuild
    maps: Vec<FaceMap>,
    /// what the face maps were built from (see `signature`)
    signature: u64,
    /// the camera's body and voxel the fill was made for, and the fill
    fill: Option<(usize, V3, Fill)>,
    /// whether holes were looked for when `fill` was made
    holes_searched: bool,
    status: Option<(String, [f32; 4])>,
}

/// A hash of what the walls depend on: every component's address, voxel and matrix.
fn signature(bodies: &[BodySnap]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for body in bodies {
        body.addr.hash(&mut h);
        for c in &body.comps {
            (c.addr, c.pos, c.m, c.def.buoy.len()).hash(&mut h);
        }
    }
    h.finish()
}

impl Layer for CompartmentView {
    fn group(&self) -> &'static Group {
        &GROUP
    }

    unsafe fn rebuild(&mut self, bodies: &[BodySnap]) {
        let sig = signature(bodies);
        if sig == self.signature && self.maps.len() == bodies.len() {
            return;
        }
        self.signature = sig;
        self.maps = bodies.iter().map(FaceMap::build).collect();
        self.fill = None;
    }

    unsafe fn draw(&mut self, frame: &mut Frame) {
        let cam = editor::camera(frame.editor).pos;
        // the body whose walls the camera is among, first body first
        let here = frame.bodies.iter().zip(&self.maps).enumerate().find_map(|(bi, (body, map))| {
            let f = body.world_to_voxel(cam)?;
            let v: V3 = f.map(|c| c.round() as i32);
            // where in the voxel: in one a slope cuts, that picks the side
            let at: [f64; 3] = std::array::from_fn(|i| f[i] - f64::from(v[i]));
            map.contains(v).then_some((bi, v, at))
        });
        let Some((bi, v, at)) = here else {
            self.fill = None;
            self.status = Some((tr("Compartment view: the camera is outside the vehicle.").to_owned(), ORANGE));
            return;
        };

        let holes = HOLES.get();
        let reuse = match &self.fill {
            // a voxel a slope cuts can hold two spaces: work it out again there
            Some((b, from, fill)) if *b == bi && self.holes_searched == holes && !self.maps[bi].is_cut(v) => {
                *from == v || matches!(fill, Fill::Sealed { cells, .. } | Fill::Open { cells, .. } if cells.contains(&v))
            },
            _ => false,
        };
        if !reuse {
            let fill = compartment::fill_at(&self.maps[bi], v, at, holes, MAX_VOXELS);
            self.fill = Some((bi, v, fill));
            self.holes_searched = holes;
        }
        let Some((bi, _, fill)) = &self.fill else { return };
        let (body, map) = (&frame.bodies[*bi], &self.maps[*bi]);

        self.status = Some(match fill {
            Fill::Solid => (tr("Compartment view: the camera is inside a solid block.").to_owned(), ORANGE),
            Fill::Outside => (tr("Compartment view: the camera is outside the vehicle.").to_owned(), ORANGE),
            Fill::TooBig => (tr("Compartment view: too big to work out (open to the outside?).").to_owned(), ORANGE),
            Fill::Sealed { cells, units } => {
                walls(frame.painter, body, map, cells, &HashSet::new());
                (trf("Compartment: {} L ({} voxels), sealed (doors counted as closed).", &[&format!("{:.1}", units * f64::from(water::LITRES_PER_UNIT)), &cells.len()]), GREEN)
            },
            Fill::Open { holes: found, closed, cells, units } => {
                let plugged: HashSet<Hole> = found.iter().copied().collect();
                walls(frame.painter, body, map, cells, &plugged);
                for h in found {
                    hole(frame.painter, body, *h);
                }
                let text = if *closed {
                    trf(
                        "Compartment: not sealed, {} faces open. Closing them would give {} L ({} voxels).",
                        &[&found.len(), &format!("{:.1}", units * f64::from(water::LITRES_PER_UNIT)), &cells.len()],
                    )
                } else if holes {
                    tr("Compartment view: not inside a compartment (open space).").to_owned()
                } else {
                    tr("Compartment view: not sealed. Turn on Find holes to mark the holes.").to_owned()
                };
                (text, RED)
            },
        });
    }

    fn after_draw(&mut self, ui: &Ui) {
        if let Some((text, colour)) = &self.status {
            let text = format!("{text}  [{}]", TOGGLE_KEY.display());
            let width = ui.calc_text_size(&text)[0];
            let x = (ui.io().display_size[0] - width) * 0.5;
            ui.get_foreground_draw_list().add_text([x, 40.0], *colour, text);
        }
    }
}

/// The voxel-space point `p + a·step(d) + b·step(e)`.
fn at(p: V3, d: u8, a: f64, e: u8, b: f64) -> [f64; 3] {
    let (sd, se) = (step(d), step(e));
    std::array::from_fn(|i| f64::from(p[i]) + a * f64::from(sd[i]) + b * f64::from(se[i]))
}

/// The two directions (positive ones) across a face that faces `d`.
fn across(d: u8) -> (u8, u8) {
    match d >> 1 {
        0 => (2, 4),
        1 => (0, 4),
        _ => (0, 2),
    }
}

/// Outlines the compartment's walls: for each wall face, the edges where the wall doesn't go on
/// in the same plane (so a flat wall is one outline, not a grid). Doors, which count as closed,
/// are outlined in their own colour.
fn walls(painter: &Painter, body: &BodySnap, map: &FaceMap, cells: &HashSet<V3>, plugged: &HashSet<Hole>) {
    // a face a triangle half covers is outlined whole
    let is_wall = |p: V3, d: u8| cells.contains(&p) && (map.covered(p, d) || plugged.contains(&Hole { voxel: p, dir: d }));
    for &p in cells {
        for d in 0..6u8 {
            if !is_wall(p, d) {
                continue;
            }
            let door = map.is_door(p, d);
            let colour = if door { DOOR } else { WALL };
            let (u, v) = across(d);
            for (e, f) in [(u, v), (u ^ 1, v), (v, u), (v ^ 1, u)] {
                let n = add(p, step(e));
                // the outline of each flat wall, and of each door within it
                if is_wall(n, d) && map.is_door(n, d) == door {
                    continue;
                }
                // the edge on side `e` of the face, running along `f`
                let c = |s: f64| {
                    let base = at(p, d, 0.5, e, 0.5);
                    let fv = step(f);
                    body.to_world(std::array::from_fn(|i| base[i] + s * 0.5 * f64::from(fv[i])))
                };
                painter.line(c(-1.0), c(1.0), colour, 1.5);
            }
        }
    }
}

/// Marks a hole: the face outlined and crossed in red, with a dot in the middle.
fn hole(painter: &Painter, body: &BodySnap, h: Hole) {
    let (u, v) = across(h.dir);
    let corner = |a: f64, b: f64| {
        let base = at(h.voxel, h.dir, 0.5, u, a);
        let sv = step(v);
        body.to_world(std::array::from_fn(|i| base[i] + b * f64::from(sv[i])))
    };
    let (p00, p10, p11, p01) = (corner(-0.5, -0.5), corner(0.5, -0.5), corner(0.5, 0.5), corner(-0.5, 0.5));
    for (a, b) in [(p00, p10), (p10, p11), (p11, p01), (p01, p00), (p00, p11), (p10, p01)] {
        painter.line(a, b, RED, 3.0);
    }
    painter.dot(body.to_world(at(h.voxel, h.dir, 0.5, u, 0.0)), RED, 5.0, true);
}
