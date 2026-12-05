//! The game's crash reporter: what writes `crash-<date>-<pid>.json` and `.dmp` when the game
//! dies. Its report has a `notes` section of key/value strings, which the game fills through
//! `set_note(key, value)` (`FUN_1401cc590`, [`crate::internals::aob::CRASH_NOTE_SET`]): `cpu`,
//! `gpu`, `state`, `save`, `mods` and so on, set as they become known (`FUN_140836ed0` sets the
//! world's).
//!
//! The notes live in a fixed table the crash handler reads without allocating, so there are
//! limits (1.15.27). The setter enforces them itself: a longer key or value is cut, a key
//! beyond the last free row is dropped, and setting an existing key replaces its value.

/// Rows in the table. The game uses 19 of them.
pub const MAX_NOTES: usize = 32;
/// Longest key kept, in bytes.
pub const MAX_KEY: usize = 63;
/// Longest value kept, in bytes.
pub const MAX_VALUE: usize = 191;
