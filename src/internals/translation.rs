//! The translation table behind every piece of UI text, and the `translate(out, key)` function
//! that looks a key up in it by scanning the whole table.

use crate::mem::rd;

/// Offsets (1.15.32, unchanged from 1.15.28; the `FUN_…` names are 1.15.27 ones, the call offsets did not change).
pub mod off {
    // the table
    pub const RING: usize = 0xff60; // ring<entry> (0xff48 on 1.15.27)
    pub const ENTRY: usize = 0x30; // size of an entry
    pub const E_KEY: usize = 0x00; // mm_string
    pub const E_TEXT: usize = 0x10; // mm_string, the translation
    pub const E_OVERRIDE: usize = 0x20; // mm_string, used instead of the text when not empty

    // `call rel32` instructions inside `translate`, for the helpers it calls
    pub const CALL_GET_TABLE: usize = 0x27; // call FUN_1401f7a20
    pub const CALL_RESERVE: usize = 0x97; // call FUN_14017ca10 (miss path: reserve out)
    pub const CALL_COPY: usize = 0xa9; // call FUN_1409a1120 (miss path: copy key into out)
}

/// The `mm_string` the game shows for `entry`: its override if it has one, else its text.
///
/// # Safety
/// `entry` must be a live entry of the table.
#[must_use]
pub unsafe fn shown_text(entry: usize) -> usize {
    if rd::<u32>(entry + off::E_OVERRIDE + 8) == 0 { entry + off::E_TEXT } else { entry + off::E_OVERRIDE }
}
