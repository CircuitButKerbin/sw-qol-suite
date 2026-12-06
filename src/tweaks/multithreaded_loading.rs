use std::sync::{Mutex, PoisonError};
use std::thread::JoinHandle;

use anyhow::Context;
use crate::internals::aob;


use super::settings::toggle::ToggleBuilder;
use super::{Attached, Member};
use crate::mem::FnSlot;

type LoadRomFn = extern "system" fn(*mut (), *mut (), usize, *mut ());
type LoadSaveFn = extern "system" fn(*mut (), *mut (), *mut (), *mut (), *mut ());

static LOAD_ROM_FN: FnSlot<LoadRomFn> = FnSlot::new();
static LOAD_SAVE_FN: FnSlot<LoadSaveFn> = FnSlot::new();
// Started by the load_rom hook, joined by the load_save hook.
static LOAD_ROM_THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

pub struct MultithreadedLoadingTweak;

impl Member for MultithreadedLoadingTweak {
    fn attach<'b, 'r>(toggle: ToggleBuilder<'b, 'r>) -> Attached<'b, 'r, Self> {
        let region = toggle.builder().region;

        // --- multithreaded loading

        // move load_rom call to another thread
        // kind of a wildly unsafe change but I haven't had any issues with it so far
        // note that subdividing this further (ie. load_audio on another thread) DID lead to issues when exiting a world
        let load_rom_detour = unsafe {
            extern "system" fn hook(
                param_1: *mut (),
                param_2: *mut (),
                param_3: usize,
                param_4: *mut (),
            ) {
                let param_1_ptr = param_1 as usize;
                let param_2_ptr = param_2 as usize;
                let param_3_ptr = param_3;
                let param_4_ptr = param_4 as usize;
                // `unload::spawn`: this thread runs the game's loader for many seconds, called
                // from our closure, and an eject must not free the DLL under it
                let thread = crate::unload::spawn("load_rom", move || {
                    LOAD_ROM_FN.get()(param_1_ptr as _, param_2_ptr as _, param_3_ptr as _, param_4_ptr as _);
                });
                match thread {
                    Ok(thread) => {
                        *LOAD_ROM_THREAD.lock().unwrap_or_else(PoisonError::into_inner) = Some(thread);
                    },
                    // no thread to be had: load it here, as the game would
                    Err(_) => LOAD_ROM_FN.get()(param_1, param_2, param_3, param_4),
                }
            }

            #[rustfmt::skip]
            let load_rom_fn_addr = aob::LOAD_ROM.find(region)?;

            LOAD_ROM_FN.hook(load_rom_fn_addr, hook).context("Failed to detour load_rom fn")?
        };

        // Join the load_rom thread before load_save starts. load_save needs what load_rom loads
        // (component definitions, for one): joining after it only worked while load_save spent
        // its first ~20 s on something else. With that time gone (`missing_files.rs`)
        // load_save got ahead of load_rom, and addon vehicles silently failed to spawn.
        let load_save_detour = unsafe {
            extern "system" fn hook(
                param_1: *mut (),
                param_2: *mut (),
                param_3: *mut (),
                param_4: *mut (),
                param_5: *mut (),
            ) {
                // `load_save` takes many seconds and returns here: hold off an eject until then
                let _busy = crate::unload::Busy::enter();
                let handle = LOAD_ROM_THREAD.lock().unwrap_or_else(PoisonError::into_inner).take();
                if let Some(handle) = handle {
                    // a panic on that thread has already been reported; nothing to do about it here
                    let _ = handle.join();
                }
                LOAD_SAVE_FN.get()(param_1, param_2, param_3, param_4, param_5);
            }

            #[rustfmt::skip]
            #[allow(unused_parens)]
            let load_save_fn_addr = aob::LOAD_SAVE.find(region)?;

            LOAD_SAVE_FN.hook(load_save_fn_addr, hook).context("Failed to detour load_save fn")?
        };

        Ok((Self, toggle.detour(load_rom_detour, false).detour(load_save_detour, false)))
    }
}