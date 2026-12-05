//! The vehicle editor, `c_game_state_vehicle_editor` (object size `0x9cf8` on 1.15.27).

use crate::mem::rd;

/// Offsets into the editor (1.15.27).
pub mod off {
    pub const ED_CTX: usize = 0x8; // ptr, the context the game passes to mesh/geometry builders
    pub const ED_CAM_POS: usize = 0xe0; // f64x3   (camera object at +0x78, its +0x68)
    pub const ED_CAM_FWD: usize = 0x2c0; // f32x3  (camera +0x248)
    pub const ED_CAM_UP: usize = 0x2cc; // f32x3   (camera +0x254)
    pub const ED_CAM_RIGHT: usize = 0x2d8; // f32x3 (camera +0x260)
    pub const ED_CAM_FOV: usize = 0x2f0; // f32, full vertical angle in radians (camera +0x278)
    pub const ED_VEHICLE: usize = 0x13c8; // ptr -> vehicle (ring of body ptrs at +0)
    pub const ED_PLACE_TRANSFORM: usize = 0x1428; // placement transform (what update_quaternion gets)
    pub const ED_PLACE_POS: usize = 0x1440; // i32x3 voxel           (transform +0x18)
    pub const ED_PLACE_BODY: usize = 0x1450; // ptr target body       (transform +0x28)
    pub const ED_PLACE_MAT: usize = 0x14c4; // i32x9 rotation_mat3i_cur (transform +0x9c)
    pub const ED_PLACE_MAT_PREV: usize = 0x14a0; // i32x9 rotation_mat3i_prev, what placed components get
    pub const ED_PLACE_MATF: usize = 0x14e8; // f32x9 rotation_mat3f_cur, what the placement preview is drawn with
    pub const ED_PREVIEW_NODES: usize = 0xe28; // ptr u8, whether the placement preview also draws logic nodes
    // symmetry placement (FUN_140803a20): 0 off, 1 = YZ plane (mirrors X), 2 = XZ (Y), 3 = XY (Z)
    pub const ED_SYMMETRY: usize = 0xe80; // i32
    pub const ED_SELECTION: usize = 0x13d0; // ptr -> the selection tool's vehicle (ring of body ptrs at +0)
    pub const ED_PLACE_DEF: usize = 0x1580; // ptr definition being placed
    // the placement group the mirror keys flip, through `set_placement_mirror(group, bits)`
    pub const ED_PLACE_GROUP: usize = 0x1588;
    pub const GROUP_MIRROR: usize = 0x1e8; // u8 mirror bits (x=1, y=2, z=4)
    // editor tool mode, set by FUN_140802e50(editor, mode): 0 build, 10 paint (leaving 10 closes
    // the paint-mode shelf; the paint eyedropper only runs in 10)
    pub const ED_MODE: usize = 0xe7c; // i32
    pub const ED_SELECT_STATE: usize = 0xfe0; // i32, the selection tool's state (set by FUN_14080abe0)
    // u8, whether the load menu was opened by the selection tool's LOAD CONTENT (event 0x5e sets
    // it, LOAD's event 8 clears it): a chosen file then goes into the selection, not the vehicle
    pub const ED_LOAD_CONTENT: usize = 0x13ac;
    // vtable slot 20, `on_ui_event(editor, a2, a3, a4, a5, event)` (`FUN_1407fdf70`): the per-frame
    // update calls it, with its own arguments, for every UI event that came in
    pub const ED_VT_UI_EVENT: usize = 0xa0;
    pub const ED_PAINT_STROKE: usize = 0x156a; // u8, set while the paint button is held
    pub const ED_REBUILD_FLAG: usize = 0xe38; // u8* passed on to the body mesh rebuild
    pub const ED_SELECTED: usize = 0x1550; // ptr component
    pub const ED_PANEL: usize = 0x8f0; // property panel: +0 component, +8 ring<ptr element>
    pub const PANEL_ELEMENTS: usize = 0x8;
    pub const ED_INTERFACE: usize = 0x8a8; // c_ui_vehicle_editor_interface*
    pub const ED_PAINT_COLOR: usize = 0x8b0; // u32 RGBA
    pub const ED_PALETTE: usize = 0xe60; // ring<u32>* (custom palette, in the settings block)
    pub const ED_PRESETS: usize = 0x20d8; // ring<u32> inline (preset colours)
}

/// Value of [`off::ED_MODE`] while painting.
pub const MODE_PAINT: i32 = 10;
/// Value of [`off::ED_MODE`] with the selection tool.
pub const MODE_SELECT: i32 = 8;
/// Value of [`off::ED_MODE`] in the microcontroller editor, which gets the UI events then.
pub const MODE_MICROCONTROLLER: i32 = 9;
/// Value of [`off::ED_SELECT_STATE`] while the selection tool has nothing picked up (1: it is
/// holding content to place).
pub const SELECT_STATE_SELECTING: i32 = 0;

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
    #[field_offset(0x1428)]
    pub place_transform: Transform,
    #[field_offset(0x1580)]
    pub placing_flip_type: *mut (),
    #[field_offset(0x1588)]
    pub flip_parent: FlipParent,
    #[field_offset(0x26f0)]
    pub dev_ui_visible: bool,
}

#[memory_layout::memory_layout]
#[repr(C)]
pub struct FlipParent {
    #[field_offset(0x1e8)]
    pub cur_flip: u8,
}
