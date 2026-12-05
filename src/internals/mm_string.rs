//! The game's string type, `mm_string { char* data; u32 len; u32 cap; }`.

use crate::mem::{ok, rd};

/// Bytes of the `mm_string` at `addr` (empty if it has none).
///
/// # Safety
/// `addr` must point to a live `mm_string`. The slice borrows the game's buffer: don't hold
/// it across anything that could let the game change the string.
#[must_use]
pub unsafe fn bytes<'a>(addr: usize) -> &'a [u8] {
    let data: *const u8 = rd(addr);
    let len = rd::<u32>(addr + 8) as usize;
    if data.is_null() || len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(data, len)
    }
}

/// A copy of the `mm_string` at `addr`, if it looks sane (at most `max_len` bytes).
///
/// # Safety
/// `addr` must be readable for 0xc bytes, and if the string looks sane its buffer must be
/// readable for its length.
#[must_use]
pub unsafe fn read(addr: usize, max_len: u32) -> Option<String> {
    let data: usize = rd(addr);
    let len: u32 = rd(addr + 8);
    if len == 0 {
        return Some(String::new());
    }
    if !ok(data) || len > max_len {
        return None;
    }
    let bytes = std::slice::from_raw_parts(data as *const u8, len as usize);
    Some(String::from_utf8_lossy(bytes).trim_end_matches('\0').to_owned())
}
