//! Correct Symmetry Mirroring and Correct Selection Flip Mirroring: the editor's own mirroring
//! (symmetry placement, and the selection tool's flip) mirrors along the world axis, also for
//! skewed components. Each has its own toggle.
//!
//! The game mirrors a component along world axis `a` by toggling the mirror bit of every local
//! axis with a non-zero entry in the matrix's column `a` ([`vehicle::game_mirror_bits`]) and
//! keeping the matrix. That's exact for plain rotations, but the mirror is applied before the
//! transform, so a skewed component comes out wrong (often unchanged). [`world_flip`] does it
//! properly; where the two agree (every plain rotation) the game is left alone.
//!
//! For symmetry placement the copy is corrected everywhere the game works it out: its mirror
//! bits (so every use gets the right definition variant), where it goes and onto which body, its
//! preview and outline, and the component that's finally placed. (The collision check already
//! mirrors the original in world space, which is the corrected copy.)

use std::arch::naked_asm;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::internals::{aob, editor, ring::Ring, vehicle};
use crate::internals::vehicle::M3;
use crate::mem::{call_target, ok, rd, wr, FnSlot};

use super::{Defaults, InjectAt, Tweak, TweakConfig, EditSection};

const CORRECT_MIRRORING_DEFAULTS: Defaults<bool> = Defaults::new(true, false);
const CORRECT_SELECTION_FLIP_DEFAULTS: Defaults<bool> = Defaults::new(true, false);

/// Most components in a selection we'll look at.
const MAX_COMPONENTS: u32 = 1 << 20;
/// Most bodies in a selection we'll look at.
const MAX_BODIES: u32 = 4096;

type SelectionFlipFn = extern "system" fn(usize, i32);
/// `(editor, def) -> mirror bits of the symmetry copy`
type MirrorBitsFn = extern "system" fn(usize, usize) -> u8;
/// `(editor, def, group, pos, pos, out) -> bool`
type CopyPositionFn = extern "system" fn(usize, usize, usize, usize, usize, usize) -> usize;
/// `(editor, _, _, vehicle_tf, pos, def, group, flag)`
type OutlineFn = extern "system" fn(usize, usize, usize, usize, usize, usize, usize, usize);
/// `(def, ctx, list, transform, ..)`: four in registers, five on the stack
type DrawDefinitionFn = extern "system" fn(usize, usize, usize, usize, usize, usize, usize, usize, usize);

static SELECTION_FLIP_FN: FnSlot<SelectionFlipFn> = FnSlot::new();
static MIRROR_BITS_FN: FnSlot<MirrorBitsFn> = FnSlot::new();
static COPY_POSITION_FN: FnSlot<CopyPositionFn> = FnSlot::new();
static OUTLINE_FN: FnSlot<OutlineFn> = FnSlot::new();
static DRAW_DEFINITION_FN: FnSlot<DrawDefinitionFn> = FnSlot::new();

/// The placement matrix while [`with_copy_matrices`] has swapped the corrected copy's in.
static SWAPPED_OUT: Mutex<Option<M3>> = Mutex::new(None);
/// The editor drawing the symmetry preview, stored by [`preview_draw_thunk`] for
/// [`preview_draw_hook`].
static PREVIEW_EDITOR: AtomicUsize = AtomicUsize::new(0);

/// Mirroring matrix `m` along world axis `axis` (`< 3`) the right way: the game mirrors local
/// axis `k` (returned as its mirror bit) and the matrix becomes the returned one.
///
/// Negating column `axis` alone would do it, but leaves a negative determinant, which the game
/// renders inside out. So the game mirrors local axis `k` itself (swapping in the pre-mirrored
/// definition variant, with correct winding), and row `k` is negated as well as the column:
/// row `k` and the game's mirror cancel out, leaving the world-axis flip with the determinant's
/// sign unchanged. `k` is the local axis most aligned with `axis`, so a plain rotation stays a
/// plain rotation (and comes out the same as the game's mirror).
#[must_use]
pub(crate) fn world_flip(m: &M3, axis: usize) -> (u8, M3) {
    let axis = axis.min(2);
    let k = aligned_axis(m, axis);
    let mut out = *m;
    negate_row_and_column(&mut out, k, axis);
    (1 << k, out)
}

/// The local axis [`world_flip`] mirrors: the first row with the largest entry in column `axis`.
fn aligned_axis(m: &M3, axis: usize) -> usize {
    (0..3).fold(0, |best, r| {
        if m[r * 3 + axis].unsigned_abs() > m[best * 3 + axis].unsigned_abs() { r } else { best }
    })
}

/// Negates row `row` and column `col` of a 3x3 matrix (their shared entry twice, so it stays).
fn negate_row_and_column<T: Copy + std::ops::Neg<Output = T>>(m: &mut [T; 9], row: usize, col: usize) {
    for i in 0..3 {
        m[i * 3 + col] = -m[i * 3 + col];
        m[row * 3 + i] = -m[row * 3 + i];
    }
}

/// Where the game, mirroring matrix `m` along `axis`, ends up somewhere other than
/// [`world_flip`]: the local mirror bit and the matrix it should have used instead.
///
/// Compares where the local axes end up (mirror signs times rows), not the bits and matrix: a
/// matrix with nothing along `axis` comes out the same either way, though not identically.
fn correction(m: &M3, axis: usize) -> Option<(u8, M3)> {
    fn placed(bits: u8, m: &M3) -> M3 {
        std::array::from_fn(|i| if bits & (1 << (i / 3)) != 0 { m[i].saturating_neg() } else { m[i] })
    }
    let game = vehicle::game_mirror_bits(m, axis);
    let (bit, flipped) = world_flip(m, axis);
    (placed(game, m) != placed(bit, &flipped)).then_some((bit, flipped))
}

/// The symmetry axis (0 = X, 1 = Y, 2 = Z), if symmetry placement is on.
///
/// # Safety
/// `editor` must be a live editor.
unsafe fn symmetry_axis(editor: usize) -> Option<usize> {
    match usize::try_from(rd::<i32>(editor + editor::off::ED_SYMMETRY).wrapping_sub(1)) {
        Ok(axis @ 0..=2) => Some(axis),
        _ => None,
    }
}

/// The placement matrix symmetry copies are made from (the real one, also while
/// [`with_copy_matrices`] has swapped it), and how the copy should be corrected, if it needs to be.
///
/// # Safety
/// `editor` must be a live editor.
unsafe fn copy_correction(editor: usize) -> Option<CopyCorrection> {
    let axis = symmetry_axis(editor)?;
    let swapped = *SWAPPED_OUT.lock().unwrap_or_else(PoisonError::into_inner);
    let m = swapped.unwrap_or_else(|| rd(editor + editor::off::ED_PLACE_MAT_PREV));
    let (bit, flipped) = correction(&m, axis)?;
    Some(CopyCorrection { m, bit, flipped, axis, local: aligned_axis(&m, axis) })
}

/// How a symmetry copy of the placement should be corrected (see [`copy_correction`]).
struct CopyCorrection {
    /// the placement matrix
    m: M3,
    /// mirror bit of the local axis the game should mirror
    bit: u8,
    /// the copy's matrix
    flipped: M3,
    /// the symmetry axis, and the local axis the bit is for: `flipped` is `m` with row `local`
    /// and column `axis` negated (also for the float matrices)
    axis: usize,
    local: usize,
}

/// Runs `f` with the corrected symmetry copy's matrix in place of the placement's (both the
/// integer one and the float one previews are drawn with), for game code that works out the copy
/// from them. Just runs `f` if there's nothing to correct.
///
/// # Safety
/// `editor` must be a live editor, and this must run on the game's thread.
unsafe fn with_copy_matrices<R>(editor: usize, f: impl FnOnce() -> R) -> R {
    let Some(c) = (if ok(editor) { copy_correction(editor) } else { None }) else {
        return f();
    };
    let m = c.m;
    let mf: [f32; 9] = rd(editor + editor::off::ED_PLACE_MATF);
    let mut mf_flipped = mf;
    negate_row_and_column(&mut mf_flipped, c.local, c.axis);
    *SWAPPED_OUT.lock().unwrap_or_else(PoisonError::into_inner) = Some(m);
    wr(editor + editor::off::ED_PLACE_MAT_PREV, c.flipped);
    wr(editor + editor::off::ED_PLACE_MATF, mf_flipped);
    let out = f();
    wr(editor + editor::off::ED_PLACE_MAT_PREV, m);
    wr(editor + editor::off::ED_PLACE_MATF, mf);
    *SWAPPED_OUT.lock().unwrap_or_else(PoisonError::into_inner) = None;
    out
}

/// Before the selection tool's flip: set up each component the game would mirror wrongly so that
/// what the game then does lands on the right result.
///
/// The game XORs [`vehicle::game_mirror_bits`] into the component's mirror bits, keeps the
/// matrix, then rebuilds voxels and meshes from them. The bits only depend on which matrix
/// entries are zero, which [`world_flip`] doesn't change, so pre-mirroring by `game ^ bit` and
/// writing the flipped matrix first gives exactly the world flip, with the rebuilds done on it.
/// (The game sets the logic object's mirror state from the final definition, so it stays right.)
extern "system" fn selection_flip_hook(editor: usize, axis: i32) {
    if let Ok(axis @ 0..=2) = usize::try_from(axis) {
        // SAFETY: the game calls this with its live editor, whose selection is live.
        unsafe { prepare_selection_flip(editor, axis) };
    }
    SELECTION_FLIP_FN.get()(editor, axis);
}

/// # Safety
/// `editor` must be a live editor, and this must run on the game's thread.
unsafe fn prepare_selection_flip(editor: usize, axis: usize) {
    if !ok(editor) {
        return;
    }
    let Some(bodies) = Ring::at(rd(editor + editor::off::ED_SELECTION)).filter(|r| r.len() <= MAX_BODIES) else {
        return;
    };
    for body in bodies.ptrs() {
        if !ok(body) {
            continue;
        }
        let Some(comps) = Ring::at(body + vehicle::off::BODY_COMPONENTS).filter(|r| r.len() <= MAX_COMPONENTS) else {
            continue;
        };
        for comp in comps.ptrs() {
            if !ok(comp) {
                continue;
            }
            let def: usize = rd(comp + vehicle::off::COMP_DEF);
            if !ok(def) {
                continue;
            }
            let m: M3 = rd(comp + vehicle::off::COMP_MAT);
            let Some((bit, flipped)) = correction(&m, axis) else { continue };
            let game = vehicle::game_mirror_bits(&m, axis);
            let bits = rd::<u8>(def + vehicle::off::DEF_MIRROR) ^ game ^ bit;
            let Some(variant) = vehicle::mirror_variant(def, bits) else { continue };
            wr(comp + vehicle::off::COMP_DEF, variant);
            wr(comp + vehicle::off::COMP_MAT, flipped);
        }
    }
}

/// Called from the patched placement code (see `matrix_copy_injection`) in place of copying the
/// placement matrix into a component it just created. Does that copy, then fixes the component up
/// if it's a symmetry copy the game mirrored wrongly. Returns `comp`, which the game expects in
/// RAX afterwards.
extern "system" fn placement_matrix_hook(editor: usize, comp: usize) -> usize {
    if ok(editor) && ok(comp) {
        // SAFETY: the game calls this with its live editor and the component it just created.
        unsafe {
            let m: M3 = rd(editor + editor::off::ED_PLACE_MAT_PREV);
            wr(comp + vehicle::off::COMP_MAT, m);
            fix_symmetry_copy(editor, comp);
        }
    }
    comp
}

/// If `comp` is a symmetry copy that needs correcting, give it the copy's matrix. Its definition
/// variant is already the corrected one ([`mirror_bits_hook`] picked it).
///
/// It's told apart from the original by its definition: the original gets the placing one, the
/// copy the mirrored variant.
///
/// # Safety
/// `editor` must be a live editor and `comp` a new component, not yet added to its body.
unsafe fn fix_symmetry_copy(editor: usize, comp: usize) {
    let Some(c) = copy_correction(editor) else { return };
    let placing: usize = rd(editor + editor::off::ED_PLACE_DEF);
    let def: usize = rd(comp + vehicle::off::COMP_DEF);
    if !ok(placing) || def == placing {
        return;
    }
    let want = vehicle::mirror_variant(placing, rd::<u8>(placing + vehicle::off::DEF_MIRROR) ^ c.bit);
    if want == Some(def) {
        wr(comp + vehicle::off::COMP_MAT, c.flipped);
    }
}

/// The symmetry copy's mirror bits: the corrected ones where the game's would be wrong, so every
/// place the game makes, previews or checks the copy gets the right definition variant.
extern "system" fn mirror_bits_hook(editor: usize, def: usize) -> u8 {
    let game = MIRROR_BITS_FN.get()(editor, def);
    if !ok(editor) || !ok(def) {
        return game;
    }
    // SAFETY: the game calls this with its live editor and a definition.
    unsafe {
        match copy_correction(editor) {
            Some(c) => rd::<u8>(def + vehicle::off::DEF_MIRROR) ^ c.bit,
            None => game,
        }
    }
}

/// Where the symmetry copy goes: the game looks for the body it attaches to from the copy's
/// surfaces and the placement matrix, so give it the copy's.
extern "system" fn copy_position_hook(editor: usize, def: usize, group: usize, pos: usize, pos2: usize, out: usize) -> usize {
    // SAFETY: the game calls this on its thread with its live editor.
    unsafe { with_copy_matrices(editor, || COPY_POSITION_FN.get()(editor, def, group, pos, pos2, out)) }
}

/// A placement preview's outline: for the symmetry copy (not drawn with the placing definition),
/// draw it with the copy's matrices.
#[allow(clippy::too_many_arguments)]
extern "system" fn outline_hook(editor: usize, a2: usize, a3: usize, tf: usize, pos: usize, def: usize, group: usize, flag: usize) {
    let original = OUTLINE_FN.get();
    // SAFETY: the game calls this on its thread with its live editor.
    unsafe {
        if ok(editor) && def != rd::<usize>(editor + editor::off::ED_PLACE_DEF) {
            with_copy_matrices(editor, || original(editor, a2, a3, tf, pos, def, group, flag));
        } else {
            original(editor, a2, a3, tf, pos, def, group, flag);
        }
    }
}

/// Entered from the patched symmetry preview (see `preview_injection`) in place of
/// `MOV RCX,RBX; CALL draw_definition; MOV RAX,[R14 + 0xe28]`. Not a normal function: it reads
/// RBX and R14 of the game's frame. Stores the editor (R14), puts the definition (RBX) in RCX as
/// the replaced code did, and jumps to [`preview_draw_hook`] with the game's stack arguments where
/// `draw_definition` expects them; that returns to the game with RAX set like the replaced load.
#[unsafe(naked)]
extern "system" fn preview_draw_thunk() {
    naked_asm!(
        "mov qword ptr [rip + {editor}], r14",
        "mov rcx, rbx",
        "jmp {hook}",
        editor = sym PREVIEW_EDITOR,
        hook = sym preview_draw_hook,
    );
}

/// Draws the symmetry copy's preview with the copy's rotation, then returns what the game loads
/// next (the "draw logic nodes" flag pointer).
#[allow(clippy::too_many_arguments)]
extern "system" fn preview_draw_hook(def: usize, ctx: usize, list: usize, transform: usize, a5: usize, a6: usize, a7: usize, a8: usize, a9: usize) -> usize {
    let editor = PREVIEW_EDITOR.load(Ordering::Acquire);
    // SAFETY: the thunk stored the game's live editor; `transform` is the preview's f64 4x4.
    unsafe {
        if ok(editor) && ok(transform) {
            correct_preview_rotation(editor, transform);
        }
        DRAW_DEFINITION_FN.get()(def, ctx, list, transform, a5, a6, a7, a8, a9);
        rd(editor + editor::off::ED_PREVIEW_NODES)
    }
}

/// The preview's rotation rows are the placement's float matrix times the vehicle's rotation
/// (row `i` = local axis `i` in the world). Make them the copy's: the same with row `local` and
/// column `axis` of the float matrix negated. Only if they really are that product, so nothing
/// else is ever touched.
///
/// # Safety
/// `editor` must be a live editor and `transform` the preview's row-major f64 4x4.
unsafe fn correct_preview_rotation(editor: usize, transform: usize) {
    let Some(c) = copy_correction(editor) else { return };
    let vehicle: usize = rd(editor + editor::off::ED_VEHICLE);
    if !ok(vehicle) {
        return;
    }
    let v: [f64; 16] = rd(vehicle + vehicle::off::VEHICLE_TF);
    let mf: [f32; 9] = rd(editor + editor::off::ED_PLACE_MATF);
    let mf = mf.map(f64::from);
    let product = |m: &[f64; 9]| -> [f64; 9] {
        std::array::from_fn(|i| (0..3).map(|j| m[(i / 3) * 3 + j] * v[j * 4 + i % 3]).sum())
    };
    let mut r: [f64; 16] = rd(transform);
    let expected = product(&mf);
    let matches = (0..9).all(|i| (r[(i / 3) * 4 + i % 3] - expected[i]).abs() <= 1e-3 * (1.0 + expected[i].abs()));
    if !matches {
        return;
    }
    let mut flipped = mf;
    negate_row_and_column(&mut flipped, c.local, c.axis);
    let corrected = product(&flipped);
    for (i, value) in corrected.iter().enumerate() {
        r[(i / 3) * 4 + i % 3] = *value;
    }
    wr(transform, r);
}

pub struct MirrorFixTweak;

impl TweakConfig for MirrorFixTweak {
    const CONFIG_ID: &'static str = "mirror_fix_tweak";
}

impl Tweak for MirrorFixTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        builder.set_category(Some("Editor"));

        let selection_flip_addr = aob::SELECTION_FLIP.find(builder.region)?;
        // SAFETY: the pattern matches the entry of `FUN_140809170(editor, axis)`.
        let selection_flip_detour = unsafe { SELECTION_FLIP_FN.detour(selection_flip_addr, selection_flip_hook)? };

        // Replace the matrix copies with `RAX = placement_matrix_hook(editor, component)`. They're
        // right after a call, at the same stack depth, so the stack is aligned for ours; the
        // volatile registers are all set again before they're next read, except RAX, which we
        // return. Both have the editor in RSI and the component in RAX.
        let matrix_copy_injection = |aob: &aob::Aob| {
            #[rustfmt::skip]
            let mut inject = vec![
                0x48, 0x8b, 0xce, // MOV  RCX,RSI   (editor)
                0x48, 0x8b, 0xd0, // MOV  RDX,RAX   (component)
                0x48, 0xb8,       // MOV  RAX,imm64
            ];
            inject.extend_from_slice(&(placement_matrix_hook as *const () as usize).to_le_bytes());
            inject.extend_from_slice(&[0xff, 0xd0]); // CALL RAX
            inject.resize(aob::PLACEMENT_MATRIX_COPY_LEN, 0x90); // pad with NOP
            builder.injection(aob, inject, InjectAt::End)
        };
        // a single click's copy, and the copies when placing several at once
        let place_injection = matrix_copy_injection(&aob::PLACE_COMPONENT_MATRIX)?;
        let symmetry_loop_injection = matrix_copy_injection(&aob::SYMMETRY_COPY_MATRIX)?;

        // SAFETY (all three): the patterns match the entries of these functions.
        let mirror_bits_detour =
            unsafe { MIRROR_BITS_FN.detour(aob::SYMMETRY_MIRROR_BITS.find(builder.region)?, mirror_bits_hook)? };
        let copy_position_detour =
            unsafe { COPY_POSITION_FN.detour(aob::SYMMETRY_COPY_POSITION.find(builder.region)?, copy_position_hook)? };
        let outline_detour = unsafe { OUTLINE_FN.detour(aob::PLACEMENT_OUTLINE.find(builder.region)?, outline_hook)? };

        // The symmetry preview's mesh: `MOV RAX,imm64; CALL RAX` into `preview_draw_thunk`,
        // in place of `MOV RCX,RBX; CALL draw_definition; MOV RAX,[R14 + 0xe28]` (see there).
        let preview_injection = builder.injection(
            &aob::SYMMETRY_PREVIEW_DRAW,
            {
                let mut inject = vec![0x48, 0xb8]; // MOV  RAX,imm64
                inject.extend_from_slice(&(preview_draw_thunk as *const () as usize).to_le_bytes());
                inject.extend_from_slice(&[0xff, 0xd0]); // CALL RAX
                inject.resize(aob::SYMMETRY_PREVIEW_DRAW_LEN, 0x90); // pad with NOP
                inject
            },
            InjectAt::EndOffset(-aob::SYMMETRY_PREVIEW_DRAW_TAIL),
        )?;
        // SAFETY: the injection's bytes (not yet applied) start with `MOV RCX,RBX` (3 bytes) and
        // then the call of `draw_definition`.
        unsafe { DRAW_DEFINITION_FN.set(call_target(preview_injection.entry_point + 3)?) };

        builder
            .toggle("Correct Symmetry Mirroring", CORRECT_MIRRORING_DEFAULTS)
            .section(EditSection::Transform)
            .tooltip("If enabled, the copy placed by symmetry placement (and its preview) properly mirrors XML edited components.")
            .config_key("correct_transform_mirroring")
            .injection(place_injection, false)
            .injection(symmetry_loop_injection, false)
            .detour(mirror_bits_detour, false)
            .detour(copy_position_detour, false)
            .detour(outline_detour, false)
            .injection(preview_injection, false)
            .build()?;

        builder
            .toggle("Correct Selection Flip Mirroring", CORRECT_SELECTION_FLIP_DEFAULTS)
            .section(EditSection::Transform)
            .tooltip("If enabled, flipping a selection with the selection tool properly mirrors XML edited components.")
            .config_key("correct_selection_flip_mirroring")
            .detour(selection_flip_detour, false)
            .build()?;

        Ok(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mul(a: &M3, b: &M3) -> M3 {
        let mut out = [0; 9];
        for i in 0..3 {
            for j in 0..3 {
                out[i * 3 + j] = (0..3).map(|t| a[i * 3 + t] * b[t * 3 + j]).sum();
            }
        }
        out
    }

    fn diag(bits: u8) -> M3 {
        let s = |k: u8| if bits & (1 << k) != 0 { -1 } else { 1 };
        [s(0), 0, 0, 0, s(1), 0, 0, 0, s(2)]
    }

    /// The game's mirror bits `s` and matrix `m` together place local axis `k` at `s_k * row_k`;
    /// after the flip that has to be the world-mirrored original, for any starting bits.
    #[test]
    fn world_flip_mirrors_along_the_world_axis() {
        let mut seed = 0x1234_5678_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            i32::try_from(seed % 7).unwrap() - 3
        };
        for _ in 0..5000 {
            let m: M3 = std::array::from_fn(|_| next());
            for axis in 0..3 {
                for bits in 0..8 {
                    let (bit, flipped) = world_flip(&m, axis);
                    let want = mul(&mul(&diag(bits), &m), &diag(1 << axis));
                    assert_eq!(mul(&diag(bits ^ bit), &flipped), want);
                }
            }
        }
    }

    #[test]
    fn plain_rotations_match_the_game() {
        // every signed permutation matrix (plain rotations, and their mirror images)
        for perm in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
            for signs in 0..8 {
                let mut m = [0; 9];
                for (r, &c) in perm.iter().enumerate() {
                    m[r * 3 + c] = if signs & (1 << r) != 0 { -1 } else { 1 };
                }
                for axis in 0..3 {
                    assert!(correction(&m, axis).is_none(), "{m:?} along {axis}");
                }
            }
        }
    }
}
