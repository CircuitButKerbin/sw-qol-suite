//! The game's UI elements (`mm_ui_element` and what derives from it).

#![allow(clippy::missing_safety_doc, clippy::must_use_candidate)]

use crate::mem::{rd, vfunc, wr};

/// Offsets (1.15.32, unchanged since 1.15.27).
pub mod off {
    // mm_ui_element / mm_ui_element_composite
    pub const POS: usize = 0x08; // f32 x, y
    pub const SIZE: usize = 0x10; // f32 w, h
    pub const ANCHOR: usize = 0x18; // u32: 0..=8, columns left/centre/right, rows top/middle/bottom
    pub const VISIBLE: usize = 0x1c; // u8
    pub const CHILDREN: usize = 0x30; // ring<element*>: data, cap @+8, head @+0xc, count @+0x10
    pub const VT_CONTENT_OFFSET: usize = 0xe0; // fn(this, *mut [f32; 2]) -> *mut [f32; 2]

    // c_ui_element_file_thumbnail
    pub const THUMB_IMAGE: usize = 0x108; // -> preview c_ui_element_image
    // c_ui_element_image
    pub const IMG_TEXTURES: [usize; 4] = [0x60, 0x68, 0x70, 0x78]; // any non-null = has something to draw
    /// An image from its vtable up to its last texture pointer.
    pub const IMAGE_PROBE_LEN: usize = 0x80;
}

/// Absolute rect of `child` inside `parent` drawn at (`px`, `py`), as `FUN_1401e03d0` does.
pub unsafe fn child_rect(parent: usize, child: usize, px: f32, py: f32) -> (f32, f32, f32, f32) {
    let content_offset: extern "C" fn(usize, *mut [f32; 2]) -> *mut [f32; 2] = vfunc(parent, off::VT_CONTENT_OFFSET);
    let mut off = [0.0f32; 2];
    content_offset(parent, &raw mut off);

    let pw = rd::<f32>(parent + off::SIZE);
    let ph = rd::<f32>(parent + off::SIZE + 4);
    let cw = rd::<f32>(child + off::SIZE);
    let ch = rd::<f32>(child + off::SIZE + 4);
    let mut x = px + off[0] + rd::<f32>(child + off::POS);
    let mut y = py + off[1] + rd::<f32>(child + off::POS + 4);
    match rd::<u32>(child + off::ANCHOR) {
        1 | 4 | 7 => x += (pw - cw) * 0.5,
        2 | 5 | 8 => x += pw - cw,
        _ => {},
    }
    match rd::<u32>(child + off::ANCHOR) {
        0..=2 => y += ph - ch,
        3..=5 => y += (ph - ch) * 0.5,
        _ => {},
    }
    (x, y, cw, ch)
}

/// Whether the `c_ui_element_image` at `img` has any texture to draw.
pub unsafe fn has_texture(img: usize) -> bool {
    off::IMG_TEXTURES.iter().any(|&o| rd::<usize>(img + o) != 0)
}

/// Writes the `f32` pair (a position or a size) at `p`.
pub unsafe fn set_xy(p: usize, x: f32, y: f32) {
    wr::<f32>(p, x);
    wr::<f32>(p + 4, y);
}
