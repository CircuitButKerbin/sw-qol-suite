//! "Drag glitch": bodies whose outer skin the game only partly finds, and the faces it misses.
//!
//! The game finds a body's skin by crawling from one starting face over faces that share an
//! edge ([`skin_start`]), and the start comes from the first part's column. When that lands on a
//! part cut off from the hull (a stray block in front of it), everything the crawl doesn't reach
//! gets no drag or lift, displaces no water, and the compartments inside it are lost to every
//! part but the one that made them (a fluid spawner after a meter fills nothing, characters get
//! the outside air). This marks the faces the game misses (red), where its crawl starts and the
//! column it scanned to get there.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use hudhook::imgui::Ui;

use super::{Frame, Group, Layer, Opt};
use crate::i18n::{mark, tr};
use crate::internals::compartment::{FaceMap, SkinPiece};
use crate::internals::skin_start::{self, SkinCheck};
use crate::internals::vehicle::BodySnap;
use crate::overlay::{Painter, GREEN, MAGENTA, ORANGE, RED};
use crate::tweaks::Defaults;

static SHOW_DRAG_GLITCH: Opt = Opt::new(
    "show_drag_glitch",
    mark("Drag Glitch"),
    Defaults::new(false, false),
    mark(
        "Marks the outside faces the game won't find (red): it finds a body's skin by spreading from\n\
         one face, picked from the first part's column, over faces that share an edge. Faces it doesn't\n\
         reach get no drag, lift or buoyancy, and compartments inside them don't work for most parts\n\
         (a fluid spawner fills nothing). Usually a stray part, first in the vehicle, that doesn't touch\n\
         the hull: delete and re-place it, or connect it.",
    ),
);
static DG_REACHED: Opt = Opt::new(
    "drag_glitch_reached",
    mark("Show the found skin"),
    Defaults::new(false, false),
    mark("Also outlines the faces the game does find (green)."),
);
static DG_LABELS: Opt =
    Opt::sub("drag_glitch_labels", mark("Labels"), mark("Writes how many faces the game misses where its search starts."));

static GROUP: Group = Group { tab: mark("Drag Glitch"), show: &SHOW_DRAG_GLITCH, options: &[&DG_REACHED, &DG_LABELS] };

/// Most faces outlined per body; past that only their centres are dotted.
const MAX_OUTLINED: usize = 4000;

struct BodyCheck {
    /// what the check was worked out from (see [`signature`])
    signature: u64,
    /// index into the bodies of the last rebuild
    index: usize,
    /// `None`: its outside was too big to work out
    check: Option<SkinCheck>,
}

/// The "Drag Glitch" overlay.
#[derive(Default)]
pub(super) struct DragGlitchView {
    /// by body address. The editor rebuilds its layers about every second whether or not the
    /// vehicle changed, and a body's outside flood is far too slow for that: a body is only
    /// worked out again when its parts changed.
    checks: HashMap<usize, BodyCheck>,
}

/// A hash of what a body's check depends on: which parts it has, where, and turned how.
fn signature(body: &BodySnap) -> u64 {
    let mut h = DefaultHasher::new();
    body.comps.len().hash(&mut h);
    for c in &body.comps {
        (c.addr, c.pos, c.m, std::sync::Arc::as_ptr(&c.def) as usize).hash(&mut h);
    }
    h.finish()
}

impl Layer for DragGlitchView {
    fn group(&self) -> &'static Group {
        &GROUP
    }

    unsafe fn rebuild(&mut self, bodies: &[BodySnap]) {
        // the outside flood is the costly part: only while shown
        if !SHOW_DRAG_GLITCH.get() {
            self.checks.clear();
            return;
        }
        let mut old = std::mem::take(&mut self.checks);
        for (index, body) in bodies.iter().enumerate() {
            let signature = signature(body);
            let check = match old.remove(&body.addr) {
                Some(c) if c.signature == signature => c.check,
                _ => skin_start::check(body, &FaceMap::build(body)),
            };
            self.checks.insert(body.addr, BodyCheck { signature, index, check });
        }
    }

    unsafe fn draw(&mut self, frame: &mut Frame) {
        let p = frame.painter;
        for (&addr, c) in &self.checks {
            let Some(check) = &c.check else { continue };
            let Some(b) = frame.bodies.get(c.index).filter(|b| b.addr == addr) else { continue };
            draw_check(p, b, check);
        }
    }

    fn after_draw(&mut self, _ui: &Ui) {}
}

/// Outlines a skin face (a dot for a slope), pulled a little off the surface toward its normal.
fn outline(p: &Painter, b: &BodySnap, piece: &SkinPiece, col: [f32; 4], dot_only: bool) {
    let lift = |v: [f64; 3]| std::array::from_fn(|i| v[i] + piece.normal[i] * 0.04);
    let axes: Vec<usize> = (0..3).filter(|&k| piece.normal[k].abs() > 0.1).collect();
    let [a] = axes[..] else {
        p.dot(b.to_world(lift(piece.pos)), col, 3.0, true);
        return;
    };
    if dot_only {
        p.dot(b.to_world(lift(piece.pos)), col, 2.0, true);
        return;
    }
    let (u, v) = ((a + 1) % 3, (a + 2) % 3);
    let corner = |su: f64, sv: f64| {
        let mut q = lift(piece.pos);
        q[u] += su * 0.45;
        q[v] += sv * 0.45;
        b.to_world(q)
    };
    let c = [corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)];
    for k in 0..4 {
        p.line(c[k], c[(k + 1) % 4], col, 1.5);
    }
}

fn draw_check(p: &Painter, b: &BodySnap, c: &SkinCheck) {
    let dots = c.missed.len() > MAX_OUTLINED;
    for piece in &c.missed {
        outline(p, b, piece, RED, dots);
    }
    if DG_REACHED.get() {
        let dots = c.reached.len() > MAX_OUTLINED;
        for piece in &c.reached {
            outline(p, b, piece, [GREEN[0], GREEN[1], GREEN[2], 0.5], dots);
        }
    }
    let glitched = !c.missed.is_empty();
    if !glitched && !DG_REACHED.get() {
        return;
    }
    // the column the game scanned, from below the body up to where it started
    let [x, y, _] = c.latch.map(f64::from);
    let bottom = b.to_world([x, y, f64::from(c.scan_from) - 0.5]);
    if let Some(start) = c.start {
        let at = b.to_world(start.pos);
        p.line(bottom, at, MAGENTA, 1.5);
        p.dot(at, MAGENTA, 5.0, true);
        if DG_LABELS.get() && glitched {
            p.text(at, ORANGE, &format!("{} {}", c.missed.len(), tr("faces get no drag or buoyancy")));
        }
    } else {
        p.dot(bottom, MAGENTA, 5.0, false);
        if DG_LABELS.get() {
            p.text(bottom, ORANGE, tr("the game finds no outer skin here"));
        }
    }
}
