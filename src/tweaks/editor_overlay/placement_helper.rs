//! The placement ghost: its local axes (the rows of its rotation matrix), the voxels it will
//! occupy and where each of its ports and couplings reaches.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use hudhook::imgui::{Condition, Ui};

use super::coupling_network::{coupling_world, couplings_link};
use super::{voxel_arrow, Frame, Group, Layer, Opt};
use crate::i18n::{mark, tr};
use crate::internals::editor;
use crate::internals::vehicle::{add, dir, neg, xform, BodySnap, Comp, DefInfo, M3, V3};
use crate::mem::{ok, rd};
use crate::overlay::{AXIS, CYAN, GREEN, GREY, ORANGE};
use crate::tweaks::Defaults;

static SHOW_AXES: Opt = Opt::new(
    "show_placement_axes",
    mark("Placement Axes"),
    Defaults::new(true, false),
    mark("Displays the transform of the component you're about to place, at the cursor."),
);
static AX_PANEL: Opt = Opt::sub(
    "axes_panel",
    mark("Placement transform window"),
    mark("Window with the voxel, determinant, axis rows/lengths and connection count."),
);
static AX_X: Opt = Opt::sub("axes_x", mark("X axis"), mark("Arrow along the component's local X axis (row 0 of the matrix)."));
static AX_Y: Opt = Opt::sub("axes_y", mark("Y axis"), mark("Arrow along the component's local Y axis (row 1 of the matrix)."));
static AX_Z: Opt = Opt::sub("axes_z", mark("Z axis"), mark("Arrow along the component's local Z axis (row 2 of the matrix)."));
static AX_LABELS: Opt = Opt::sub("axes_labels", mark("Axis labels"), mark("Name and length at the tip of each shown axis."));
static AX_REFERENCE: Opt = Opt::sub(
    "axes_reference",
    mark("Unit reference axes"),
    mark("Faint unit-length world axes from the origin, to compare stretching against."),
);
static AX_VOXELS: Opt = Opt::sub(
    "axes_voxels",
    mark("Hitbox voxels"),
    mark("Cyan dots where the component's voxels will end up (gaps show when stretched)."),
);
static AX_PORTS: Opt = Opt::sub(
    "axes_ports",
    mark("Ports"),
    mark("Arrow from each port/coupling to where it reaches. Green: connects,\n\
     orange: blocked by a block, grey: empty."),
);

static GROUP: Group = Group {
    tab: mark("Axes"),
    show: &SHOW_AXES,
    options: &[&AX_PANEL, &AX_X, &AX_Y, &AX_Z, &AX_LABELS, &AX_REFERENCE, &AX_VOXELS, &AX_PORTS],
};

/// Whether the overlay hides itself while the editor is in paint mode. A setting of the
/// overlay tweak (built in `EditorOverlayTweak::new`), since it's shown with the edit tweaks.
pub(super) const HIDE_WHILE_PAINTING_DEFAULTS: Defaults<bool> = Defaults::new(true, false);
pub(super) static HIDE_WHILE_PAINTING: AtomicBool = AtomicBool::new(HIDE_WHILE_PAINTING_DEFAULTS.default);

/// The "Placement Axes" overlay.
#[derive(Default)]
pub(super) struct PlacementHelper {
    /// text for the transform window, as of the last [`Layer::draw`]
    info: Option<Vec<String>>,
}

impl Layer for PlacementHelper {
    fn group(&self) -> &'static Group {
        &GROUP
    }

    unsafe fn shown(&self, editor: usize) -> bool {
        SHOW_AXES.get() && !(HIDE_WHILE_PAINTING.load(Ordering::Acquire) && editor::mode(editor) == editor::MODE_PAINT)
    }

    unsafe fn draw(&mut self, frame: &mut Frame) {
        self.info = draw_ghost(frame);
    }

    fn after_draw(&mut self, ui: &Ui) {
        if let Some(lines) = self.info.as_ref().filter(|_| AX_PANEL.get()) {
            placement_panel(ui, lines);
        }
    }
}

/// Draws the ghost; returns the text for the transform window.
///
/// # Safety
/// `frame.editor` must be a live editor.
unsafe fn draw_ghost(frame: &mut Frame) -> Option<Vec<String>> {
    let (p, editor, bodies) = (frame.painter, frame.editor, frame.bodies);
    let def_addr: usize = rd(editor + editor::off::ED_PLACE_DEF);
    if !ok(def_addr) || bodies.is_empty() {
        return None;
    }
    let def = frame
        .defs
        .entry(def_addr)
        .or_insert_with(|| DefInfo::read(def_addr).map(Arc::new))
        .clone()?;
    let target: usize = rd(editor + editor::off::ED_PLACE_BODY);
    let bi = bodies.iter().position(|b| b.addr == target).unwrap_or(0);
    let body = &bodies[bi];
    let ghost = Comp {
        addr: 0,
        pos: rd(editor + editor::off::ED_PLACE_POS),
        m: rd(editor + editor::off::ED_PLACE_MAT),
        def,
        own_buoy: None,
    };

    // occupied voxels (gaps show up when stretched)
    for &v in ghost.def.voxels.iter().filter(|_| AX_VOXELS.get()) {
        p.dot(body.world_i(ghost.voxel(v)), CYAN, 2.5, true);
    }

    // axes: row i of M = local axis i, in voxels
    let origin = body.world_i(ghost.pos);
    let axis_shown = [AX_X.get(), AX_Y.get(), AX_Z.get()];
    for (axis, col) in AXIS.iter().enumerate() {
        let row = [ghost.m[axis * 3], ghost.m[axis * 3 + 1], ghost.m[axis * 3 + 2]];
        let len = vlen(row);
        let unit = [f64::from(axis == 0), f64::from(axis == 1), f64::from(axis == 2)];
        let g = [f64::from(ghost.pos[0]), f64::from(ghost.pos[1]), f64::from(ghost.pos[2])];
        if AX_REFERENCE.get() {
            p.line(
                origin,
                body.to_world([g[0] + unit[0], g[1] + unit[1], g[2] + unit[2]]),
                [col[0] * 0.5, col[1] * 0.5, col[2] * 0.5, 0.5],
                1.0,
            );
        }
        if !axis_shown[axis] {
            continue;
        }
        voxel_arrow(p, body, ghost.pos, row, 1.0, *col, 3.0);
        if AX_LABELS.get() {
            let tip = body.world_i(add(ghost.pos, row));
            p.text(tip, *col, &format!("{} ({len:.2})", ["X", "Y", "Z"][axis]));
        }
    }

    // where each port / coupling reaches (always counted for the window)
    let show_ports = AX_PORTS.get();
    let (mut connects, mut total) = (0, 0);
    for s in &ghost.def.surfs {
        let is_port = s.shape == 3 && (ghost.def.is_pipe() || s.trans == 1 || s.trans == 2);
        if !is_port {
            continue;
        }
        total += 1;
        let at = ghost.voxel(s.pos);
        let step = if ghost.def.is_pipe() {
            xform(&ghost.m, s.normal_basis)
        } else {
            xform(&ghost.m, dir(s.orient))
        };
        let status = port_status(body, add(at, step), step);
        if status == Status::Connects {
            connects += 1;
        }
        if !show_ports {
            continue;
        }
        voxel_arrow(p, body, at, step, 1.0, status.colour(), 2.0);
        if !is_unit(step) {
            p.text(body.world_i(add(at, step)), ORANGE, &format!("{step:?}"));
        }
    }
    for k in 0..ghost.def.couplings.len() {
        total += 1;
        let a = coupling_world(&ghost, k);
        let target = add(a.at, a.reach);
        let linked = body.vox.get(&target).is_some_and(|&oi| {
            let other = &body.comps[oi];
            (0..other.def.couplings.len())
                .any(|j| couplings_link(&ghost, &a, other, &coupling_world(other, j)))
        });
        let status = if linked {
            Status::Connects
        } else if body.vox.contains_key(&target) {
            Status::Blocked
        } else {
            Status::Empty
        };
        if linked {
            connects += 1;
        }
        if show_ports {
            voxel_arrow(p, body, a.at, a.reach, 1.0, status.colour(), 2.0);
        }
    }

    let m = ghost.m;
    let det = i64::from(m[0]) * (i64::from(m[4]) * i64::from(m[8]) - i64::from(m[7]) * i64::from(m[5]))
        - i64::from(m[1]) * (i64::from(m[3]) * i64::from(m[8]) - i64::from(m[5]) * i64::from(m[6]))
        + i64::from(m[2]) * (i64::from(m[3]) * i64::from(m[7]) - i64::from(m[4]) * i64::from(m[6]));
    let kind = if det == 0 {
        "singular"
    } else if is_rotation(&m) {
        "rotation"
    } else if det < 0 {
        "mirrored"
    } else {
        "stretched"
    };
    let mut lines = vec![
        format!("voxel {:?}  det {det}  {kind}", ghost.pos),
    ];
    for (axis, name) in ["X", "Y", "Z"].iter().enumerate() {
        let row = [m[axis * 3], m[axis * 3 + 1], m[axis * 3 + 2]];
        lines.push(format!("{name} -> {row:?}  len {:.2}", vlen(row)));
    }
    if total > 0 {
        lines.push(format!("connections: {connects}/{total}"));
    }
    Some(lines)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Connects,
    Blocked,
    Empty,
}

impl Status {
    fn colour(self) -> [f32; 4] {
        match self {
            Status::Connects => GREEN,
            Status::Blocked => ORANGE,
            Status::Empty => GREY,
        }
    }
}

/// Would a port at the voxel before `target`, stepping by `step`, join whatever is at
/// `target`? Same tests as the flood fill (pipe) / seed absorption (component port).
fn port_status(body: &BodySnap, target: V3, step: V3) -> Status {
    let Some(&oi) = body.vox.get(&target) else { return Status::Empty };
    let other = &body.comps[oi];
    let back = neg(step);
    let joins = if other.def.is_pipe() {
        other.pipe_surface_facing(back).is_some()
    } else {
        other.seeds(1).chain(other.seeds(2)).any(|(at, d)| at == target && d == back)
    };
    if joins {
        Status::Connects
    } else {
        Status::Blocked
    }
}

fn vlen(v: V3) -> f64 {
    let (x, y, z) = (f64::from(v[0]), f64::from(v[1]), f64::from(v[2]));
    (x * x + y * y + z * z).sqrt()
}

fn is_unit(v: V3) -> bool {
    v.iter().map(|c| c.unsigned_abs()).sum::<u32>() == 1
}

fn is_rotation(m: &M3) -> bool {
    let rows = [[m[0], m[1], m[2]], [m[3], m[4], m[5]], [m[6], m[7], m[8]]];
    let dot = |a: V3, b: V3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    rows.iter().all(|r| is_unit(*r))
        && dot(rows[0], rows[1]) == 0
        && dot(rows[0], rows[2]) == 0
        && dot(rows[1], rows[2]) == 0
}

fn placement_panel(ui: &Ui, lines: &[String]) {
    // let size: [f32; 2] = ui.io().display_size;
    ui.window("##swqols_placement_axes")
        .no_decoration()
        .no_inputs()
        .always_auto_resize(true)
        .bg_alpha(0.55)
        .save_settings(false)
        .focus_on_appearing(false)
        .position([12.0, 120.0], Condition::Always)
        .position_pivot([0.0, 1.0])
        .build(|| {
            ui.text_colored([0.9, 0.9, 0.9, 1.0], tr("Placement transform"));
            for (i, line) in lines.iter().enumerate() {
                let col = if (1..=3).contains(&i) { AXIS[i - 1] } else { [0.85, 0.85, 0.85, 1.0] };
                ui.text_colored(col, line);
            }
        });
}
