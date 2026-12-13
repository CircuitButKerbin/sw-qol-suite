//! The C runtime statically linked into the game (1.15.32, unchanged since 1.15.27).

/// Offset into `_fsopen` ([`crate::internals::aob::CRT_FSOPEN`]) of its `CALL _errno`: the way
/// to find `_errno`, which has no pattern of its own.
pub const FSOPEN_ERRNO_CALL: usize = 0x1d;

/// `errno` for "no such file or directory".
pub const ENOENT: i32 = 2;
