//! One shared hook on the C runtime's `_fsopen` (`FUN_1409afab8` on 1.15.27), which every
//! `fopen` the game does goes through.
//!
//! Two tweaks want it (`missing_files` answers opens of files it knows aren't there, `profiler`
//! times opens), and they must not each detour the function: see `editor_destructor.rs` for why.
//! Tweaks call [`acquire`] in `new` and [`release`] in `uninit`.

use std::ffi::c_char;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use memory_rs::internal::memory_region::MemoryRegion;
use retour::GenericDetour;

use crate::internals::{aob, crt};
use crate::mem::{call_target, FnSlot};

type FsopenFn = extern "C" fn(*const c_char, *const c_char, i32) -> usize;
type ErrnoFn = extern "C" fn() -> *mut i32;

static DETOUR: Mutex<Option<GenericDetour<FsopenFn>>> = Mutex::new(None);
static ORIGINAL: FnSlot<FsopenFn> = FnSlot::new();
static ERRNO: FnSlot<ErrnoFn> = FnSlot::new();
static USERS: AtomicUsize = AtomicUsize::new(0);

/// Runs on whichever thread opens the file, so everything it calls must be thread-safe and
/// must not panic.
extern "C" fn hook(name: *const c_char, mode: *const c_char, share: i32) -> usize {
    if name.is_null() || mode.is_null() {
        return ORIGINAL.get()(name, mode, share);
    }
    // SAFETY: both are non-null, and the C runtime is about to read them as C strings itself.
    if unsafe { super::missing_files::known_missing(name, mode) } {
        if super::profiler::verifying() {
            // The answer is only checked, not used: the open goes to the system as it would
            // without the tweak, and the profile notes whether it agreed.
            let started = Instant::now();
            let file = ORIGINAL.get()(name, mode, share);
            let micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            // SAFETY: as above.
            unsafe { super::profiler::on_fopen(name, file != 0, micros, true) };
            return file;
        }
        // SAFETY: as above.
        unsafe { super::profiler::on_fopen(name, false, 0, true) };
        if let Some(errno) = ERRNO.try_get() {
            let errno = errno();
            if !errno.is_null() {
                // SAFETY: `_errno` returns the calling thread's `errno`.
                unsafe { *errno = crt::ENOENT };
            }
        }
        return 0;
    }
    if !super::profiler::recording() {
        return ORIGINAL.get()(name, mode, share);
    }
    let started = Instant::now();
    let file = ORIGINAL.get()(name, mode, share);
    let micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    // SAFETY: as above.
    unsafe { super::profiler::on_fopen(name, file != 0, micros, false) };
    file
}

/// Install the hook if this is the first user.
pub fn acquire(region: &MemoryRegion) -> anyhow::Result<()> {
    let mut guard = DETOUR.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.is_none() {
        let addr = aob::CRT_FSOPEN.find(region)?;
        // SAFETY: the pattern matches the entry of `_fsopen`, and covers the `CALL _errno` at
        // this offset.
        unsafe {
            ERRNO.set(call_target(addr + crt::FSOPEN_ERRNO_CALL)?);
            *guard = Some(ORIGINAL.hook(addr, hook)?);
        }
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
            // SAFETY: the detour is ours.
            unsafe { det.disable()? };
        }
    }
    Ok(())
}
