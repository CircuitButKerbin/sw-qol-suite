//! The worlds' wrap-around: four box zones (the main world, the second world and the space above
//! each) in which everything the game tracks is shifted back by a whole step when something
//! leaves the zone's central box, so that the area repeats. The addon side decides it every frame
//! (`FUN_14063c010`) and queues a request; `FUN_1406408f0` applies it, shifting every tracked
//! record, character and object by the request's offset. stormworks-internals
//! `notes/world-wrap.md`.
//!
//! Offsets are for 1.15.33.

use super::ring::Ring;
use super::rtti;
use crate::mem::{ok, rd, readable};

pub mod off {
    /// The addon side's object (`FUN_1406408f0`'s first argument) is the game state's `+0x120b0`
    /// (`c_application_state_game`).
    pub const GAME_WRAP_OWNER: usize = 0x120b0;
    /// Game state: the current game sub-state, and the simulation sub-state (the world only runs
    /// while they are the same).
    pub const GAME_SUBSTATE: usize = 0x2f0;
    pub const GAME_SIMULATION_STATE: usize = 0xce338;

    /// Owner: ring of pointers to the pending wrap requests.
    pub const OWNER_REQUESTS: usize = 0x58;
    /// Owner: ring of zones, [`ZONE_SIZE`] bytes each, inline.
    pub const OWNER_ZONES: usize = 0xd8;

    pub const ZONE_SIZE: usize = 0x70;
    /// Zone: `f64 × 3` min and max of the central box (x and z are wrapped; y bounds the zone).
    pub const ZONE_INNER_MIN: usize = 0x0;
    pub const ZONE_INNER_MAX: usize = 0x18;
    /// Zone: `f64 × 3` min and max of the box the zone applies to.
    pub const ZONE_OUTER_MIN: usize = 0x30;
    pub const ZONE_OUTER_MAX: usize = 0x48;

    /// Request: `f64 × 3` the shift applied to everything.
    pub const REQ_OFFSET: usize = 0x30;
    /// Request: ring of pointers to the records the zones are checked against.
    pub const REQ_RECORDS: usize = 0x50;
    /// Record (the kind `scene+0xbbc10` points to): `f64 × 3` position.
    pub const REC_POSITION: usize = 0x70;
}

/// Most records or zones looked at; more is taken as garbage.
const MAX_ITEMS: u32 = 1 << 16;

const GAME_STATE_CLASS: &str = ".?AVc_application_state_game@@";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Zone {
    pub inner_min: [f64; 3],
    pub inner_max: [f64; 3],
    pub outer_min: [f64; 3],
    pub outer_max: [f64; 3],
}

impl Zone {
    fn holds(&self, p: [f64; 3]) -> bool {
        (0..3).all(|a| self.outer_min[a] <= p[a] && p[a] <= self.outer_max[a])
    }
    /// Past the central box on a wrapped axis (x or z), as the game's check sees it.
    fn outside_centre(&self, p: [f64; 3]) -> bool {
        [0, 2].iter().any(|&a| p[a] < self.inner_min[a] || p[a] > self.inner_max[a])
    }
}

/// How many positions are in some zone but outside that zone's central box.
#[must_use]
pub fn out_of_place(zones: &[Zone], positions: &[[f64; 3]]) -> usize {
    positions
        .iter()
        .filter(|&&p| zones.iter().any(|z| z.holds(p) && z.outside_centre(p)))
        .count()
}

/// Whether shifting everything by `offset` brings fewer records back into their central boxes
/// than it takes out. The game shifts whenever one record is out, so when the records it checks
/// are spread across a zone's seam (wider than the box's 1 km margin over the step) no shift
/// can fit them all, and it shifts back and forth forever. A shift that doesn't help is the
/// second half of that.
#[must_use]
pub fn wrap_helps(zones: &[Zone], positions: &[[f64; 3]], offset: [f64; 3]) -> bool {
    let shifted: Vec<[f64; 3]> = positions.iter().map(|p| [p[0] + offset[0], p[1] + offset[1], p[2] + offset[2]]).collect();
    out_of_place(zones, &shifted) < out_of_place(zones, positions)
}

/// The game state that owns the wrap `owner`, if `owner` is where it should be in one.
///
/// # Safety
/// `owner` must be `FUN_1406408f0`'s first argument.
#[must_use]
pub unsafe fn game_of(owner: usize) -> Option<usize> {
    let game = owner.checked_sub(off::GAME_WRAP_OWNER)?;
    // SAFETY: `derives_from` checks the object and its vtable before reading the RTTI.
    (ok(game) && unsafe { rtti::derives_from(game, GAME_STATE_CLASS) }).then_some(game)
}

/// Whether the world is running (the game's sub-state is the simulation). While it is not (the
/// respawn screen), nothing in it moves, and a wrap only piles up work for later.
///
/// # Safety
/// `game` must be a live `c_application_state_game`.
#[must_use]
pub unsafe fn simulating(game: usize) -> bool {
    if !readable(game, off::GAME_SIMULATION_STATE + 8) {
        return true;
    }
    // SAFETY: checked readable above.
    unsafe { rd::<usize>(game + off::GAME_SUBSTATE) == rd::<usize>(game + off::GAME_SIMULATION_STATE) }
}

/// The zones of the wrap `owner`.
///
/// # Safety
/// `owner` must be `FUN_1406408f0`'s first argument.
#[must_use]
pub unsafe fn zones(owner: usize) -> Vec<Zone> {
    // SAFETY: `Ring::at` checks the header; the elements are read only if readable.
    let Some(ring) = (unsafe { Ring::at(owner + off::OWNER_ZONES) }) else { return vec![] };
    if ring.len() > MAX_ITEMS {
        return vec![];
    }
    ring.elems(off::ZONE_SIZE)
        .filter(|&z| readable(z, off::ZONE_OUTER_MAX + 24))
        // SAFETY: checked readable above.
        .map(|z| unsafe {
            Zone {
                inner_min: rd(z + off::ZONE_INNER_MIN),
                inner_max: rd(z + off::ZONE_INNER_MAX),
                outer_min: rd(z + off::ZONE_OUTER_MIN),
                outer_max: rd(z + off::ZONE_OUTER_MAX),
            }
        })
        .collect()
}

/// The pending wrap requests of `owner`.
///
/// # Safety
/// `owner` must be `FUN_1406408f0`'s first argument.
#[must_use]
pub unsafe fn requests(owner: usize) -> Vec<usize> {
    // SAFETY: as in `zones`.
    let Some(ring) = (unsafe { Ring::at(owner + off::OWNER_REQUESTS) }) else { return vec![] };
    if ring.len() > MAX_ITEMS {
        return vec![];
    }
    // SAFETY: the ring's storage was checked by `Ring::at`.
    unsafe { ring.ptrs() }.filter(|&r| readable(r, off::REQ_RECORDS + 0x14)).collect()
}

/// The positions of the records `request` was decided on.
///
/// # Safety
/// `request` must be one of [`requests`].
#[must_use]
pub unsafe fn record_positions(request: usize) -> Vec<[f64; 3]> {
    // SAFETY: as in `zones`.
    let Some(ring) = (unsafe { Ring::at(request + off::REQ_RECORDS) }) else { return vec![] };
    if ring.len() > MAX_ITEMS {
        return vec![];
    }
    // SAFETY: the ring's storage was checked by `Ring::at`; each record is checked before reading.
    unsafe { ring.ptrs() }
        .filter(|&r| readable(r, off::REC_POSITION + 24))
        .map(|r| unsafe { rd::<[f64; 3]>(r + off::REC_POSITION) })
        .filter(|p| p.iter().all(|c| c.is_finite()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The second world's zone, as read from the game.
    fn zone2() -> Zone {
        Zone {
            inner_min: [183_500.0, -64_000.0, -16_500.0],
            inner_max: [216_500.0, 120_000.0, 16_500.0],
            outer_min: [156_000.0, -64_000.0, -37_449_100.0],
            outer_max: [37_449_100.0, 120_000.0, 37_449_100.0],
        }
    }

    /// The records seen ping-ponging: 92 near z 21 km, 10 between 12 and 16.2 km.
    fn spread() -> Vec<[f64; 3]> {
        let mut v: Vec<[f64; 3]> = (0..92).map(|i| [192_260.0, 0.0, 20_100.0 + f64::from(i) * 10.0]).collect();
        v.extend((0..8).map(|i| [193_936.0, 32.0, 11_974.0 + f64::from(i) * 10.0]));
        v.extend((0..2).map(|i| [194_315.0, 0.0, 16_100.0 + f64::from(i) * 50.0]));
        v
    }

    #[test]
    fn the_ping_pong_settles() {
        let z = [zone2()];
        let b = spread();
        assert!(wrap_helps(&z, &b, [0.0, 0.0, -32_000.0]), "92 out -> 8 out is a help");
        let a: Vec<[f64; 3]> = b.iter().map(|p| [p[0], p[1], p[2] - 32_000.0]).collect();
        assert!(!wrap_helps(&z, &a, [0.0, 0.0, 32_000.0]), "8 out -> 92 out is refused");
    }

    #[test]
    fn an_ordinary_wrap_goes_through() {
        let z = [zone2()];
        let one = [[200_000.0, 0.0, 16_600.0]];
        assert!(wrap_helps(&z, &one, [0.0, 0.0, -32_000.0]));
        // something outside every zone doesn't count either way
        assert!(!wrap_helps(&z, &[[15_964.0, 43.0, 2_005.0]], [0.0, 0.0, -32_000.0]));
    }
}
