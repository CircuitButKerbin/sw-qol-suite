//! The vehicle editor, `c_game_state_vehicle_editor` (object size `0x9d30` on 1.15.28, `0x9cf8` on
//! 1.15.27: 1.15.28 inserted 0x38 bytes between `0x9f0` and `0xab0`, moving every field above).

use crate::mem::{ok, rd};

/// Offsets into the editor (1.15.32, unchanged from 1.15.28; the `FUN_…` names in comments are 1.15.27 ones).
pub mod off {
    pub const ED_CTX: usize = 0x8; // ptr, the context the game passes to mesh/geometry builders
    pub const ED_CAM_POS: usize = 0xe0; // f64x3   (camera object at +0x78, its +0x68)
    pub const ED_CAM_FWD: usize = 0x2c0; // f32x3  (camera +0x248)
    pub const ED_CAM_UP: usize = 0x2cc; // f32x3   (camera +0x254)
    pub const ED_CAM_RIGHT: usize = 0x2d8; // f32x3 (camera +0x260)
    pub const ED_CAM_FOV: usize = 0x2f0; // f32, full vertical angle in radians (camera +0x278)
    pub const ED_SCENE: usize = 0x70; // ptr scene the workbench builds in (its export writes the vehicle with it, `FUN_140861cf0`)
    pub const ED_VEHICLE: usize = 0x1400; // ptr -> vehicle (ring of body ptrs at +0)
    pub const ED_PLACE_TRANSFORM: usize = 0x1460; // placement transform (what update_quaternion gets)
    pub const ED_PLACE_POS: usize = 0x1478; // i32x3 voxel           (transform +0x18)
    pub const ED_PLACE_BODY: usize = 0x1488; // ptr target body       (transform +0x28)
    pub const ED_PLACE_MAT: usize = 0x14fc; // i32x9 rotation_mat3i_cur (transform +0x9c)
    pub const ED_PLACE_MAT_PREV: usize = 0x14d8; // i32x9 rotation_mat3i_prev, what placed components get
    pub const ED_PLACE_MATF: usize = 0x1520; // f32x9 rotation_mat3f_cur, what the placement preview is drawn with
    pub const ED_PREVIEW_NODES: usize = 0xe60; // ptr u8, whether the placement preview also draws logic nodes
    // symmetry placement (FUN_140803a20): 0 off, 1 = YZ plane (mirrors X), 2 = XZ (Y), 3 = XY (Z)
    pub const ED_SYMMETRY: usize = 0xeb8; // i32
    pub const ED_SELECTION: usize = 0x1408; // ptr -> the selection tool's vehicle (ring of body ptrs at +0)
    pub const ED_PLACE_DEF: usize = 0x15b8; // ptr definition being placed
    // the placement group the mirror keys flip, through `set_placement_mirror(group, bits)`
    pub const ED_PLACE_GROUP: usize = 0x15c0;
    pub const GROUP_MIRROR: usize = 0x1e8; // u8 mirror bits (x=1, y=2, z=4)
    // editor tool mode, set by FUN_140802e50(editor, mode): 0 build, 10 paint (leaving 10 closes
    // the paint-mode shelf; the paint eyedropper only runs in 10)
    pub const ED_MODE: usize = 0xeb4; // i32
    pub const ED_SELECT_STATE: usize = 0x1018; // i32, the selection tool's state (set by FUN_14080abe0)
    // u8, whether the load menu was opened by the selection tool's LOAD CONTENT (event 0x5e sets
    // it, LOAD's event 8 clears it): a chosen file then goes into the selection, not the vehicle
    pub const ED_LOAD_CONTENT: usize = 0x13e4;
    // vtable slot 20, `on_ui_event(editor, a2, a3, a4, a5, event)` (`FUN_1407fdf70`): the per-frame
    // update calls it, with its own arguments, for every UI event that came in
    pub const ED_VT_UI_EVENT: usize = 0xa0;
    pub const ED_PAINT_STROKE: usize = 0x15a2; // u8, set while the paint button is held
    pub const ED_REBUILD_FLAG: usize = 0xe70; // u8* passed on to the body mesh rebuild
    pub const ED_SELECTED: usize = 0x1588; // ptr component
    pub const ED_PANEL: usize = 0x8f0; // property panel: +0 component, +8 ring<ptr element>
    pub const PANEL_ELEMENTS: usize = 0x8;
    pub const ED_INTERFACE: usize = 0x8a8; // c_ui_vehicle_editor_interface*
    // Which of the interface's screens is up, set by `FUN_14062f480(interface, ui, screen)`: 1 the
    // editor itself, 2 the load menu (vehicle browser), 3 the save menu, the rest dialogs
    // (workshop upload, confirmations, ...). The previous one is kept at `+0x5c`.
    pub const IF_SCREEN: usize = 0x58; // i32
    pub const IF_INVENTORY: usize = 0x150; // component inventory*
    // u8, whether the inventory is open, set by `FUN_1406317a0(interface, ui, open)` (UI events
    // 0x65/0x66 toggle it; leaving build mode or screen 1 closes it)
    pub const INV_OPEN: usize = 0x88;
    pub const ED_PAINT_COLOR: usize = 0x8b0; // u32 RGBA
    pub const ED_PALETTE: usize = 0xe98; // ring<u32>* (custom palette, in the settings block)
    pub const ED_PRESETS: usize = 0x2110; // ring<u32> inline (preset colours)
}

/// Value of [`off::ED_MODE`] while painting.
pub const MODE_PAINT: i32 = 10;
/// Value of [`off::ED_MODE`] in logic view (the toolbar's `logic_02` button). The others, by
/// toolbar icon: 0 build, 1 `erase`, 2 `select`, 3 `move_axis`, 5 `component`, 7 workshop upload.
pub const MODE_LOGIC: i32 = 4;
/// Value of [`off::ED_MODE`] with the selection tool.
pub const MODE_SELECT: i32 = 8;
/// Value of [`off::ED_MODE`] with the Merge tool, which colours each body ([`merge_colour`]).
pub const MODE_MERGE: i32 = 5;

/// The colour the Merge tool gives the body at `index` in the vehicle's body ring
/// ([`crate::internals::vehicle::BodySnap::index`]), as RGB. Read from the editor's draw
/// (`FUN_140842360`, 1.15.32): red, green, blue, yellow, magenta, cyan for the first six, then
/// each channel `(index × k + index × k / 255) mod 256` with k = 0x29, 0x47, 0x34.
#[must_use]
pub fn merge_colour(index: usize) -> [u8; 3] {
    const FIRST: [[u8; 3]; 6] =
        [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0], [255, 0, 255], [0, 255, 255]];
    if let Some(&c) = FIRST.get(index) {
        return c;
    }
    // the game works in 32 bits and keeps the low byte of each part
    #[allow(clippy::cast_possible_truncation)]
    let channel = |k: u32| {
        let n = (index as u32).wrapping_mul(k);
        (n as u8).wrapping_add((n / 0xff) as u8)
    };
    [channel(0x29), channel(0x47), channel(0x34)]
}
/// Value of [`off::ED_MODE`] in the microcontroller editor, which gets the UI events then.
pub const MODE_MICROCONTROLLER: i32 = 9;
/// Value of [`off::ED_SELECT_STATE`] while the selection tool has nothing picked up (1: it is
/// holding content to place).
pub const SELECT_STATE_SELECTING: i32 = 0;

/// Value of [`off::IF_SCREEN`] while the editor itself is shown, with no menu or dialog over it.
pub const SCREEN_EDITOR: i32 = 1;
/// Value of [`off::IF_SCREEN`] in the load menu (the vehicle browser).
pub const SCREEN_LOAD: i32 = 2;
/// Value of [`off::IF_SCREEN`] in the save menu.
pub const SCREEN_SAVE: i32 = 3;

/// UI event: a file was chosen in the load menu. The handler loads the menu's selected entry.
pub const UI_EVENT_FILE_CHOSEN: u32 = 0x11;
/// File store whose paths are used as they are (2 and 3 both; 0 is `system/`, 1 and 5 `rom/`, 4
/// the game's data folder).
pub const FILE_STORE_AS_IS: u32 = 2;

/// An entry of the load menu, as the "file chosen" handler reads it (it reads nothing else).
pub mod file_entry {
    /// Enough for the fields below.
    pub const SIZE: usize = 0x100;
    pub const STORE: usize = 0xb0; // u32 file store
    pub const NAME: usize = 0xc8; // mm_string, becomes the vehicle's name
    pub const PATH: usize = 0xe8; // mm_string, the file
}

/// The editor camera, as the editor stores it.
pub struct CameraView {
    pub pos: [f64; 3],
    pub fwd: [f32; 3],
    pub up: [f32; 3],
    pub right: [f32; 3],
    /// full vertical angle, in radians
    pub fov: f32,
}

/// # Safety
/// `editor` must be a live editor.
#[must_use]
pub unsafe fn camera(editor: usize) -> CameraView {
    CameraView {
        pos: rd(editor + off::ED_CAM_POS),
        fwd: rd(editor + off::ED_CAM_FWD),
        up: rd(editor + off::ED_CAM_UP),
        right: rd(editor + off::ED_CAM_RIGHT),
        fov: rd(editor + off::ED_CAM_FOV),
    }
}

/// The editor's tool mode (see [`MODE_PAINT`]).
///
/// # Safety
/// `editor` must be a live editor.
#[must_use]
pub unsafe fn mode(editor: usize) -> i32 {
    rd(editor + off::ED_MODE)
}

/// What the editor is showing: enough to tell whether its 3D view is in sight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    /// The interface's screen (see [`SCREEN_EDITOR`]).
    pub screen: i32,
    /// Whether the component inventory is open.
    pub inventory_open: bool,
    /// The tool mode (see [`MODE_LOGIC`]).
    pub mode: i32,
}

impl View {
    /// Whether a menu, a dialog or the inventory is over the 3D view.
    #[must_use]
    pub fn covered(&self) -> bool {
        self.screen != SCREEN_EDITOR || self.inventory_open
    }
}

/// `None` while the editor has no interface.
///
/// # Safety
/// `editor` must be a live editor whose UI exists (not unloaded).
#[must_use]
pub unsafe fn view(editor: usize) -> Option<View> {
    let interface: usize = rd(editor + off::ED_INTERFACE);
    if !ok(interface) {
        return None;
    }
    let inventory: usize = rd(interface + off::IF_INVENTORY);
    Some(View {
        screen: rd(interface + off::IF_SCREEN),
        inventory_open: ok(inventory) && rd::<u8>(inventory + off::INV_OPEN) != 0,
        mode: mode(editor),
    })
}

// ---------------------------------------------------------------------------------------
// typed views, for code the game calls with these pointers

#[repr(C)]
pub struct Transform {
    _pad1: [u8; 0x78],
    pub rotation_mat3i_prev: [i32; 9],
    pub rotation_mat3i_cur: [i32; 9],
    pub rotation_mat3f_cur: [f32; 9],
}

#[memory_layout::memory_layout]
#[repr(C)]
pub struct GameStateEditor {
    #[field_offset(0x1460)]
    pub place_transform: Transform,
    #[field_offset(0x15b8)]
    pub placing_flip_type: *mut (),
    #[field_offset(0x15c0)]
    pub flip_parent: FlipParent,
    #[field_offset(0x2728)]
    pub dev_ui_visible: bool,
}

#[memory_layout::memory_layout]
#[repr(C)]
pub struct FlipParent {
    #[field_offset(0x1e8)]
    pub cur_flip: u8,
}
