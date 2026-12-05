//! MSVC run-time type information: the class name of a polymorphic game object.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::mem::rd;

static IMAGE_START: AtomicUsize = AtomicUsize::new(0);
static IMAGE_END: AtomicUsize = AtomicUsize::new(0);

/// Tells this module where the game's executable is mapped. Until then nothing counts as
/// [`in_image`], so [`rtti_name`] finds no names.
pub fn set_image(start: usize, end: usize) {
    IMAGE_START.store(start, Ordering::Relaxed);
    IMAGE_END.store(end, Ordering::Relaxed);
}

/// Whether `addr` is inside the game's executable (where vtables and RTTI live).
#[must_use]
pub fn in_image(addr: usize) -> bool {
    (IMAGE_START.load(Ordering::Relaxed)..IMAGE_END.load(Ordering::Relaxed)).contains(&addr)
}

/// Mangled RTTI name (`.?AVc_ui_properties_element_slider@@`) of a polymorphic object.
///
/// # Safety
/// `object` must be readable for 8 bytes.
#[must_use]
pub unsafe fn rtti_name(object: usize) -> Option<String> {
    let vtable: usize = rd(object);
    if !in_image(vtable) {
        return None;
    }
    // vtable[-1] = RTTICompleteObjectLocator { sig, offset, cd_offset, type_rva, class_rva, self_rva }
    let col: usize = rd(vtable - 8);
    if !in_image(col) || rd::<u32>(col) != 1 {
        return None;
    }
    let base = col.wrapping_sub(rd::<u32>(col + 0x14) as usize);
    let type_desc = base + rd::<u32>(col + 0xc) as usize;
    if !in_image(type_desc) {
        return None;
    }
    // TypeDescriptor { vtable, spare, char name[] }
    let name = std::ffi::CStr::from_ptr((type_desc + 0x10) as *const std::ffi::c_char);
    Some(name.to_string_lossy().into_owned())
}

/// `.?AVfoo@@` -> `foo`; `.?AV?$foo@H@@` -> `foo<H>` (template argument left mangled).
#[must_use]
pub fn demangle(mangled: &str) -> String {
    let s = mangled.trim_start_matches(".?AV").trim_start_matches(".?AU");
    if let Some(t) = s.strip_prefix("?$") {
        let (name, arg) = t.split_once('@').unwrap_or((t, ""));
        format!("{name}<{}>", arg.trim_end_matches('@'))
    } else {
        s.trim_end_matches('@').to_owned()
    }
}
