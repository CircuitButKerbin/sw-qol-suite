//! One shared hook on `c_game_state_vehicle_editor`'s scalar deleting destructor
//! (`FUN_1408141b0` on 1.15.27, vtable slot 0, object size `0x9cf8`).
//!
//! Several tweaks need to know when the editor is freed. They must not each detour the
//! function: the second detour would sit on top of the first, and removing them in the wrong
//! order restores stale bytes (a jump into a freed relay, i.e. a crash the next time an editor
//! is destroyed). Tweaks call [`acquire`] in `new` and [`release`] in `uninit`. The hook is
//! installed by the first acquire and removed by the last release.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::internals::aob;
use memory_rs::internal::memory_region::MemoryRegion;
use retour::GenericDetour;

use crate::mem::FnSlot;

type DtorFn = extern "system" fn(usize, u32) -> usize;

static DETOUR: Mutex<Option<GenericDetour<DtorFn>>> = Mutex::new(None);
static ORIGINAL: FnSlot<DtorFn> = FnSlot::new();
static USERS: AtomicUsize = AtomicUsize::new(0);

extern "system" fn hook(editor: usize, flags: u32) -> usize {
    // keep these cheap: they run inside the game's destructor
    super::transform_edit::on_editor_destroyed(editor);
    super::editor_overlay::on_editor_destroyed(editor);
    ORIGINAL.get()(editor, flags)
}

/// Install the hook if this is the first user.
pub fn acquire(region: &MemoryRegion) -> anyhow::Result<()> {
    let mut guard = DETOUR.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.is_none() {
        let addr = aob::EDITOR_DESTRUCTOR.find(region)?;
        // SAFETY: the pattern matches the entry of the editor's deleting destructor.
        *guard = Some(unsafe { ORIGINAL.hook(addr, hook)? });
    }
    USERS.fetch_add(1, Ordering::AcqRel);
    Ok(())
}

/// Remove the hook when the last user releases it.
pub fn release() -> anyhow::Result<()> {
    let mut guard = DETOUR.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let users = USERS.load(Ordering::Acquire);
    if users == 0 {
        return Ok(());
    }
    USERS.store(users - 1, Ordering::Release);
    if users == 1 {
        if let Some(det) = guard.take() {
            unsafe { det.disable()? };
        }
    }
    Ok(())
}
