//! Shared hooks on the ways `c_game_state_vehicle_editor` stops being usable (1.15.27):
//!
//! - its scalar deleting destructor (`FUN_140875210`, vtable slot 0, object size `0x9d30`);
//! - its unload (`FUN_1407d2fe0`, vtable slot 2), which destroys every element of the editor's
//!   UI (the interface at `ED_INTERFACE`, the property widgets, ...) and releases its resources
//!   but leaves the editor object allocated, with its pointers to that UI dangling.
//!   `c_application_state_game`'s unload (`FUN_14084c850`, vtable slot 3) calls it on every
//!   game state (`0x14084ca99`) when the game leaves the world (exit to menu); the states are
//!   only deleted by that object's destructor.
//! - its exit (`FUN_1407d4000`, vtable slot 4), which frees nothing: the game's state switch
//!   (`FUN_14084e2b0`) calls it on the state it leaves, and slot 3 (`FUN_1407d3570`, enter) on
//!   the one it goes to. Hooked so the suite's editor windows and overlays go the moment the
//!   editor is left, instead of when it hasn't updated for a while.
//!
//! Several tweaks need to know when either happens. They must not each detour the functions:
//! the second detour would sit on top of the first, and removing them in the wrong order
//! restores stale bytes (a jump into a freed relay, i.e. a crash the next time an editor is
//! destroyed). Tweaks call [`acquire`] in `new` and [`release`] in `uninit`. The hooks are
//! installed by the first acquire and removed by the last release.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::internals::aob;
use memory_rs::internal::memory_region::MemoryRegion;

use crate::mem::{FnSlot, Hook};

type DtorFn = extern "system" fn(usize, u32) -> usize;
type UnloadFn = extern "system" fn(usize);

type ExitFn = extern "system" fn(usize, usize, usize, usize);

/// The three detours, kept together: they go in and come out as one.
type Detours = (Hook<DtorFn>, Hook<UnloadFn>, Hook<ExitFn>);

static DETOURS: Mutex<Option<Detours>> = Mutex::new(None);
static ORIGINAL: FnSlot<DtorFn> = FnSlot::new();
static ORIGINAL_UNLOAD: FnSlot<UnloadFn> = FnSlot::new();
static ORIGINAL_EXIT: FnSlot<ExitFn> = FnSlot::new();
static USERS: AtomicUsize = AtomicUsize::new(0);

extern "system" fn hook(editor: usize, flags: u32) -> usize {
    // keep these cheap: they run inside the game's destructor
    super::transform_edit::on_editor_destroyed(editor);
    super::editor_overlay::on_editor_destroyed(editor);
    ORIGINAL.get()(editor, flags)
}

extern "system" fn unload_hook(editor: usize) {
    // The editor object survives this, so pointers into it (the placement transform) stay
    // valid; everything read through the editor's UI does not. A later camera update makes
    // the editor current again if the game reloads it.
    super::editor_overlay::on_editor_destroyed(editor);
    ORIGINAL_UNLOAD.get()(editor);
}

extern "system" fn exit_hook(editor: usize, a2: usize, a3: usize, a4: usize) {
    // Not current any more; the camera update makes it current again when it is entered.
    super::editor_overlay::on_editor_destroyed(editor);
    ORIGINAL_EXIT.get()(editor, a2, a3, a4);
}

/// Install the hooks if this is the first user.
pub fn acquire(region: &MemoryRegion) -> anyhow::Result<()> {
    let mut guard = DETOURS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.is_none() {
        let dtor = aob::EDITOR_DESTRUCTOR.find(region)?;
        let unload = aob::EDITOR_UNLOAD.find(region)?;
        let exit = aob::EDITOR_EXIT.find(region)?;
        // SAFETY: the patterns match the entries of the editor's deleting destructor, of its
        // unload and of its exit.
        *guard = Some(unsafe {
            (ORIGINAL.hook(dtor, hook)?, ORIGINAL_UNLOAD.hook(unload, unload_hook)?, ORIGINAL_EXIT.hook(exit, exit_hook)?)
        });
    }
    USERS.fetch_add(1, Ordering::AcqRel);
    Ok(())
}

/// Remove the hooks when the last user releases them.
pub fn release() -> anyhow::Result<()> {
    let mut guard = DETOURS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let users = USERS.load(Ordering::Acquire);
    if users == 0 {
        return Ok(());
    }
    USERS.store(users - 1, Ordering::Release);
    if users == 1 {
        if let Some((dtor, unload, exit)) = guard.take() {
            unsafe {
                dtor.disable()?;
                unload.disable()?;
                exit.disable()?;
            }
        }
    }
    Ok(())
}
