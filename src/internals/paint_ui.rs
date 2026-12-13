//! The editor's paint UI: the paint box (`c_ui_vehicle_editor_paint_box`), its slider shelf and
//! the custom palette.
//!
//! - the custom palette is the ring at `editor->ED_PALETTE`; the shelf holds one button per slot;
//! - `FUN_140618a50` is what the game runs to update a slot's button when its colour changes.

#![allow(clippy::missing_safety_doc, clippy::must_use_candidate)]

use super::editor;
use super::ring::Ring;
use crate::mem::{ok, rd, wr};

/// Offsets (1.15.32, unchanged since 1.15.27).
pub mod off {
    pub const IF_PAINT_BOX: usize = 0x68; // c_ui_vehicle_editor_paint_box*
    pub const PB_BUTTON: usize = 0x78; // paint button (holds the colour at +0x68, swatch at +0x60)
    pub const PB_SLIDERS: usize = 0x90; // paint_slider_toolshelf*
    pub const SLIDER_R: usize = 0x88;
    pub const SLIDER_G: usize = 0x90;
    pub const SLIDER_B: usize = 0x98;
    pub const SHELF_BUTTONS: usize = 0xb0; // ring<paint_button*> (custom palette swatches)
    pub const BUTTON_COLOR: usize = 0x68;
    pub const BUTTON_SLOT: usize = 0x70;
    pub const BUTTON_SWATCH: usize = 0x60; // child; its colour is at +0x60
    pub const SWATCH_COLOR: usize = 0x60;
}

/// The editor shows at most this many custom palette slots.
pub const MAX_PALETTE: usize = 35;
const MAX_RING: u32 = 1024;

/// Addresses of the elements of the game ring at `addr` (at most `MAX_RING` of them).
unsafe fn ring(addr: usize, stride: usize) -> Option<Vec<usize>> {
    Some(Ring::at(addr).filter(|r| r.len() <= MAX_RING)?.elems(stride).collect())
}

/// Whether the editor's paint UI exists: everything the game's colour setter dereferences.
pub unsafe fn ready(editor: usize) -> bool {
    let Some(sliders) = shelf(editor) else { return false };
    let Some(paint_box) = paint_box(editor) else { return false };
    let button: usize = rd(paint_box + off::PB_BUTTON);
    ok(button)
        && ok(rd(button + off::BUTTON_SWATCH))
        && [off::SLIDER_R, off::SLIDER_G, off::SLIDER_B].iter().all(|&s| ok(rd(sliders + s)))
}

unsafe fn paint_box(editor: usize) -> Option<usize> {
    let interface: usize = rd(editor + editor::off::ED_INTERFACE);
    if !ok(interface) {
        return None;
    }
    let paint_box: usize = rd(interface + off::IF_PAINT_BOX);
    ok(paint_box).then_some(paint_box)
}

unsafe fn shelf(editor: usize) -> Option<usize> {
    let shelf: usize = rd(paint_box(editor)? + off::PB_SLIDERS);
    ok(shelf).then_some(shelf)
}

/// Slot addresses of the custom palette (at most `MAX_PALETTE`).
pub unsafe fn palette_slots(editor: usize) -> Option<Vec<usize>> {
    let palette: usize = rd(editor + editor::off::ED_PALETTE);
    if !ok(palette) {
        return None;
    }
    let mut slots = ring(palette, 4)?;
    slots.truncate(MAX_PALETTE);
    Some(slots)
}

pub unsafe fn presets(editor: usize) -> Vec<u32> {
    ring(editor + editor::off::ED_PRESETS, 4).map_or_else(Vec::new, |r| r.into_iter().map(|a| rd(a)).collect())
}

/// Store `rgba` in custom palette slot `index`, and update its swatch the way `FUN_140618a50` does.
pub unsafe fn set_palette_slot(editor: usize, slots: &[usize], index: usize, rgba: u32) {
    let Some(&slot) = slots.get(index) else { return };
    wr(slot, rgba);
    let Some(shelf) = shelf(editor) else { return };
    let Some(buttons) = ring(shelf + off::SHELF_BUTTONS, 8) else { return };
    for b in buttons {
        let button: usize = rd(b);
        if !ok(button) || rd::<u32>(button + off::BUTTON_SLOT) as usize != index {
            continue;
        }
        wr(button + off::BUTTON_COLOR, rgba);
        let swatch: usize = rd(button + off::BUTTON_SWATCH);
        if ok(swatch) {
            wr(swatch + off::SWATCH_COLOR, rgba);
        }
    }
}
