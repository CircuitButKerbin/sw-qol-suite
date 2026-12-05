//! Answers the game's attempts to open game data files that don't exist, without asking the
//! system.
//!
//! While a world loads the game tries to open thousands of optional files that mostly aren't
//! there (a `<tile>_instances.xml` for every tile placed, mostly), each time it wants one. On
//! Windows a failed open is cheap. Under Wine/Proton on a case-sensitive file system it is not:
//! Wine has to read the whole folder to look for the name in another case, and `rom/data/tiles`
//! has thousands of entries. Measured on 1.15.27 under Proton: 11 556 failed opens at 1.9 ms
//! each, 22 s of a 38 s world load.
//!
//! So this lists a folder once and remembers the names in it. An open (for reading, of a path
//! under [`ROOT`]) of a name that isn't in its folder's list fails right away; everything else
//! goes to the system as before. A list is thrown away after [`TTL`], and when the game opens
//! anything in that folder for writing, so a file that appears later is found.
//!
//! It only does anything under Wine. On Windows there is nothing to gain, and the hook on the
//! C runtime's open that it needs would sit on the path of every file the game opens: a game
//! that fails to open one of its own files tends to crash (it divides by the size of a music
//! track it could not read, for one), so the suite stays out of the way there.

use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, CStr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::settings::toggle::ToggleBuilder;
use super::{Attached, Member};

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Only paths under this (relative to the game's folder) are answered: the game's own data,
/// which it doesn't write to while running.
const ROOT: &str = "rom/";
/// How long a folder's list is trusted.
const TTL: Duration = Duration::from_secs(2);

struct Listing {
    read: Instant,
    /// lower-case names of everything in the folder
    names: HashSet<String>,
}

/// Folder lists, by lower-case folder path with `/` separators and no trailing one.
static FOLDERS: Mutex<Option<HashMap<String, Listing>>> = Mutex::new(None);

/// Whether opening `name` with `mode` is sure to fail because there is no such file.
///
/// # Safety
/// `name` and `mode` must be C strings.
pub(crate) unsafe fn known_missing(name: *const c_char, mode: *const c_char) -> bool {
    if !ENABLED.load(Ordering::Relaxed) {
        return false;
    }
    let (Ok(name), mode) = (CStr::from_ptr(name).to_str(), CStr::from_ptr(mode).to_bytes()) else {
        return false;
    };
    // same file whichever the case or the separator, as far as Windows is concerned
    let path = name.to_lowercase().replace('\\', "/");
    if !path.starts_with(ROOT) || path.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        return false;
    }
    let Some((folder, file)) = path.rsplit_once('/') else { return false };

    let mut folders = FOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
    let folders = folders.get_or_insert_with(HashMap::new);
    let reading = mode.first() == Some(&b'r') && !mode.contains(&b'+');
    if !reading {
        // the game is about to create or change something here
        folders.remove(folder);
        return false;
    }
    if folders.get(folder).is_none_or(|l| l.read.elapsed() > TTL) {
        let Ok(entries) = std::fs::read_dir(folder) else {
            // no such folder, or it can't be read: let the system say so
            folders.remove(folder);
            return false;
        };
        let names = entries.flatten().map(|e| e.file_name().to_string_lossy().to_lowercase()).collect();
        folders.insert(folder.to_owned(), Listing { read: Instant::now(), names });
    }
    folders.get(folder).is_some_and(|l| !l.names.contains(file))
}

pub struct MissingFilesTweak {
    /// whether the shared `_fsopen` hook was asked for (only under Wine)
    hooked: bool,
}

impl Member for MissingFilesTweak {
    fn attach<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> Attached<'b, 'r, Self> {
        if !crate::mem::under_wine() {
            return Ok((Self { hooked: false }, toggle));
        }
        super::crt_fsopen::acquire(toggle.builder().region)?;

        Ok((Self { hooked: true }, toggle.on_value_changed(|v| ENABLED.store(v, Ordering::Release))))
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        ENABLED.store(false, Ordering::Release);
        if self.hooked {
            super::crt_fsopen::release()?;
        }
        *FOLDERS.lock().unwrap_or_else(PoisonError::into_inner) = None;
        Ok(())
    }
}
