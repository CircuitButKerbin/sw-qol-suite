//! The system's "open file" and "save file" windows, for tools that work on files.
//!
//! Both block until the user is done, so call them from a thread of their own, never from the
//! render or the game's thread.

use std::ffi::CString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use winapi::um::commdlg::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR,
    OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use winapi::um::stringapiset::WideCharToMultiByte;
use winapi::um::winnls::CP_ACP;

/// Which window to show.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Pick a file that exists.
    Open,
    /// Pick where to write a file (asks before replacing one).
    Save,
}

/// Shows the window and returns the chosen path (UTF-16, no terminator), or `None` if the user
/// cancelled. `filter` is pairs of description and pattern, e.g. `[("Vehicle (*.xml)",
/// "*.xml")]`; `extension` (without the dot) is added to a name typed without one.
#[must_use]
pub fn pick(kind: Kind, title: &str, filter: &[(&str, &str)], extension: Option<&str>) -> Option<Vec<u16>> {
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
    let mut filters: Vec<u16> = Vec::new();
    for (name, pattern) in filter {
        filters.extend(wide(name));
        filters.extend(wide(pattern));
    }
    filters.push(0);
    let title = wide(title);
    let extension = extension.map(wide);
    let mut file = [0u16; 1024];
    // The game opens its files by relative path, so the working directory must survive this.
    let cwd = std::env::current_dir().ok();

    // SAFETY: a zeroed OPENFILENAMEW with its size set is a valid one, and the buffers it
    // points at outlive the call.
    let chosen = unsafe {
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        #[allow(clippy::cast_possible_truncation)]
        {
            ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
            ofn.nMaxFile = file.len() as u32;
        }
        ofn.lpstrFilter = filters.as_ptr();
        ofn.lpstrFile = file.as_mut_ptr();
        ofn.lpstrTitle = title.as_ptr();
        ofn.lpstrDefExt = extension.as_ref().map_or(std::ptr::null(), Vec::as_ptr);
        ofn.Flags = OFN_EXPLORER | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_HIDEREADONLY;
        match kind {
            Kind::Open => {
                ofn.Flags |= OFN_FILEMUSTEXIST;
                GetOpenFileNameW(&raw mut ofn) != 0
            },
            Kind::Save => {
                ofn.Flags |= OFN_OVERWRITEPROMPT;
                GetSaveFileNameW(&raw mut ofn) != 0
            },
        }
    };
    if let Some(cwd) = cwd {
        let _ = std::env::set_current_dir(cwd);
    }
    if !chosen {
        return None;
    }
    let len = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    Some(file[..len].to_vec())
}

/// [`pick`], as a path for `std::fs`.
#[must_use]
pub fn pick_path(kind: Kind, title: &str, filter: &[(&str, &str)], extension: Option<&str>) -> Option<PathBuf> {
    pick(kind, title, filter, extension).map(|wide| PathBuf::from(std::ffi::OsString::from_wide(&wide)))
}

/// `path` for the game's C runtime (`fopen`): in the system's code page, `/` separated. `None`
/// if it has characters that code page lacks.
#[must_use]
pub fn to_code_page(path: &[u16]) -> Option<CString> {
    let mut lost = 0i32;
    let len = i32::try_from(path.len()).ok()?;
    if len == 0 {
        return CString::new("").ok();
    }
    let mut out = vec![0u8; path.len() * 4 + 1];
    // SAFETY: the buffers are as long as the lengths given.
    let written = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            0,
            path.as_ptr(),
            len,
            out.as_mut_ptr().cast(),
            i32::try_from(out.len()).ok()?,
            std::ptr::null(),
            &raw mut lost,
        )
    };
    if written <= 0 || lost != 0 {
        return None;
    }
    out.truncate(usize::try_from(written).ok()?);
    for b in &mut out {
        if *b == b'\\' {
            *b = b'/';
        }
    }
    CString::new(out).ok()
}
