//! Hash-indexed translation lookups.
//!
//! `translate(out, key)` (`FUN_14020eca0`) looks a key up in the localisation table by walking
//! every entry with `memcmp`, re-fetching the table through its thread-safe-static getter
//! (`FUN_1401f7a20`) on every iteration. That's fine for one label, but entering the vehicle
//! editor rebuilds the component picker and sorts it by name (`FUN_14060e7a0`, sort mode 2): the
//! comparator (`FUN_14060df70`) looks up the display name of *both* buttons on every
//! comparison (`FUN_1406098b0` -> `FUN_14031f210` -> translate). With hundreds of components
//! that's thousands of full table scans; profiled at ~60% of the ~1 s workbench-entry hang.
//!
//! The table (returned by the getter) is a ring of 0x30-byte entries at `+0xff48`
//! (`data`, `cap` @`+0xff50`, `head` @`+0xff54`, `count` @`+0xff58`):
//! `{ key: mm_string @+0x00, text: mm_string @+0x10, override: mm_string @+0x20 }`, where an
//! `mm_string` is `{ char* data, u32 len, u32 cap }` and a non-empty `override` wins. We keep a
//! `key -> slot` hash index, rebuilt whenever the ring's shape changes, and answer hits by
//! building the output the same way the game does (its string reserve and copy helpers, taken
//! from the calls inside `translate`). Every hit re-checks the slot's key; anything unexpected,
//! and every miss, goes to the original function, so results are identical.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::internals::aob;
use retour::GenericDetour;

use super::settings::toggle::ToggleBuilder;
use super::{Attached, Member};
use crate::internals::mm_string::bytes as string_bytes;
use crate::internals::ring::Ring;
use crate::internals::translation::{self, off};
use crate::mem::{call_target, rd, wr, FnSlot};

static ENABLED: AtomicBool = AtomicBool::new(false);

// translate(out: *mut mm_string, key: *const mm_string) -> *mut mm_string
type TranslateFn = extern "C" fn(*mut u8, *const u8) -> *mut u8;
type GetTableFn = extern "C" fn() -> *mut u8;
type ReserveFn = extern "C" fn(*mut u8, u32);
type CopyFn = extern "C" fn(*mut u8, *const u8, u64);

static TRANSLATE_FN: FnSlot<TranslateFn> = FnSlot::new();
static GET_TABLE_FN: FnSlot<GetTableFn> = FnSlot::new();
static RESERVE_FN: FnSlot<ReserveFn> = FnSlot::new();
static COPY_FN: FnSlot<CopyFn> = FnSlot::new();

struct Index {
    /// The table's ring as it was when the index was built; a different one means rebuild.
    ring: Ring,
    slots: HashMap<Box<[u8]>, usize>,
}

static INDEX: Mutex<Option<Index>> = Mutex::new(None);

unsafe fn build(ring: Ring) -> Index {
    let mut slots = HashMap::with_capacity(ring.len() as usize);
    for entry in ring.elems(off::ENTRY) {
        // First match wins, like the linear scan.
        slots.entry(string_bytes(entry + off::E_KEY).into()).or_insert(entry);
    }
    Index { ring, slots }
}

/// The entry holding `key`, if the index knows it and the entry still has that key.
unsafe fn find(table: usize, key: &[u8]) -> Option<usize> {
    let ring = Ring::at(table + off::RING).filter(|r| !r.is_empty())?;
    let mut guard = INDEX.lock().ok()?;
    if guard.as_ref().is_none_or(|i| i.ring != ring) {
        *guard = Some(build(ring));
    }
    let entry = *guard.as_ref()?.slots.get(key)?;
    (string_bytes(entry + off::E_KEY) == key).then_some(entry)
}

extern "C" fn translate_hook(out: *mut u8, key: *const u8) -> *mut u8 {
    unsafe {
        let original = TRANSLATE_FN.get();
        if !ENABLED.load(Ordering::Relaxed) || out.is_null() || key.is_null() {
            return original(out, key);
        }
        let table = GET_TABLE_FN.get()() as usize;
        let Some(entry) = find(table, string_bytes(key as usize)) else {
            return original(out, key);
        };
        let src = translation::shown_text(entry);
        let len: u32 = rd(src + 8);
        // Same as the game: zero the string, set its length, reserve len+1, copy len+1 bytes.
        let o = out as usize;
        wr::<u64>(o, 0);
        wr::<u64>(o + 8, 0);
        wr::<u32>(o + 8, len);
        RESERVE_FN.get()(out, len + 1);
        COPY_FN.get()(rd(o), rd(src), u64::from(len) + 1);
        out
    }
}

pub struct FastTranslationsTweak {
    _translate: GenericDetour<TranslateFn>,
}

impl Member for FastTranslationsTweak {
    fn attach<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> Attached<'b, 'r, Self> {
        let addr = aob::TRANSLATE.find(toggle.builder().region)?;

        let translate = unsafe {
            GET_TABLE_FN.set(call_target(addr + off::CALL_GET_TABLE)?);
            RESERVE_FN.set(call_target(addr + off::CALL_RESERVE)?);
            COPY_FN.set(call_target(addr + off::CALL_COPY)?);
            TRANSLATE_FN.hook(addr, translate_hook)?
        };

        Ok((Self { _translate: translate }, toggle.on_value_changed(|v| ENABLED.store(v, Ordering::Relaxed))))
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        ENABLED.store(false, Ordering::Relaxed);
        Ok(())
    }
}
