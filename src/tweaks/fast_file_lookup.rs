//! A faster version of the file browsers' "find the entry for this path" (`FUN_140254990`).
//!
//! Opening a workbench refreshes the vehicle browser, which asks this for every file it lists
//! (to see whether it already has an entry for it). The game's routine walks the whole list
//! and, for each entry, copies both paths to the heap, lowercases the copies, compares them
//! and frees them: with N saved vehicles that is 2·N² allocations. Measured on Windows with
//! 1.15.27: 1.6 s of a 2.3 s workbench entry.
//!
//! The replacement compares the paths where they are. It gives the same answer and, like the
//! game's routine, frees the path it was handed.

use crate::internals::file_list::{self, off};
use crate::internals::aob;
use crate::mem::{call_target, rd, wr, FnSlot};

use super::settings::toggle::ToggleBuilder;
use super::{Attached, Member};

/// `find(list, path: mm_string*) -> entry*`. It owns `path` and frees it.
type FindFn = extern "system" fn(usize, usize) -> usize;
static FIND_FN: FnSlot<FindFn> = FnSlot::new();
type FreeFn = extern "system" fn(usize);
static FREE_FN: FnSlot<FreeFn> = FnSlot::new();

extern "system" fn find_hook(list: usize, path: usize) -> usize {
    let Some(free) = FREE_FN.try_get() else {
        return FIND_FN.get()(list, path);
    };
    // SAFETY: the game called its lookup with this list and this string.
    let Some(entry) = (unsafe { file_list::find(list, path) }) else {
        return FIND_FN.get()(list, path);
    };
    // SAFETY: as the game's routine does on its way out: free the buffer if there is one, and
    // clear the length and the capacity.
    unsafe {
        let data: usize = rd(path);
        if data != 0 {
            free(data);
            wr::<u64>(path + 8, 0);
        }
    }
    entry
}

pub struct FastFileLookupTweak;

impl Member for FastFileLookupTweak {
    fn attach<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> Attached<'b, 'r, Self> {
        let addr = aob::FILE_LIST_FIND.find(toggle.builder().region)?;
        // SAFETY: the pattern matches the entry of the lookup, which has this call in it; the
        // slot is set before the detour that reads it exists.
        let detour = unsafe {
            FREE_FN.set(call_target(addr + off::CALL_FREE)?);
            FIND_FN.detour(addr, find_hook)?
        };

        Ok((Self, toggle.detour(detour, false)))
    }
}
