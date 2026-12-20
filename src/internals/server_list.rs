//! The multiplayer menu's Internet server list (`c_stormworks_server_manager`). Build 1.15.33.
//!
//! Refreshing (`FUN_14074ce90`) releases the last Steam query, clears the list, and asks Steam for
//! a new one (`ISteamMatchmakingServers::RequestInternetServerList`, app 573090, one filter). The
//! manager is the query's response object: each server that answers is appended
//! (`ServerResponded`, `FUN_14074c880`), each that doesn't is appended marked unresponsive
//! (`ServerFailedToRespond`, `FUN_14074cd70`), and the request is released when it completes
//! (`RefreshComplete`, `FUN_14074ce50`). Steam refuses queries that come too quickly (it completes
//! them at once, with result 4 and no servers), so a quick second refresh leaves the list empty
//! until Steam answers again, up to a minute later. stormworks-internals `notes/server-list.md`.

use crate::mem::{rd, wr};

/// Offsets.
pub mod off {
    /// Manager: `HServerListRequest` of the running query (0: none).
    pub const MANAGER_REQUEST: usize = 0x8;
    /// Manager: the list, a ring of [`ENTRY_SIZE`]-byte entries (`{data, cap, start, count}`).
    pub const MANAGER_LIST: usize = 0x18;
    /// The list's header, as three 8-byte words (`data`; `cap`, `start`; `count`).
    pub const LIST_HEADER_WORDS: usize = 3;
    /// A list entry: address, name (`mm_string` at `+0x8`), players, version, status.
    pub const ENTRY_SIZE: usize = 0x38;
    /// The refresh function: where its `call` to the list's clear (`FUN_140912b40`) is. The clear
    /// frees each entry's name and the storage; with `cap` 0 it frees nothing.
    pub const REFRESH_CLEAR_CALL: usize = 0x36;
}

/// The list's header, set aside: the manager's list reads as empty (and the game's clear frees
/// nothing) until [`put_list`] puts it back.
///
/// # Safety
/// `manager` must be a live `c_stormworks_server_manager`, on the main thread.
#[must_use]
pub unsafe fn take_list(manager: usize) -> [u64; off::LIST_HEADER_WORDS] {
    let at = manager + off::MANAGER_LIST;
    let header: [u64; off::LIST_HEADER_WORDS] = rd(at);
    wr(at, [0u64; off::LIST_HEADER_WORDS]);
    header
}

/// Puts back a header [`take_list`] set aside, over an empty list.
///
/// # Safety
/// As [`take_list`], with that call's header, the list still empty.
pub unsafe fn put_list(manager: usize, header: [u64; off::LIST_HEADER_WORDS]) {
    wr(manager + off::MANAGER_LIST, header);
}
