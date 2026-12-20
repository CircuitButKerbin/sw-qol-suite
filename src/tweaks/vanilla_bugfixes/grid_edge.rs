//! Stops the game hanging for minutes when it builds a vehicle with linear tracks
//! at the edge of the editor's grid.
//!
//! The game finds what is in a vehicle's voxel with a tree over 256-voxel cubes, and that
//! lookup doesn't check that the voxel is inside its cube: one past the edge comes out at the
//! edge voxel ([`voxel_tree`]). When the game joins linear tracks into one, it steps from each
//! track along its axis while the next voxel holds a matching track. At the top of the grid the
//! "next" track is the same one, so it steps about two billion times (until the coordinate
//! wraps), around a minute per column of tracks, and the joined track comes out ~500,000 km
//! long. Here a lookup outside its cube finds nothing, as it does for an empty voxel.
//!
//! The game's callers keep values in registers the lookup happens not to touch (R11, XMM0–5),
//! so the hook is entered through [`lookup_entry`], which keeps them.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::internals::{aob, voxel_tree};
use crate::mem::FnSlot;
use crate::tweaks::settings::toggle::ToggleBuilder;

/// The voxel lookup: `(tree, &pos, &node, &origin, size) -> slot`.
type LookupFn = extern "system" fn(usize, usize, usize, usize, i32) -> usize;
static LOOKUP_FN: FnSlot<LookupFn> = FnSlot::new();

/// Whether a lookup was turned away yet this run (it is logged once).
static LOGGED: AtomicBool = AtomicBool::new(false);

/// Where the detour enters. The game's callers count on more than the calling convention
/// promises: the lookup leaves R11 and XMM0–5 alone, and its callers keep values there across
/// the call (the component loader's loop counter is in R11). This keeps them for
/// [`lookup_hook`], copying the stack argument across.
#[unsafe(naked)]
extern "system" fn lookup_entry(_tree: usize, _pos: usize, _node: usize, _origin: usize, _size: i32) -> usize {
    core::arch::naked_asm!(
        // entry: RSP = 8 mod 16, `size` at [RSP+0x28]
        "push r11",
        "sub rsp, 0x90",
        "movaps xmmword ptr [rsp + 0x30], xmm0",
        "movaps xmmword ptr [rsp + 0x40], xmm1",
        "movaps xmmword ptr [rsp + 0x50], xmm2",
        "movaps xmmword ptr [rsp + 0x60], xmm3",
        "movaps xmmword ptr [rsp + 0x70], xmm4",
        "movaps xmmword ptr [rsp + 0x80], xmm5",
        "mov eax, dword ptr [rsp + 0xc0]",
        "mov dword ptr [rsp + 0x20], eax",
        "call {hook}",
        "movaps xmm0, xmmword ptr [rsp + 0x30]",
        "movaps xmm1, xmmword ptr [rsp + 0x40]",
        "movaps xmm2, xmmword ptr [rsp + 0x50]",
        "movaps xmm3, xmmword ptr [rsp + 0x60]",
        "movaps xmm4, xmmword ptr [rsp + 0x70]",
        "movaps xmm5, xmmword ptr [rsp + 0x80]",
        "add rsp, 0x90",
        "pop r11",
        "ret",
        hook = sym lookup_hook,
    );
}

extern "system" fn lookup_hook(tree: usize, pos: usize, node: usize, origin: usize, size: i32) -> usize {
    // SAFETY: `pos` and `origin` are the game's `i32 × 3` arguments for this call. Inner levels
    // of the descent are inside their cube whenever the top one is, so only the top one can fail.
    let (p, o) = unsafe { (voxel_tree::read_pos(pos), voxel_tree::read_pos(origin)) };
    let (Some(p), Some(o)) = (p, o) else {
        return LOOKUP_FN.get()(tree, pos, node, origin, size);
    };
    if voxel_tree::in_cube(p, o, size) {
        return LOOKUP_FN.get()(tree, pos, node, origin, size);
    }
    if !LOGGED.swap(true, Ordering::Relaxed) {
        crate::log::line(&format!(
            "Vanilla Bugfixes: a voxel lookup at {p:?} was outside its cube at {o:?} of {size} (and any after it this run)"
        ));
    }
    0
}

pub(super) fn patch<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> anyhow::Result<ToggleBuilder<'b, 'r>> {
    let addr = aob::VOXEL_TREE_LOOKUP.find(toggle.builder().region)?;
    // SAFETY: the pattern matches the entry of the voxel lookup, `(ptr, ptr, ptr, ptr, i32) -> ptr`.
    let detour = unsafe { LOOKUP_FN.detour(addr, lookup_entry)? };
    Ok(toggle.detour(detour, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for the game's lookup: clobbers R11 (which the real one doesn't) and
    /// returns its stack argument, `size`.
    #[unsafe(naked)]
    extern "system" fn fake_lookup(_t: usize, _p: usize, _n: usize, _o: usize, _size: i32) -> usize {
        core::arch::naked_asm!("xor r11d, r11d", "mov eax, dword ptr [rsp + 0x28]", "ret");
    }

    /// Calls [`lookup_entry`] the way the game's loader does, with a value in R11, and
    /// returns what R11 holds afterwards.
    #[unsafe(naked)]
    extern "system" fn r11_after(_pos: usize, _origin: usize) -> u64 {
        core::arch::naked_asm!(
            "sub rsp, 0x38",
            "mov dword ptr [rsp + 0x20], 256",
            "mov r9, rdx",
            "mov rdx, rcx",
            "xor ecx, ecx",
            "xor r8d, r8d",
            "mov r11, 0x5157abcd",
            "call {entry}",
            "mov rax, r11",
            "add rsp, 0x38",
            "ret",
            entry = sym lookup_entry,
        );
    }

    #[test]
    fn the_entry_keeps_r11_and_passes_size() {
        // SAFETY: `fake_lookup` has the lookup's signature.
        unsafe { LOOKUP_FN.set(fake_lookup as *const () as usize) };
        let origin = [0i32, 0, 0];
        let inside = [1i32, 255, 3];
        let outside = [1i32, 256, 3];
        let o = origin.as_ptr() as usize;
        assert_eq!(lookup_entry(0, inside.as_ptr() as usize, 0, o, 256), 256);
        assert_eq!(lookup_entry(0, outside.as_ptr() as usize, 0, o, 256), 0);
        assert_eq!(r11_after(inside.as_ptr() as usize, o), 0x5157_abcd);
    }
}
