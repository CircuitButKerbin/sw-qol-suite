//! The transition (loading) screen, `c_application_transition`, and the part of the application
//! object that asks for one (1.15.32, unchanged from 1.15.28).
//!
//! Something that wants to change game state (the menu starting a world, a world exiting to the
//! menu) writes the state to go to and sets a "pending" flag on the application. The
//! transition's per-frame update ([`crate::internals::aob::TRANSITION_UPDATE`], called with the
//! application in R8) sees the flag, clears it and restarts the loading screen. The screen is
//! over once whatever is loading has told it so (vtable slot 23 sets [`off::TRANS_DONE`]) and
//! its progress bar has caught up.

use crate::mem::{ok, rd};

/// Offsets (1.15.32; in 1.15.28 the application grew by 0x98 and the transition shrank by 0x60).
pub mod off {
    pub const APP_NEXT_STATE: usize = 0x4f40; // i32, the game state the pending transition goes to
    pub const APP_TRANSITION_PENDING: usize = 0x4f44; // u8, set to ask for a transition; the update clears it
    pub const TRANS_STAGE: usize = 0x558; // i32, 0 while loading; non-zero once done and the bar is full
    pub const TRANS_DONE: usize = 0xa18; // u8, set (through vtable slot 23) when the loading itself is done
}

/// The game state a transition was just asked for, if one was and the update hasn't picked it
/// up yet.
///
/// # Safety
/// `app` must be the application object the transition update was called with.
#[must_use]
pub unsafe fn pending(app: usize) -> Option<i32> {
    (ok(app) && rd::<u8>(app + off::APP_TRANSITION_PENDING) != 0).then(|| rd(app + off::APP_NEXT_STATE))
}

/// Whether the loading screen is still up and waiting.
///
/// # Safety
/// `transition` must be a live `c_application_transition`.
#[must_use]
pub unsafe fn loading(transition: usize) -> bool {
    rd::<i32>(transition + off::TRANS_STAGE) == 0
}
