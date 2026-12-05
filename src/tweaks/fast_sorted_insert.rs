//! A faster version of one of the game's container routines: inserting into a sorted ring of
//! pointers (`FUN_1408bce20`).
//!
//! The game keeps (among other things) every text mesh the UI has made in one such ring, and
//! building the UI of the game states while a world loads adds tens of thousands to it. Each
//! insert appends the pointer and swaps it towards the front one element at a time, with two
//! integer divisions per step. Measured on 1.15.27: about 4 s of a world load in that loop.
//!
//! The replacement ([`ring::sorted_insert_in_place`]) leaves the ring in exactly the state the
//! game's routine would, by moving the block at once. It only takes the common case (room in
//! the ring, no wrap-around); anything else goes to the game's routine.

use crate::internals::{aob, ring};
use crate::mem::FnSlot;

use super::settings::toggle::ToggleBuilder;
use super::{Attached, Member};

/// `insert(ring*, value)`. Nothing uses what it returns: the game's routine leaves whatever
/// was in RAX on each of its ways out.
type InsertFn = extern "system" fn(usize, u64) -> u64;
static INSERT_FN: FnSlot<InsertFn> = FnSlot::new();

extern "system" fn insert_hook(ring: usize, value: u64) -> u64 {
    // SAFETY: the game called its insert with this ring, so it is one, and it's ours to change
    // for the length of the call.
    if unsafe { ring::sorted_insert_in_place(ring, value) } {
        return 0;
    }
    INSERT_FN.get()(ring, value)
}

pub struct FastSortedInsertTweak;

impl Member for FastSortedInsertTweak {
    fn attach<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> Attached<'b, 'r, Self> {
        let addr = aob::SORTED_RING_INSERT.find(toggle.builder().region)?;
        // SAFETY: the pattern matches the entry of the sorted ring insert.
        let detour = unsafe { INSERT_FN.detour(addr, insert_hook)? };

        Ok((Self, toggle.detour(detour, false)))
    }
}
