//! Copying paint between groups of paintable signs/indicators.
//!
//! In the vehicle editor's paint mode, Ctrl+Shift+Click on a Paintable Sign or Paintable
//! Indicator selects its *group*: every sign reachable through adjacent, coplanar signs whose
//! `+Y` (painted) face points the same way. The group's bounding rectangle is drawn on the
//! painted surface (cells in it that aren't a sign are tinted red) with an arrow showing which
//! way is "up", and a window shows its size and a preview of the paint. R turns the selection
//! (its "up") a quarter turn clockwise, Ctrl+C copies its paint and Ctrl+V pastes the copied
//! paint onto it. Those are the default keys: each is a `Keybind` the user can change.
//!
//! The selection has a *mask*: a rectangle of it (origin and size, in pixels; all of it to begin
//! with) that copy, paste and export work on. A paste puts the clipboard's top-left pixel on the
//! mask's. Whatever of the clipboard sticks out of the mask is dropped; where the clipboard is
//! smaller than the mask, the rest of the mask is either painted with the "fill excess" colour
//! or left as it is.
//!
//! The clipboard has a mask of its own: the part of it a paste uses. "Zoom to fit" makes its
//! preview show just that part.
//!
//! Export writes the masked paint to a PNG (and, if any sign has a lit layer, a second
//! `<name>_lit.png`); import reads one (and its `_lit` companion, if there) into the clipboard.
//! Pixels with no sign under them are exported fully transparent, and fully transparent pixels
//! of an imported image are not pasted (see [`to_png_pixel`]).
//!
//! Game side (1.15.27):
//! - Both signs are definition type 28 (`def+0x2ac`). The plain Paintable Sign (`sign_na`) has
//!   definition flag `0x400000` (`def+0x2b8`) and only a base layer; the indicator also has a
//!   lit layer.
//! - Pixels: `component+0x1b8` is the base layer (`gc`, legacy `cc0..80`), `+0x1c8` the lit
//!   layer (`gca`, legacy `ca0..80`); each `{ u32* data; u32 count }`, 81 RGBA `u32`s (`r | g<<8 |
//!   b<<16 | a<<24`, like the editor paint colour). See the serializer `FUN_140400b50`.
//! - Painting (`FUN_1407d6740`, the editor's per-frame update, `c_game_state_vehicle_editor`
//!   slot 6): the hit point is taken into the component's local space and pixel
//!   `px + pz * 9` is painted, `px`/`pz` = `floor((local + 0.125 m) * 4 * 9)` along local X/Z,
//!   clamped to 0..8. So the painted face is local `+Y` and the grid runs along local X and Z.
//! - The paint stroke runs while `editor+0x156a` is set; the editor's input handler
//!   (`FUN_1407f6c10`) sets it on mouse down in paint mode (`editor+0xe7c == 10`) and clears it
//!   on release. We clear it before the update while Ctrl+Shift are held, so the selection
//!   click doesn't also paint a pixel.
//! - After painting the game rebuilds the sign's geometry (`+0x1d8`) through two virtuals of
//!   `c_scene_vehicle_component_sign`: `+0x2d0` (`FUN_140400b30`, release) and `+0x2c8`
//!   (`FUN_1404009b0`, rebuild from the pixels), both given `editor+8`. A paste writes the
//!   pixels and does the same, from inside the editor update so it's on the game's thread.
//! - Undo: the game snapshots painted components into `editor+0x20f0`/`+0x2108` and turns them
//!   into an undo step on mouse release (`0x1407f7b1e`). Pastes don't go through that (yet), so
//!   we keep the overwritten pixels for our own "Undo Paste".
//!
//! - Mirroring: a block's flip (`t` in the XML) selects a mirrored variant of its definition;
//!   `def+0x40` holds the mirror bits (x=1, y=2, z=4, read by the definition loader
//!   `FUN_14031e330`, which mirrors the variant with `FUN_140326230`). Local points are mirrored
//!   before the `r` matrix, and painting un-mirrors the hit point first, so a sign's effective
//!   axes are its matrix rows times the mirror signs (this also flips which side is `+Y`).
//! - Only the lit layer has its own geometry; the base layer is part of the body mesh. Painting
//!   rebuilds that per changed chunk; for a paste we rebuild every body like the fill tool does
//!   (`FUN_1404bde40(vehicle, editor+8, *editor[0xe38])`).
//!
//! Orientation: "up" is local `-Z` and "right" is local `-X` (`normal × up`; checked in game, `+X`
//! came out mirrored), so a sign's image has row 0 at local `-Z` and column 0 at local `+X`. A group uses
//! the up/right of the sign that was clicked, and every member's pixels are mapped through its
//! own matrix, so signs rotated within the group still line up.

// vector/pixel maths reads better with short names
#![allow(clippy::many_single_char_names, clippy::similar_names)]
// pixel counts are small
#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_possible_wrap, clippy::cast_precision_loss)]

use crate::i18n::{mark, tr, tr1, trf};
use crate::keybinds::{self, Chord, Keybind};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use hudhook::imgui::{Condition, ImColor32, Key, MouseButton, Ui, WindowHoveredFlags};
use crate::internals::aob;

use super::editor_overlay::{current_editor, editor_camera};
use crate::overlay::{Camera, Painter, Prim};
use super::{file_dialog, EditorTool, Tweak, TweakConfig, MENU_SHOWN, SIGN_PAINT_WANTS_INPUT};
use crate::internals::vehicle::{
    self, component_count, live_components, mirror_signs, read_bodies, read_layer, write_layer, BodySnap, Comp, DefInfo,
    DEF_FLAG_NO_LIT, M3, SIGN_TYPE, V3,
};
use crate::internals::editor;
use crate::mem::{ok, rd, vfunc, wr, FnSlot};

/// Pixels per block edge.
const PX: i32 = 9;
/// Safety bound on a group (signs).
const MAX_GROUP: usize = 4096;
/// Voxel steps the selection ray walks before giving up.
const RAY_STEPS: usize = 4096;
/// Frames between re-reading the vehicle while a selection exists.
const REBUILD_FRAMES: u64 = 30;

const MAGENTA: [f32; 4] = [1.0, 0.0, 1.0, 1.0];
const OUTLINE: [f32; 4] = [0.3, 0.9, 1.0, 0.95];
const MISSING_FILL: [f32; 4] = [1.0, 0.1, 0.1, 0.35];
const MEMBER_EDGE: [f32; 4] = [0.3, 0.9, 1.0, 0.35];
const ARROW: [f32; 4] = [1.0, 0.85, 0.2, 1.0];
const MASK: [f32; 4] = [1.0, 0.9, 0.1, 1.0];
/// Largest image (pixels per side) import takes.
const MAX_IMPORT: u32 = 1024;

/// A rectangle of a group's image, in pixels: `[x, y, width, height]`.
type Rect = [i32; 4];

/// `r` moved and shrunk to lie inside a `w` x `h` image, at least one pixel big.
fn fit(r: Rect, w: i32, h: i32) -> Rect {
    let (w, h) = (w.max(1), h.max(1));
    let (x, y) = (r[0].clamp(0, w - 1), r[1].clamp(0, h - 1));
    [x, y, r[2].clamp(1, w - x), r[3].clamp(1, h - y)]
}

/// The part `r` of the `w` pixels wide image `img`.
fn crop(img: &[Option<u32>], w: i32, r: Rect) -> Vec<Option<u32>> {
    (r[1]..r[1] + r[3]).flat_map(|y| (r[0]..r[0] + r[2]).map(move |x| img[(y * w + x) as usize])).collect()
}

static ENABLED: AtomicBool = AtomicBool::new(false);

/// New contents for one sign, applied by the editor update hook.
#[derive(Clone)]
struct SignWrite {
    comp: usize,
    base: Vec<u32>,
    /// `None`: leave the lit layer alone
    lit: Option<Vec<u32>>,
}

/// Writes queued by the UI for the next editor update.
static PENDING: Mutex<Vec<SignWrite>> = Mutex::new(Vec::new());

// FUN_1404bde40(vehicle (ring of bodies), editor+8, flag): rebuild every body's mesh
type RebuildBodiesFn = extern "system" fn(usize, usize, u8);
static REBUILD_BODIES_FN: FnSlot<RebuildBodiesFn> = FnSlot::new();

type ReleaseGeometryFn = extern "system" fn(usize, usize);
type BuildGeometryFn = extern "system" fn(usize, usize, usize);

// c_game_state_vehicle_editor slot 6, per-frame update (editor, ...)
/// `(editor, _, application, &sub-state index, events to logic, events to game)`
type UpdateFn = extern "system" fn(usize, usize, usize, usize, usize, usize);
static UPDATE_FN: FnSlot<UpdateFn> = FnSlot::new();
/// [`update_hook`] is in place, so `workbench_thread` can rely on it.
static UPDATE_HOOKED: AtomicBool = AtomicBool::new(false);

/// Whether the editor's per-frame update is hooked (by this tweak, which lends the hook).
pub(crate) fn editor_update_hooked() -> bool {
    UPDATE_HOOKED.load(Ordering::Acquire)
}

const KEY_GROUP: &str = mark("Sign Paint");

/// Held while clicking a sign in paint mode to select its group. Also read from `update_hook`,
/// on the game's thread.
static SELECT: Keybind =
    Keybind::hold("sign_paint_select", KEY_GROUP, mark("Select Sign (hold and click)"), Chord::NONE.ctrl().shift());
static COPY: Keybind = Keybind::press("sign_paint_copy", KEY_GROUP, mark("Copy"), Chord::key(Key::C).ctrl());
static PASTE: Keybind = Keybind::press("sign_paint_paste", KEY_GROUP, mark("Paste"), Chord::key(Key::V).ctrl());
static ROTATE: Keybind = Keybind::press("sign_paint_rotate", KEY_GROUP, mark("Rotate"), Chord::key(Key::R));

extern "system" fn update_hook(editor: usize, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize) {
    // the client step called it on the world's update thread, which `workbench_thread` keeps
    // running in the workbench; the main thread calls it instead
    if super::workbench_thread::skip_editor_update() {
        return;
    }
    unsafe {
        if ENABLED.load(Ordering::Relaxed)
            && ok(editor)
            && rd::<i32>(editor + editor::off::ED_MODE) == editor::MODE_PAINT
            && SELECT.held()
        {
            // a click with the bind (Ctrl+Shift) held selects a group; don't let it paint too.
            wr::<u8>(editor + editor::off::ED_PAINT_STROKE, 0);
        }
        let writes = PENDING.lock().map_or_default(|mut p| std::mem::take(&mut *p));
        if !writes.is_empty() && ok(editor) {
            apply_writes(editor, &writes);
        }
        // the "Load File"/"Import File" tool raises its UI event from here (this is the only
        // hook on the editor's update, so it lends it)
        super::vehicle_file::on_editor_update(editor, a2, a3, a4, a5);
        UPDATE_FN.get()(editor, a2, a3, a4, a5, a6);
    }
}

/// Writes the pixels and has the game rebuild each sign's geometry, like a paint stroke does.
unsafe fn apply_writes(editor: usize, writes: &[SignWrite]) {
    let live = live_components(editor);
    let ctx: usize = rd(editor + editor::off::ED_CTX);
    for w in writes {
        let def: usize = if live.contains(&w.comp) { rd(w.comp + vehicle::off::COMP_DEF) } else { 0 };
        if !ok(def) || rd::<i32>(def + vehicle::off::DEF_TYPE) != SIGN_TYPE {
            continue;
        }
        write_layer(w.comp, vehicle::off::COMP_PIXELS, &w.base);
        if let Some(lit) = &w.lit {
            if rd::<u32>(def + vehicle::off::DEF_FLAGS) & DEF_FLAG_NO_LIT == 0 {
                write_layer(w.comp, vehicle::off::COMP_PIXELS_LIT, lit);
            }
        }
        // the lit layer's own geometry
        if ok(rd(w.comp)) {
            vfunc::<ReleaseGeometryFn>(w.comp, vehicle::off::COMP_VT_RELEASE_GEOMETRY)(w.comp, ctx);
            vfunc::<BuildGeometryFn>(w.comp, vehicle::off::COMP_VT_BUILD_GEOMETRY)(w.comp, ctx, 0);
        }
    }
    // the base layer is in the body meshes
    let vehicle: usize = rd(editor + editor::off::ED_VEHICLE);
    let flag: usize = rd(editor + editor::off::ED_REBUILD_FLAG);
    if let (Some(rebuild), true, true) = (REBUILD_BODIES_FN.try_get(), ok(vehicle), ok(flag)) {
        rebuild(vehicle, ctx, rd(flag));
    }
}

// ---------------------------------------------------------------------------------------
// matrix helpers

fn row(m: &M3, i: usize) -> V3 {
    [m[i * 3], m[i * 3 + 1], m[i * 3 + 2]]
}

/// The component's matrix with its definition's mirroring folded in: row `i` is where local
/// axis `i` of the (unmirrored) definition ends up.
fn effective(c: &Comp) -> M3 {
    let s = mirror_signs(c.def.mirror);
    let mut m = c.m;
    for (i, sign) in s.iter().enumerate() {
        for k in 0..3 {
            m[i * 3 + k] *= sign;
        }
    }
    m
}

fn has_lit_layer(def: &DefInfo) -> bool {
    def.flags & DEF_FLAG_NO_LIT == 0
}

// ---------------------------------------------------------------------------------------
// selection
//
// Every sign is a 9x9 tile, whatever its scale or skew. A group is unfolded from the clicked
// sign along shared edges, like flattening a paper model: two signs join when an edge of one
// is exactly an edge of the other (they don't have to be coplanar, so a group can wrap round a
// corner), and the shared edge decides where the neighbour's tile goes and how it's turned.
// The group image is the grid of tiles; pasting copies pixel for pixel.

type F3 = [f64; 3];

fn f3(v: V3) -> F3 {
    [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])]
}

fn fadd(a: F3, b: F3) -> F3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn fsub(a: F3, b: F3) -> F3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn fscale(a: F3, k: f64) -> F3 {
    [a[0] * k, a[1] * k, a[2] * k]
}

fn fdot(a: F3, b: F3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn fcross(a: F3, b: F3) -> F3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn flen(a: F3) -> f64 {
    fdot(a, a).sqrt()
}

/// A sign's painted face, in vehicle voxel space: local point (`x`, `z`) in -1/2..1/2 is at
/// `centre + a·x + c·z`; pixel (`px`, `pz`) has its centre at `x = (px-4)/9`, `z = (pz-4)/9`.
#[derive(Clone, Copy)]
struct Face {
    centre: F3,
    a: F3,
    c: F3,
    /// unit normal, pointing out of the painted side
    normal: F3,
    /// whether (a, c, normal) is right-handed
    right_handed: bool,
}

impl Face {
    /// `None` if the face has no area (collapsed sign) or `comp` isn't a sign.
    fn of(comp: &Comp) -> Option<Self> {
        if comp.def.ty != SIGN_TYPE {
            return None;
        }
        let m = effective(comp);
        let (a, n, c) = (f3(row(&m, 0)), f3(row(&m, 1)), f3(row(&m, 2)));
        let ac = fcross(a, c);
        let area = flen(ac);
        if area < 1e-9 {
            return None;
        }
        // for an unmirrored rotation a×c = -Y, so the painted (+Y) side is -(a×c); with a
        // skewed matrix pick whichever side local +Y ends up on
        let right_handed = fdot(ac, n) > 1e-9;
        let k = if right_handed { 1.0 } else { -1.0 } / area;
        Some(Self { centre: fadd(f3(comp.pos), fscale(n, 0.5)), a, c, normal: fscale(ac, k), right_handed })
    }

    fn point(&self, x: f64, z: f64, lift: f64) -> F3 {
        fadd(fadd(self.centre, fadd(fscale(self.a, x), fscale(self.c, z))), fscale(self.normal, lift))
    }

    /// This face moved `l` whole tiles along its own axes (to extrapolate empty grid cells).
    fn shifted(&self, l: [i32; 2]) -> Self {
        let off = fadd(fscale(self.a, f64::from(l[0])), fscale(self.c, f64::from(l[1])));
        Self { centre: fadd(self.centre, off), ..*self }
    }

    /// Ends of the edge on side `d` (outward, local), ordered along `rot(d)`.
    fn edge(&self, d: [i32; 2]) -> (F3, F3) {
        let t = rot(d);
        let (dx, dz) = (f64::from(d[0]) * 0.5, f64::from(d[1]) * 0.5);
        let (tx, tz) = (f64::from(t[0]) * 0.5, f64::from(t[1]) * 0.5);
        (self.point(dx - tx, dz - tz, 0.0), self.point(dx + tx, dz + tz, 0.0))
    }
}

/// The four tile sides, as outward directions in local (x, z).
const SIDES: [[i32; 2]; 4] = [[1, 0], [-1, 0], [0, 1], [0, -1]];

/// A quarter turn of a 2D direction.
fn rot(d: [i32; 2]) -> [i32; 2] {
    [-d[1], d[0]]
}

/// A 2x2 integer matrix `[m00, m01, m10, m11]` mapping local (x, z) to image (x, y).
type T2 = [i32; 4];

fn tmul(t: &T2, v: [i32; 2]) -> [i32; 2] {
    [t[0] * v[0] + t[1] * v[1], t[2] * v[0] + t[3] * v[1]]
}

/// Transpose (= inverse, the matrices are orthogonal).
fn tinv(t: &T2) -> T2 {
    [t[0], t[2], t[1], t[3]]
}

fn tdet(t: &T2) -> i32 {
    t[0] * t[3] - t[1] * t[2]
}

/// The orthogonal `T` with `T·d = img_d` and `T·rot(d) = img_t`.
fn tsolve(d: [i32; 2], img_d: [i32; 2], img_t: [i32; 2]) -> T2 {
    // T = [img_d img_t] · [d rot(d)]ᵀ
    let t = rot(d);
    let (a, b) = (img_d, img_t);
    [a[0] * d[0] + b[0] * t[0], a[0] * d[1] + b[0] * t[1], a[1] * d[0] + b[1] * t[0], a[1] * d[1] + b[1] * t[1]]
}

/// A quantised edge point.
type QPoint = [i64; 3];
/// An edge by its (sorted) ends.
type EdgeKey = (QPoint, QPoint);
/// A sign's side on an edge: (component, outward side, its "hi" end).
type EdgeEnd = (usize, [i32; 2], QPoint);

/// Edge endpoints rounded so equal edges hash equal.
fn quant(p: F3) -> QPoint {
    p.map(|v| (v * 1024.0).round() as i64)
}

/// A member sign's place in the group image.
struct Member {
    ci: usize,
    face: Face,
    /// tile column/row
    cell: [i32; 2],
    /// local pixel offsets from the tile centre -> image offsets
    t: T2,
}

impl Member {
    /// Image (x, y) of pixel (`px`, `pz`), relative to the group's first tile.
    fn pixel(&self, px: i32, pz: i32, origin: [i32; 2]) -> [i32; 2] {
        let o = tmul(&self.t, [px - PX / 2, pz - PX / 2]);
        [(self.cell[0] - origin[0]) * PX + PX / 2 + o[0], (self.cell[1] - origin[1]) * PX + PX / 2 + o[1]]
    }
}

/// A selected group.
struct Group {
    /// index into the snapshot's bodies
    body: usize,
    /// component that was clicked (the group is rebuilt from it)
    seed: usize,
    members: Vec<Member>,
    /// top-left tile and size in tiles
    origin: [i32; 2],
    cols: i32,
    rows: i32,
    /// any member has a lit layer
    any_lit: bool,
}

impl Group {
    /// Pixels.
    fn width(&self) -> i32 {
        self.cols * PX
    }

    fn height(&self) -> i32 {
        self.rows * PX
    }

    fn signs(&self) -> usize {
        self.members.len()
    }

    /// Unfolds from `seed` (index into `body.comps`), with "up" turned `turns` quarter turns
    /// clockwise from the seed's. `None` if it isn't a usable sign.
    fn build(body: &BodySnap, bi: usize, seed: usize, turns: u8) -> Option<Self> {
        let s = body.comps.get(seed)?;
        let seed_face = Face::of(s)?;

        // every sign's edges, keyed by their (unordered) ends
        let faces: HashMap<usize, Face> =
            body.comps.iter().enumerate().filter_map(|(ci, c)| Some((ci, Face::of(c)?))).collect();
        let mut edges: HashMap<EdgeKey, Vec<EdgeEnd>> = HashMap::new();
        for (&ci, f) in &faces {
            for d in SIDES {
                let (lo, hi) = f.edge(d);
                let (lo, hi) = (quant(lo), quant(hi));
                let key = if lo < hi { (lo, hi) } else { (hi, lo) };
                edges.entry(key).or_default().push((ci, d, hi));
            }
        }

        // seed: image right = local -X, down = local +Z (see the module docs)
        let mut members = vec![Member { ci: seed, face: seed_face, cell: [0, 0], t: [-1, 0, 0, 1] }];
        let mut placed: HashMap<usize, usize> = HashMap::from([(seed, 0)]);
        let mut taken: HashSet<[i32; 2]> = HashSet::from([[0, 0]]);
        let mut queue = VecDeque::from([0usize]);
        while let Some(k) = queue.pop_front() {
            if members.len() >= MAX_GROUP {
                break;
            }
            let (ci, face, cell, t) = (members[k].ci, members[k].face, members[k].cell, members[k].t);
            for d in SIDES {
                let img_d = tmul(&t, d);
                let target = [cell[0] + img_d[0], cell[1] + img_d[1]];
                if taken.contains(&target) {
                    continue;
                }
                let (lo, hi) = face.edge(d);
                let (lo, hi) = (quant(lo), quant(hi));
                let key = if lo < hi { (lo, hi) } else { (hi, lo) };
                let img_t = tmul(&t, rot(d));
                // the flattest neighbour across this edge whose painted side agrees
                let best = edges
                    .get(&key)
                    .into_iter()
                    .flatten()
                    .filter(|(nci, _, _)| *nci != ci && !placed.contains_key(nci))
                    .filter_map(|&(nci, nd, nhi)| {
                        let nf = faces[&nci];
                        // the neighbour's side faces back at us; its edge runs the same way as
                        // ours if their "hi" ends meet
                        let along = if nhi == hi { img_t } else { [-img_t[0], -img_t[1]] };
                        let nt = tsolve(nd, [-img_d[0], -img_d[1]], along);
                        let same_side = (tdet(&nt) == tdet(&t)) == (nf.right_handed == face.right_handed);
                        same_side.then_some((nci, nf, nt, fdot(nf.normal, face.normal)))
                    })
                    .max_by(|a, b| a.3.total_cmp(&b.3));
                if let Some((nci, nf, nt, _)) = best {
                    placed.insert(nci, members.len());
                    taken.insert(target);
                    queue.push_back(members.len());
                    members.push(Member { ci: nci, face: nf, cell: target, t: nt });
                }
            }
        }

        // quarter turns: image (x, y) -> (y, -x)
        for _ in 0..turns % 4 {
            for m in &mut members {
                m.cell = [m.cell[1], -m.cell[0]];
                m.t = [m.t[2], m.t[3], -m.t[0], -m.t[1]];
            }
        }
        let min = |f: fn(&Member) -> i32| members.iter().map(f).min().unwrap_or(0);
        let max = |f: fn(&Member) -> i32| members.iter().map(f).max().unwrap_or(0);
        let origin = [min(|m| m.cell[0]), min(|m| m.cell[1])];
        let (cols, rows) = (max(|m| m.cell[0]) - origin[0] + 1, max(|m| m.cell[1]) - origin[1] + 1);
        let any_lit = members.iter().any(|m| has_lit_layer(&body.comps[m.ci].def));
        Some(Self { body: bi, seed: s.addr, members, origin, cols, rows, any_lit })
    }

    fn pixel_size(&self) -> (i32, i32) {
        (self.width(), self.height())
    }

    fn index(&self, p: [i32; 2]) -> Option<usize> {
        let (w, h) = self.pixel_size();
        ((0..w).contains(&p[0]) && (0..h).contains(&p[1])).then_some((p[1] * w + p[0]) as usize)
    }

    /// Live members, skipping any whose address no longer holds a sign.
    unsafe fn live<'a>(&'a self, body: &'a BodySnap) -> impl Iterator<Item = (&'a Member, &'a Comp)> + 'a {
        self.members.iter().map(|m| (m, &body.comps[m.ci])).filter(|(_, comp)| {
            // re-check the definition so a recycled address is never read as a sign
            let def: usize = rd(comp.addr + vehicle::off::COMP_DEF);
            ok(def) && rd::<i32>(def + vehicle::off::DEF_TYPE) == SIGN_TYPE
        })
    }

    /// The group's image for `layer` (row-major `width` x `height`); `None` = no sign there.
    /// For the lit layer, signs without one show their base layer if `fallback`, else nothing.
    unsafe fn image(&self, body: &BodySnap, layer: usize, fallback: bool) -> Vec<Option<u32>> {
        let mut img = vec![None; (self.width() * self.height()) as usize];
        for (m, comp) in self.live(body) {
            let layer = if layer == vehicle::off::COMP_PIXELS_LIT && !has_lit_layer(&comp.def) {
                if !fallback {
                    continue;
                }
                vehicle::off::COMP_PIXELS
            } else {
                layer
            };
            let Some(pixels) = read_layer(comp.addr, layer) else { continue };
            for pz in 0..PX {
                for px in 0..PX {
                    if let Some(i) = self.index(m.pixel(px, pz, self.origin)) {
                        img[i] = Some(pixels[(px + pz * PX) as usize]);
                    }
                }
            }
        }
        img
    }

    /// Writes that put `clip` on the part `mask` of this group, and writes that undo them.
    /// `clip`'s top-left pixel goes on `mask`'s; what sticks out of `mask` is dropped. The part
    /// of `mask` that `clip` doesn't reach is painted `fill`, or left alone if that is `None`.
    unsafe fn paste(&self, body: &BodySnap, clip: &Clip, mask: Rect, fill: Option<u32>) -> (Vec<SignWrite>, Vec<SignWrite>) {
        let (mut redo, mut undo) = (vec![], vec![]);
        for (m, comp) in self.live(body) {
            let Some(old_base) = read_layer(comp.addr, vehicle::off::COMP_PIXELS) else { continue };
            let old_lit = if has_lit_layer(&comp.def) { read_layer(comp.addr, vehicle::off::COMP_PIXELS_LIT) } else { None };
            let (mut base, mut new_lit) = (old_base.clone(), old_lit.clone());
            let mut touched = false;
            for pz in 0..PX {
                for px in 0..PX {
                    let p = m.pixel(px, pz, self.origin);
                    if self.index(p).is_none() {
                        continue;
                    }
                    // position in the mask, which is also the position in the clipboard
                    let (cx, cy) = (p[0] - mask[0], p[1] - mask[1]);
                    if !(0..mask[2]).contains(&cx) || !(0..mask[3]).contains(&cy) {
                        continue;
                    }
                    let (b, l) = if cx < clip.width && cy < clip.height {
                        let i = (cy * clip.width + cx) as usize;
                        (clip.base[i], clip.lit[i])
                    } else {
                        (fill, fill)
                    };
                    let k = (px + pz * PX) as usize;
                    if let Some(c) = b {
                        base[k] = c;
                        touched = true;
                    }
                    if let (Some(lit), Some(c)) = (new_lit.as_mut(), l) {
                        lit[k] = c;
                        touched = true;
                    }
                }
            }
            if touched {
                redo.push(SignWrite { comp: comp.addr, base, lit: new_lit });
                undo.push(SignWrite { comp: comp.addr, base: old_base, lit: old_lit });
            }
        }
        (redo, undo)
    }

    /// The face to draw for every tile of the grid (row-major), and whether a sign is there.
    /// Empty tiles are extrapolated from the nearest member, along its own axes.
    fn tiles(&self) -> Vec<(Face, T2, bool)> {
        let (cols, rows) = (self.cols, self.rows);
        let mut out: Vec<Option<(Face, T2, bool)>> = vec![None; (cols * rows) as usize];
        let mut queue = VecDeque::new();
        for m in &self.members {
            let (x, y) = (m.cell[0] - self.origin[0], m.cell[1] - self.origin[1]);
            out[(y * cols + x) as usize] = Some((m.face, m.t, true));
            queue.push_back((x, y));
        }
        // breadth-first, so each empty tile copies its nearest neighbour shifted one tile
        while let Some((x, y)) = queue.pop_front() {
            let Some((face, t, _)) = out[(y * cols + x) as usize] else { continue };
            for d in SIDES {
                let (nx, ny) = (x + d[0], y + d[1]);
                if !(0..cols).contains(&nx) || !(0..rows).contains(&ny) || out[(ny * cols + nx) as usize].is_some() {
                    continue;
                }
                out[(ny * cols + nx) as usize] = Some((face.shifted(tmul(&tinv(&t), d)), t, false));
                queue.push_back((nx, ny));
            }
        }
        out.into_iter().map(|t| t.expect("every tile is reachable")).collect()
    }
}

/// Copied paint, in the copied group's frame.
struct Clip {
    /// pixels
    width: i32,
    height: i32,
    base: Vec<Option<u32>>,
    /// only pixels from indicators (signs have no lit layer)
    lit: Vec<Option<u32>>,
    /// What to show as the lit layer, if there is one: lit pixels where there are any, else the
    /// base layer. Kept so the window doesn't work it out every frame.
    lit_preview: Option<Vec<Option<u32>>>,
}

impl Clip {
    fn new(width: i32, height: i32, base: Vec<Option<u32>>, lit: Vec<Option<u32>>) -> Self {
        let lit_preview =
            lit.iter().any(Option::is_some).then(|| lit.iter().zip(&base).map(|(l, b)| l.or(*b)).collect());
        Self { width, height, base, lit, lit_preview }
    }

    fn any_lit(&self) -> bool {
        self.lit_preview.is_some()
    }
}

/// The sign whose painted face the world ray hits first, unless another block is in front of
/// it: `Ok((body, component))`, or `Err` with the name of what's in the way / `None`.
fn pick(bodies: &[BodySnap], origin: [f64; 3], dir: [f64; 3]) -> Result<(usize, usize), Option<String>> {
    let mut sign: Option<(f64, usize, usize)> = None;
    let mut block: Option<(f64, usize, usize)> = None;
    for (bi, body) in bodies.iter().enumerate() {
        let (Some(o), Some(d)) = (body.world_to_voxel(origin), body.world_dir_to_voxel(dir)) else { continue };
        for (ci, comp) in body.comps.iter().enumerate() {
            let Some(face) = Face::of(comp) else { continue };
            // o + t·d = centre + x·a + z·c, |x|, |z| <= 1/2
            let (a, c) = (face.a, face.c);
            let det = fdot(d, fcross(a, c));
            if det.abs() < 1e-12 {
                continue;
            }
            let r = fsub(face.centre, o);
            let t = fdot(r, fcross(a, c)) / det;
            let x = -fdot(d, fcross(r, c)) / det;
            let z = -fdot(d, fcross(a, r)) / det;
            if t > 0.0 && x.abs() <= 0.5 && z.abs() <= 0.5 && sign.is_none_or(|(bt, _, _)| t < bt) {
                sign = Some((t, bi, ci));
            }
        }
        if let Some((t, ci)) = march(body, o, d) {
            if block.is_none_or(|(bt, _, _)| t < bt) {
                block = Some((t, bi, ci));
            }
        }
    }
    let Some((ts, bi, ci)) = sign else {
        return Err(block.map(|(_, bi, ci)| bodies[bi].comps[ci].def.name.clone()));
    };
    // a block whose voxel the ray enters well before the face hides it
    if let Some((tb, bb, cb)) = block {
        let voxel = 1.0 / flen(bodies[bb].world_dir_to_voxel(dir).unwrap_or([1.0, 0.0, 0.0])).max(1e-12);
        if tb + voxel * 0.99 < ts {
            return Err(Some(bodies[bb].comps[cb].def.name.clone()));
        }
    }
    Ok((bi, ci))
}

/// Amanatides–Woo walk through the body's voxels (centred on integers). Returns the ray
/// parameter and component of the first voxel occupied by something other than a sign (signs
/// are picked by their faces instead).
fn march(body: &BodySnap, o: [f64; 3], d: [f64; 3]) -> Option<(f64, usize)> {
    let q = [o[0] + 0.5, o[1] + 0.5, o[2] + 0.5];
    let mut cell = [q[0].floor() as i32, q[1].floor() as i32, q[2].floor() as i32];
    let mut step = [0i32; 3];
    let mut t_max = [f64::INFINITY; 3];
    let mut t_delta = [f64::INFINITY; 3];
    for k in 0..3 {
        if d[k] > 1e-12 {
            step[k] = 1;
            t_max[k] = (f64::from(cell[k]) + 1.0 - q[k]) / d[k];
            t_delta[k] = 1.0 / d[k];
        } else if d[k] < -1e-12 {
            step[k] = -1;
            t_max[k] = (q[k] - f64::from(cell[k])) / -d[k];
            t_delta[k] = -1.0 / d[k];
        }
    }
    let mut t = 0.0;
    for _ in 0..RAY_STEPS {
        if let Some(&ci) = body.vox.get(&cell) {
            if body.comps[ci].def.ty != SIGN_TYPE {
                return Some((t, ci));
            }
        }
        let k = if t_max[0] < t_max[1] {
            if t_max[0] < t_max[2] { 0 } else { 2 }
        } else if t_max[1] < t_max[2] {
            1
        } else {
            2
        };
        if !t_max[k].is_finite() {
            return None;
        }
        t = t_max[k];
        cell[k] += step[k];
        t_max[k] += t_delta[k];
    }
    None
}

// ---------------------------------------------------------------------------------------
// drawing

/// Just above the face so the overlay isn't hidden in the sign's frame (voxels).
const LIFT: f64 = 0.02;

/// Fills a tile (or the part `x0..x1`, `z0..z1` of it, local units).
#[allow(clippy::too_many_arguments)]
fn fill_tile(p: &Painter, body: &BodySnap, f: &Face, x0: f64, z0: f64, x1: f64, z1: f64, col: [f32; 4]) {
    let corners = [(x0, z0), (x1, z0), (x1, z1), (x0, z1)].map(|(x, z)| body.to_world(f.point(x, z, LIFT)));
    if let Some(pts) = corners.iter().map(|&w| p.cam.point(w)).collect::<Option<Vec<_>>>() {
        p.push(Prim::Poly(pts, ImColor32::from(col).to_bits()));
    }
}

fn edge_line(p: &Painter, body: &BodySnap, f: &Face, d: [i32; 2], col: [f32; 4], thickness: f32) {
    let (a, b) = f.edge(d);
    let lift = fscale(f.normal, LIFT);
    p.line(body.to_world(fadd(a, lift)), body.to_world(fadd(b, lift)), col, thickness);
}

/// `covered[i]`: whether image pixel `i` has a sign pixel.
fn draw_group(p: &Painter, body: &BodySnap, g: &Group, covered: &[bool], mask: Rect) {
    let (w, cols, rows) = (g.width(), g.cols, g.rows);
    let tiles = g.tiles();
    let ninth = 1.0 / f64::from(PX);
    for (i, (face, t, member)) in tiles.iter().enumerate() {
        let (tx, ty) = (i as i32 % cols, i as i32 / cols);
        if *member {
            // member outline, faintly, so folds and skew read clearly
            for d in SIDES {
                edge_line(p, body, face, d, MEMBER_EDGE, 1.0);
            }
            // any pixels the image doesn't get from it (shouldn't happen) stay untinted
        } else {
            fill_tile(p, body, face, -0.5, -0.5, 0.5, 0.5, MISSING_FILL);
        }
        // outer border of the whole grid
        for (side, on_border) in [([-1, 0], tx == 0), ([1, 0], tx == cols - 1), ([0, -1], ty == 0), ([0, 1], ty == rows - 1)] {
            if on_border {
                edge_line(p, body, face, tmul(&tinv(t), side), OUTLINE, 2.5);
            }
        }
        // a member tile can still have uncovered pixels if a later member overwrote it
        if *member {
            let inv = tinv(t);
            for y in 0..PX {
                for x in 0..PX {
                    let (ix, iy) = (tx * PX + x, ty * PX + y);
                    if covered[(iy * w + ix) as usize] {
                        continue;
                    }
                    let l = tmul(&inv, [x - PX / 2, y - PX / 2]);
                    let (lx, lz) = (f64::from(l[0]) * ninth, f64::from(l[1]) * ninth);
                    let h = ninth * 0.5;
                    fill_tile(p, body, face, lx - h, lz - h, lx + h, lz + h, MISSING_FILL);
                }
            }
        }
    }

    // the mask, if it isn't the whole group: its border, pixel edge by pixel edge so it follows
    // the tiles round folds
    if mask != [0, 0, g.width(), g.height()] {
        // the image point (`x`, `y`, in pixels), on the tile that pixel (`px`, `py`) is in
        let at = |x: i32, y: i32, px: i32, py: i32| {
            let (tx, ty) = ((px / PX).clamp(0, cols - 1), (py / PX).clamp(0, rows - 1));
            let (face, t, _) = &tiles[(ty * cols + tx) as usize];
            let inv = tinv(t);
            // from the tile's centre, in pixels
            let (ox, oy) = (f64::from(x - tx * PX) - 4.5, f64::from(y - ty * PX) - 4.5);
            let lx = (f64::from(inv[0]) * ox + f64::from(inv[1]) * oy) * ninth;
            let lz = (f64::from(inv[2]) * ox + f64::from(inv[3]) * oy) * ninth;
            body.to_world(face.point(lx, lz, LIFT * 1.5))
        };
        let (x0, y0, x1, y1) = (mask[0], mask[1], mask[0] + mask[2], mask[1] + mask[3]);
        for x in x0..x1 {
            p.line(at(x, y0, x, y0), at(x + 1, y0, x, y0), MASK, 2.0);
            p.line(at(x, y1, x, y1 - 1), at(x + 1, y1, x, y1 - 1), MASK, 2.0);
        }
        for y in y0..y1 {
            p.line(at(x0, y, x0, y), at(x0, y + 1, x0, y), MASK, 2.0);
            p.line(at(x1, y, x1 - 1, y), at(x1, y + 1, x1 - 1, y), MASK, 2.0);
        }
    }

    // "up" arrow from the middle tile
    let (cx, cy) = (cols / 2, rows / 2);
    let (face, t, _) = &tiles[(cy * cols + cx) as usize];
    let up = tmul(&tinv(t), [0, -1]);
    // offset to the middle of the grid when there's an even number of tiles
    let mid = tmul(&tinv(t), [if cols % 2 == 0 { -1 } else { 0 }, if rows % 2 == 0 { -1 } else { 0 }]);
    let (mx, mz) = (f64::from(mid[0]) * 0.5, f64::from(mid[1]) * 0.5);
    let a = body.to_world(face.point(mx, mz, LIFT));
    let b = body.to_world(face.point(mx + f64::from(up[0]) * 0.45, mz + f64::from(up[1]) * 0.45, LIFT));
    p.arrow(a, b, ARROW, 3.0);
    p.dot(a, ARROW, 3.5, true);
}

fn to_float(rgba: u32) -> [f32; 4] {
    let [r, g, b, _] = rgba.to_le_bytes();
    [f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, 1.0]
}

/// Most rectangles one preview is drawn with. The window can show four previews (selection and
/// clipboard, unlit and lit) in one `ImGui` draw list, which holds 65 535 vertices and no more
/// (see `overlay::VTX_BUDGET`): going over crashes the game. Four vertices a rectangle, so this
/// keeps the four of them under half of that.
const PREVIEW_RECTS: usize = 2000;

/// A run of one colour in a preview: `(x0, x1, y, pixel)`.
type Run = (i32, i32, i32, Option<u32>);

/// `img` (`w` x `h` pixels) as rectangles to fill: `(x0, x1, y, pixel)` covers pixels `x0..x1`
/// of the rows `y..y + step`. Only every `step`th pixel is looked at, and neighbours of one
/// colour in a row are one rectangle. `None` if that takes more than [`PREVIEW_RECTS`].
fn runs(img: &[Option<u32>], w: i32, h: i32, step: i32) -> Option<Vec<Run>> {
    let mut out: Vec<Run> = Vec::new();
    for y in (0..h).step_by(step as usize) {
        let mut run: Option<(i32, Option<u32>)> = None;
        for x in (0..w).step_by(step as usize) {
            let pixel = img[(y * w + x) as usize];
            match run {
                Some((_, p)) if p == pixel => {},
                _ => {
                    if let Some((x0, p)) = run {
                        out.push((x0, x, y, p));
                    }
                    run = Some((x, pixel));
                },
            }
        }
        if let Some((x0, p)) = run {
            out.push((x0, w, y, p));
        }
        if out.len() > PREVIEW_RECTS {
            return None;
        }
    }
    Some(out)
}

/// Draws `img` (`w` x `h` pixels) as a block of `scale`-sized squares at the cursor, with
/// `mask` (if any) outlined. With a mask, dragging over the image draws a new one: that
/// rectangle is returned while the drag lasts. Also returns whether the mouse is over the image.
fn preview(
    ui: &Ui,
    id: &str,
    img: &[Option<u32>],
    w: i32,
    h: i32,
    scale: f32,
    mask: Option<Rect>,
) -> (Option<Rect>, bool) {
    let origin = ui.cursor_screen_pos();
    let size = [w as f32 * scale, h as f32 * scale];
    let dl = ui.get_window_draw_list();
    // As few rectangles as it takes: runs of one colour are one rectangle, and a busy image is
    // drawn coarser (every `step`th pixel) until it fits the budget. See `PREVIEW_RECTS`.
    let mut step = 1;
    let rects = loop {
        if let Some(rects) = runs(img, w, h, step) {
            break rects;
        }
        step += 1 + step / 2;
    };
    for (x0, x1, y, pixel) in rects {
        let a = [origin[0] + x0 as f32 * scale, origin[1] + y as f32 * scale];
        let b = [origin[0] + x1 as f32 * scale, origin[1] + (y + step).min(h) as f32 * scale];
        dl.add_rect(a, b, pixel.map_or(MAGENTA, to_float)).filled(true).build();
    }
    // block boundaries, unless they'd be closer together than a few screen pixels
    if PX as f32 * scale >= 4.0 {
        let grid = [0.0, 0.0, 0.0, 0.35];
        for bx in 0..=w / PX {
            let x = origin[0] + (bx * PX) as f32 * scale;
            dl.add_line([x, origin[1]], [x, origin[1] + size[1]], grid).build();
        }
        for by in 0..=h / PX {
            let y = origin[1] + (by * PX) as f32 * scale;
            dl.add_line([origin[0], y], [origin[0] + size[0], y], grid).build();
        }
    }
    if let Some(m) = mask.filter(|m| *m != [0, 0, w, h]) {
        let a = [origin[0] + m[0] as f32 * scale, origin[1] + m[1] as f32 * scale];
        let b = [a[0] + m[2] as f32 * scale, a[1] + m[3] as f32 * scale];
        dl.add_rect([a[0] - 1.0, a[1] - 1.0], [b[0] + 1.0, b[1] + 1.0], [0.0, 0.0, 0.0, 1.0]).thickness(3.0).build();
        dl.add_rect([a[0] - 1.0, a[1] - 1.0], [b[0] + 1.0, b[1] + 1.0], MASK).thickness(1.0).build();
    }
    ui.invisible_button(id, size);
    // from the pixel the button went down on to the one the mouse is over now, both included
    let dragged = (mask.is_some() && ui.is_item_active() && ui.is_mouse_dragging(MouseButton::Left)).then(|| {
        let pixel = |m: [f32; 2]| {
            [(((m[0] - origin[0]) / scale).floor() as i32).clamp(0, w - 1), (((m[1] - origin[1]) / scale).floor() as i32).clamp(0, h - 1)]
        };
        let (now, moved) = (ui.io().mouse_pos, ui.mouse_drag_delta_with_button(MouseButton::Left));
        let (a, b) = (pixel([now[0] - moved[0], now[1] - moved[1]]), pixel(now));
        let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
        [x, y, (a[0] - b[0]).abs() + 1, (a[1] - b[1]).abs() + 1]
    });
    let hovered = ui.is_item_hovered();
    if let Some(r) = dragged {
        ui.tooltip_text(trf("mask: origin ({}, {}), {} x {} px", &[&r[0], &r[1], &r[2], &r[3]]));
    } else if hovered {
        let m = ui.io().mouse_pos;
        let (x, y) = (((m[0] - origin[0]) / scale) as i32, ((m[1] - origin[1]) / scale) as i32);
        if (0..w).contains(&x) && (0..h).contains(&y) {
            let text = match img[(y * w + x) as usize] {
                Some(c) => {
                    let [r, g, b, a] = c.to_le_bytes();
                    trf(
                        "block ({}, {}) pixel ({}, {})\n{} alpha {}",
                        &[&(x / PX), &(y / PX), &(x % PX), &(y % PX), &format!("#{r:02X}{g:02X}{b:02X}"), &a],
                    )
                },
                None => trf("block ({}, {}): not a paintable sign", &[&(x / PX), &(y / PX)]),
            };
            ui.tooltip_text(text);
        }
    }
    (dragged, hovered)
}

// ---------------------------------------------------------------------------------------
// import / export

/// What an import or export ended with, for the tweak to pick up on the render thread.
enum FileResult {
    Imported(Clip),
    Status(String),
}

static FILE_RESULT: Mutex<Option<FileResult>> = Mutex::new(None);
/// An import or export is under way (its file picker may be open).
static FILE_BUSY: AtomicBool = AtomicBool::new(false);

/// Runs `job` (a file picker and the reading or writing after it) on a thread of its own, and
/// leaves its result for the tweak. One at a time.
fn run_file_job(job: impl FnOnce() -> Option<FileResult> + Send + 'static) {
    if FILE_BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = crate::unload::spawn("swqols sign paint file", move || {
        if let Some(result) = job() {
            *FILE_RESULT.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        }
        FILE_BUSY.store(false, Ordering::Release);
    });
    if spawned.is_err() {
        FILE_BUSY.store(false, Ordering::Release);
    }
}

/// A sign pixel (or the lack of one) as PNG RGBA.
///
/// PNG alpha 0 means "no pixel here": that is what a place without a sign is exported as, and
/// what import skips, so a transparent part of an image leaves the paint under it alone. A real
/// pixel whose own alpha is 0 is written with alpha 1 to tell it apart ([`from_png_pixel`]
/// turns that back), so exporting and importing gives back what was there. (The one loss: a
/// real pixel with alpha exactly 1 comes back with alpha 0.)
fn to_png_pixel(pixel: Option<u32>) -> [u8; 4] {
    match pixel {
        None => [0; 4],
        Some(p) => {
            let [r, g, b, a] = p.to_le_bytes();
            [r, g, b, a.max(1)]
        },
    }
}

/// The inverse of [`to_png_pixel`].
fn from_png_pixel([r, g, b, a]: [u8; 4]) -> Option<u32> {
    match a {
        0 => None,
        1 => Some(u32::from_le_bytes([r, g, b, 0])),
        a => Some(u32::from_le_bytes([r, g, b, a])),
    }
}

fn write_png(path: &Path, w: i32, h: i32, img: &[Option<u32>]) -> anyhow::Result<()> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = png::Encoder::new(file, u32::try_from(w)?, u32::try_from(h)?);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let bytes: Vec<u8> = img.iter().flat_map(|p| to_png_pixel(*p)).collect();
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&bytes)?;
    writer.finish()?;
    Ok(())
}

fn read_png(path: &Path) -> anyhow::Result<(i32, i32, Vec<Option<u32>>)> {
    let mut decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path)?));
    // palettes and 1/2/4/16 bit samples become 8 bit grey or RGB, with alpha if there is any
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let (w, h) = (reader.info().width, reader.info().height);
    anyhow::ensure!(w <= MAX_IMPORT && h <= MAX_IMPORT, "the image is {w} x {h} px, {MAX_IMPORT} is the most per side");
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut buf)?;
    let buf = &buf[..frame.buffer_size()];
    let pixels: Vec<Option<u32>> = match frame.color_type {
        png::ColorType::Rgba => buf.as_chunks::<4>().0.iter().map(|p| from_png_pixel(*p)).collect(),
        png::ColorType::Rgb => buf.as_chunks::<3>().0.iter().map(|p| from_png_pixel([p[0], p[1], p[2], 0xff])).collect(),
        png::ColorType::GrayscaleAlpha => buf.as_chunks::<2>().0.iter().map(|p| from_png_pixel([p[0], p[0], p[0], p[1]])).collect(),
        png::ColorType::Grayscale => buf.iter().map(|&v| from_png_pixel([v, v, v, 0xff])).collect(),
        png::ColorType::Indexed => anyhow::bail!("the image's palette wasn't expanded"),
    };
    anyhow::ensure!(pixels.len() == (w * h) as usize, "the image's data doesn't match its size");
    Ok((w as i32, h as i32, pixels))
}

/// Where the lit layer of the image at `path` goes: `<name>_lit.<extension>` next to it.
fn lit_path(path: &Path) -> PathBuf {
    let stem = path.file_stem().map_or_default(|s| s.to_string_lossy().into_owned());
    let extension = path.extension().map_or_else(|| "png".to_owned(), |e| e.to_string_lossy().into_owned());
    path.with_file_name(format!("{stem}_lit.{extension}"))
}

fn export_clip(path: &Path, clip: &Clip) -> anyhow::Result<()> {
    write_png(path, clip.width, clip.height, &clip.base)?;
    if clip.any_lit() {
        write_png(&lit_path(path), clip.width, clip.height, &clip.lit)?;
    }
    Ok(())
}

fn import_clip(path: &Path) -> anyhow::Result<Clip> {
    let (width, height, base) = read_png(path)?;
    // the lit layer, if there is one of the same size next to it
    let lit = read_png(&lit_path(path)).ok().filter(|(w, h, _)| (*w, *h) == (width, height)).map(|(_, _, lit)| lit);
    Ok(Clip::new(width, height, base, lit.unwrap_or_else(|| vec![None; (width * height) as usize])))
}

// ---------------------------------------------------------------------------------------

#[allow(clippy::struct_excessive_bools)]
pub struct PaintCopyTweak {
    update_detour: crate::mem::Hook<UpdateFn>,
    editor: usize,
    defs: HashMap<usize, Option<Arc<DefInfo>>>,
    bodies: Vec<BodySnap>,
    count: usize,
    frame: u64,
    last_rebuild: u64,
    group: Option<Group>,
    /// quarter turns applied to the selection's "up" (R)
    turns: u8,
    /// shared, so showing it in the window doesn't copy it every frame
    clip: Option<Arc<Clip>>,
    /// writes that restore what the last paste overwrote
    undo: Option<Vec<SignWrite>>,
    /// last action's problem / result, shown in the window
    status: Option<String>,
    /// the window is open: with the menu hidden, it still only shows in paint mode
    open: bool,
    /// selecting a sign opens the window
    open_on_select: bool,
    /// the part of the selection that copy, paste and export work on (kept inside it by `fit`)
    mask: Rect,
    /// size of the group `mask` was set for; a group of another size starts with a full mask
    mask_for: (i32, i32),
    /// paint the part of the mask a smaller clipboard doesn't reach
    fill_excess: bool,
    fill_color: [f32; 3],
    /// the part of the clipboard that a paste uses (kept inside it by `fit`)
    clip_mask: Rect,
    /// size of the clipboard `clip_mask` was set for; another clipboard starts with a full mask
    clip_mask_for: (i32, i32),
    /// show only the clipboard's masked part in its preview, as large as fits
    zoom_to_fit: bool,
}

impl TweakConfig for PaintCopyTweak {
    const CONFIG_ID: &'static str = "paint_copy";
}

impl Tweak for PaintCopyTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        builder.set_category(Some("Editor"));

        // c_game_state_vehicle_editor slot 6 (FUN_1407d6740), the per-frame update
        let addr = aob::EDITOR_UPDATE.find(builder.region)?;
        // SAFETY: the pattern matches the entry of the editor's per-frame update.
        let update_detour = unsafe { UPDATE_FN.hook(addr, update_hook)? };
        UPDATE_HOOKED.store(true, Ordering::Release);

        // FUN_1404bde40: rebuild the mesh of every body in the vehicle
        let rebuild = aob::REBUILD_BODY_MESHES.find(builder.region)?;
        // SAFETY: the pattern matches the entry of the body mesh rebuild.
        unsafe { REBUILD_BODIES_FN.set(rebuild) };

        keybinds::register(&[&SELECT, &COPY, &PASTE, &ROTATE]);

        Ok(Self {
            update_detour,
            editor: 0,
            defs: HashMap::new(),
            bodies: vec![],
            count: 0,
            frame: 0,
            last_rebuild: 0,
            group: None,
            turns: 0,
            clip: None,
            undo: None,
            status: None,
            open: false,
            open_on_select: true,
            mask: [0; 4],
            mask_for: (0, 0),
            fill_excess: false,
            fill_color: [0.0, 0.0, 0.0],
            clip_mask: [0; 4],
            clip_mask_for: (0, 0),
            zoom_to_fit: false,
        })
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        ENABLED.store(false, Ordering::Relaxed);
        SIGN_PAINT_WANTS_INPUT.store(false, Ordering::Release);
        // `workbench_thread` relies on this hook while it keeps the world's thread running
        UPDATE_HOOKED.store(false, Ordering::Release);
        super::workbench_thread::end_kept()?;
        unsafe { self.update_detour.disable()? };
        Ok(())
    }

    fn render_tool(&mut self, ui: &Ui, tool: EditorTool) -> anyhow::Result<()> {
        if tool != EditorTool::PaintCopy {
            return Ok(());
        }
        if ui.button(tr("Sign Paint")) {
            self.open = !self.open;
        }
        if ui.is_item_hovered() {
            ui.tooltip_text(tr("Select, copy and paste the paint of signs and indicators."));
        }
        Ok(())
    }

    fn constant_render(&mut self, ui: &Ui) -> anyhow::Result<()> {
        self.frame += 1;
        // the window sets it again if it is shown and wants input
        SIGN_PAINT_WANTS_INPUT.store(false, Ordering::Release);
        let editor = current_editor().unwrap_or(0);
        if editor == 0 || editor != self.editor {
            self.reset(editor);
        }
        let painting = editor != 0
            && ENABLED.load(Ordering::Relaxed)
            && unsafe { rd::<i32>(editor + editor::off::ED_MODE) } == editor::MODE_PAINT;
        let menu = MENU_SHOWN.load(Ordering::Relaxed);
        let window_shown = self.open && menu;
        if !painting && !window_shown {
            return Ok(());
        }

        // the window can show outside paint mode too, so the selection is kept up to date there
        unsafe {
            let io = ui.io();
            let clicked = painting && ui.is_mouse_clicked(MouseButton::Left) && SELECT.held() && !io.want_capture_mouse;
            if clicked {
                self.refresh(editor);
                self.select(&editor_camera(editor, io.display_size), io.mouse_pos);
                if self.open_on_select && self.group.is_some() {
                    self.open = true;
                }
            } else if self.group.is_some() {
                let count = component_count(editor);
                let stale = count != self.count
                    || self.frame - self.last_rebuild > REBUILD_FRAMES
                    || !self.members_alive(editor);
                if stale {
                    self.refresh(editor);
                    self.regroup();
                }
            }

            self.update_masks();

            if painting && !io.want_capture_keyboard {
                if COPY.pressed(ui) {
                    self.copy();
                } else if PASTE.pressed(ui) {
                    self.paste();
                } else if ROTATE.pressed(ui) {
                    self.rotate();
                }
            }

            if let Some(group) = self.group.as_ref().filter(|_| painting) {
                if let Some(body) = self.bodies.get(group.body) {
                    let painter = Painter::new(editor_camera(editor, io.display_size));
                    let covered: Vec<bool> = group.image(body, vehicle::off::COMP_PIXELS, false).iter().map(Option::is_some).collect();
                    draw_group(&painter, body, group, &covered, fit(self.mask, group.width(), group.height()));
                    painter.flush(ui);
                }
            }

            if self.open && (menu || self.group.is_some() || self.clip.is_some()) {
                self.window(ui);
            }
        }
        Ok(())
    }

    fn reset_to_default(&mut self) {
        ENABLED.store(false, Ordering::Relaxed);
    }

    fn reset_to_vanilla(&mut self) {
        ENABLED.store(false, Ordering::Relaxed);
    }

    fn load_config(&mut self, value: &toml::value::Table) -> anyhow::Result<()> {
        if let Some(v) = value.get("enabled").and_then(toml::Value::as_bool) {
            ENABLED.store(v, Ordering::Relaxed);
        }
        if let Some(v) = value.get("preview_window").and_then(toml::Value::as_bool) {
            self.open_on_select = v;
        }
        if let Some(v) = value.get("zoom_to_fit").and_then(toml::Value::as_bool) {
            self.zoom_to_fit = v;
        }
        if let Some(v) = value.get("fill_excess").and_then(toml::Value::as_bool) {
            self.fill_excess = v;
        }
        if let Some(v) = value.get("fill_color").and_then(toml::Value::as_integer) {
            self.fill_color = to_float(u32::try_from(v).unwrap_or(0))[..3].try_into().unwrap_or([0.0; 3]);
        }
        Ok(())
    }

    fn save_config(&mut self) -> anyhow::Result<toml::value::Table> {
        let mut map = toml::value::Table::new();
        map.insert("enabled".to_owned(), toml::Value::Boolean(ENABLED.load(Ordering::Relaxed)));
        map.insert("preview_window".to_owned(), toml::Value::Boolean(self.open_on_select));
        map.insert("fill_excess".to_owned(), toml::Value::Boolean(self.fill_excess));
        map.insert("zoom_to_fit".to_owned(), toml::Value::Boolean(self.zoom_to_fit));
        map.insert("fill_color".to_owned(), toml::Value::Integer(i64::from(self.fill_rgba())));
        Ok(map)
    }
}

impl PaintCopyTweak {
    fn reset(&mut self, editor: usize) {
        self.editor = editor;
        self.defs.clear();
        self.bodies.clear();
        self.group = None;
        self.undo = None;
        self.status = None;
        self.count = 0;
    }

    /// Takes a finished import's clipboard, and keeps the masks inside what they are masks of.
    fn update_masks(&mut self) {
        // a new (or differently sized) selection starts with all of it masked in
        if let Some(size) = self.group.as_ref().map(Group::pixel_size) {
            if size != self.mask_for {
                self.mask = [0, 0, size.0, size.1];
                self.mask_for = size;
            }
            self.mask = fit(self.mask, size.0, size.1);
        }
        self.take_file_result();
        // and so does a new clipboard
        if let Some(size) = self.clip.as_ref().map(|c| (c.width, c.height)) {
            if size != self.clip_mask_for {
                self.clip_mask = [0, 0, size.0, size.1];
                self.clip_mask_for = size;
            }
            self.clip_mask = fit(self.clip_mask, size.0, size.1);
        }
    }

    unsafe fn refresh(&mut self, editor: usize) {
        self.bodies = read_bodies(editor, &mut self.defs);
        self.count = component_count(editor);
        self.last_rebuild = self.frame;
    }

    unsafe fn members_alive(&self, editor: usize) -> bool {
        let Some(g) = &self.group else { return true };
        let Some(body) = self.bodies.get(g.body) else { return false };
        let live = live_components(editor);
        g.members.iter().all(|m| live.contains(&body.comps[m.ci].addr))
    }

    fn select(&mut self, cam: &Camera, mouse: [f32; 2]) {
        let (origin, dir) = cam.ray(mouse);
        self.status = None;
        let (bi, ci) = match pick(&self.bodies, origin, dir) {
            Ok(hit) => hit,
            Err(Some(name)) => {
                self.status = Some(tr1("{} isn't a paintable sign.", name));
                return;
            },
            Err(None) => {
                self.status = Some(tr("Nothing under the cursor.").to_owned());
                return;
            },
        };
        self.turns = 0;
        self.mask_for = (0, 0);
        match Group::build(&self.bodies[bi], bi, ci, 0) {
            Some(g) => self.group = Some(g),
            None => self.status = Some("Sign has an singular transform.".to_owned()),
        }
    }

    /// Rebuilds the group from its seed after the vehicle changed.
    fn regroup(&mut self) {
        let Some(seed) = self.group.as_ref().map(|g| g.seed) else { return };
        let found = self
            .bodies
            .iter()
            .enumerate()
            .find_map(|(bi, b)| b.comps.iter().position(|c| c.addr == seed).map(|ci| (bi, ci)));
        self.group = found.and_then(|(bi, ci)| Group::build(&self.bodies[bi], bi, ci, self.turns));
        if self.group.is_none() {
            self.status = Some(tr("The selected sign is gone.").to_owned());
        }
    }

    /// The selection's group and body.
    fn selection(&self) -> Option<(&Group, &BodySnap)> {
        let g = self.group.as_ref()?;
        Some((g, self.bodies.get(g.body)?))
    }

    fn rotate(&mut self) {
        if self.group.is_none() {
            return;
        }
        self.turns = (self.turns + 1) % 4;
        // the mask was in the old orientation's pixels
        self.mask_for = (0, 0);
        self.regroup();
    }

    fn copy(&mut self) {
        let Some((g, body)) = self.selection() else {
            self.status = Some(tr1("Select a group to copy ({}+Click).", SELECT.display()));
            return;
        };
        let clip = self.masked(g, body);
        self.status = Some(trf("Copied {} x {} px.", &[&clip.width, &clip.height]));
        self.clip = Some(Arc::new(clip));
        self.clip_mask_for = (0, 0);
    }

    /// The paint under the mask.
    fn masked(&self, g: &Group, body: &BodySnap) -> Clip {
        let (w, h) = g.pixel_size();
        let mask = fit(self.mask, w, h);
        // SAFETY: the group's members are checked to still be signs as they are read.
        let (base, lit) = unsafe {
            (g.image(body, vehicle::off::COMP_PIXELS, false), g.image(body, vehicle::off::COMP_PIXELS_LIT, false))
        };
        Clip::new(mask[2], mask[3], crop(&base, w, mask), crop(&lit, w, mask))
    }

    /// The "fill excess" colour as a pixel (opaque, like the game's paint).
    fn fill_rgba(&self) -> u32 {
        let c = self.fill_color.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
        u32::from_le_bytes([c[0], c[1], c[2], 0xff])
    }

    /// Takes what an import or export left for us.
    fn take_file_result(&mut self) {
        let Some(result) = FILE_RESULT.try_lock().ok().and_then(|mut r| r.take()) else { return };
        match result {
            FileResult::Imported(clip) => {
                self.status = Some(trf("Imported {} x {} px into the clipboard.", &[&clip.width, &clip.height]));
                self.clip = Some(Arc::new(clip));
                self.clip_mask_for = (0, 0);
            },
            FileResult::Status(status) => self.status = Some(status),
        }
    }

    /// Asks where to, and writes the masked paint there as PNG.
    fn export(&mut self) {
        let Some((g, body)) = self.selection() else { return };
        let clip = self.masked(g, body);
        run_file_job(move || {
            let filter = [("PNG image (*.png)", "*.png")];
            let path = file_dialog::pick_path(file_dialog::Kind::Save, tr("Export sign paint"), &filter, Some("png"))?;
            Some(FileResult::Status(match export_clip(&path, &clip) {
                Ok(()) => trf("Exported {} x {} px.", &[&clip.width, &clip.height]),
                Err(e) => tr1("Export failed: {}", e),
            }))
        });
    }

    /// Asks for a PNG and reads it into the clipboard.
    fn import() {
        run_file_job(|| {
            let filter = [("PNG image (*.png)", "*.png"), ("All files (*.*)", "*.*")];
            let path = file_dialog::pick_path(file_dialog::Kind::Open, tr("Import sign paint"), &filter, None)?;
            Some(match import_clip(&path) {
                Ok(clip) => FileResult::Imported(clip),
                Err(e) => FileResult::Status(tr1("Import failed: {}", e)),
            })
        });
    }

    fn paste(&mut self) {
        let (Some((g, body)), Some(clip)) = (self.selection(), self.clip.as_ref()) else {
            self.status = Some(tr("Nothing to paste").to_owned());
            return;
        };
        let mask = fit(self.mask, g.width(), g.height());
        let fill = self.fill_excess.then(|| self.fill_rgba());
        // what is pasted: the clipboard's masked part
        let from = fit(self.clip_mask, clip.width, clip.height);
        let source = Clip::new(from[2], from[3], crop(&clip.base, clip.width, from), crop(&clip.lit, clip.width, from));
        let (redo, undo) = unsafe { g.paste(body, &source, mask, fill) };
        let n = redo.len();
        if let Ok(mut pending) = PENDING.lock() {
            pending.extend(redo);
        }
        self.undo = Some(undo);
        let mut status = tr1("Pasted onto {} signs.", n);
        if source.width > mask[2] || source.height > mask[3] {
            status.push('\n');
            status.push_str(&trf(
                "Clipped ({} x {} px) to ({} x {} px).",
                &[&source.width, &source.height, &mask[2], &mask[3]],
            ));
        }
        self.status = Some(status);
    }

    fn undo_paste(&mut self) {
        let Some(undo) = self.undo.take() else { return };
        if let Ok(mut pending) = PENDING.lock() {
            pending.extend(undo);
        }
        self.status = Some(tr("Paste undone.").to_owned());
    }

    fn buttons(&mut self, ui: &Ui) {
        let has_group = self.group.is_some();
        ui.disabled(!has_group, || {
            if ui.button(tr("Copy")) {
                self.copy();
            }
            if ui.is_item_hovered_with_flags(hudhook::imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
                ui.tooltip_text(tr1("Copy the paint from selection's mask ({}).", COPY.display()));
            }
        });
        ui.same_line();
        ui.disabled(!has_group || self.clip.is_none(), || {
            if ui.button(tr("Paste")) {
                self.paste();
            }
            if ui.is_item_hovered_with_flags(hudhook::imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
                ui.tooltip_text(
                    tr1("Paint the copied pixels onto the selection's mask ({})", PASTE.display()),
                );
            }
        });
        ui.same_line();
        ui.disabled(!has_group, || {
            if ui.button(tr("Rotate")) {
                self.rotate();
            }
            if ui.is_item_hovered_with_flags(hudhook::imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
                ui.tooltip_text(tr1("Rotate the selection by 90 degrees ({}).", ROTATE.display()));
            }
        });
        ui.same_line();
        ui.disabled(self.undo.is_none(), || {
            if ui.button(tr("Undo Paste")) {
                self.undo_paste();
            }
        });
        ui.same_line();
        ui.disabled(!has_group, || {
            if ui.button(tr("Clear")) {
                self.group = None;
            }
        });

        let busy = FILE_BUSY.load(Ordering::Acquire);
        ui.disabled(busy, || {
            if ui.button(tr("Import...")) {
                Self::import();
            }
            if ui.is_item_hovered_with_flags(hudhook::imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
                ui.tooltip_text(tr("Load a PNG into the clipboard, to paste it. Uses <name>_lit.png\n\
                     as the additive layer."));
            }
        });
        ui.same_line();
        ui.disabled(busy || !has_group, || {
            if ui.button(tr("Export...")) {
                self.export();
            }
            if ui.is_item_hovered_with_flags(hudhook::imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
                ui.tooltip_text(tr("Save the selection's content to an png. Additive layer is saved as <name>_lit.png"));
            }
        });
        if busy {
            ui.same_line();
            ui.text_disabled(tr("Chose a file..."));
        }
    }

    /// What a paste does with the part of the selection's mask the clipboard doesn't cover.
    fn paste_controls(&mut self, ui: &Ui) {
        ui.checkbox(tr("Fill excess"), &mut self.fill_excess);
        if ui.is_item_hovered() {
            ui.tooltip_text(tr("When the clipboard is smaller than the mask: paint the rest of the mask this\n\
                 colour. Off: the rest is left as it is."));
        }
        ui.same_line();
        ui.disabled(!self.fill_excess, || {
            ui.color_edit3_config(tr("Fill colour"), &mut self.fill_color).inputs(false).build();
        });
    }

    /// The top of the window: turning the tool on and off. Returns whether it is on.
    fn enable_controls(&mut self, ui: &Ui) -> bool {
        let mut enabled = ENABLED.load(Ordering::Relaxed);
        if ui.checkbox(tr("Sign Paint Selection"), &mut enabled) {
            ENABLED.store(enabled, Ordering::Relaxed);
            if !enabled {
                self.group = None;
            }
        }
        if ui.is_item_hovered() {
            ui.tooltip_text(
                tr1("In paint mode, {}+Click a Paintable Sign or Indicator to select an sign.\n\
                 EXPERIMENTAL: USE WITH CAUTION!.\n\
                 (default: false, vanilla: false)", SELECT.display()),
            );
        }
        if enabled {
            ui.checkbox(tr("Open on Selection"), &mut self.open_on_select);
            if ui.is_item_hovered() {
                ui.tooltip_text(tr("Selecting a sign opens this window, also while the menu is hidden."));
            }
        }
        enabled
    }

    fn window(&mut self, ui: &Ui) {
        // images first: the window closure borrows self mutably for the buttons
        let selection = self.selection().map(|(g, body)| unsafe {
            let base = g.image(body, vehicle::off::COMP_PIXELS, false);
            let lit = g.any_lit.then(|| g.image(body, vehicle::off::COMP_PIXELS_LIT, true));
            let missing = base.iter().filter(|p| p.is_none()).count();
            (g.width(), g.height(), g.signs(), missing, base, lit)
        });
        let clip = self.clip.clone();
        let mut open = true;
        // a collapsed window doesn't run the closure: keep clicks on its title bar from the game
        SIGN_PAINT_WANTS_INPUT.store(ui.io().want_capture_mouse, Ordering::Release);
        ui.window(format!("{}###swqols_sign_paint", tr("Sign Paint")))
            .opened(&mut open)
            .no_nav()
            .always_auto_resize(true)
            .position([900.0, 300.0], Condition::FirstUseEver)
            .build(|| {
                if self.enable_controls(ui) {
                    self.buttons(ui);
                    if let Some(status) = &self.status {
                        ui.text_colored([1.0, 0.6, 0.2, 1.0], status);
                    }
                    ui.separator();
                    match &selection {
                        Some((bw, bh, signs, missing, base, lit)) => {
                            ui.text(trf("Selection: {} x {} px  ({} x {} blocks)", &[bw, bh, &blocks(*bw), &blocks(*bh)]));
                            let mut summary = tr1("{} signs.", signs);
                            if *missing > 0 {
                                summary.push(' ');
                                summary.push_str(&tr1("{} empty (magenta).", missing));
                            }
                            summary.push(' ');
                            summary.push_str(tr("Top = the arrow's direction."));
                            ui.text_disabled(summary);
                            masked_layers(ui, "sel", base, lit.as_deref(), *bw, *bh, &mut self.mask, tr("Whole selection"), None);
                        },
                        None => ui.text_disabled(tr1("No selection ({}+Click a sign).", SELECT.display())),
                    }
                    ui.separator();
                    match &clip {
                        Some(c) => {
                            let (bw, bh) = (c.width, c.height);
                            ui.text(trf("Clipboard: {} x {} px  ({} x {} blocks)", &[&bw, &bh, &blocks(bw), &blocks(bh)]));
                            let lit = c.lit_preview.as_deref();
                            let zoom = Some(&mut self.zoom_to_fit);
                            masked_layers(ui, "clip", &c.base, lit, bw, bh, &mut self.clip_mask, tr("Whole clipboard"), zoom);
                            self.paste_controls(ui);
                        },
                        None => ui.text_disabled(tr1("Clipboard empty ({} copies the selection).", COPY.display())),
                    }
                }
                // keep clicks and keys meant for this window (the masks' fields, the arrow keys)
                // from the game
                let wants_input =
                    ui.is_window_hovered_with_flags(WindowHoveredFlags::ROOT_AND_CHILD_WINDOWS) || ui.is_any_item_active();
                SIGN_PAINT_WANTS_INPUT.store(wants_input, Ordering::Release);
            });
        if !open {
            self.open = false;
        }
    }
}

/// The previews of an image with its mask, and everything that edits the mask: dragging on a
/// preview, the arrow keys over one, and the number fields under them. `whole` labels the
/// button that masks all of it in. With `zoom`, there is a "zoom to fit" toggle: on, the
/// previews show only the masked part, as large as fits.
#[allow(clippy::too_many_arguments)]
fn masked_layers(
    ui: &Ui,
    id: &str,
    base: &[Option<u32>],
    lit: Option<&[Option<u32>]>,
    w: i32,
    h: i32,
    mask: &mut Rect,
    whole: &str,
    zoom: Option<&mut bool>,
) {
    let _id = ui.push_id(id);
    let shown = fit(*mask, w, h);
    let zoomed = zoom.as_ref().is_some_and(|z| **z);
    let (dragged, hovered) = if zoomed {
        // only the masked part, which then fills the preview; a drag picks a part of that
        let (base, lit) = (crop(base, w, shown), lit.map(|lit| crop(lit, w, shown)));
        let (dragged, hovered) = layers(ui, id, &base, lit.as_deref(), shown[2], shown[3], Some([0, 0, shown[2], shown[3]]));
        (dragged.map(|r| [shown[0] + r[0], shown[1] + r[1], r[2], r[3]]), hovered)
    } else {
        layers(ui, id, base, lit, w, h, Some(shown))
    };
    if let Some(dragged) = dragged {
        *mask = fit(dragged, w, h);
    } else if hovered {
        // arrow keys move the mask a pixel at a time (held: repeats), keeping its size; with
        // Shift they move its right and bottom edges instead
        let step = |minus: Key, plus: Key| i32::from(ui.is_key_pressed(plus)) - i32::from(ui.is_key_pressed(minus));
        let (dx, dy) = (step(Key::LeftArrow, Key::RightArrow), step(Key::UpArrow, Key::DownArrow));
        let m = fit(*mask, w, h);
        *mask = if ui.io().key_shift {
            [m[0], m[1], (m[2] + dx).clamp(1, w - m[0]), (m[3] + dy).clamp(1, h - m[1])]
        } else {
            [(m[0] + dx).clamp(0, w - m[2]), (m[1] + dy).clamp(0, h - m[3]), m[2], m[3]]
        };
    }
    ui.text_disabled(tr("Drag to select. Arrow keys to move.\n Shift to scale."));

    let mut origin = [mask[0], mask[1]];
    let mut size = [mask[2], mask[3]];
    // one field per number, each with its - and + buttons (Ctrl+click steps a whole block)
    let mut changed = false;
    let mut field = |label: &str, value: &mut i32, same_line: bool| {
        if same_line {
            ui.same_line();
        }
        ui.set_next_item_width(96.0);
        changed |= ui.input_int(label, value).step(1).step_fast(PX).build();
        if ui.is_item_hovered() {
            ui.tooltip_text(tr("Section that is used for copy/pasting. Origin is top-left."));
        }
    };
    field(tr("Mask X"), &mut origin[0], false);
    field(tr("Mask Y"), &mut origin[1], true);
    field(tr("Width"), &mut size[0], false);
    field(tr("Height"), &mut size[1], true);
    if ui.button(whole) {
        (origin, size, changed) = ([0, 0], [w, h], true);
    }
    if changed {
        *mask = fit([origin[0], origin[1], size[0], size[1]], w, h);
    }
    if let Some(zoom) = zoom {
        ui.checkbox(tr("Zoom to fit"), zoom);
        if ui.is_item_hovered() {
            ui.tooltip_text(tr("Zoom into the mask on the clipboard."));
        }
    }
}

/// A pixel count as blocks (of the clicked sign's size), e.g. "2" or "1.5".
fn blocks(px: i32) -> String {
    if px % PX == 0 { (px / PX).to_string() } else { format!("{:.1}", f64::from(px) / f64::from(PX)) }
}

/// Unlit (and lit, if any) previews side by side, sized to fit ~288 px. Returns the mask being
/// dragged on either of them, if one is, and whether the mouse is over either (see [`preview`]).
fn layers(
    ui: &Ui,
    id: &str,
    base: &[Option<u32>],
    lit: Option<&[Option<u32>]>,
    bw: i32,
    bh: i32,
    mask: Option<Rect>,
) -> (Option<Rect>, bool) {
    let (w, h) = (bw, bh);
    // whole screen pixels per image pixel where there's room; a large image is shrunk to fit
    let scale = 288.0 / w.max(h) as f32;
    let scale = if scale >= 1.0 { scale.min(8.0).floor() } else { scale };
    match lit {
        Some(lit) => {
            let on_base = ui.group(|| {
                ui.text_disabled(tr("Unlit"));
                preview(ui, &format!("##{id}_base"), base, w, h, scale, mask)
            });
            ui.same_line();
            let on_lit = ui.group(|| {
                ui.text_disabled(tr("Lit"));
                preview(ui, &format!("##{id}_lit"), lit, w, h, scale, mask)
            });
            (on_base.0.or(on_lit.0), on_base.1 || on_lit.1)
        },
        None => preview(ui, &format!("##{id}_base"), base, w, h, scale, mask),
    }
}
