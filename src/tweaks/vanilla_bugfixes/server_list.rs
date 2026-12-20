//! Refreshing the Internet server list too quickly no longer empties it.
//!
//! Steam refuses server list queries that come too quickly: it completes them at once with no
//! servers. The game clears the list as soon as it asks ([`server_list`]), so a refused refresh
//! left it empty until Steam answered again, up to a minute later. Here the list is kept through
//! the refresh and cleared when the first new server arrives instead; a refused query changes
//! nothing.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::internals::{aob, server_list};
use crate::mem::{call_target, FnSlot};
use crate::tweaks::settings::toggle::ToggleBuilder;

/// `(manager)`: refresh the list.
type RefreshFn = extern "system" fn(usize);
/// `(manager, request, index)`: Steam's `ServerResponded` / `ServerFailedToRespond`.
type ResultFn = extern "system" fn(usize, usize, usize);
/// `(list)`: the game's clear of the list (frees each entry's name and the storage).
type ClearFn = extern "system" fn(usize);

static REFRESH: FnSlot<RefreshFn> = FnSlot::new();
static RESPONDED: FnSlot<ResultFn> = FnSlot::new();
static FAILED: FnSlot<ResultFn> = FnSlot::new();
static CLEAR: FnSlot<ClearFn> = FnSlot::new();

/// The manager whose old list is still shown, waiting for the first result of its new query
/// (0: none). Only compared with the manager a callback runs on, never followed.
static PENDING: AtomicUsize = AtomicUsize::new(0);

extern "system" fn refresh_hook(manager: usize) {
    // SAFETY: the pattern matches the refresh's entry, so `manager` is the live manager; this
    // runs on the main thread, as do Steam's callbacks (`SteamAPI_RunCallbacks`).
    unsafe {
        let old = server_list::take_list(manager);
        // the game's clear now finds an empty list, and the new query starts as before
        REFRESH.get()(manager);
        server_list::put_list(manager, old);
    }
    PENDING.store(manager, Ordering::Release);
}

/// Before the first result of a refresh is added, clears the old list it kept.
fn first_result(manager: usize) {
    if PENDING.compare_exchange(manager, 0, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        CLEAR.get()(manager + server_list::off::MANAGER_LIST);
    }
}

extern "system" fn responded_hook(manager: usize, request: usize, index: usize) {
    first_result(manager);
    RESPONDED.get()(manager, request, index);
}

extern "system" fn failed_hook(manager: usize, request: usize, index: usize) {
    first_result(manager);
    FAILED.get()(manager, request, index);
}

/// Forgets the manager waiting for its first result (the fix is off, or the suite unloads).
pub(super) fn forget_pending() {
    PENDING.store(0, Ordering::Release);
}

pub(super) fn patch<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> anyhow::Result<ToggleBuilder<'b, 'r>> {
    let refresh = aob::SERVER_LIST_REFRESH.find(toggle.builder().region)?;
    let responded = aob::SERVER_LIST_RESPONDED.find(toggle.builder().region)?;
    let failed = aob::SERVER_LIST_FAILED.find(toggle.builder().region)?;
    // SAFETY: the refresh pattern has the clear's `call` at this offset.
    let clear = unsafe { call_target(refresh + server_list::off::REFRESH_CLEAR_CALL)? };
    // SAFETY: the patterns match the entries of the refresh (`(manager)`) and of Steam's two
    // result callbacks (`(manager, request, index)`, virtuals called by Steam, so they keep to
    // the calling convention); the clear is the game's, `(list)`.
    let (refresh, responded, failed) = unsafe {
        CLEAR.set(clear);
        (
            REFRESH.detour(refresh, refresh_hook)?,
            RESPONDED.detour(responded, responded_hook)?,
            FAILED.detour(failed, failed_hook)?,
        )
    };
    Ok(toggle
        .detour(refresh, false)
        .detour(responded, false)
        .detour(failed, false)
        .on_value_changed(|on| {
            if !on {
                forget_pending();
            }
        }))
}
