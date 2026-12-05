//! The system clipboard for Dear `ImGui`.
//!
//! `imgui-sys` builds Dear `ImGui` with `IMGUI_DISABLE_WIN32_FUNCTIONS`, which leaves out its own
//! Windows clipboard code, and `imgui` starts every context with a clipboard that drops whatever
//! is copied and never has anything to paste. hudhook doesn't replace it. Without
//! [`install`], `Ui::set_clipboard_text` (e.g. "Copy Full Version") and Ctrl+C / Ctrl+V in text
//! fields silently do nothing.

use std::ptr;

use hudhook::imgui::{ClipboardBackend, Context};
use winapi::um::winbase::{GlobalAlloc, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use winapi::um::winuser::{
    CloseClipboard, EmptyClipboard, GetActiveWindow, GetClipboardData, OpenClipboard, SetClipboardData, CF_UNICODETEXT,
};

/// Use the Windows clipboard for `ctx`.
pub fn install(ctx: &mut Context) {
    ctx.set_clipboard_backend(Win32Clipboard);
}

/// The Windows clipboard, as UTF-16 text (`CF_UNICODETEXT`).
struct Win32Clipboard;

/// Opens the clipboard for as long as it lives.
struct Open;

impl Open {
    /// Opens the clipboard, owned by the game's window: these calls come from the UI, which runs
    /// on the game's window thread. (Opened with no owner, `EmptyClipboard` leaves it ownerless
    /// and `SetClipboardData` may then fail.)
    fn new() -> Option<Self> {
        // SAFETY: no preconditions; a null window is allowed.
        unsafe { (OpenClipboard(GetActiveWindow()) != 0).then_some(Self) }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: only reached when `OpenClipboard` succeeded.
        unsafe { CloseClipboard() };
    }
}

impl ClipboardBackend for Win32Clipboard {
    fn get(&mut self) -> Option<String> {
        let _open = Open::new()?;
        // SAFETY: the clipboard is open; the handle is only used while it stays open, and the
        // text is read within the size `GlobalSize` reports.
        unsafe {
            let handle = GetClipboardData(CF_UNICODETEXT);
            if handle.is_null() {
                return None;
            }
            let data = GlobalLock(handle).cast::<u16>();
            if data.is_null() {
                return None;
            }
            let units = std::slice::from_raw_parts(data, GlobalSize(handle) / 2);
            let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
            let text = String::from_utf16_lossy(&units[..len]);
            GlobalUnlock(handle);
            Some(text)
        }
    }

    fn set(&mut self, value: &str) {
        let wide: Vec<u16> = value.encode_utf16().chain([0]).collect();
        let Some(_open) = Open::new() else { return };
        // SAFETY: the clipboard is open; the allocation is `wide.len()` units long and written
        // only while locked. Once `SetClipboardData` succeeds the system owns it, so it's only
        // freed if that fails.
        unsafe {
            EmptyClipboard();
            let handle = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2);
            if handle.is_null() {
                return;
            }
            let data = GlobalLock(handle).cast::<u16>();
            if data.is_null() {
                GlobalFree(handle);
                return;
            }
            ptr::copy_nonoverlapping(wide.as_ptr(), data, wide.len());
            GlobalUnlock(handle);
            if SetClipboardData(CF_UNICODETEXT, handle).is_null() {
                GlobalFree(handle);
            }
        }
    }
}
