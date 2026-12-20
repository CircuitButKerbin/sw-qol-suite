//! Removes the five-second freeze when joining a server.
//!
//! When the connection to the host opens, the client asks Steam for an auth ticket and then,
//! on the main thread, waits for Steam to confirm it: `while (now < start + 5000 &&
//! !confirmed) Sleep(10);` ([`aob::JOIN_WAIT_LOOP`]). The confirmation is a Steam callback,
//! and Steam only delivers callbacks when the game calls `SteamAPI_RunCallbacks`, which it does
//! from the main thread's frame. So the flag can never be set inside the loop, and the game
//! always sleeps the whole five seconds with its window not answering.
//!
//! The loop's `CALL [Sleep]` is pointed at [`wait_sleep`], which runs Steam's callbacks and
//! sleeps 1 ms. The loop then ends as soon as Steam confirms the ticket (a few hundred ms), and
//! still gives up after five seconds if it doesn't. The same fix as coral-loader's
//! `join::ticket_wait` (stormworks-internals `notes/join-flow.md`), but on this one call instead
//! of the game's `Sleep` import.
//!
//! Only the call's `rel32` changes (to a [`near_slot`] holding [`wait_sleep`]'s address), so
//! every instruction stays where it is. A first version replaced the `Sleep` call and the clock
//! read after it with a longer call sequence, and crashed when it was turned on while the main
//! thread sat in the loop's `Sleep`: `Sleep` returned into the middle of the new bytes.

use std::time::Duration;

use hudhook::windows::core::s;
use hudhook::windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};

use crate::internals::aob;
use crate::mem::{near_slot, rd, FnSlot};
use crate::tweaks::settings::toggle::ToggleBuilder;
use crate::tweaks::InjectAt;

/// `Sleep`, as the loop calls it.
type SleepFn = extern "system" fn(u32);
/// `SteamAPI_RunCallbacks`.
type RunCallbacksFn = extern "C" fn();

static RUN_CALLBACKS_FN: FnSlot<RunCallbacksFn> = FnSlot::new();

/// Called by the wait loop in place of `Sleep(10)`. Runs Steam's callbacks on the thread that
/// normally runs them, outside any callback (the loop is reached from the network step of the
/// main thread's frame), as coral-loader does.
extern "system" fn wait_sleep(_ms: u32) {
    if let Some(run_callbacks) = RUN_CALLBACKS_FN.try_get() {
        run_callbacks();
    }
    std::thread::sleep(Duration::from_millis(1));
}

pub(super) fn patch<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> anyhow::Result<ToggleBuilder<'b, 'r>> {
    // SAFETY: names are NUL-terminated literals; the game loads steam_api64.dll at start.
    let run_callbacks = unsafe {
        GetModuleHandleA(s!("steam_api64.dll"))
            .ok()
            .and_then(|module| GetProcAddress(module, s!("SteamAPI_RunCallbacks")))
    }
    .ok_or_else(|| anyhow::anyhow!("Couldn't find SteamAPI_RunCallbacks in steam_api64.dll"))?;
    // SAFETY: `SteamAPI_RunCallbacks` is `void(void)`.
    unsafe { RUN_CALLBACKS_FN.set(run_callbacks as usize) };

    let call = aob::JOIN_WAIT_LOOP.find(toggle.builder().region)?.wrapping_add(aob::JOIN_WAIT_SLEEP_CALL);
    // SAFETY: the pattern matched these 6 bytes as `FF 15 rel32`.
    anyhow::ensure!(unsafe { rd::<[u8; 2]>(call) } == [0xff, 0x15], aob::JOIN_WAIT_LOOP.error("its Sleep call"));
    let next = call + 6;
    let slot = near_slot(next, wait_sleep as SleepFn as usize)?;
    let rel = i32::try_from(slot.wrapping_sub(next).cast_signed())?;
    let injection = toggle.builder().injection(
        &aob::JOIN_WAIT_LOOP,
        rel.to_le_bytes().to_vec(),
        InjectAt::StartOffset((aob::JOIN_WAIT_SLEEP_CALL + 2).try_into()?),
    )?;
    Ok(toggle.injection(injection, false))
}
