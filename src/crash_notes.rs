//! Puts the suite in the game's crash reports.
//!
//! The game's reporter keeps a table of notes that end up in the `notes` section of
//! `crash-*.json` (see [`crate::internals::crash_report`]). The suite adds its own through the
//! game's setter, so a report says by itself whether the suite was loaded, which build, and
//! whether the game ran under Wine. Nothing runs at crash time: the notes are set when the
//! suite loads and when it is ejected.
//!
//! The notes are a flat list of strings, so the suite's are grouped by a `sw-qol.` prefix:
//!
//! | Key | Value |
//! |---|---|
//! | `sw-qol.version` | the build's version; ` (ejected)` is added when the suite unloads |
//! | `sw-qol.wine` | `true` under Wine/Proton, else `false` |
//! | `sw-qol.wine-version` | Wine's version (only under Wine) |
//! | `sw-qol.suspend-on-patch` | `true` if the build has the `suspend-on-patch` feature, else `false` |
//! | `sw-qol.failed` | what failed to load (tweak ids, comma separated); empty when nothing did |

use std::ffi::{c_char, CString};

use memory_rs::internal::memory_region::MemoryRegion;

use crate::internals::aob;
use crate::internals::crash_report::{MAX_KEY, MAX_VALUE};
use crate::mem::FnSlot;

/// `set_note(key, value)`: both C strings, copied.
type SetNoteFn = extern "system" fn(*const c_char, *const c_char);
static SET_NOTE: FnSlot<SetNoteFn> = FnSlot::new();

const VERSION: &str = "sw-qol.version";
const WINE: &str = "sw-qol.wine";
const WINE_VERSION: &str = "sw-qol.wine-version";
const SUSPEND_ON_PATCH: &str = "sw-qol.suspend-on-patch";
const FAILED: &str = "sw-qol.failed";

/// Finds the game's setter and writes the suite's notes. `failed` is what didn't load.
pub fn init(region: &MemoryRegion, failed: &[&str]) -> anyhow::Result<()> {
    let addr = aob::CRASH_NOTE_SET.find(region)?;
    // SAFETY: the pattern matches the entry of the note setter.
    unsafe { SET_NOTE.set(addr) };

    set(VERSION, env!("SWQOLS_VERSION"));
    let wine = crate::mem::wine_version();
    set(WINE, if wine.is_some() { "true" } else { "false" });
    if let Some(version) = wine {
        set(WINE_VERSION, &version);
    }
    set(SUSPEND_ON_PATCH, if cfg!(feature = "suspend-on-patch") { "true" } else { "false" });
    // always, so a list left by an earlier copy of the suite (ejected since) doesn't stay
    set(FAILED, &failed.join(","));
    Ok(())
}

/// Marks the suite as unloaded: a crash after this isn't one with the suite in the game. (A
/// note can't be removed.)
pub fn ejected() {
    set(VERSION, concat!(env!("SWQOLS_VERSION"), " (ejected)"));
}

/// Sets one note, if the setter was found. Text the table can't hold is cut to fit, and
/// anything but printable ASCII is replaced, since the report is JSON written by the game.
fn set(key: &str, value: &str) {
    let Some(set_note) = SET_NOTE.try_get() else { return };
    let clean = |text: &str, max: usize| {
        let bytes: Vec<u8> = text
            .bytes()
            .take(max)
            .map(|b| if (b' '..=b'~').contains(&b) && b != b'"' && b != b'\\' { b } else { b'?' })
            .collect();
        CString::new(bytes).ok()
    };
    if let (Some(key), Some(value)) = (clean(key, MAX_KEY), clean(value, MAX_VALUE)) {
        set_note(key.as_ptr(), value.as_ptr());
    }
}
