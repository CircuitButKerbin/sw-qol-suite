//! Running as a mod of the swml mod loader (`swml_core.dll`, <https://github.com/kiVts/swml>).
//!
//! swml loads every enabled mod from `<swml root>\mods\<id>\` (the folder holding `mod.ini`) with
//! `LoadLibraryExW`, then calls the mod's exported [`swml_mod_init`] with its API table. It never
//! unloads a mod. The suite works both ways:
//!
//! - **Injected** (the injector, or anything that isn't swml): `DllMain` starts the suite on a
//!   thread of its own, as it always has. Nothing in this module runs.
//! - **Loaded by swml**: `DllMain` sees that the DLL is in swml's mods folder ([`is_swml_mod`])
//!   and does nothing; swml then calls [`swml_mod_init`], which builds every tweak right there
//!   (`crate::start_as_swml_mod`). That is before swml switches on the hooks its mods asked for
//!   (it does so once every mod has initialised), so the byte patterns are scanned in code no
//!   other mod has patched yet. While the suite runs as a mod:
//!   - its detours go into swml's hook chain ([`hook`], used by `mem::FnSlot::detour`), so a
//!     function another swml mod also hooks calls both;
//!   - it can't be ejected: swml keeps its mods loaded, and other mods' hooks may sit on top of
//!     ours.
//!
//! Only the start of the API table is declared: the "v1 prefix" that `swml_api.h` promises is
//! ABI-stable. Fields after it need a size check before they are read; add them here with one
//! when something needs them.
//!
//! Nothing here is game-specific.

use std::ffi::{c_char, c_void, CString};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicPtr, Ordering};

use hudhook::windows::core::{w, PCWSTR};
use hudhook::windows::Win32::Foundation::HMODULE;
use hudhook::windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};

/// swml's per-mod handle (`swml_mod`, opaque).
#[repr(C)]
pub struct Mod {
    _opaque: [u8; 0],
}

/// The ABI-stable start of swml's API table (`swml_api` in `sdk/swml_api.h`, up to `v2`).
#[repr(C)]
pub struct Api {
    /// `SWML_API_VERSION` of the core.
    pub version: u32,
    /// `sizeof(swml_api)` of the core.
    pub size: u32,
    /// One line in `logs\mods\<id>.log`.
    pub log: extern "C" fn(*mut Mod, *const c_char),
    pub mod_dir: extern "C" fn(*mut Mod) -> *const u16,
    pub logs_dir: extern "C" fn() -> *const u16,
    pub settings_path: extern "C" fn(*mut Mod) -> *const u16,
    pub game_base: extern "C" fn() -> usize,
    pub game_build_known: extern "C" fn() -> i32,
    /// Hooks `target` into the chain of every mod hooking it: the newest detour runs first, and
    /// `*original` is set to the next one in line (a previous mod's detour, or the game). swml
    /// rewrites `*original` when a mod's link is taken out later, so it must stay valid for
    /// good. Hooks made while swml starts are enabled once every mod has initialised. Returns 1
    /// on success.
    pub hook: extern "C" fn(*mut Mod, *mut c_void, *mut c_void, *mut *mut c_void, *const c_char) -> i32,
    pub hook_export: extern "C" fn(*mut Mod, *const u16, *const c_char, *mut c_void, *mut *mut c_void) -> i32,
    pub on_present: *const c_void,
    pub on_frame: *const c_void,
    pub on_loop: *const c_void,
    /// The status shown in swml's mod window ("OK", or why the mod is off).
    pub set_status: extern "C" fn(*mut Mod, *const c_char),
}

/// `SWML_API_V1_SIZE`: the bytes of [`Api`] every core has (two `u32`s and twelve pointers).
const API_V1_SIZE: u32 = 104;
const _: () = assert!(size_of::<Api>() == API_V1_SIZE as usize);

static API: AtomicPtr<Api> = AtomicPtr::new(std::ptr::null_mut());
static MOD: AtomicPtr<Mod> = AtomicPtr::new(std::ptr::null_mut());

/// The API table and this mod's handle, once swml has called [`swml_mod_init`].
fn api() -> Option<(&'static Api, *mut Mod)> {
    let api = API.load(Ordering::Acquire);
    // SAFETY: only `swml_mod_init` stores it, after checking it; swml keeps it for good.
    (!api.is_null()).then(|| (unsafe { &*api }, MOD.load(Ordering::Acquire)))
}

/// Whether swml loaded the suite (and called [`swml_mod_init`]).
#[must_use]
pub fn loaded() -> bool {
    !API.load(Ordering::Acquire).is_null()
}

/// `text` with interior NULs dropped, for swml's C strings.
fn c_string(text: &str) -> CString {
    CString::new(text.replace('\0', "")).unwrap_or_default()
}

/// Writes a line to this mod's swml log (`logs\mods\swqols.log`). Does nothing when not loaded
/// by swml.
pub fn log(text: &str) {
    if let Some((api, m)) = api() {
        (api.log)(m, c_string(text).as_ptr());
    }
}

/// Sets the status swml's mod window shows for the suite. Does nothing when not loaded by swml.
pub fn set_status(text: &str) {
    if let Some((api, m)) = api() {
        (api.set_status)(m, c_string(text).as_ptr());
    }
}

/// Hooks `target` through swml's hook chain (see [`Api::hook`]). swml writes the next link to
/// call (the original) into `*original`, now and whenever the chain changes.
///
/// # Safety
/// `target` must be a function's entry and `detour` code with its signature and calling
/// convention. `original` must stay valid for as long as the process runs, and be read by
/// `detour` (atomically) to call the original.
pub unsafe fn hook(target: usize, detour: usize, original: *mut usize, what: &str) -> anyhow::Result<()> {
    let Some((api, m)) = api() else { anyhow::bail!("not loaded by swml") };
    let ok = (api.hook)(m, target as *mut c_void, detour as *mut c_void, original.cast(), c_string(what).as_ptr());
    anyhow::ensure!(ok == 1, "swml couldn't hook {what} at {target:#x} (see logs\\mods\\swqols.log)");
    Ok(())
}

/// The full path of a loaded module.
fn module_path(module: HMODULE) -> Option<PathBuf> {
    let mut buf = vec![0u16; 32768];
    // SAFETY: `module` is a loaded module and `buf` a writable buffer of its length.
    let n = unsafe { GetModuleFileNameW(module, &mut buf) } as usize;
    (n > 0 && n < buf.len()).then(|| PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])))
}

/// `path` lower-cased with `\` separators, for comparing Windows paths (also under Wine).
fn normalise(path: &std::path::Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

/// Whether this DLL was loaded by swml as a mod: `swml_core.dll` is in the process and this DLL
/// sits under its `mods` folder. Safe to call from `DllMain` (only module lookups).
#[must_use]
pub fn is_swml_mod() -> bool {
    // SAFETY: plain module lookups; the handles aren't kept.
    unsafe {
        let Ok(core) = GetModuleHandleW(w!("swml_core.dll")) else { return false };
        let mut own = HMODULE::default();
        let inside = PCWSTR((is_swml_mod as *const ()).cast::<u16>());
        let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        if GetModuleHandleExW(flags, inside, &raw mut own).is_err() {
            return false;
        }
        let (Some(core), Some(own)) = (module_path(core), module_path(own)) else { return false };
        let Some(root) = core.parent() else { return false };
        normalise(&own).starts_with(&format!("{}\\mods\\", normalise(root)))
    }
}

/// Called by swml once it has loaded the DLL. Returns 1 when the suite is running, 0 to have
/// swml unload what it set up for us (after saying why with `set_status`).
///
/// # Safety
/// Only swml calls this, with its API table and our handle, both valid for the process.
#[no_mangle]
pub unsafe extern "C" fn swml_mod_init(api: *const Api, m: *mut Mod) -> i32 {
    // SAFETY: swml passes its table; check that it has the part we read before keeping it.
    let usable = !api.is_null() && unsafe { (*api).version >= 1 && (*api).size >= API_V1_SIZE };
    if !usable {
        return 0;
    }
    MOD.store(m, Ordering::Release);
    API.store(api.cast_mut(), Ordering::Release);

    log(&format!("swQolSuite {} starting as a swml mod", env!("SWQOLS_VERSION")));
    match crate::start_as_swml_mod() {
        Ok(()) => {
            set_status("OK");
            1
        },
        Err(e) => {
            log(&format!("couldn't start: {e:#}"));
            set_status(&format!("failed: {e}"));
            0
        },
    }
}
