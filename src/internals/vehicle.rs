//! Vehicles as the editor holds them: bodies, components and component definitions.
//!
//! A vehicle is a ring of bodies; a body owns its components; a component points at the
//! definition (the mirrored variant in use) that describes its voxels, surfaces, logic nodes and
//! couplings. [`read_bodies`] copies what the suite needs out of the game in one go, so the rest
//! of the code works on a snapshot instead of live pointers.

// vector maths reads better with x/y/z/a/b names
#![allow(clippy::many_single_char_names, clippy::similar_names)]
#![allow(clippy::missing_safety_doc, clippy::must_use_candidate, clippy::implicit_hasher)]

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::ring::Ring;
use super::{editor, mm_string, rtti};
use crate::mem::{ok, rd, wr};

/// Offsets (1.15.32; component fields past an embedded sound object moved in 1.15.32, see
/// [`rocket`]). The body lost 0x58 bytes below `0x250` in 1.15.28 (vehicle sync rework):
/// every `BODY_*` moved by -0x58 from 1.15.27.
pub mod off {
    // body
    pub const BODY_TF: usize = 0x270; // f32 4x4, body voxel space (m) -> vehicle
    pub const BODY_VEHICLE: usize = 0x1f8; // ptr
    pub const BODY_SYSTEM: usize = 0x6e0; // its buoyancy and air system (embedded), what the body step job works on
    pub const BODY_COMPONENTS: usize = 0x398; // ring<ptr>, every component
    pub const BODY_LOGIC: usize = 0x3b0; // ring<ptr>, components that own slots/couplings
    pub const VEHICLE_TF: usize = 0x190; // f64 4x4, vehicle -> world

    // component
    pub const COMP_POS: usize = 0x18; // i32x3 voxel
    pub const COMP_MAT: usize = 0x30; // i32x9, the XML `r` attribute
    pub const COMP_DEF: usize = 0x58; // ptr definition (mirror variant)
    // `c_scene_vehicle_component_base` ends here (0xa8 bytes), and so do the classes that add
    // no fields to it: `.._block` and `.._basic`, i.e. every ordinary block. Nothing at or past
    // this offset may be read from a component without checking its class.
    pub const COMP_BASE_SIZE: usize = 0xa8;
    /// `mm_string`, "`custom_name`": the one field `c_scene_vehicle_component_dynamic_base` (0xb8
    /// bytes) adds. Read it with [`super::custom_name`].
    pub const COMP_CUSTOM_NAME: usize = 0xa8;

    // definition
    pub const DEF_VARIANTS: usize = 0x0; // ptr[8], this definition's mirror variants, indexed by mirror bits
    pub const DEF_MIRROR: usize = 0x40; // u8, coupling mirror bits (x=1, y=2, z=4)
    pub const DEF_SURFACES: usize = 0x48; // ring<ptr surface 0x130>
    pub const DEF_LOGIC_NODES: usize = 0x78; // ring<logic node 0x40>
    pub const DEF_COUPLINGS: usize = 0x90; // ring<coupling 0x60>
    pub const DEF_VOXELS: usize = 0xa8; // ring<voxel 0x3c>
    pub const DEF_NAME: usize = 0x298; // mm_string, the XML "name"
    pub const DEF_TYPE: usize = 0x2ac; // i32, 6 = pipe (transmission line), 28 = paintable sign
    pub const DEF_FLAGS: usize = 0x2b8; // u32

    pub const SURF_POS: usize = 0x0; // i32x3
    pub const SURF_ORIENT: usize = 0xc; // i32
    pub const SURF_BASIS: usize = 0x14; // i32x9, row 1 = normal
    pub const SURF_SHAPE: usize = 0x38; // i32, 3 = pipe connection
    pub const SURF_TRANS: usize = 0x3c; // i32, 1 = torque, 2 = fluid

    pub const NODE_SIZE: usize = 0x40;
    pub const NODE_POS: usize = 0x20; // i32x3
    pub const NODE_ORIENT: usize = 0x2c; // i32
    pub const NODE_TYPE: usize = 0x34; // i32, 2 = torque, 3 = fluid

    pub const COUP_SIZE: usize = 0x60;
    pub const COUP_POS: usize = 0x0;
    pub const COUP_ORIENT: usize = 0xc;
    pub const COUP_ALIGN: usize = 0x10;
    pub const COUP_TYPE_PTR: usize = 0x38; // char*
    pub const COUP_TYPE_LEN: usize = 0x40; // u32
    pub const COUP_ALIGN_REQ: usize = 0x5c; // u8
    pub const COUP_BIPOLAR: usize = 0x5d; // u8

    pub const VOXEL_SIZE: usize = 0x3c;

    // component vtable
    pub const COMP_VT_BUILD_GEOMETRY: usize = 0x2c8; // fn(this, ctx, 0)
    pub const COMP_VT_RELEASE_GEOMETRY: usize = 0x2d0; // fn(this, ctx)

    // paintable signs
    pub const COMP_PIXELS: usize = 0x1b8; // { u32* data; u32 count } base layer ("gc")
    pub const COMP_PIXELS_LIT: usize = 0x1c8; // lit layer ("gca"), indicators only
}

/// [`off::DEF_TYPE`] of a paintable sign.
pub const SIGN_TYPE: i32 = 28;
/// [`off::DEF_FLAGS`] bit of the plain Paintable Sign: no lit layer.
pub const DEF_FLAG_NO_LIT: u32 = 0x40_0000;
/// Pixels in one layer of a sign (9 x 9).
pub const SIGN_PIXELS: u32 = 81;

/// Longest name we'll copy out of a definition.
const MAX_NAME: u32 = 256;

/// The start of every component, for code the game calls with a component pointer.
#[memory_layout::memory_layout]
#[repr(C)]
pub struct ComponentBase {
    #[field_offset(0x30)]
    pub matrix: [i32; 9],
    #[field_offset(0x58)]
    pub flip_type: *mut (),
}

// ---------------------------------------------------------------------------------------
// integer voxel math (wrapping, the matrix comes from user input)

pub type V3 = [i32; 3];
pub type M3 = [i32; 9];

pub fn add(a: V3, b: V3) -> V3 {
    [a[0].wrapping_add(b[0]), a[1].wrapping_add(b[1]), a[2].wrapping_add(b[2])]
}

pub fn neg(a: V3) -> V3 {
    [a[0].wrapping_neg(), a[1].wrapping_neg(), a[2].wrapping_neg()]
}

pub fn mul(a: V3, b: V3) -> V3 {
    [a[0].wrapping_mul(b[0]), a[1].wrapping_mul(b[1]), a[2].wrapping_mul(b[2])]
}

/// `Mᵀ·v`: local -> vehicle voxel space. Row `i` of `M` is where local axis `i` goes.
pub fn xform(m: &M3, v: V3) -> V3 {
    let d = |a: i32, b: i32, c: i32| {
        a.wrapping_mul(v[0]).wrapping_add(b.wrapping_mul(v[1])).wrapping_add(c.wrapping_mul(v[2]))
    };
    [d(m[0], m[3], m[6]), d(m[1], m[4], m[7]), d(m[2], m[5], m[8])]
}

/// Orientation index -> unit vector (0 +X, 1 -X, 2 +Y, 3 -Y, 4 +Z, 5 -Z; anything else +X).
pub fn dir(o: i32) -> V3 {
    match o {
        1 => [-1, 0, 0],
        2 => [0, 1, 0],
        3 => [0, -1, 0],
        4 => [0, 0, 1],
        5 => [0, 0, -1],
        _ => [1, 0, 0],
    }
}

pub fn mirror_signs(bits: u8) -> V3 {
    [
        if bits & 1 != 0 { -1 } else { 1 },
        if bits & 2 != 0 { -1 } else { 1 },
        if bits & 4 != 0 { -1 } else { 1 },
    ]
}

// ---------------------------------------------------------------------------------------
// snapshot of a vehicle

#[derive(Clone)]
pub struct Surf {
    pub pos: V3,
    pub orient: i32,
    pub normal_basis: V3,
    pub shape: i32,
    pub trans: i32,
}

pub struct Node {
    pub pos: V3,
    pub orient: i32,
    pub ty: i32,
}

pub struct Coupling {
    pub pos: V3,
    pub orient: i32,
    pub align: i32,
    pub ty: Vec<u8>,
    pub align_required: bool,
    pub bipolar: bool,
}

pub struct DefInfo {
    pub name: String,
    pub ty: i32,
    pub flags: u32,
    /// mirror bits of this (mirrored variant of the) definition: x=1, y=2, z=4
    pub mirror: u8,
    pub surfs: Vec<Surf>,
    pub nodes: Vec<Node>,
    pub couplings: Vec<Coupling>,
    pub voxels: Vec<V3>,
}

impl DefInfo {
    pub const PIPE: i32 = 6;

    pub unsafe fn read(def: usize) -> Option<Self> {
        if !ok(def) {
            return None;
        }
        let mut info = Self {
            name: mm_string::read(def + off::DEF_NAME, MAX_NAME).unwrap_or_default(),
            ty: rd(def + off::DEF_TYPE),
            flags: rd(def + off::DEF_FLAGS),
            mirror: rd(def + off::DEF_MIRROR),
            surfs: vec![],
            nodes: vec![],
            couplings: vec![],
            voxels: vec![],
        };

        let ring = Ring::at(def + off::DEF_SURFACES)?;
        for i in 0..ring.len() {
            let s = ring.ptr(i);
            if !ok(s) {
                return None;
            }
            let basis: M3 = rd(s + off::SURF_BASIS);
            info.surfs.push(Surf {
                pos: rd(s + off::SURF_POS),
                orient: rd(s + off::SURF_ORIENT),
                normal_basis: [basis[3], basis[4], basis[5]],
                shape: rd(s + off::SURF_SHAPE),
                trans: rd(s + off::SURF_TRANS),
            });
        }

        let ring = Ring::at(def + off::DEF_LOGIC_NODES)?;
        for i in 0..ring.len() {
            let n = ring.elem(i, off::NODE_SIZE);
            info.nodes.push(Node {
                pos: rd(n + off::NODE_POS),
                orient: rd(n + off::NODE_ORIENT),
                ty: rd(n + off::NODE_TYPE),
            });
        }

        let ring = Ring::at(def + off::DEF_COUPLINGS)?;
        for i in 0..ring.len() {
            let c = ring.elem(i, off::COUP_SIZE);
            let ty_ptr: usize = rd(c + off::COUP_TYPE_PTR);
            let ty_len: u32 = rd(c + off::COUP_TYPE_LEN);
            let ty = if ok(ty_ptr) && ty_len <= 64 {
                std::slice::from_raw_parts(ty_ptr as *const u8, ty_len as usize).to_vec()
            } else {
                vec![]
            };
            info.couplings.push(Coupling {
                pos: rd(c + off::COUP_POS),
                orient: rd(c + off::COUP_ORIENT),
                align: rd(c + off::COUP_ALIGN),
                ty,
                align_required: rd::<u8>(c + off::COUP_ALIGN_REQ) != 0,
                bipolar: rd::<u8>(c + off::COUP_BIPOLAR) != 0,
            });
        }

        let ring = Ring::at(def + off::DEF_VOXELS)?;
        for i in 0..ring.len() {
            info.voxels.push(rd(ring.elem(i, off::VOXEL_SIZE)));
        }
        if info.voxels.is_empty() {
            info.voxels.push([0, 0, 0]);
        }

        Some(info)
    }

    pub fn is_pipe(&self) -> bool {
        self.ty == Self::PIPE
    }
}

pub struct Comp {
    /// the game component
    pub addr: usize,
    pub pos: V3,
    pub m: M3,
    pub def: Arc<DefInfo>,
}

impl Comp {
    pub fn voxel(&self, local: V3) -> V3 {
        add(xform(&self.m, local), self.pos)
    }

    /// Port seeds this component contributes to pass `trans` (1 torque, 2 fluid):
    /// shape-3 surfaces of that trans type that also have a slot (logic node of type
    /// 2/3) at the same local voxel facing the same way.
    pub fn seeds(&self, trans: i32) -> impl Iterator<Item = (V3, V3)> + '_ {
        let node_ty = if trans == 1 { 2 } else { 3 };
        self.def.surfs.iter().filter_map(move |s| {
            if s.shape != 3 || s.trans != trans {
                return None;
            }
            let d = xform(&self.m, dir(s.orient));
            let slot = self.def.nodes.iter().any(|n| {
                n.ty == node_ty && n.pos == s.pos && xform(&self.m, dir(n.orient)) == d
            });
            slot.then(|| (self.voxel(s.pos), d))
        })
    }

    /// Pipe flood fill: the first shape-3 surface whose world normal is exactly `normal`.
    pub fn pipe_surface_facing(&self, normal: V3) -> Option<usize> {
        self.def
            .surfs
            .iter()
            .position(|s| s.shape == 3 && xform(&self.m, s.normal_basis) == normal)
    }
}

pub struct BodySnap {
    pub addr: usize,
    /// voxel -> vehicle space (m), then vehicle -> world
    pub body_tf: [f32; 16],
    pub vehicle_tf: [f64; 16],
    pub comps: Vec<Comp>,
    /// indices into `comps`, in the game's `+0x408` order
    pub logic: Vec<usize>,
    pub vox: HashMap<V3, usize>,
}

impl BodySnap {
    pub fn to_world(&self, v: [f64; 3]) -> [f64; 3] {
        let b = &self.body_tf;
        let p = [v[0] * 0.25, v[1] * 0.25, v[2] * 0.25];
        let q = [
            p[0] * f64::from(b[0]) + p[1] * f64::from(b[4]) + p[2] * f64::from(b[8]) + f64::from(b[12]),
            p[0] * f64::from(b[1]) + p[1] * f64::from(b[5]) + p[2] * f64::from(b[9]) + f64::from(b[13]),
            p[0] * f64::from(b[2]) + p[1] * f64::from(b[6]) + p[2] * f64::from(b[10]) + f64::from(b[14]),
        ];
        let w = &self.vehicle_tf;
        [
            q[0] * w[0] + q[1] * w[4] + q[2] * w[8] + w[12],
            q[0] * w[1] + q[1] * w[5] + q[2] * w[9] + w[13],
            q[0] * w[2] + q[1] * w[6] + q[2] * w[10] + w[14],
        ]
    }

    pub fn world_i(&self, v: V3) -> [f64; 3] {
        self.to_world([f64::from(v[0]), f64::from(v[1]), f64::from(v[2])])
    }

    /// Inverse of [`Self::to_world`]: world -> body voxel space. `None` if degenerate.
    pub fn world_to_voxel(&self, p: [f64; 3]) -> Option<[f64; 3]> {
        let (a, t) = self.voxel_to_world_affine();
        let inv = invert3(&a)?;
        let d = [p[0] - t[0], p[1] - t[1], p[2] - t[2]];
        Some(mat3_mul_vec(&inv, d))
    }

    /// Direction (not position) from world to body voxel space.
    pub fn world_dir_to_voxel(&self, d: [f64; 3]) -> Option<[f64; 3]> {
        let (a, _) = self.voxel_to_world_affine();
        Some(mat3_mul_vec(&invert3(&a)?, d))
    }

    /// `to_world(v) = A·v + t`, with `A` row-major.
    pub fn voxel_to_world_affine(&self) -> ([f64; 9], [f64; 3]) {
        let t = self.to_world([0.0; 3]);
        let col = |i: usize| {
            let mut v = [0.0; 3];
            v[i] = 1.0;
            let w = self.to_world(v);
            [w[0] - t[0], w[1] - t[1], w[2] - t[2]]
        };
        let (c0, c1, c2) = (col(0), col(1), col(2));
        ([c0[0], c1[0], c2[0], c0[1], c1[1], c2[1], c0[2], c1[2], c2[2]], t)
    }
}

/// The class that gives a component its custom name (and that everything with fields past
/// [`off::COMP_BASE_SIZE`] derives from), as RTTI names it. It is a `struct` to the compiler,
/// hence `AU`.
const DYNAMIC_BASE: &str = ".?AUc_scene_vehicle_component_dynamic_base@@";

/// The custom name of the component at `comp` (at most `max_len` bytes), if its class has one.
///
/// Ordinary blocks don't: their object ends where the name would start, so reading it there
/// reads whatever follows the block in memory, or faults when nothing does (which Windows'
/// heap allows and Wine's rarely shows).
///
/// # Safety
/// `comp` must be a live component.
#[must_use]
pub unsafe fn custom_name(comp: usize, max_len: u32) -> Option<String> {
    if !rtti::derives_from(comp, DYNAMIC_BASE) {
        return None;
    }
    mm_string::read(comp + off::COMP_CUSTOM_NAME, max_len)
}

pub unsafe fn component_count(editor: usize) -> usize {
    let vehicle: usize = rd(editor + editor::off::ED_VEHICLE);
    let Some(bodies) = Ring::at(vehicle) else { return 0 };
    (0..bodies.len())
        .filter_map(|i| Ring::at(bodies.ptr(i) + off::BODY_COMPONENTS))
        .map(|r| r.len() as usize)
        .sum()
}

/// Where a body is drawn: body space (m) → world, as `vehicle_tf × body_tf` (column-major
/// `f64` 4 × 4), for a body known to be alive (one the calling hook is working on). `None` if it
/// has no vehicle or the result isn't finite. No system calls: for hot paths.
///
/// # Safety
/// `body` must be a live body, with its vehicle.
#[must_use]
pub unsafe fn body_to_world_live(body: usize) -> Option<[f64; 16]> {
    if !ok(body) {
        return None;
    }
    let veh: usize = rd(body + off::BODY_VEHICLE);
    if !ok(veh) {
        return None;
    }
    body_to_world_of(body, veh)
}

/// `vehicle_tf × body_tf` of a body and its vehicle.
unsafe fn body_to_world_of(body: usize, veh: usize) -> Option<[f64; 16]> {
    let b: [f32; 16] = rd(body + off::BODY_TF);
    let w: [f64; 16] = rd(veh + off::VEHICLE_TF);
    let mut m = [0.0; 16];
    for c in 0..4 {
        for r in 0..4 {
            m[c * 4 + r] = (0..4).map(|k| w[k * 4 + r] * f64::from(b[c * 4 + k])).sum();
        }
    }
    m.iter().all(|x| x.is_finite()).then_some(m)
}

pub unsafe fn read_bodies(editor: usize, defs: &mut HashMap<usize, Option<Arc<DefInfo>>>) -> Vec<BodySnap> {
    let mut out = vec![];
    let vehicle: usize = rd(editor + editor::off::ED_VEHICLE);
    let Some(bodies) = Ring::at(vehicle) else { return out };
    for bi in 0..bodies.len() {
        let body = bodies.ptr(bi);
        if !ok(body) {
            continue;
        }
        let veh: usize = rd(body + off::BODY_VEHICLE);
        let mut snap = BodySnap {
            addr: body,
            body_tf: rd(body + off::BODY_TF),
            vehicle_tf: if ok(veh) { rd(veh + off::VEHICLE_TF) } else { IDENTITY_D },
            comps: vec![],
            logic: vec![],
            vox: HashMap::new(),
        };
        let mut index = HashMap::new();
        if let Some(ring) = Ring::at(body + off::BODY_COMPONENTS) {
            for i in 0..ring.len() {
                let c = ring.ptr(i);
                if !ok(c) {
                    continue;
                }
                let def_addr: usize = rd(c + off::COMP_DEF);
                let Some(def) = defs
                    .entry(def_addr)
                    .or_insert_with(|| DefInfo::read(def_addr).map(Arc::new))
                    .clone()
                else {
                    continue;
                };
                let comp = Comp { addr: c, pos: rd(c + off::COMP_POS), m: rd(c + off::COMP_MAT), def };
                let ci = snap.comps.len();
                for &v in &comp.def.voxels {
                    snap.vox.entry(comp.voxel(v)).or_insert(ci);
                }
                index.insert(c, ci);
                snap.comps.push(comp);
            }
        }
        if let Some(ring) = Ring::at(body + off::BODY_LOGIC) {
            for i in 0..ring.len() {
                if let Some(&ci) = index.get(&ring.ptr(i)) {
                    snap.logic.push(ci);
                }
            }
        }
        out.push(snap);
    }
    out
}

pub fn mat3_mul_vec(m: &[f64; 9], v: [f64; 3]) -> [f64; 3] {
    [
        m[0] * v[0] + m[1] * v[1] + m[2] * v[2],
        m[3] * v[0] + m[4] * v[1] + m[5] * v[2],
        m[6] * v[0] + m[7] * v[1] + m[8] * v[2],
    ]
}

/// Inverse of a row-major 3x3 matrix.
pub fn invert3(m: &[f64; 9]) -> Option<[f64; 9]> {
    let c0 = m[4] * m[8] - m[5] * m[7];
    let c1 = m[5] * m[6] - m[3] * m[8];
    let c2 = m[3] * m[7] - m[4] * m[6];
    let det = m[0] * c0 + m[1] * c1 + m[2] * c2;
    if det.abs() < 1e-12 {
        return None;
    }
    let k = 1.0 / det;
    Some([
        c0 * k,
        (m[2] * m[7] - m[1] * m[8]) * k,
        (m[1] * m[5] - m[2] * m[4]) * k,
        c1 * k,
        (m[0] * m[8] - m[2] * m[6]) * k,
        (m[2] * m[3] - m[0] * m[5]) * k,
        c2 * k,
        (m[1] * m[6] - m[0] * m[7]) * k,
        (m[0] * m[4] - m[1] * m[3]) * k,
    ])
}

pub const IDENTITY_D: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// The mirror bits the editor toggles to mirror a component with matrix `m` along world axis
/// `axis` (symmetry placement, `FUN_1407fb850`, and the selection tool's flip, `FUN_140809170`):
/// every local axis `k` with a non-zero `m[k][axis]`. The matrix is left as it is.
#[must_use]
pub fn game_mirror_bits(m: &M3, axis: usize) -> u8 {
    (0..3).filter(|&k| m[k * 3 + axis] != 0).fold(0, |bits, k| bits | 1 << k)
}

/// The variant of definition `def` mirrored by `bits` (x=1, y=2, z=4), picked the way the
/// editor's mirror keys pick it: `def->variants[bits]`. `None` if it doesn't look right.
///
/// # Safety
/// `def` must be a live definition.
#[must_use]
pub unsafe fn mirror_variant(def: usize, bits: u8) -> Option<usize> {
    let bits = bits & 7;
    let variant: usize = rd(def + off::DEF_VARIANTS + usize::from(bits) * 8);
    (ok(variant) && rd::<u8>(variant + off::DEF_MIRROR) == bits).then_some(variant)
}

// ---------------------------------------------------------------------------------------
// live components and sign pixels

pub unsafe fn write_layer(comp: usize, layer: usize, pixels: &[u32]) {
    let data: usize = rd(comp + layer);
    let count: u32 = rd(comp + layer + 8);
    if !ok(data) || count != SIGN_PIXELS || pixels.len() != SIGN_PIXELS as usize {
        return;
    }
    for (i, &p) in pixels.iter().enumerate() {
        wr(data + i * 4, p);
    }
}

/// The pixels of a component's layer, if they look sane.
pub unsafe fn read_layer(comp: usize, layer: usize) -> Option<Vec<u32>> {
    let data: usize = rd(comp + layer);
    let count: u32 = rd(comp + layer + 8);
    if !ok(data) || count != SIGN_PIXELS {
        return None;
    }
    Some((0..SIGN_PIXELS as usize).map(|i| rd::<u32>(data + i * 4)).collect())
}

/// Pointers held by the game ring at `ring` (none if it doesn't look sane).
unsafe fn ring_ptrs(ring: usize) -> Vec<usize> {
    Ring::at(ring).map_or_else(Vec::new, |r| r.ptrs().collect())
}

/// Every component pointer currently in the editor vehicle (walked fresh from the vehicle, so
/// a deleted body is never read).
pub unsafe fn live_components(editor: usize) -> HashSet<usize> {
    let vehicle: usize = rd(editor + editor::off::ED_VEHICLE);
    if !ok(vehicle) {
        return HashSet::new();
    }
    ring_ptrs(vehicle)
        .into_iter()
        .filter(|&b| ok(b))
        .flat_map(|b| ring_ptrs(b + off::BODY_COMPONENTS))
        .collect()
}

// ---------------------------------------------------------------------------------------

/// Advanced radar fields (`c_scene_vehicle_component_radar`, tick `FUN_1403bc5e0`
pub mod radar {
    pub const CLASS: &str = "c_scene_vehicle_component_radar";
    pub const COMP_DEF: usize = 0x58;
    pub const COMP_FOV_X: usize = 0x418; // f32 "m_fov_x", 0.01..0.25
    pub const COMP_FOV_Y: usize = 0x41c; // f32 "m_fov_y", 0.01..0.25
    pub const DEF_RANGE: usize = 0x2cac; // f32 `radar_range`, metres
    pub const DEF_TYPE: usize = 0x2ccc; // i32: 0 radar, 1 missile radar, 2 laser sensor (doesn't scan)
    pub const TYPE_LASER: i32 = 2;
    /// FOV at which the effective range is `radar_range`
    const FOV_REFERENCE: f32 = 0.02;
    /// effective range per tick of scan interval
    const METRES_PER_TICK: f32 = 2000.0;

    /// Effective range (metres) and scan interval (ticks) for these settings, the way
    /// `FUN_1403ba560` works them out: `range × 0.02² / (fov_x × fov_y)`, then one tick per 2 km,
    /// rounded, at least 1. The radar scans once per interval; "time since detection" counts
    /// ticks since the scan.
    #[must_use]
    pub fn scan_interval(range: f32, fov_x: f32, fov_y: f32) -> (f32, u32) {
        let effective = range * FOV_REFERENCE * FOV_REFERENCE / (fov_y * fov_x);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let ticks = (effective / METRES_PER_TICK + 0.5).floor().clamp(1.0, 1.0e9) as u32;
        (effective, ticks)
    }
}

/// Solid rocket fields (`c_scene_vehicle_component_solid_rocket`, sim `FUN_140439df0`).
pub mod rocket {
    pub const CLASS: &str = "c_scene_vehicle_component_solid_rocket";
    pub const COMP_DEF: usize = 0x58;
    pub const COMP_BURN_RATE: usize = 0x5dc; // f32 0.01..1 ("burn_rate"); 0x5ac on 1.15.28, 0x7a4 on 1.15.27
    pub const COMP_FUEL_FACTOR: usize = 0x5e0; // f32 0.01..1 ("fuel_factor"); 0x5b0 on 1.15.28, 0x7a8 on 1.15.27
    pub const DEF_MASS: usize = 0x2b0; // f32 "mass"
    pub const DEF_VOXELS: usize = 0xb8; // u32 voxel count
    /// Every rocket part pushes itself down by `10 × fuel_factor × voxels × remaining/capacity`
    /// each tick, so its fuel weighs `fuel_factor × voxels` mass units when full.
    pub const FUEL_MASS_PER_VOXEL: f32 = 1.0;
    pub const DEF_DIAMETER: usize = 0xe30; // u32 `door_side_dist`, reused: 1/3/5/7
    pub const DEF_LENGTH: usize = 0xe34; // u32 `door_up_dist`, reused: 1 or 3
    pub const DEF_ROCKET_TYPE: usize = 0x2ca8; // i32 `rocket_type`: 0 booster, 1 fuel segment
    /// fuel units per (diameter² × length) at fuel factor 1 (`FUN_1405ddc50`)
    pub const UNITS_PER_VOLUME: f32 = 20000.0;
    /// burn per tick = `int(d² × burn_rate × 400) + 1` units
    pub const BURN_PER_D2: f32 = 400.0;
    /// thrust per unit burnt per tick, at sea level
    pub const THRUST_PER_UNIT: f32 = 60.0;
}
