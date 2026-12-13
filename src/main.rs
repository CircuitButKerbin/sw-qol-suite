use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use winapi::shared::minwindef::{DWORD, FALSE};
use winapi::shared::winerror::ERROR_BAD_LENGTH;
use winapi::um::errhandlingapi::GetLastError;
use winapi::um::handleapi::{CloseHandle, INVALID_HANDLE_VALUE};
use winapi::um::tlhelp32::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW, MODULEENTRY32W,
    PROCESSENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use winapi::um::winuser::{MessageBoxW, IDOK, MB_DEFBUTTON2, MB_ICONWARNING, MB_OKCANCEL, MB_SETFOREGROUND};

mod dll_version;
mod inject;

const GAME_EXE: &str = "stormworks64.exe";

fn main() {
    println!("swQolSuite Injector");

    // Usage: swqols-inject.exe [path\to\swqols.dll]
    // Without an argument, use the newest swqols-<version>.dll (or swqols.dll) next to this
    // exe (when running via cargo, that's the right target/ folder).
    let dll_path = std::env::args_os().nth(1).map_or_else(
        || {
            let mut dir = std::env::current_exe().unwrap();
            dir.pop();
            newest_dll(&dir).unwrap_or_else(|| panic!("Couldn't find swqols.dll or a swqols-<version>.dll in {dir:?}"))
        },
        PathBuf::from,
    );

    let dll_path = dll_path
        .canonicalize()
        .unwrap_or_else(|e| panic!("Couldn't find DLL {dll_path:?}: {e}"));

    let loaded = find_process(GAME_EXE).map(loaded_suite_dlls).unwrap_or_default();
    if !loaded.is_empty() && !confirm_inject_again(&loaded) {
        println!("Cancelled: swQolSuite is already injected ({})", loaded.join(", "));
        return;
    }

    let pid = find_process(GAME_EXE).unwrap_or_else(|| panic!("Couldn't find {GAME_EXE}: start the game first"));
    println!("Injecting DLL @ {dll_path:?}");
    if let Err(e) = inject::inject(pid, &dll_path) {
        panic!("Failed to inject DLL: {e}");
    }
    println!("Injected");
}

/// The best of the suite's DLLs in `dir`: see [`dll_version`] for the order.
fn newest_dll(dir: &Path) -> Option<PathBuf> {
    let found = std::fs::read_dir(dir).ok()?.filter_map(|entry| {
        let entry = entry.ok()?;
        let rank = dll_version::rank(entry.file_name().to_str()?)?;
        entry.file_type().ok()?.is_file().then(|| (rank, entry.path()))
    });
    found.max_by(|a, b| a.0.cmp(&b.0)).map(|(_, path)| path)
}

/// Asks whether to inject although the game already has `loaded` in it. `true` to go ahead.
fn confirm_inject_again(loaded: &[String]) -> bool {
    let text = format!(
        "swQolSuite is already injected into Stormworks:\n\n{}\n\n\
         Injecting a second copy can crash the game. Use the Eject button in the swQolSuite \
         window first, or restart the game.\n\n\
         Press OK to inject anyway, or Cancel to stop.",
        loaded.join("\n")
    );
    let flags = MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND;
    // SAFETY: both strings are NUL-terminated and live for the call.
    unsafe { MessageBoxW(null_mut(), wide(&text).as_ptr(), wide("swQolSuite Injector").as_ptr(), flags) == IDOK }
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(Some(0)).collect()
}

/// The text of a NUL-terminated UTF-16 buffer.
fn from_wide(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    OsString::from_wide(&buf[..len]).to_string_lossy().into_owned()
}

/// A toolhelp snapshot, closed when dropped.
struct Snapshot(winapi::um::winnt::HANDLE);

impl Snapshot {
    fn new(flags: DWORD, pid: DWORD) -> Option<Self> {
        // a module snapshot fails with ERROR_BAD_LENGTH while the process is loading or
        // unloading something: the documented answer is to try again
        for _ in 0..10 {
            // SAFETY: no pointers involved.
            let handle = unsafe { CreateToolhelp32Snapshot(flags, pid) };
            if handle != INVALID_HANDLE_VALUE {
                return Some(Self(handle));
            }
            // SAFETY: no pointers involved.
            if unsafe { GetLastError() } != ERROR_BAD_LENGTH {
                break;
            }
        }
        None
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and still open.
        unsafe { CloseHandle(self.0) };
    }
}

/// The id of the first process whose executable is called `name`.
fn find_process(name: &str) -> Option<DWORD> {
    let snapshot = Snapshot::new(TH32CS_SNAPPROCESS, 0)?;
    // SAFETY: the entry is plain data, and `dwSize` is set as the API requires.
    unsafe {
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as DWORD;
        let mut more = Process32FirstW(snapshot.0, &mut entry);
        while more != FALSE {
            if from_wide(&entry.szExeFile).eq_ignore_ascii_case(name) {
                return Some(entry.th32ProcessID);
            }
            more = Process32NextW(snapshot.0, &mut entry);
        }
    }
    None
}

/// The names of the suite's DLLs loaded in process `pid` (none if its modules can't be listed).
fn loaded_suite_dlls(pid: DWORD) -> Vec<String> {
    let Some(modules) = modules(pid) else {
        println!("Couldn't list the game's modules, so can't tell whether swQolSuite is already injected");
        return Vec::new();
    };
    modules.into_iter().map(|m| m.name).filter(|name| dll_version::is_suite_dll(name)).collect()
}

/// A module loaded in some process.
struct Module {
    /// File name, e.g. `kernel32.dll`
    name: String,
    base: usize,
    size: usize,
}

/// The modules loaded in process `pid`, or `None` if they can't be listed.
fn modules(pid: DWORD) -> Option<Vec<Module>> {
    let snapshot = Snapshot::new(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid)?;
    let mut found = Vec::new();
    // SAFETY: the entry is plain data, and `dwSize` is set as the API requires.
    unsafe {
        let mut entry: MODULEENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<MODULEENTRY32W>() as DWORD;
        let mut more = Module32FirstW(snapshot.0, &mut entry);
        while more != FALSE {
            found.push(Module {
                name: from_wide(&entry.szModule),
                base: entry.modBaseAddr as usize,
                size: entry.modBaseSize as usize,
            });
            more = Module32NextW(snapshot.0, &mut entry);
        }
    }
    Some(found)
}
