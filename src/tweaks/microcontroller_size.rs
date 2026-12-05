use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::internals::aob;
use retour::GenericDetour;

use super::now_ms;
use super::{Defaults, Tweak, TweakConfig, EditSection};
use crate::internals::microcontroller::{self, off, set_bounds, slider_ptr};
use crate::mem::{rd, wr, FnSlot};

// On/off for the unlock. Off by default (opt-in).
const ENABLED_DEFAULTS: Defaults<bool> = Defaults::new(false, false);
// Configurable slider bounds (integers). `vanilla` is the stock game value (1 / 6).
const MIN_DEFAULTS: Defaults<i32> = Defaults::new(1, 1);
const MAX_DEFAULTS: Defaults<i32> = Defaults::new(6, 6);

// Stock grid slider range, restored when the unlock is off / on eject.
const VANILLA_MIN: f32 = 1.0;
const VANILLA_MAX: f32 = 6.0;

// "Fit node grid to size" toggle. On by default: at 6x6 or below it produces the vanilla layout.
const FIT_DEFAULTS: Defaults<bool> = Defaults::new(true, false);

// Live state the detour reads each frame.
static UNLOCKED: AtomicBool = AtomicBool::new(false);
static MIN_SIZE: AtomicI32 = AtomicI32::new(1);
static MAX_SIZE: AtomicI32 = AtomicI32::new(6);

// Last-seen slider objects (singletons, stable address) so we can restore the
// vanilla range when the tweak is ejected/unloaded.
static WIDTH_SLIDER: AtomicUsize = AtomicUsize::new(0);
static LENGTH_SLIDER: AtomicUsize = AtomicUsize::new(0);

// The per-frame microcontroller-editor update function: `void update(this)`
// (fastcall, `this` in RCX). `this + 0xB8` = microprocessor object (null when not
// editing an MC). `this + 0x98` = editor sub-object `O`; the width/length size
// sliders live at:
//   width_slider  = *(*(O + 0x98) + 0x90)
//   length_slider = *(*(O + 0xA0) + 0x90)
// A slider stores min @+0x68 and max @+0x6c (f32). Vanilla grid sliders are 1..6.
type EditorUpdateFn = extern "system" fn(*mut u8, usize, usize, usize);
static EDITOR_UPDATE_FN: FnSlot<EditorUpdateFn> = FnSlot::new();

// ---- Node layout view ("designer") scaling ----
//
// The microcontroller editor's node layout view (`c_ui_vehicle_editor_microprocessor_design_view
// ::designer`) is a fixed 1.12-unit square with an 8x8 tiled grid, so one cell is 0.14 units and
// the microcontroller (drawn one cell in from the corner) fills cells 1..=6. Every size and
// position in it is hard-coded around that 0.14:
//   - `designer_update(designer, ctx, mc)` (FUN_14063e4c0) sets the microcontroller element's
//     position to (0.14, 0.14) and its target size to (w*0.14, l*0.14);
//   - each node button lerps its position to (node.x*0.14, node.z*0.14), size 0.14;
//   - the drag handler (FUN_14063d950) turns the accumulated drag into a cell with `/0.14` and
//     clamps x/z to -1..=6 (so nodes can never be dragged past column/row 6).
// To fit a w x l microcontroller we use V = max(w, l, 6) cells plus the one-cell border, i.e.
// cell = 1.12 / (V + 2) (exactly 0.14 at V = 6), retile the grid to V + 2, and after the game's
// update rewrite the element/button sizes and positions with that cell. The drag handler is
// replaced so it uses the same cell and clamps to -1..=w / -1..=l.
const GRID_SPAN: f32 = 1.12; // 8 vanilla cells
const VANILLA_VIEW_CELLS: u32 = 6;

static FIT_VIEW: AtomicBool = AtomicBool::new(false);
// Set while the view holds non-vanilla sizes, so turning the option off restores them once.
static FIT_DIRTY: AtomicBool = AtomicBool::new(false);
// Current cell size (f32 bits) and microcontroller size, for the drag handler.
static CELL_BITS: AtomicU32 = AtomicU32::new(0x3e0f_5c29); // 0.14
static VIEW_W: AtomicI32 = AtomicI32::new(6);
static VIEW_L: AtomicI32 = AtomicI32::new(6);
// Last designer seen and its vtable, so `uninit` can put the vanilla layout back.
static LAST_DESIGNER: AtomicUsize = AtomicUsize::new(0);
/// When (`now_ms`) the microcontroller editor last ran one of our hooks. The widget pointers we
/// keep are only trusted while this is recent, i.e. while that editor is still open.
static LAST_UPDATE_MS: AtomicU64 = AtomicU64::new(0);
const EDITOR_TIMEOUT_MS: u64 = 500;
static DESIGNER_VTABLE: AtomicUsize = AtomicUsize::new(0);

type DesignerUpdateFn = extern "system" fn(*mut u8, usize, *mut u8);
static DESIGNER_UPDATE_FN: FnSlot<DesignerUpdateFn> = FnSlot::new();
type NodeDragFn = extern "system" fn(*mut u8, usize, usize, f32, f32);
static NODE_DRAG_FN: FnSlot<NodeDragFn> = FnSlot::new();

/// Lays the designer out for `view` cells (plus border) with the microcontroller at `w` x `l`.
unsafe fn layout_designer(designer: usize, w: i32, l: i32, view: u32) {
    #[allow(clippy::cast_precision_loss)]
    let cell = GRID_SPAN / (view + 2) as f32;
    CELL_BITS.store(cell.to_bits(), Ordering::Relaxed);
    VIEW_W.store(w, Ordering::Relaxed);
    VIEW_L.store(l, Ordering::Relaxed);
    microcontroller::layout_designer(designer, w, l, view + 2, cell);
}

#[allow(clippy::struct_field_names)]
pub struct MicrocontrollerSizeTweak {
    // Kept alive so the detour stays installed; dropping it restores the original bytes.
    _detour: GenericDetour<EditorUpdateFn>,
    _designer_detour: GenericDetour<DesignerUpdateFn>,
    _drag_detour: GenericDetour<NodeDragFn>,
}

impl TweakConfig for MicrocontrollerSizeTweak {
    const CONFIG_ID: &'static str = "microcontroller_size_tweak";
}

impl Tweak for MicrocontrollerSizeTweak {
    #[allow(clippy::too_many_lines)]
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        builder.set_category(Some("Editor"));

        let detour = unsafe {
            extern "system" fn editor_update_hook(
                this: *mut u8,
                arg2: usize,
                arg3: usize,
                arg4: usize,
            ) {
                unsafe {
                    if !this.is_null() {
                        let mc = rd::<usize>(this as usize + off::EDITOR_MICROPROCESSOR);
                        let view = rd::<usize>(this as usize + off::EDITOR_VIEW);
                        if mc != 0 && view != 0 {
                            let w = slider_ptr(view, off::VIEW_WIDTH);
                            let l = slider_ptr(view, off::VIEW_LENGTH);
                            WIDTH_SLIDER.store(w, Ordering::Relaxed);
                            LENGTH_SLIDER.store(l, Ordering::Relaxed);
                            LAST_UPDATE_MS.store(now_ms(), Ordering::Relaxed);

                            // When unlocked use our configured range; otherwise the
                            // stock 1..6.
                            let (min, base_max) = if UNLOCKED.load(Ordering::Relaxed) {
                                (MIN_SIZE.load(Ordering::Relaxed), MAX_SIZE.load(Ordering::Relaxed))
                            } else {
                                (1, 6) // stock 1..6
                            };

                            // Never set the max below the microcontroller's current
                            // width/length (mc +0x40 / +0x44), otherwise the slider would
                            // clamp and shrink an already-larger microcontroller.
                            let cur_w = (rd::<i32>(mc + off::MC_WIDTH)).clamp(1, 4096);
                            let cur_l = (rd::<i32>(mc + off::MC_LENGTH)).clamp(1, 4096);

                            // sizes are small (at most a few thousand), exact in f32
                            #[allow(clippy::cast_precision_loss)]
                            {
                                set_bounds(w, min as f32, base_max.max(cur_w) as f32);
                                set_bounds(l, min as f32, base_max.max(cur_l) as f32);
                            }
                        }
                    }
                    EDITOR_UPDATE_FN.get()(this, arg2, arg3, arg4);
                }
            }

            // Start of the microcontroller-editor per-frame update function.
            // The leading saves + pushes anchor the match to the function entry (needed
            // for the detour). Version-floating bytes are wildcarded: the stack frame
            // size, the local-variable displacement, and the upper bytes of the
            // microprocessor-object offset (its low byte 0xB8 is kept as a partial anchor).
            let addr = aob::MICROCONTROLLER_EDITOR_UPDATE.find(builder.region)?;

            // Always installed; behaviour is gated by the UNLOCKED flag.
            EDITOR_UPDATE_FN.hook(addr, editor_update_hook)?
        };

        let designer_detour = unsafe {
            extern "system" fn designer_update_hook(designer: *mut u8, ctx: usize, mc: *mut u8) {
                unsafe {
                    DESIGNER_UPDATE_FN.get()(designer, ctx, mc);
                    if designer.is_null() || mc.is_null() {
                        return;
                    }
                    let designer = designer as usize;
                    let mc = mc as usize;
                    LAST_DESIGNER.store(designer, Ordering::Relaxed);
                    LAST_UPDATE_MS.store(now_ms(), Ordering::Relaxed);
                    DESIGNER_VTABLE.store(rd::<usize>(designer), Ordering::Relaxed);
                    if FIT_VIEW.load(Ordering::Relaxed) {
                        let w = (rd::<i32>(mc + off::MC_WIDTH)).clamp(1, 255);
                        let l = (rd::<i32>(mc + off::MC_LENGTH)).clamp(1, 255);
                        #[allow(clippy::cast_sign_loss)]
                        let view = (w.max(l) as u32).max(VANILLA_VIEW_CELLS);
                        layout_designer(designer, w, l, view);
                        FIT_DIRTY.store(true, Ordering::Relaxed);
                    } else if FIT_DIRTY.swap(false, Ordering::Relaxed) {
                        let w = rd::<i32>(mc + off::MC_WIDTH);
                        let l = rd::<i32>(mc + off::MC_LENGTH);
                        layout_designer(designer, w, l, VANILLA_VIEW_CELLS);
                    }
                }
            }

            // FUN_14063e4c0: designer::update(this, ctx, microprocessor). Anchored on the
            // prologue, `mov r9,[rcx+0x70]` and the `[r8+0x40]` width read.
            let addr = aob::MICROCONTROLLER_DESIGNER_UPDATE.find(builder.region)?;
            DESIGNER_UPDATE_FN.hook(addr, designer_update_hook)?
        };

        let drag_detour = unsafe {
            // logic_node_button::on_drag(this, _, _, dx, dy). Same as the game's, but with our
            // cell size and clamped to the microcontroller's size instead of 6.
            extern "system" fn node_drag_hook(btn: *mut u8, a: usize, b: usize, dx: f32, dy: f32) {
                unsafe {
                    if !FIT_VIEW.load(Ordering::Relaxed) {
                        NODE_DRAG_FN.get()(btn, a, b, dx, dy);
                        return;
                    }
                    let btn = btn as usize;
                    // Only while being dragged (+0x1e), and only if it has a node.
                    if rd::<u8>(btn + off::BTN_DRAGGING) == 0 {
                        return;
                    }
                    let node = rd::<usize>(btn + off::BTN_NODE);
                    if node == 0 {
                        return;
                    }
                    let acc = (btn + off::BTN_DRAG) as *mut f32;
                    let total = acc.add(2);
                    *acc += dx;
                    *acc.add(1) += dy;
                    *total += dx;
                    *total.add(1) += dy;
                    let cell = f32::from_bits(CELL_BITS.load(Ordering::Relaxed));
                    #[allow(clippy::cast_possible_truncation)]
                    let to_cell = |v: f32, max: i32| ((v / cell + 0.5).floor() as i32).clamp(-1, max);
                    wr::<i32>(node + off::NODE_X, to_cell(*acc, VIEW_W.load(Ordering::Relaxed)));
                    wr::<i32>(node + off::NODE_Z, to_cell(*acc.add(1), VIEW_L.load(Ordering::Relaxed)));
                }
            }

            let addr = aob::MICROCONTROLLER_NODE_DRAG.find(builder.region)?;
            NODE_DRAG_FN.hook(addr, node_drag_hook)?
        };

        builder
            .toggle("Unlock Microcontroller Size", ENABLED_DEFAULTS)
            .section(EditSection::Microcontroller)
            .tooltip(
                "Microcontrollers are normally capped at 6x6 in the editor.\n\
                 This raises the width/length size sliders' range so you can build\n\
                 larger microcontrollers, with the sliders still working normally.\n\
                 Use the Min/Max sliders below to set the range.",
            )
            .config_key("unlock_microcontroller_size")
            .on_value_changed(|enabled| UNLOCKED.store(enabled, Ordering::Relaxed))
            .build()?;

        builder
            .slider("MC Min Size", MIN_DEFAULTS, 1, 16)
            .section(EditSection::Microcontroller)
            .tooltip("Minimum value for the microcontroller width/length sliders.")
            .config_key("min_size")
            .on_value_changed(|v| MIN_SIZE.store(v, Ordering::Relaxed))
            .disabled_when(|| !UNLOCKED.load(Ordering::Relaxed))
            .build()?;

        builder
            .slider("MC Max Size", MAX_DEFAULTS, 1, 64)
            .section(EditSection::Microcontroller)
            .tooltip("Maximum value for the microcontroller width/length sliders.")
            .config_key("max_size")
            .on_value_changed(|v| MAX_SIZE.store(v, Ordering::Relaxed))
            .disabled_when(|| !UNLOCKED.load(Ordering::Relaxed))
            .build()?;

        builder
            .toggle("Fit Node Grid To Size", FIT_DEFAULTS)
            .section(EditSection::Microcontroller)
            .tooltip(
                "Scales the microcontroller editor's node layout grid so microcontrollers\n\
                 larger than 6x6 fit inside it, and lets nodes be dragged across the\n\
                 whole microcontroller instead of stopping at 6.\n\
                 Has no visible effect at 6x6 or smaller.",
            )
            .config_key("fit_node_grid")
            .on_value_changed(|enabled| FIT_VIEW.store(enabled, Ordering::Relaxed))
            .build()?;

        Ok(Self { _detour: detour, _designer_detour: designer_detour, _drag_detour: drag_detour })
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        // Restore the stock 1..6 slider range so ejecting the mod leaves the game
        // in its original state (the detour itself is reverted when dropped).
        // Clear UNLOCKED first so any last detour run before it is dropped also
        // writes the vanilla range instead of the configured one.
        UNLOCKED.store(false, Ordering::Relaxed);
        FIT_VIEW.store(false, Ordering::Relaxed);
        // The sliders and the designer belong to the microcontroller editor, which may have been
        // closed (and freed) since our hooks last saw them. Only restore them if it's still
        // running; a closed editor builds fresh widgets with the vanilla values anyway.
        if now_ms().saturating_sub(LAST_UPDATE_MS.load(Ordering::Relaxed)) > EDITOR_TIMEOUT_MS {
            FIT_DIRTY.store(false, Ordering::Relaxed);
            return Ok(());
        }
        unsafe {
            // The game resets the microcontroller element and eases the nodes back on its own,
            // but not the grid tiling or the button/icon sizes. Only touch the designer if it
            // still looks alive (vtable unchanged).
            let designer = LAST_DESIGNER.load(Ordering::Relaxed);
            if FIT_DIRTY.swap(false, Ordering::Relaxed)
                && designer != 0
                && rd::<usize>(designer) == DESIGNER_VTABLE.load(Ordering::Relaxed)
            {
                layout_designer(
                    designer,
                    VIEW_W.load(Ordering::Relaxed),
                    VIEW_L.load(Ordering::Relaxed),
                    VANILLA_VIEW_CELLS,
                );
            }
            set_bounds(WIDTH_SLIDER.load(Ordering::Relaxed), VANILLA_MIN, VANILLA_MAX);
            set_bounds(LENGTH_SLIDER.load(Ordering::Relaxed), VANILLA_MIN, VANILLA_MAX);
        }
        Ok(())
    }
}
