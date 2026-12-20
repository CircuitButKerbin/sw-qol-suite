//! Stops the oxygen and temperature bars flickering on in a sealed cabin that moves fast.
//!
//! Each tick the game finds the room a character breathes from by looking up a point on it in
//! each body's rooms ([`room_lookup`]). The lookup places the point with a copy of
//! the body's pose that the body's physics job (on another thread) makes when it runs, which is
//! sometimes the pose of the tick before. A seated character then comes out a tick's travel
//! behind its seat (1.4 m at 85 m/s), outside a small cabin, and breathes the outside air until
//! the timing changes. Here those lookups place the point with the body's current pose.
//!
//! Only that call is changed: the hook is entered through [`lookup_entry`], which passes the
//! caller's return address on and keeps the registers MSVC callers may count on. Every other
//! call (objects × bodies, every tick: hundreds of thousands a second in a busy world) goes
//! straight through after one comparison. The object-room loop (`FUN_140598080`) uses the same
//! lookup and race, but its rooms (`object + 0x1f8`) are not what a character breathes, and
//! correcting its calls cost 10 TPS in a busy world.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::internals::{aob, room_lookup};
use crate::mem::{call_target, ok, rd, FnSlot};
use crate::tweaks::settings::toggle::ToggleBuilder;

/// `(system, &point, &out, &index) -> found` (in AL).
type LookupFn = extern "system" fn(usize, usize, usize, usize) -> usize;
static LOOKUP_FN: FnSlot<LookupFn> = FnSlot::new();

/// Return address of the call that is changed: the character's breathing room.
static CALLER: AtomicUsize = AtomicUsize::new(0);
/// The point handed to the lookup in place of the caller's (`f64 × 3`). Only the world update
/// thread runs the loop, one call at a time.
static POINT: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Whether a point was moved yet this run (it is logged once).
static LOGGED: AtomicBool = AtomicBool::new(false);

/// Where the detour enters: copies the return address into a fifth argument for
/// [`lookup_hook`], and keeps R10, R11 and XMM0–5 across it (MSVC's callers can keep values
/// there across a call it can see into).
#[unsafe(naked)]
extern "system" fn lookup_entry(_system: usize, _point: usize, _out: usize, _index: usize) -> usize {
    core::arch::naked_asm!(
        // entry: RSP = 8 mod 16, the return address at [RSP]
        "push r10",
        "push r11",
        // 8 + 16 + 0x98 = 0xb0: aligned
        "sub rsp, 0x98",
        "movaps xmmword ptr [rsp + 0x30], xmm0",
        "movaps xmmword ptr [rsp + 0x40], xmm1",
        "movaps xmmword ptr [rsp + 0x50], xmm2",
        "movaps xmmword ptr [rsp + 0x60], xmm3",
        "movaps xmmword ptr [rsp + 0x70], xmm4",
        "movaps xmmword ptr [rsp + 0x80], xmm5",
        "mov rax, qword ptr [rsp + 0xa8]",
        "mov qword ptr [rsp + 0x20], rax",
        "call {hook}",
        "movaps xmm0, xmmword ptr [rsp + 0x30]",
        "movaps xmm1, xmmword ptr [rsp + 0x40]",
        "movaps xmm2, xmmword ptr [rsp + 0x50]",
        "movaps xmm3, xmmword ptr [rsp + 0x60]",
        "movaps xmm4, xmmword ptr [rsp + 0x70]",
        "movaps xmm5, xmmword ptr [rsp + 0x80]",
        "add rsp, 0x98",
        "pop r11",
        "pop r10",
        "ret",
        hook = sym lookup_hook,
    );
}

extern "system" fn lookup_hook(system: usize, point: usize, out: usize, index: usize, ret: usize) -> usize {
    // `point` is the caller's stack variable: no need for (slow) `readable` here
    if ret != CALLER.load(Ordering::Relaxed) || !ok(point) {
        return LOOKUP_FN.get()(system, point, out, index);
    }
    // SAFETY: `point` is the caller's `f64 × 3`; this is the character's lookup, on the world
    // update thread, and `system` one of the bodies it asks.
    let p: [f64; 3] = unsafe { rd(point) };
    let Some(moved) = (unsafe { room_lookup::place_with_current_pose(system, p) }) else {
        return LOOKUP_FN.get()(system, point, out, index);
    };
    let shift = (0..3).map(|i| (moved[i] - p[i]).abs()).fold(0.0, f64::max);
    // the copy is the current pose (to rounding): nothing to do
    if !(shift > 1e-6 && shift < 1000.0) {
        return LOOKUP_FN.get()(system, point, out, index);
    }
    if !LOGGED.swap(true, Ordering::Relaxed) {
        crate::log::line(&format!(
            "Vanilla Bugfixes: a character's room lookup was placed with a body pose {shift:.2} m off (and any after it this run)"
        ));
    }
    for (slot, v) in POINT.iter().zip(moved) {
        slot.store(v.to_bits(), Ordering::Relaxed);
    }
    LOOKUP_FN.get()(system, POINT.as_ptr() as usize, out, index)
}

pub(super) fn patch<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> anyhow::Result<ToggleBuilder<'b, 'r>> {
    let lookup = aob::ROOM_AT_POINT.find(toggle.builder().region)?;
    // the room a character breathes from (the one the bars show)
    let call = aob::CHARACTER_ROOM_CALL.find(toggle.builder().region)? + room_lookup::off::CHARACTER_ROOM_CALL_AT;
    // SAFETY: the pattern matched a `call` there.
    if !unsafe { call_target(call) }.is_ok_and(|t| t == lookup) {
        return Err(aob::CHARACTER_ROOM_CALL.error("it doesn't call the room lookup"));
    }
    CALLER.store(call + 5, Ordering::Relaxed);
    // SAFETY: the pattern matches the entry of the room lookup, `(ptr, ptr, ptr, ptr) -> u8`.
    let detour = unsafe { LOOKUP_FN.detour(lookup, lookup_entry)? };
    Ok(toggle.detour(detour, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for the game's lookup: clobbers R11 and returns the point's x.
    #[unsafe(naked)]
    extern "system" fn fake_lookup(_s: usize, _p: usize, _o: usize, _i: usize) -> usize {
        core::arch::naked_asm!("xor r11d, r11d", "mov rax, qword ptr [rdx]", "ret");
    }

    /// Calls [`lookup_entry`] with a value in R11 and returns what R11 holds afterwards.
    #[unsafe(naked)]
    extern "system" fn r11_after(_point: usize) -> u64 {
        core::arch::naked_asm!(
            "sub rsp, 0x28",
            "mov rdx, rcx",
            "xor ecx, ecx",
            "xor r8d, r8d",
            "xor r9d, r9d",
            "mov r11, 0x5157abcd",
            "call {entry}",
            "mov rax, r11",
            "add rsp, 0x28",
            "ret",
            entry = sym lookup_entry,
        );
    }

    #[test]
    fn the_entry_keeps_r11_and_passes_the_call_through() {
        // SAFETY: `fake_lookup` has the lookup's signature.
        unsafe { LOOKUP_FN.set(fake_lookup as *const () as usize) };
        let point = [12.5f64, 0.0, 0.0];
        // not a caller we know: the point goes through unchanged
        assert_eq!(lookup_entry(0, point.as_ptr() as usize, 0, 0), 12.5f64.to_bits() as usize);
        assert_eq!(r11_after(point.as_ptr() as usize), 0x5157_abcd);
    }
}
