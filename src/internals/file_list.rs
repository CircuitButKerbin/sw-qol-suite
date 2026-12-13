//! The list of files behind the vehicle editor's browsers (saved vehicles, backups, presets,
//! microcontrollers), and its "find the entry for this path" lookup (`FUN_140254990`).

use super::mm_string;
use super::ring::Ring;
use crate::mem::{ok, rd};

/// Offsets (1.15.32, unchanged since 1.15.27).
pub mod off {
    pub const LIST_ENTRIES: usize = 0x58; // ring<entry*>
    pub const ENTRY_PATH: usize = 0xe8; // mm_string, the file (same entry as `editor::file_entry`)

    // `call rel32` inside the lookup, for the helper it calls
    pub const CALL_FREE: usize = 0x190; // call FUN_1409b6ac0 (frees the path it was given)
}

/// More entries than a list is trusted to have.
const MAX_ENTRIES: u32 = 1 << 20;

/// The entry of `list` whose path is `path` (an `mm_string`) ignoring the case of ASCII
/// letters, which is how the game compares them: `Some(0)` if there is none, `None` if the
/// list doesn't look like one.
///
/// # Safety
/// `list` must be a live file list and `path` a live `mm_string`.
#[must_use]
pub unsafe fn find(list: usize, path: usize) -> Option<usize> {
    let ring = Ring::at(list + off::LIST_ENTRIES).filter(|r| r.len() <= MAX_ENTRIES)?;
    let wanted_len: u32 = rd(path + 8);
    let wanted = mm_string::bytes(path);
    if wanted.len() != wanted_len as usize {
        return None;
    }
    for entry in ring.ptrs() {
        if !ok(entry) {
            return None;
        }
        let at = entry + off::ENTRY_PATH;
        if rd::<u32>(at + 8) != wanted_len {
            continue;
        }
        let have = mm_string::bytes(at);
        if have.len() != wanted.len() {
            return None;
        }
        if have.eq_ignore_ascii_case(wanted) {
            return Some(entry);
        }
    }
    Some(0)
}
