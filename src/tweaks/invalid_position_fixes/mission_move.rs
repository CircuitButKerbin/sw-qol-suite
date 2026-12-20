//! Stops the crash moving mission objects that lost their physics.
//!
//! When a respawn stalls (the spawning state waits for the addon event queue to empty, and it
//! keeps filling), the backlog it leaves includes moves of mission object groups whose records
//! have no physics owner any more, and the game dereferences that null (`FUN_1406408f0`, read of
//! `0x8`). A null owner is now given an empty stand-in, so the move does nothing for that record.
//! See stormworks-internals `notes/respawn-stall.md`.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::internals::{aob, respawn};
use crate::mem::{near_slot, rd};
use crate::tweaks::settings::toggle::ToggleBuilder;
use crate::tweaks::InjectAt;

/// What a record without a physics owner is given instead: an owner whose object (at
/// [`respawn::off::MOVE_OWNER_OBJECT`]) is [`STAND_IN_OBJECT`].
#[repr(C)]
struct StandInOwner {
    _head: usize,
    object: AtomicUsize,
}
const _: () = assert!(respawn::off::MOVE_OWNER_OBJECT == 8);
static STAND_IN_OWNER: StandInOwner = StandInOwner { _head: 0, object: AtomicUsize::new(0) };
/// The object the game then moves: all zero, so its list of parts is empty and the move only
/// adds to a few of its own fields, which nothing reads.
static STAND_IN_OBJECT: [AtomicU64; respawn::off::MOVE_OBJECT_SIZE / 8] =
    [const { AtomicU64::new(0) }; respawn::off::MOVE_OBJECT_SIZE / 8];

/// Replaces the game's `MOV RCX,[RDI+0xe0]` (reached by `call [rip+slot]` from the patched
/// bytes): loads the record's owner, or the stand-in when it is null. Clobbers RCX like the
/// load it replaces, and the flags, which the game sets again before it next reads them.
#[unsafe(naked)]
extern "system" fn owner_load() {
    core::arch::naked_asm!(
        "mov rcx, qword ptr [rdi + {owner}]",
        "test rcx, rcx",
        "jnz 2f",
        "lea rcx, [rip + {stand_in}]",
        "2:",
        "ret",
        owner = const respawn::off::MOVE_RECORD_OWNER,
        stand_in = sym STAND_IN_OWNER,
    );
}

pub(super) fn patch<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> anyhow::Result<ToggleBuilder<'b, 'r>> {
    STAND_IN_OWNER.object.store(STAND_IN_OBJECT.as_ptr() as usize, Ordering::Relaxed);
    let load = aob::MISSION_MOVE_OWNER.find(toggle.builder().region)?.wrapping_add(aob::MISSION_MOVE_OWNER_LOAD);
    // SAFETY: the pattern matched these 7 bytes as `48 8B 8F disp32`.
    let (opcode, disp) = unsafe { (rd::<[u8; 3]>(load), rd::<u32>(load + 3)) };
    anyhow::ensure!(
        opcode == [0x48, 0x8b, 0x8f] && usize::try_from(disp)? == respawn::off::MOVE_RECORD_OWNER,
        aob::MISSION_MOVE_OWNER.error("its owner load")
    );
    // `call [rip+slot]` (6 bytes) and a NOP in place of the 7-byte load: the instructions
    // before and after keep their addresses, so no thread can resume mid-instruction.
    let next = load + 6;
    let slot = near_slot(next, owner_load as extern "system" fn() as usize)?;
    let rel = i32::try_from(slot.wrapping_sub(next).cast_signed())?;
    let mut bytes = vec![0xff, 0x15];
    bytes.extend_from_slice(&rel.to_le_bytes());
    bytes.push(0x90);
    let injection = toggle.builder().injection(
        &aob::MISSION_MOVE_OWNER,
        bytes,
        InjectAt::StartOffset(aob::MISSION_MOVE_OWNER_LOAD.try_into()?),
    )?;
    Ok(toggle.injection(injection, false))
}
