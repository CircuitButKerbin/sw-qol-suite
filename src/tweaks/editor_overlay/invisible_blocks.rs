//! "Invisible" blocks: components whose `r` matrix collapses them onto a line or a point
//! (rank <= 1, e.g. two of the axes set to 0), so the game draws nothing for them.

use hudhook::imgui::{ImColor32, Ui};

use super::{Frame, Group, Layer, Opt};
use crate::i18n::mark;
use crate::internals::editor::merge_colour;
use crate::internals::vehicle::{self, BodySnap, M3, V3};
use crate::overlay::{convex_hull, in_convex, Painter, Prim, ORANGE};
use crate::tweaks::Defaults;

static SHOW_INVISIBLE: Opt = Opt::new(
    "show_invisible",
    mark("Invisible Blocks"),
    Defaults::new(false, false),
    mark("Outlines the voxels of blocks with an singular/degenerate transform."),
);
static INV_FILL: Opt = Opt::sub("invisible_fill", mark("Fill"), mark("Fill the rendered outline."));
static INV_TOOLTIP: Opt = Opt::sub(
    "invisible_tooltip",
    mark("Hover tooltip"),
    mark("Hovering a marked block shows the block type and transform."),
);

static INV_BODY_COLOUR: Opt = Opt::sub(
    "invisible_body_colour",
    mark("Colour by body"),
    mark("Colours each block by the body (subgrid) it is on, as the Merge tool colours bodies."),
);

static GROUP: Group =
    Group { tab: mark("Invisible"), show: &SHOW_INVISIBLE, options: &[&INV_FILL, &INV_TOOLTIP, &INV_BODY_COLOUR] };

/// Longest `mm_string` (names, labels) we'll copy out of the game.
const MAX_STRING: u32 = 256;

/// A component the game draws nothing for (see [`collapses`]).
struct Invisible {
    body: usize,
    /// bounds of the voxels it occupies, in body voxel space
    lo: [f64; 3],
    hi: [f64; 3],
    label: String,
    pos: V3,
    m: M3,
}

/// Whether `m` maps everything onto a line or a point (rank <= 1: every pair of rows is
/// parallel or zero). That's the case when two of the axes are set to 0, and then the
/// component's mesh has no area, so it's invisible.
fn collapses(m: &M3) -> bool {
    let row = |i: usize| [i64::from(m[i * 3]), i64::from(m[i * 3 + 1]), i64::from(m[i * 3 + 2])];
    let parallel = |a: [i64; 3], b: [i64; 3]| {
        a[1] * b[2] == a[2] * b[1] && a[2] * b[0] == a[0] * b[2] && a[0] * b[1] == a[1] * b[0]
    };
    parallel(row(0), row(1)) && parallel(row(0), row(2)) && parallel(row(1), row(2))
}

/// # Safety
/// `bodies` must have just been read from a live editor: the components' names are read from
/// the game.
unsafe fn find_invisible(bodies: &[BodySnap]) -> Vec<Invisible> {
    let mut out = vec![];
    for (bi, body) in bodies.iter().enumerate() {
        for comp in body.comps.iter().filter(|c| collapses(&c.m)) {
            let mut lo = [f64::MAX; 3];
            let mut hi = [f64::MIN; 3];
            for &v in &comp.def.voxels {
                let w = comp.voxel(v);
                for k in 0..3 {
                    lo[k] = lo[k].min(f64::from(w[k]) - 0.5);
                    hi[k] = hi[k].max(f64::from(w[k]) + 0.5);
                }
            }
            let name = if comp.def.name.trim().is_empty() { "(unnamed block)" } else { comp.def.name.as_str() };
            let label = match vehicle::custom_name(comp.addr, MAX_STRING).filter(|n| !n.trim().is_empty()) {
                Some(custom) => format!("{name} \"{custom}\""),
                None => name.to_owned(),
            };
            out.push(Invisible { body: bi, lo, hi, label, pos: comp.pos, m: comp.m });
        }
    }
    out
}

/// The "Invisible Blocks" overlay.
#[derive(Default)]
pub(super) struct InvisibleBlocks {
    blocks: Vec<Invisible>,
    /// index of the block under the mouse, as of the last [`Layer::draw`]
    hovered: Option<usize>,
}

impl Layer for InvisibleBlocks {
    fn group(&self) -> &'static Group {
        &GROUP
    }

    unsafe fn rebuild(&mut self, bodies: &[BodySnap]) {
        self.hovered = None;
        self.blocks = find_invisible(bodies);
    }

    unsafe fn draw(&mut self, frame: &mut Frame) {
        let io = frame.ui.io();
        // hover only counts when the mouse isn't over one of our (or any ImGui) windows
        let mouse = (INV_TOOLTIP.get() && !io.want_capture_mouse).then_some(io.mouse_pos);
        self.hovered = self.outline(frame.painter, frame.bodies, mouse);
    }

    fn after_draw(&mut self, ui: &Ui) {
        if let Some(inv) = self.hovered.and_then(|i| self.blocks.get(i)) {
            ui.tooltip(|| {
                ui.text_colored(ORANGE, &inv.label);
                ui.text_disabled(format!("Voxel {:?}", inv.pos));
                let m = inv.m;
                ui.text_disabled(format!(
                    "r=[{} {} {} | {} {} {} | {} {} {}]",
                    m[0], m[1], m[2], m[3], m[4], m[5], m[6], m[7], m[8]
                ));
            });
        }
    }
}

impl InvisibleBlocks {
    /// Outlines every invisible block; returns the index of the one under `mouse` (the
    /// nearest if several overlap).
    fn outline(&self, p: &Painter, bodies: &[BodySnap], mouse: Option<[f32; 2]>) -> Option<usize> {
        const HOVER_RADIUS: f32 = 6.0;
        let mut shapes = Vec::with_capacity(self.blocks.len());
        let mut hovered: Option<(usize, f64)> = None;
        for (i, inv) in self.blocks.iter().enumerate() {
            let body = &bodies[inv.body];
            let corner = |k: usize| {
                let pick = |axis: usize| if k >> axis & 1 == 0 { inv.lo[axis] } else { inv.hi[axis] };
                body.to_world([pick(0), pick(1), pick(2)])
            };
            let corners: [[f64; 3]; 8] = std::array::from_fn(corner);
            let centre = body.to_world([
                f64::midpoint(inv.lo[0], inv.hi[0]),
                f64::midpoint(inv.lo[1], inv.hi[1]),
                f64::midpoint(inv.lo[2], inv.hi[2]),
            ]);
            // hull only when the whole box is in front of the camera
            let hull = corners.iter().map(|&c| p.cam.point(c)).collect::<Option<Vec<_>>>().map(convex_hull);
            if let (Some(m), Some(c)) = (mouse, p.cam.point(centre)) {
                let near_centre = (m[0] - c[0]).hypot(m[1] - c[1]) <= HOVER_RADIUS;
                if near_centre || hull.as_ref().is_some_and(|h| in_convex(h, m)) {
                    let depth = p.cam.view(centre)[2];
                    if hovered.is_none_or(|(_, d)| depth < d) {
                        hovered = Some((i, depth));
                    }
                }
            }
            shapes.push((corners, centre, hull));
        }

        let hovered = hovered.map(|(i, _)| i);
        let by_body = INV_BODY_COLOUR.get();
        for (i, (corners, centre, hull)) in shapes.into_iter().enumerate() {
            let hot = hovered == Some(i);
            let [r, g, b] = if by_body {
                merge_colour(bodies[self.blocks[i].body].index).map(|c| f32::from(c) / 255.0)
            } else {
                [ORANGE[0], ORANGE[1], ORANGE[2]]
            };
            if let Some(hull) = hull.filter(|_| INV_FILL.get()) {
                let alpha = if hot { 0.4 } else { 0.18 };
                p.push(Prim::Poly(hull, ImColor32::from([r, g, b, alpha]).to_bits()));
            }
            // hovered: lighter and thicker
            let lighter = |c: f32| c + (1.0 - c) * 0.5;
            let (col, thickness) =
                if hot { ([lighter(r), lighter(g), lighter(b), 1.0], 2.5) } else { ([r, g, b, ORANGE[3]], 1.5) };
            for a in 0..8usize {
                for axis in 0..3 {
                    let b = a | 1 << axis;
                    if b != a {
                        p.line(corners[a], corners[b], col, thickness);
                    }
                }
            }
            // keeps far-away (tiny) ones findable
            p.dot(centre, col, 2.5, true);
        }
        hovered
    }
}
