//! `to_utf8(out, path)` (`FUN_14017b6b0`): how the game turns a `std::filesystem::path` (a
//! `std::wstring` of UTF-16) into one of its own strings.

use crate::mem::{ok, rd};

/// Offsets (1.15.32, unchanged since 1.15.27).
pub mod off {
    // std::wstring (MSVC)
    pub const WSTR_BUF: usize = 0x00; // wchar_t[8] in place, or wchar_t* when the capacity is 8 or more
    pub const WSTR_SIZE: usize = 0x10; // u64, in characters
    pub const WSTR_CAP: usize = 0x18; // u64, in characters
    pub const WSTR_IN_PLACE: u64 = 8; // capacities below this keep the text in the object

    // `call rel32` instructions inside `to_utf8`, for the helpers it calls
    pub const CALL_RESERVE: usize = 0xc5; // call FUN_14017ca10 (mm_string: capacity for n bytes)
    pub const CALL_WSTR_TIDY: usize = 0x176; // call FUN_1408edb20 (frees the path it was given)
}

/// Longest path [`to_utf8`] converts, in UTF-16 units.
const MAX_UNITS: u64 = 0x8000;

/// The `std::wstring` at `addr` as UTF-8, the way the game's conversion would give it: `None`
/// for anything that isn't plain valid text (too long, a NUL in it, a broken surrogate pair).
///
/// # Safety
/// `addr` must point to a live `std::wstring`.
#[must_use]
pub unsafe fn to_utf8(addr: usize) -> Option<String> {
    let size: u64 = rd(addr + off::WSTR_SIZE);
    let cap: u64 = rd(addr + off::WSTR_CAP);
    if size > cap || size > MAX_UNITS {
        return None;
    }
    let data = if cap < off::WSTR_IN_PLACE { addr + off::WSTR_BUF } else { rd::<usize>(addr + off::WSTR_BUF) };
    if !ok(data) {
        return None;
    }
    let units = std::slice::from_raw_parts(data as *const u16, usize::try_from(size).ok()?);
    if units.contains(&0) {
        return None;
    }
    String::from_utf16(units).ok()
}
