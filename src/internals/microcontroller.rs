//! The microcontroller editor: its size sliders and the node layout view
//! (`c_ui_vehicle_editor_microprocessor_design_view::designer`).
//!
//! The layout view is a fixed 1.12-unit square with an 8x8 tiled grid, so one cell is 0.14 units
//! and the microcontroller (drawn one cell in from the corner) fills cells 1..=6. The game
//! hard-codes that 0.14 everywhere; [`layout_designer`] rewrites the same fields for another
//! cell size.

#![allow(clippy::missing_safety_doc, clippy::must_use_candidate)]

use super::ring::Ring;
use super::ui::set_xy;
use crate::mem::{rd, wr};

/// Offsets (1.15.32, unchanged since 1.15.27).
pub mod off {
    // the microcontroller editor (`this` of its per-frame update)
    pub const EDITOR_VIEW: usize = 0x98; // editor sub-object holding the size widgets
    pub const EDITOR_MICROPROCESSOR: usize = 0xb8; // microprocessor object, null when not editing one
    pub const VIEW_WIDTH: usize = 0x98; // width size widget
    pub const VIEW_LENGTH: usize = 0xa0; // length size widget
    pub const WIDGET_SLIDER: usize = 0x90; // size widget -> its slider
    pub const SLIDER_MIN: usize = 0x68; // f32, vanilla 1
    pub const SLIDER_MAX: usize = 0x6c; // f32, vanilla 6

    // microprocessor object
    pub const MC_WIDTH: usize = 0x40; // i32
    pub const MC_LENGTH: usize = 0x44; // i32

    // designer
    pub const DES_MICROPROCESSOR: usize = 0x70; // designer::microprocessor element
    pub const DES_GRID: usize = 0x78; // c_ui_element_grid (tiled background)
    pub const DES_AXIS: usize = 0x80; // "axis_2d" icon in the corner

    // elements inside the designer
    pub const POS: usize = 0x08; // f32 x, y (relative to parent)
    pub const SIZE: usize = 0x10; // f32 w, h
    pub const GRID_TILES: usize = 0x60; // u32 x, y: texture repeats over the grid's size
    pub const MP_TARGET_SIZE: usize = 0x78; // f32 w, h the microprocessor element lerps to
    pub const MP_BODY: usize = 0x58; // c_ui_element_rounded_rectangle (the body graphic)
    pub const RR_RADIUS: usize = 0xb0; // f32 corner radius, 0.07 = half a vanilla cell
    pub const MP_BUTTONS: usize = 0x60; // ring<logic_node_button*>: data, cap, head, count
    pub const BTN_WARNING: usize = 0x68; // "warning" icon, 0.5 x button
    pub const BTN_CIRCLE: usize = 0x70; // "main_ui_circle" icon, 0.7 x button
    pub const BTN_NODE: usize = 0x90; // logic node: i32 x @+0x20, i32 z @+0x28
    pub const BTN_DRAG: usize = 0x80; // f32 x, y drag accumulator (in view units)
    pub const BTN_DRAGGING: usize = 0x1e; // u8, set while the button is being dragged
    pub const NODE_X: usize = 0x20; // i32, logic node column
    pub const NODE_Z: usize = 0x28; // i32, logic node row
}

/// The slider behind the size widget at `view + widget_off` (0 if there is none).
pub unsafe fn slider_ptr(o: usize, widget_off: usize) -> usize {
    let widget = rd::<usize>(o + widget_off);
    if widget == 0 {
        return 0;
    }
    rd::<usize>(widget + off::WIDGET_SLIDER)
}

/// Sets a slider's range (a null slider is ignored).
pub unsafe fn set_bounds(slider: usize, min: f32, max: f32) {
    if slider == 0 {
        return;
    }
    wr::<f32>(slider + off::SLIDER_MIN, min);
    wr::<f32>(slider + off::SLIDER_MAX, max);
}

/// Lays the designer out with `tiles` grid tiles a side and cells of `cell` units, for a
/// microcontroller of `w` x `l` cells.
pub unsafe fn layout_designer(designer: usize, w: i32, l: i32, tiles: u32, cell: f32) {
    let grid = rd::<usize>(designer + off::DES_GRID);
    if grid != 0 {
        wr::<u32>(grid + off::GRID_TILES, tiles);
        wr::<u32>(grid + off::GRID_TILES + 4, tiles);
    }
    let axis = rd::<usize>(designer + off::DES_AXIS);
    if axis != 0 {
        set_xy(axis + off::POS, cell * 0.5, cell * 0.5);
        set_xy(axis + off::SIZE, cell, cell);
    }
    let mp = rd::<usize>(designer + off::DES_MICROPROCESSOR);
    if mp == 0 {
        return;
    }
    set_xy(mp + off::POS, cell, cell);

    // The body is a rounded rectangle whose resize (vtable +0x110, run every frame with the
    // element's size) does `radius = min(radius, w/2, h/2)` from the *current* size, forces
    // `w, h >= 2*radius`, and rebuilds the quads only when the size changed. The radius starts
    // at 0.07 and never grows back, so with small cells a thin microcontroller is padded out to
    // 0.14 tall (a 23x2 looks 23x3) and the rounded border looks thick. Keep it at half a cell
    // like vanilla. When it changes, the game's next resize call must (a) not clamp the new
    // radius against the old size and (b) see a size change so it rebuilds the quads. So grow
    // the stored size to at least 2*radius and nudge the width by one ulp: close enough to the
    // real size that the frame drawn in between doesn't flash.
    let body = rd::<usize>(mp + off::MP_BODY);
    if body != 0 {
        let radius = (body + off::RR_RADIUS) as *mut f32;
        let want = cell * 0.5;
        if (*radius - want).abs() > 1e-6 {
            *radius = want;
            let size = (body + off::SIZE) as *mut f32;
            let w = (*size).max(want * 2.0);
            let h = (*size.add(1)).max(want * 2.0);
            set_xy(body + off::SIZE, f32::from_bits(w.to_bits() + 1), h);
        }
    }
    #[allow(clippy::cast_precision_loss)]
    set_xy(mp + off::MP_TARGET_SIZE, w as f32 * cell, l as f32 * cell);

    let Some(buttons) = Ring::at(mp + off::MP_BUTTONS) else {
        return;
    };
    for btn in buttons.ptrs() {
        if btn == 0 {
            continue;
        }
        set_xy(btn + off::SIZE, cell, cell);
        for (child, k) in [(off::BTN_CIRCLE, 0.7), (off::BTN_WARNING, 0.5)] {
            let c = rd::<usize>(btn + child);
            if c != 0 {
                set_xy(c + off::SIZE, cell * k, cell * k);
            }
        }
        let node = rd::<usize>(btn + off::BTN_NODE);
        if node != 0 {
            let x = rd::<i32>(node + off::NODE_X);
            let z = rd::<i32>(node + off::NODE_Z);
            // The game eases buttons towards x*0.14; we place them directly.
            #[allow(clippy::cast_precision_loss)]
            set_xy(btn + off::POS, x as f32 * cell, z as f32 * cell);
        }
    }
}
