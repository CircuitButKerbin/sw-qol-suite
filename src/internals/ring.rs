//! The game's ring buffer container, used for nearly every list it keeps.

use crate::mem::{ok, rd};

/// Offsets into a ring's header, for code that has to change one.
pub mod off {
    pub const DATA: usize = 0x0; // T*
    pub const CAP: usize = 0x8; // u32
    pub const START: usize = 0xc; // u32
    pub const COUNT: usize = 0x10; // u32
}

/// The game's container: `{ T* data; u32 cap; u32 start; u32 count; }`, element `i` at
/// `data[(start + i) % cap]`.
///
/// A `Ring` is a snapshot of that header: it goes stale when the game changes the container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ring {
    data: usize,
    cap: u32,
    start: u32,
    count: u32,
}

impl Ring {
    /// Largest capacity a ring is trusted with.
    pub const MAX_CAP: u32 = 1 << 22;

    /// The ring header at `addr`, if it looks sane. An empty ring is fine whatever its storage.
    ///
    /// # Safety
    /// If `addr` passes [`ok`] it must be readable for 0x14 bytes.
    #[must_use]
    pub unsafe fn at(addr: usize) -> Option<Self> {
        if !ok(addr) {
            return None;
        }
        let ring = Self { data: rd(addr), cap: rd(addr + 8), start: rd(addr + 0xc), count: rd(addr + 0x10) };
        if ring.count == 0 {
            return Some(ring);
        }
        let sane = ok(ring.data) && ring.cap != 0 && ring.count <= ring.cap && ring.cap <= Self::MAX_CAP;
        sane.then_some(ring)
    }

    #[must_use]
    pub fn len(&self) -> u32 {
        self.count
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Address of element `i` (`i < len()`) for elements `stride` bytes wide.
    #[must_use]
    pub fn elem(&self, i: u32, stride: usize) -> usize {
        // `cap` is only 0 for an empty ring, which has no valid `i`
        self.data + (self.start.wrapping_add(i) % self.cap.max(1)) as usize * stride
    }

    /// Addresses of every element, in order.
    pub fn elems(self, stride: usize) -> impl Iterator<Item = usize> {
        (0..self.count).map(move |i| self.elem(i, stride))
    }

    /// Element `i` of a ring of pointers.
    ///
    /// # Safety
    /// `i < len()`, and the ring's storage must still be readable.
    #[must_use]
    pub unsafe fn ptr(&self, i: u32) -> usize {
        rd(self.elem(i, 8))
    }

    /// Every element of a ring of pointers, in order.
    ///
    /// # Safety
    /// The ring's storage must stay readable while the iterator is used.
    pub unsafe fn ptrs(self) -> impl Iterator<Item = usize> {
        self.elems(8).map(|a| unsafe { rd(a) })
    }
}

/// What the game's "insert into a sorted ring of `u64`, unless it's there" (`FUN_1408bce20`,
/// [`crate::internals::aob::SORTED_RING_INSERT`]) does to a ring whose elements are `sorted`
/// and whose storage has `sorted[len]` free: a binary search for `v`, and if that doesn't find
/// it, `v` appended and swapped towards the front past every larger neighbour. Returns whether
/// `v` was inserted (so the ring is one longer).
///
/// The game does the swapping one element at a time, with two divisions per step; this moves
/// the block at once. The result is the same element for element, also when the ring wasn't
/// sorted to begin with.
pub fn sorted_insert(storage: &mut [u64], v: u64) -> bool {
    let Some(n) = storage.len().checked_sub(1) else { return false };
    // the game's search, step for step
    if n != 0 {
        let (mut lo, mut hi) = (0usize, n - 1);
        while lo <= hi {
            let mid = usize::midpoint(lo, hi);
            let x = storage[mid];
            if v == x {
                return false;
            }
            if v < x {
                if mid <= lo {
                    break;
                }
                hi = mid - 1;
            } else {
                if hi <= mid {
                    break;
                }
                lo = mid + 1;
            }
        }
    }
    // where the swapping would stop: below the run of larger elements at the end
    let mut at = n;
    while at > 0 && storage[at - 1] > v {
        at -= 1;
    }
    storage.copy_within(at..n, at + 1);
    storage[at] = v;
    true
}

/// [`sorted_insert`] on the ring at `addr`, if it can be done in place: the ring has room for
/// one more and its elements, with that one, don't wrap around the end of its storage. Returns
/// whether it was done; if not, nothing was changed.
///
/// # Safety
/// `addr` must be a live ring of `u64`, and nothing else may be using it (as for the game's
/// own insert).
#[must_use]
pub unsafe fn sorted_insert_in_place(addr: usize, v: u64) -> bool {
    let Some(ring) = Ring::at(addr) else { return false };
    let (start, count, cap) = (ring.start as usize, ring.count as usize, ring.cap as usize);
    if !ok(ring.data) || count >= cap || start + count >= cap {
        return false;
    }
    // SAFETY: `start + count < cap`, so these `count + 1` elements are inside the storage.
    let storage = std::slice::from_raw_parts_mut((ring.data + start * 8) as *mut u64, count + 1);
    if sorted_insert(storage, v) {
        crate::mem::wr::<u32>(addr + 0x10, ring.count + 1);
    }
    true
}
