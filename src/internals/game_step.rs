//! The game state's world step, and the update thread that runs it while the player is in the
//! world.
//!
//! `c_application_state_game` (the "game") runs the world through its step selector
//! (`FUN_1408b0b60`), which calls the client step (`FUN_1408d0bf0`) or the server step. In the
//! simulation sub-state the step runs on the game's update thread (its object at
//! [`off::GAME_UPDATE_THREAD`], flagged by [`off::GAME_THREAD_RUNNING`]). In every other
//! sub-state the sub-state switch (`FUN_1408b2180`) has stopped that thread, and the main thread
//! runs the step once per frame. The client step then also runs the current sub-state's own
//! per-frame update (vtable slot 6). stormworks-internals `notes/client-tick-queue.md`.
//!
//! Offsets are for 1.15.33.

use super::ring::Ring;
use super::rtti;
use crate::mem::{ok, rd};

pub mod off {
    /// Game: `u8`, the update thread may run the step (checked before the thread is started).
    pub const GAME_THREAD_ALLOWED: usize = 0x2d0;
    /// Game: `u8`, the update thread is running.
    pub const GAME_THREAD_RUNNING: usize = 0x2d1;
    /// Game: ring of the sub-states (`c_game_state*`), indexed by a sub-state index.
    pub const GAME_SUBSTATES: usize = 0x2d8;
    /// Game: `c_game_state*`, the current sub-state.
    pub const GAME_SUBSTATE: usize = 0x2f0;
    /// Game: `u32`, the current sub-state's index. Its address is what the game passes to a
    /// sub-state's virtuals as their fourth argument.
    pub const GAME_SUBSTATE_INDEX: usize = 0x2f8;
    /// Game: `u32`, the index of the sub-state asked for; the switch runs when it differs.
    pub const GAME_SUBSTATE_WANTED: usize = 0x2fc;
    /// Game: `c_game_state_simulation*`, the world's sub-state.
    pub const GAME_SIMULATION_STATE: usize = 0xce338;
    /// Game: the update thread's object (`c_application_state_game::update_thread`).
    pub const GAME_UPDATE_THREAD: usize = 0xce348;
    /// Game: ring of the server's updates waiting to be run, one world tick each.
    pub const GAME_TICK_QUEUE: usize = 0xce498;
    /// Game: the queue of events from the game to the world's logic (locked; safe from any thread).
    pub const GAME_EVENTS_TO_LOGIC: usize = 0xce918;
    /// Game: the queue of events from the world's logic to the game (locked; safe from any thread).
    pub const GAME_EVENTS_TO_GAME: usize = 0xce860;

    /// Update thread: `u8`, set by the thread's stop (`FUN_140185050`) before it joins the thread.
    pub const THREAD_STOP: usize = 0x70;
    /// Update thread: `u32` "now serving" and next ticket of the ticket lock the thread takes
    /// around each call of the step selector. The game's command handler (`FUN_1408b3430`)
    /// takes the same lock on the main thread.
    pub const THREAD_TICKET_SERVING: usize = 0x138;
    pub const THREAD_TICKET_NEXT: usize = 0x13c;

    /// `c_game_state` vtable: slot 6, the per-frame update
    /// `(state, _, _, &index, events to logic, events to game)`.
    pub const STATE_UPDATE: usize = 0x30;
}

/// The number of server updates the client step tries to keep queued (`game+0xce590`, set at
/// start and never changed).
pub const TICK_QUEUE_TARGET: u32 = 4;

const GAME_STATE_CLASS: &str = ".?AVc_application_state_game@@";
const VEHICLE_EDITOR_CLASS: &str = ".?AVc_game_state_vehicle_editor@@";

/// `game`, if it is a game state.
///
/// # Safety
/// If `game` passes [`ok`] it must be readable for 8 bytes.
#[must_use]
pub unsafe fn checked_game(game: usize) -> Option<usize> {
    // SAFETY: `derives_from` checks the object and its vtable before reading the RTTI.
    (ok(game) && unsafe { rtti::derives_from(game, GAME_STATE_CLASS) }).then_some(game)
}

/// The sub-state at `index` in the game's list.
///
/// # Safety
/// `game` must be a live game state.
#[must_use]
pub unsafe fn substate(game: usize, index: u32) -> Option<usize> {
    let ring = Ring::at(game + off::GAME_SUBSTATES)?;
    if index >= ring.len() {
        return None;
    }
    let state = ring.ptr(index);
    ok(state).then_some(state)
}

/// Whether `state` is the vehicle editor (the workbench).
///
/// # Safety
/// `state` must be a sub-state from the game's list.
#[must_use]
pub unsafe fn is_vehicle_editor(state: usize) -> bool {
    // SAFETY: as for `checked_game`.
    ok(state) && unsafe { rtti::derives_from(state, VEHICLE_EDITOR_CLASS) }
}

/// Whether the update thread has been told to stop (it is being joined).
///
/// # Safety
/// `game` must be a live game state.
#[must_use]
pub unsafe fn thread_stopping(game: usize) -> bool {
    rd::<u8>(game + off::GAME_UPDATE_THREAD + off::THREAD_STOP) != 0
}

/// Whether someone besides the update thread is waiting for the update thread's ticket lock
/// (the main thread in the game's command handler). Only meaningful on the update thread while
/// it holds the lock, i.e. inside the step selector.
///
/// # Safety
/// `game` must be a live game state.
#[must_use]
pub unsafe fn ticket_wanted(game: usize) -> bool {
    let thread = game + off::GAME_UPDATE_THREAD;
    let next = rd::<u32>(thread + off::THREAD_TICKET_NEXT);
    let serving = rd::<u32>(thread + off::THREAD_TICKET_SERVING);
    // the holder took ticket `serving`, so `next == serving + 1` while nobody else waits
    next.wrapping_sub(serving) > 1
}

/// Number of server updates waiting to be run.
///
/// # Safety
/// `game` must be a live game state.
#[must_use]
pub unsafe fn tick_queue_len(game: usize) -> Option<u32> {
    Ring::at(game + off::GAME_TICK_QUEUE).map(|r| r.len())
}
