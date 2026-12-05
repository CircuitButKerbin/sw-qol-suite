//! A faster version of the game's "file path to text" conversion (`FUN_14017b6b0`).
//!
//! Every time the game lists a folder it turns each path into one of its own strings, several
//! times per file. Its routine makes a new `std::wstring_convert` for every call, and making
//! one copies the whole C++ locale (every facet of it) only to convert a few dozen characters.
//! Measured on Windows with 1.15.27: 0.9 s of a 1.1 s workbench entry with many saved
//! vehicles, all of it building and destroying locales.
//!
//! The replacement converts the UTF-16 itself and stores the result exactly as the game's
//! routine does (same text, same capacity), then frees the path it was handed like the
//! original. Anything that isn't plain valid text goes to the game's routine.

use crate::internals::path_string::{self, off};
use crate::internals::aob;
use crate::mem::{call_target, ok, rd, wr, FnSlot};

use super::settings::toggle::ToggleBuilder;
use super::{Attached, Member};

/// `to_utf8(out: mm_string*, path: std::wstring*)`. It owns `path` and frees it.
type ConvertFn = extern "system" fn(usize, usize);
static CONVERT_FN: FnSlot<ConvertFn> = FnSlot::new();
/// `reserve(mm_string*, bytes)`
type ReserveFn = extern "system" fn(usize, u32);
static RESERVE_FN: FnSlot<ReserveFn> = FnSlot::new();
/// `tidy(std::wstring*)`
type TidyFn = extern "system" fn(usize);
static TIDY_FN: FnSlot<TidyFn> = FnSlot::new();

extern "system" fn convert_hook(out: usize, path: usize) {
    let (Some(reserve), Some(tidy)) = (RESERVE_FN.try_get(), TIDY_FN.try_get()) else {
        return CONVERT_FN.get()(out, path);
    };
    // SAFETY: the game called its conversion with this path.
    let Some(text) = (unsafe { path_string::to_utf8(path) }) else {
        return CONVERT_FN.get()(out, path);
    };
    let Ok(len) = u32::try_from(text.len()) else {
        return CONVERT_FN.get()(out, path);
    };
    reserve(out, len.wrapping_add(1));
    // SAFETY: `out` is the game's string, which now has room for the text and its terminator
    // (nothing of the path has been touched yet, so the original can still take over).
    unsafe {
        let data: usize = rd(out);
        if !ok(data) {
            return CONVERT_FN.get()(out, path);
        }
        std::ptr::copy_nonoverlapping(text.as_ptr(), data as *mut u8, text.len());
        wr::<u8>(data + text.len(), 0);
        wr::<u32>(out + 8, len);
    }
    tidy(path);
}

pub struct FastPathStringsTweak;

impl Member for FastPathStringsTweak {
    fn attach<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> Attached<'b, 'r, Self> {
        let addr = aob::PATH_TO_UTF8.find(toggle.builder().region)?;
        // SAFETY: the pattern matches the entry of the conversion, which has these calls in
        // it; the slots are set before the detour that reads them exists.
        let detour = unsafe {
            RESERVE_FN.set(call_target(addr + off::CALL_RESERVE)?);
            TIDY_FN.set(call_target(addr + off::CALL_WSTR_TIDY)?);
            CONVERT_FN.detour(addr, convert_hook)?
        };

        Ok((Self, toggle.detour(detour, false)))
    }
}
