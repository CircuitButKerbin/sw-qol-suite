use std::{
    arch::naked_asm,
    sync::{
        atomic::{AtomicBool, AtomicPtr, Ordering},
        Mutex, PoisonError,
    },
};

use crate::i18n::{mark, tr, trf};
use crate::keybinds::{self, Chord, Keybind};
use hudhook::imgui::Key;
use memory_rs::{
    internal::injections::{Inject, Injection},
    internal::memory_region::MemoryRegion,
};
use crate::internals::aob;

use crate::internals::editor::{self, GameStateEditor, Transform};
use crate::internals::vehicle::{self, ComponentBase};

use super::{Defaults, EditSection, InjectAt, Tweak, TweakConfig};
use crate::mem::{call_target, ok, rd, readable, wr, FnSlot};

const EDIT_TRANSFORM_DEFAULTS: Defaults<bool> = Defaults::new(true, false);
const SHIFT_COPY_TRANSFORM_DEFAULTS: Defaults<bool> = Defaults::new(true, false);
const WORLD_MIRROR_KEYS_DEFAULTS: Defaults<bool> = Defaults::new(true, false);

type UpdateQuaternionFn = extern "system" fn(*mut Transform);
type SetPlacingComponentFn = extern "system" fn(*mut GameStateEditor, *mut ());
/// `set_mirror(group, bits)`: mirrors the placement group to `bits` (x=1, y=2, z=4).
type SetPlacementMirrorFn = extern "system" fn(usize, u8);

static UPDATE_QUATERNION_FN: FnSlot<UpdateQuaternionFn> = FnSlot::new();
static SET_PLACING_COMPONENT_FN: FnSlot<SetPlacingComponentFn> = FnSlot::new();
/// Optional: without it the Flip buttons are disabled.
static SET_PLACEMENT_MIRROR_FN: FnSlot<SetPlacementMirrorFn> = FnSlot::new();

/// The editor's placement transform, once the game has updated it (null until then, and again
/// after the editor is destroyed). Set by the game thread, used by the render callback.
static TRANSFORM: AtomicPtr<Transform> = AtomicPtr::new(std::ptr::null_mut());

const KEY_GROUP: &str = mark("Placement Transform");

/// Add 1 to a cell of the placement matrix (subtract with [`DECREMENT`] held), in matrix order.
static CELL_KEYS: [Keybind; 9] = [
    Keybind::press("transform_cell_1_1", KEY_GROUP, mark("Matrix Row 1, Column 1"), Chord::key(Key::Keypad7)),
    Keybind::press("transform_cell_1_2", KEY_GROUP, mark("Matrix Row 1, Column 2"), Chord::key(Key::Keypad8)),
    Keybind::press("transform_cell_1_3", KEY_GROUP, mark("Matrix Row 1, Column 3"), Chord::key(Key::Keypad9)),
    Keybind::press("transform_cell_2_1", KEY_GROUP, mark("Matrix Row 2, Column 1"), Chord::key(Key::Keypad4)),
    Keybind::press("transform_cell_2_2", KEY_GROUP, mark("Matrix Row 2, Column 2"), Chord::key(Key::Keypad5)),
    Keybind::press("transform_cell_2_3", KEY_GROUP, mark("Matrix Row 2, Column 3"), Chord::key(Key::Keypad6)),
    Keybind::press("transform_cell_3_1", KEY_GROUP, mark("Matrix Row 3, Column 1"), Chord::key(Key::Keypad1)),
    Keybind::press("transform_cell_3_2", KEY_GROUP, mark("Matrix Row 3, Column 2"), Chord::key(Key::Keypad2)),
    Keybind::press("transform_cell_3_3", KEY_GROUP, mark("Matrix Row 3, Column 3"), Chord::key(Key::Keypad3)),
];
static RESET_MATRIX: Keybind = Keybind::press("transform_reset", KEY_GROUP, mark("Reset Matrix"), Chord::key(Key::Keypad0));
/// Held with a [`CELL_KEYS`] key to subtract instead of add.
static DECREMENT: Keybind = Keybind::hold("transform_decrement", KEY_GROUP, mark("Decrement Modifer"), Chord::NONE.alt());
/// Held during the game's Ctrl+Click eyedrop to also copy the component's transform. Read from
/// `hook_ctrl_click`, on the game's thread.
static COPY_TRANSFORM: Keybind =
    Keybind::hold("transform_eyedrop_copy", KEY_GROUP, mark("Eyedrop Transform Modifer"), Chord::NONE.shift());
/// Held with one of the game's mirror keys to mirror along the world axis. Read from
/// `hook_mirror_key`, on the game's thread. The game only compares the mirror key itself, so
/// the handler runs with modifiers held too.
static MIRROR_GLOBALLY: Keybind =
    Keybind::hold("transform_mirror_globally", KEY_GROUP, mark("Global Mirror Modifer"), Chord::NONE.shift());
static FORCE_UPDATE_NEXT_TICK: AtomicBool = AtomicBool::new(false);
static DISABLE_NEXT_TICK: AtomicBool = AtomicBool::new(false);

// Matrix eyedropped via Shift+Ctrl+Click, applied to the placement in constant_render.
static PENDING_MATRIX: Mutex<[i32; 9]> = Mutex::new([1, 0, 0, 0, 1, 0, 0, 0, 1]);
static PENDING_APPLY: AtomicBool = AtomicBool::new(false);

// Whether "Placement Transform Editing" is enabled. "Shift Copies Transform" depends
// on it (it sets TRANSFORM and handles non-orthonormal matrices), so its toggle is
// greyed out when this is off. Initialised to the Placement tweak's default.
static PLACEMENT_EDITING_ENABLED: AtomicBool = AtomicBool::new(EDIT_TRANSFORM_DEFAULTS.default);

/// Called by the shared editor destructor hook (`editor_destructor.rs`): the placement
/// transform lives in the editor, so forget it.
pub(crate) fn on_editor_destroyed(_editor: usize) {
    TRANSFORM.store(std::ptr::null_mut(), Ordering::Release);
}

fn transform() -> Option<*mut Transform> {
    let tr = TRANSFORM.load(Ordering::Acquire);
    (!tr.is_null()).then_some(tr)
}

pub struct TransformEditTweak {
    disable_quaternion_slerp: bool,
    disable_quaternion_slerp_injection: Injection,
    /// None when another mod already guards the loop (see [`step_count_guarded`]).
    safety_check_inject: Option<Injection>,
}

impl TransformEditTweak {
    fn check_orthonormal(&mut self, matrix: &[i32; 9]) {
        let orthonormal = is_orthonormal(matrix);
        if orthonormal == self.disable_quaternion_slerp {
            self.disable_quaternion_slerp = !self.disable_quaternion_slerp;
            if self.disable_quaternion_slerp {
                self.disable_quaternion_slerp_injection.inject();
                if let Some(inject) = &mut self.safety_check_inject {
                    inject.inject();
                }
            } else {
                self.disable_quaternion_slerp_injection.remove_injection();
                if let Some(inject) = &mut self.safety_check_inject {
                    inject.remove_injection();
                }
                Self::force_update_quaternion();
            }
        }
    }

    fn reset_transform(&mut self) {
        if let Some(tr) = transform() {
            #[allow(clippy::cast_precision_loss)]
            unsafe {
                (*tr).rotation_mat3i_cur = [1, 0, 0, 0, 1, 0, 0, 0, 1];
                (*tr).rotation_mat3i_prev = (*tr).rotation_mat3i_cur;
                (*tr).rotation_mat3f_cur = (*tr).rotation_mat3i_cur.map(|i| i as _);
                self.check_orthonormal(&(*tr).rotation_mat3i_cur);
                Self::force_update_quaternion();
            }
        }
    }

    fn force_update_quaternion() {
        if let (Some(update_quaternion), Some(tr)) = (UPDATE_QUATERNION_FN.try_get(), transform()) {
            update_quaternion(tr);
        }
    }
}

impl TweakConfig for TransformEditTweak {
    const CONFIG_ID: &'static str = "transform_edit_tweak";
}

impl Tweak for TransformEditTweak {
    #[allow(clippy::too_many_lines)]
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        builder.set_category(Some("Editor"));

        let update_quaternion_detour = unsafe {
            extern "system" fn update_quaternion_hook(tr: *mut Transform) {
                unsafe {
                    UPDATE_QUATERNION_FN.get()(tr);

                    #[allow(clippy::cast_precision_loss)]
                    if !is_orthonormal(&(*tr).rotation_mat3i_cur) {
                        (*tr).rotation_mat3f_cur = (*tr).rotation_mat3i_cur.map(|i| i as _);
                    }
                    TRANSFORM.store(tr, Ordering::Release);
                }
            }

            // update quaternion function
            let update_quaternion_fn_addr = aob::UPDATE_QUATERNION.find(builder.region)?;

            // enabled by the "Placement Transform Editing" toggle
            UPDATE_QUATERNION_FN.detour(update_quaternion_fn_addr, update_quaternion_hook)?
        };

        #[rustfmt::skip]
        let disable_quaternion_slerp_injection = builder.injection(
            // call that sets display matrix to interpolated quaternion
            &aob::QUATERNION_SLERP_COPY,
            // NOP the CALL
            vec![0x90; 5],
            InjectAt::End,
        )?;

        // EAX here ends up being an increment count for a loop
        // but some matrices cause it to calculate 0 so the loop hangs

        let safety_check_inject = if step_count_guarded(builder.region) {
            crate::log::line("transform edit: another mod already guards the placement loop; using its guard");
            None
        } else {
            let mut inject = builder
                .injection(
                    &aob::ROTATION_STEP_COUNT,
                    {
                        // CALL safety_check
                        let mut inject = vec![0xff, 0x15, 0x02, 0x00, 0x00, 0x00, 0xeb, 0x08];
                        inject.extend_from_slice(&(safety_check as *const () as usize).to_le_bytes());
                        // pad with NOP
                        inject.resize(aob::ROTATION_STEP_COUNT.size(), 0x90);
                        inject
                    },
                    InjectAt::Start,
                )?;
            inject.inject();
            Some(inject)
        };


        #[rustfmt::skip]
        let hook_ctrl_click_injection = builder
            .injection(
                &aob::CTRL_CLICK_EYEDROP,
                {
                    let mut inject = vec![
                        0x48, 0x8b, 0xd6, // MOV  RDX,RSI   (editor)
                        0x48, 0xb8,       // MOV  RAX,imm64
                    ];
                    inject.extend_from_slice(&(hook_ctrl_click as *const () as usize).to_le_bytes());
                    inject.extend_from_slice(&[0xff, 0xd0]); // CALL RAX
                    // exactly the 15 bytes of the pattern: the game's code after the call (which
                    // reloads RCX) runs as before, so nothing of it is replayed here
                    debug_assert_eq!(inject.len(), aob::CTRL_CLICK_EYEDROP.size());
                    inject
                },
                InjectAt::Start,
            )?;

        // SAFETY: the pattern (not yet overwritten by the injection) ends with
        // `CALL set_placing_component`, so that's where the call is.
        unsafe {
            let call = hook_ctrl_click_injection.entry_point + aob::CTRL_CLICK_EYEDROP.size() - 5;
            SET_PLACING_COMPONENT_FN.set(call_target(call)?);
        }

        builder
            .toggle("Placement Transform Editing", EDIT_TRANSFORM_DEFAULTS)
            .section(EditSection::Transform)
            .tooltip("If enabled, allows editing the placement transform.\nA grid of numbers allow you to edit the 3x3 rotation matrix of the component being placed (same as in xml).\nYou can also increment (or hold Alt to decrement) using Numpad 1-9 (make sure NumLock is on).\nNumpad 0 resets the matrix. These keys can be changed in Keybinds.\n(You may have to rotate a component in-editor once before it works)")
            .config_key("placement_transform_editing")
            .detour(update_quaternion_detour, false)
            .on_value_changed(|enabled| {
                PLACEMENT_EDITING_ENABLED.store(enabled, Ordering::Release);
                if !enabled {
                    FORCE_UPDATE_NEXT_TICK.store(true, Ordering::Release);
                    DISABLE_NEXT_TICK.store(true, Ordering::Release);
                }
            })
            .build()?;

        builder
            .toggle("Shift Copies Transform", SHIFT_COPY_TRANSFORM_DEFAULTS)
            .section(EditSection::Transform)
            .tooltip("If enabled, holding Shift while using Ctrl+Click to eyedrop component will copy the component's transform.\nShift can be changed in Keybinds.\nRequires Placement Transform Editing to be enabled.")
            .config_key("shift_copies_transform")
            .injection(hook_ctrl_click_injection, false)
            .disabled_when(|| !PLACEMENT_EDITING_ENABLED.load(Ordering::Acquire))
            .build()?;


        // only the Flip buttons need it, so don't fail the tweak without it
        if let Ok(addr) = aob::SET_PLACEMENT_MIRROR.find(builder.region) {
            // SAFETY: the pattern matches the entry of `set_mirror(group, bits)`.
            unsafe { SET_PLACEMENT_MIRROR_FN.set(addr) };

            // The mirror keys: replace each handler's body (everything after "was the key just
            // pressed") with `hook_mirror_key(editor, axis)`. The body ends in a call at the
            // same stack depth, so the stack is aligned for ours, and nothing in volatile
            // registers is used after it.
            let mirror_key_injection = |aob: &aob::Aob, axis: u8| {
                #[rustfmt::skip]
                let mut inject = vec![
                    0x48, 0x8b, 0xcf,             // MOV  RCX,RDI   (editor)
                    0xba, axis, 0x00, 0x00, 0x00, // MOV  EDX,axis
                    0x48, 0xb8,                   // MOV  RAX,imm64
                ];
                inject.extend_from_slice(&(hook_mirror_key as *const () as usize).to_le_bytes());
                inject.extend_from_slice(&[0xff, 0xd0]); // CALL RAX
                inject.resize(aob.size(), 0x90); // pad with NOP
                builder.injection(aob, inject, InjectAt::Start)
            };
            // optional too: without them Shift+key just does the game's mirror
            let injections = [(&aob::MIRROR_KEY_X, 0), (&aob::MIRROR_KEY_Y, 1), (&aob::MIRROR_KEY_Z, 2)]
                .into_iter()
                .map(|(aob, axis)| mirror_key_injection(aob, axis))
                .collect::<anyhow::Result<Vec<_>>>();
            match injections {
                Ok(injections) => {
                    let mut toggle = builder
                        .toggle("Shift Mirrors Globally", WORLD_MIRROR_KEYS_DEFAULTS)
                        .section(EditSection::Transform)
                        .tooltip("Holding Shift while using mirror keys mirrors the transform globally.\nShift can be changed in Keybinds.\nRequires Placement Transform Editing to be enabled.")
                        .config_key("shift_mirror_keys_flip_world_axes")
                        .disabled_when(|| !PLACEMENT_EDITING_ENABLED.load(Ordering::Acquire));
                    for injection in injections {
                        toggle = toggle.injection(injection, false);
                    }
                    toggle.build()?;
                },
                Err(e) => hudhook::tracing::warn!("transform edit: {e}; the mirror keys won't flip world axes"),
            }
        }

        // shared with the connection overlay; see editor_destructor.rs. Last, so a failure
        // above can't leave a user that's never released.
        super::editor_destructor::acquire(builder.region)?;

        let mut binds: Vec<&'static Keybind> = CELL_KEYS.iter().collect();
        binds.extend([&RESET_MATRIX, &DECREMENT, &COPY_TRANSFORM, &MIRROR_GLOBALLY]);
        keybinds::register(&binds);

        Ok(Self {
            disable_quaternion_slerp: false,
            disable_quaternion_slerp_injection,
            safety_check_inject,
        })
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        self.reset_transform();
        super::editor_destructor::release()?;

        Ok(())
    }

    fn render_tool(&mut self, ui: &hudhook::imgui::Ui, tool: super::EditorTool) -> anyhow::Result<()> {
        if tool == super::EditorTool::PlacementTransform {
            ui.text(tr("Placement Transform"));
            if ui.is_item_hovered() {
                ui.tooltip_text(trf(
                    "These numbers represent the rotation matrix of the component being placed (same as in XML).\nEach has a key that increments it (or decrements, with {} held); {} resets the matrix.\nSee Keybinds (Numpad by default: make sure NumLock is on).",
                    &[&DECREMENT.display(), &RESET_MATRIX.display()],
                ));
            }
            if transform().is_none() {
                ui.text_disabled(if PLACEMENT_EDITING_ENABLED.load(Ordering::Acquire) {
                    tr("Rotate a component in the editor once to start.")
                } else {
                    tr("Enable Placement Transform Editing in Edit Tweaks.")
                });
            }
            if let Some(tr) = transform() {
                let mut next = unsafe { (*tr).rotation_mat3i_cur };
                let mut changed = false;
                // left edge of each column's input, so the flip buttons line up under them
                let mut col_x = [0.0f32; 3];

                #[allow(clippy::identity_op)]
                for r in 0..3 {
                    ui.set_next_item_width(80.0);
                    if ui
                        .input_int(format!("{}", r * 3 + 1), &mut next[r * 3 + 0])
                        .build()
                    {
                        changed = true;
                    }
                    col_x[0] = ui.item_rect_min()[0];
                    ui.same_line();
                    ui.set_next_item_width(80.0);
                    if ui
                        .input_int(format!("{}", r * 3 + 2), &mut next[r * 3 + 1])
                        .build()
                    {
                        changed = true;
                    }
                    col_x[1] = ui.item_rect_min()[0];
                    ui.same_line();
                    ui.set_next_item_width(80.0);
                    if ui
                        .input_int(format!("{}", r * 3 + 3), &mut next[r * 3 + 2])
                        .build()
                    {
                        changed = true;
                    }
                    col_x[2] = ui.item_rect_min()[0];
                }
                // Flip buttons, one under each column: mirror along that world axis.
                let can_flip = SET_PLACEMENT_MIRROR_FN.try_get().is_some();
                let labels = [crate::i18n::tr("Flip X"), crate::i18n::tr("Flip Y"), crate::i18n::tr("Flip Z")];
                let disabled = ui.begin_disabled(!can_flip);
                for (c, label) in labels.iter().enumerate() {
                    if c > 0 {
                        ui.same_line();
                        let y = ui.cursor_screen_pos()[1];
                        ui.set_cursor_screen_pos([col_x[c], y]);
                    }
                    if ui.button_with_size(format!("{label}###flip{c}"), [80.0, 0.0]) {
                        // SAFETY: `tr` is the live editor's placement transform (cleared when
                        // the editor is destroyed), and this runs on the game's thread.
                        let editor = (tr as usize).wrapping_sub(editor::off::ED_PLACE_TRANSFORM);
                        if let Some(flipped) = unsafe { flip_world_axis(editor, &next, c) } {
                            next = flipped;
                            changed = true;
                        }
                    }
                    if ui.is_item_hovered_with_flags(hudhook::imgui::ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
                        ui.tooltip_text(if can_flip {
                            crate::i18n::tr("Mirror the component across this global axis.")
                        } else {
                            crate::i18n::tr("Unavailable: couldn't find the game's mirror function.")
                        });
                    }
                }
                drop(disabled);

                if changed {
                    #[allow(clippy::cast_precision_loss)]
                    unsafe {
                        (*tr).rotation_mat3i_cur = next;
                        (*tr).rotation_mat3i_prev = (*tr).rotation_mat3i_cur;
                        (*tr).rotation_mat3f_cur = next.map(|i| i as _);
                    }
                }

                self.check_orthonormal(&next);
            }
        }

        Ok(())
    }

    fn constant_render(&mut self, ui: &hudhook::imgui::Ui) -> anyhow::Result<()> {
        let mut update = |idx: u8, add: i32| {
            if let Some(tr) = transform() {
                #[allow(clippy::cast_precision_loss)]
                unsafe {
                    (*tr).rotation_mat3i_cur[idx as usize] =
                        (*tr).rotation_mat3i_cur[idx as usize].saturating_add(add);
                    (*tr).rotation_mat3i_prev = (*tr).rotation_mat3i_cur;
                    (*tr).rotation_mat3f_cur = (*tr).rotation_mat3i_cur.map(|i| i as _);
                    self.check_orthonormal(&(*tr).rotation_mat3i_cur);
                }
            }
        };

        let add = if DECREMENT.held() { -1 } else { 1 };

        #[allow(clippy::cast_possible_truncation)] // nine cells
        if let Some(idx) = CELL_KEYS.iter().position(|key| key.repeated_with(ui, &DECREMENT)) {
            update(idx as u8, add);
        } else if RESET_MATRIX.repeated(ui) {
            self.reset_transform();
        }

        // Apply a matrix queued by a Shift+Ctrl+Click eyedrop, using the exact same
        // path as the numpad editing above (which correctly handles non-orthonormal /
        // stretched matrices). Only consume it once the placement transform exists.
        if PENDING_APPLY.load(Ordering::Acquire) {
            if let Some(tr) = transform() {
                #[allow(clippy::cast_precision_loss)]
                unsafe {
                    let m = *PENDING_MATRIX.lock().unwrap_or_else(PoisonError::into_inner);
                    (*tr).rotation_mat3i_cur = m;
                    (*tr).rotation_mat3i_prev = m;
                    self.check_orthonormal(&m);
                    // Refresh the quaternion so the placement ghost shows the copied
                    // rotation/mirror (the ghost's orientation is driven by it). This
                    // orthonormalises rotation_mat3f_cur, so for a non-orthonormal
                    // (stretched/mirrored) matrix restore it from the int matrix
                    // afterwards - exactly like update_quaternion_hook does.
                    Self::force_update_quaternion();
                    if !is_orthonormal(&m) {
                        (*tr).rotation_mat3f_cur = m.map(|i| i as _);
                    }
                }
                PENDING_APPLY.store(false, Ordering::Release);
            }
        }

        if let Some(tr) = transform() {
            unsafe {
                self.check_orthonormal(&(*tr).rotation_mat3i_cur);
            }
        }

        if FORCE_UPDATE_NEXT_TICK.load(Ordering::Acquire) {
            FORCE_UPDATE_NEXT_TICK.store(false, Ordering::Release);

            if let Some(tr) = transform() {
                #[allow(clippy::cast_precision_loss)]
                unsafe {
                    (*tr).rotation_mat3i_prev = (*tr).rotation_mat3i_cur;
                    (*tr).rotation_mat3f_cur = (*tr).rotation_mat3i_cur.map(|i| i as _);
                    self.check_orthonormal(&(*tr).rotation_mat3i_cur);
                }
            }
            Self::force_update_quaternion();
        }

        if DISABLE_NEXT_TICK.load(Ordering::Acquire) {
            DISABLE_NEXT_TICK.store(false, Ordering::Release);
            self.reset_transform();
            TRANSFORM.store(std::ptr::null_mut(), Ordering::Release);
        }

        Ok(())
    }
}

/// Mirrors the placement along world axis `axis` (the matrix's column `axis`), returning the new
/// matrix for the caller to write. See [`super::mirror_fix::world_flip`] for how.
///
/// # Safety
/// `editor` must be a live editor, and this must run on the game's thread.
unsafe fn flip_world_axis(editor: usize, matrix: &[i32; 9], axis: usize) -> Option<[i32; 9]> {
    let set_mirror = SET_PLACEMENT_MIRROR_FN.try_get()?;
    if axis > 2 || !ok(editor) {
        return None;
    }
    let def: usize = rd(editor + editor::off::ED_PLACE_DEF);
    if !ok(def) {
        return None;
    }
    let (bit, flipped) = super::mirror_fix::world_flip(matrix, axis);

    // what the mirror key does (FUN_1407f50ef..): swap the definition variant, then the group
    let variant = vehicle::mirror_variant(def, rd::<u8>(def + vehicle::off::DEF_MIRROR) ^ bit)?;
    wr(editor + editor::off::ED_PLACE_DEF, variant);
    let group = editor + editor::off::ED_PLACE_GROUP;
    set_mirror(group, rd::<u8>(group + editor::off::GROUP_MIRROR) ^ bit);
    Some(flipped)
}

/// What the game's mirror key does: mirror the placement along its own local axis `axis`, before
/// the transform.
///
/// # Safety
/// `editor` must be a live editor, and this must run on the game's thread.
unsafe fn mirror_local_axis(editor: usize, axis: usize) {
    let Some(set_mirror) = SET_PLACEMENT_MIRROR_FN.try_get() else { return };
    if axis > 2 || !ok(editor) {
        return;
    }
    let def: usize = rd(editor + editor::off::ED_PLACE_DEF);
    if !ok(def) {
        return;
    }
    let bit = 1u8 << axis;
    let Some(variant) = vehicle::mirror_variant(def, rd::<u8>(def + vehicle::off::DEF_MIRROR) ^ bit) else { return };
    wr(editor + editor::off::ED_PLACE_DEF, variant);
    let group = editor + editor::off::ED_PLACE_GROUP;
    set_mirror(group, rd::<u8>(group + editor::off::GROUP_MIRROR) ^ bit);
}

/// Called from the patched mirror key handlers (see `mirror_key_injection`) in place of the
/// game's mirror, with the editor and the key's axis (0 = X, 1 = Y, 2 = Z) as arguments.
///
/// With Shift held (the game only compares the key, so Shift+key still lands here), does the
/// world-axis flip, as long as Placement Transform Editing is on (it's what makes the resulting
/// matrices work). Otherwise the game's own mirror.
extern "system" fn hook_mirror_key(editor: usize, axis: u32) {
    let axis = axis as usize;
    let shift = MIRROR_GLOBALLY.held();
    // SAFETY: the game calls this from its key handler with its live editor.
    unsafe {
        if shift && PLACEMENT_EDITING_ENABLED.load(Ordering::Acquire) && ok(editor) {
            #[allow(clippy::ptr_as_ptr)]
            let tr = (editor + editor::off::ED_PLACE_TRANSFORM) as *mut Transform;
            if let Some(m) = flip_world_axis(editor, &(*tr).rotation_mat3i_cur, axis) {
                #[allow(clippy::cast_precision_loss)]
                {
                    (*tr).rotation_mat3i_cur = m;
                    (*tr).rotation_mat3i_prev = m;
                    (*tr).rotation_mat3f_cur = m.map(|i| i as _);
                }
                return;
            }
        }
        mirror_local_axis(editor, axis);
    }
}

fn is_orthonormal(matrix: &[i32; 9]) -> bool {
    fn dot(a: &[i32], b: &[i32]) -> i32 {
        a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
    }

    fn magnitude_sq(v: &[i32]) -> i32 {
        dot(v, v)
    }

    fn det(matrix: &[i32; 9]) -> i32 {
        matrix[0] * (matrix[4] * matrix[8] - matrix[7] * matrix[5])
            - matrix[1] * (matrix[3] * matrix[8] - matrix[5] * matrix[6])
            + matrix[2] * (matrix[3] * matrix[7] - matrix[4] * matrix[6])
    }

    let col1 = [matrix[0], matrix[3], matrix[6]];
    let col2 = [matrix[1], matrix[4], matrix[7]];
    let col3 = [matrix[2], matrix[5], matrix[8]];

    let is_normalized =
        magnitude_sq(&col1) == 1 && magnitude_sq(&col2) == 1 && magnitude_sq(&col3) == 1;
    let is_orthogonal = dot(&col1, &col2) == 0 && dot(&col1, &col3) == 0 && dot(&col2, &col3) == 0;
    let is_det_positive = det(matrix) >= 0;

    is_normalized && is_orthogonal && is_det_positive
}

/// Whether another mod already keeps all three increment counts at 1 or more, as
/// [`safety_check`] does. Any other change of that code doesn't count: without a guard, placing
/// a component with some matrices hangs the game.
fn step_count_guarded(region: &MemoryRegion) -> bool {
    let Ok(at) = aob::ROTATION_STEP_COUNT_GUARDED.find(region) else { return false };
    aob::ROTATION_STEP_COUNT_GUARD_CALLS.into_iter().all(|offset| {
        let call = at.wrapping_add_signed(offset);
        // SAFETY: the calls are next to the match, in the same function of the game's code, and
        // the target is checked to be readable before it is read.
        unsafe {
            call_target(call).is_ok_and(|guard| {
                readable(guard, aob::STEP_COUNT_GUARD.len())
                    && rd::<[u8; aob::STEP_COUNT_GUARD.len()]>(guard) == aob::STEP_COUNT_GUARD
            })
        }
    })
}

/// Called from the patched increment calculation (see `safety_check_inject`): redoes the
/// instructions the patch replaced, then makes sure the three increments are at least 1.
///
/// Not a normal function: it works on the caller's registers and stack frame, so it's naked
/// (no prologue; the offsets below assume only our return address was pushed).
/// Clobbers ECX and EDX like the code it replaces; EDX is overwritten right after.
#[unsafe(naked)]
extern "system" fn safety_check() {
    naked_asm!(
        // original
        "ADD        EAX,R14D",
        "MOV        ECX,dword ptr [RBP + 0x18]",
        "IMUL       ECX,R9D",
        "ADD        EAX,ECX",
        "CDQ",
        "XOR        EAX,EDX",
        "SUB        EAX,EDX",
        // if eax == 0 { eax = 1; }
        "TEST       EAX,EAX",
        "MOV        EDX,1",
        "CMOVZ      EAX,EDX",
        // save RAX
        "PUSH       RAX",
        // if [RSP + 0x78] == 0 { [RSP + 0x78] = 1 }  (+8 return address, +8 saved RAX)
        "MOV        EAX,[RSP + 0x8 + 0x8 + 0x78]",
        "TEST       EAX,EAX",
        "MOV        EDX,1",
        "CMOVZ      EAX,EDX",
        "MOV        [RSP + 0x8 + 0x8 + 0x78],EAX",
        // if [RBP + -0x68] == 0 { [RBP + -0x68] = 1 }
        "MOV        EAX,[RBP + -0x68]",
        "TEST       EAX,EAX",
        "MOV        EDX,1",
        "CMOVZ      EAX,EDX",
        "MOV        [RBP + -0x68],EAX",
        // restore RAX
        "POP        RAX",
        "RET",
    );
}

/// Called from the patched Ctrl+Click eyedrop (see `hook_ctrl_click_injection`), which leaves
/// the clicked component in RCX and moves the editor into RDX: the first two arguments.
extern "system" fn hook_ctrl_click(component: *mut ComponentBase, editor: *mut GameStateEditor) {
    unsafe {
        #[allow(clippy::ptr_as_ptr)]
        let component_type = (*component).flip_type as *mut *mut ();
        SET_PLACING_COMPONENT_FN.get()(editor, *component_type);

        // If the bind (Shift) is held, queue the eyedropped block's transform matrix. It gets
        // applied to the placement in constant_render via the exact same path as
        // Placement Transform Editing (which is known to handle non-standard /
        // stretched matrices correctly), instead of poking the transform here where
        // the game's update_quaternion would orthonormalise it back to a unit block.
        if COPY_TRANSFORM.held() {
            *PENDING_MATRIX.lock().unwrap_or_else(PoisonError::into_inner) = (*component).matrix;
            PENDING_APPLY.store(true, Ordering::Release);

            // Mirror/flip isn't in the matrix - it's encoded as which "flip_type"
            // variant the block uses (component +0x58, which differs for a mirrored
            // block). Copy that variant into the placement (editor.placing_flip_type)
            // so the ghost/placement is flipped to match.
            (*editor).placing_flip_type = (*component).flip_type;
        }

        // RCX (= the component, used by the next game instruction) is restored by the
        // injection after the call, so we don't touch the stack frame here.
    }
}