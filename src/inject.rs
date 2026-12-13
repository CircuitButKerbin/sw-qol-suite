//! Loading the DLL into the game: `LoadLibraryW` on a thread started in the game.
//!
//! The usual trick (hudhook's `Process::inject` among them) starts the remote thread at the
//! address `LoadLibraryW` has in the injector. That assumes the system DLLs are mapped at the
//! same address in every process, which Windows does but some Wine builds don't: on macOS the
//! game jumped into unmapped memory and crashed on launch. So the address is translated: found
//! in our own module, then moved to where the same module is mapped in the game.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null_mut;

use winapi::shared::minwindef::{DWORD, FALSE, LPVOID};
use winapi::um::errhandlingapi::GetLastError;
use winapi::um::handleapi::CloseHandle;
use winapi::shared::minwindef::HMODULE;
use winapi::um::libloaderapi::{
    GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW, GetProcAddress, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use winapi::um::memoryapi::{VirtualAllocEx, VirtualFreeEx, WriteProcessMemory};
use winapi::um::minwinbase::LPTHREAD_START_ROUTINE;
use winapi::um::processthreadsapi::{CreateRemoteThread, GetExitCodeThread, OpenProcess};
use winapi::um::synchapi::WaitForSingleObject;
use winapi::um::winbase::{INFINITE, WAIT_OBJECT_0};
use winapi::um::winnt::{
    HANDLE, IMAGE_DOS_HEADER, IMAGE_NT_HEADERS64, LPCWSTR, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION,
    PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
};

use crate::{modules, Module};

/// A handle, closed when dropped.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and still open.
        unsafe { CloseHandle(self.0) };
    }
}

/// Memory allocated in another process, freed when dropped.
struct RemoteAlloc<'a> {
    process: &'a Handle,
    addr: LPVOID,
}

impl Drop for RemoteAlloc<'_> {
    fn drop(&mut self) {
        // SAFETY: `addr` came from VirtualAllocEx in this process and is freed only here.
        unsafe { VirtualFreeEx(self.process.0, self.addr, 0, MEM_RELEASE) };
    }
}

fn last_error(what: &str) -> String {
    // SAFETY: no pointers involved.
    let code = unsafe { GetLastError() };
    format!("{what} failed ({})", std::io::Error::from_raw_os_error(code as i32))
}

/// Loads the DLL at `dll_path` into process `pid`, and waits until `LoadLibraryW` returns there.
pub fn inject(pid: DWORD, dll_path: &Path) -> Result<(), String> {
    let load_library = remote_load_library(pid)?;

    let path: Vec<u16> = OsStr::new(dll_path).encode_wide().chain(Some(0)).collect();
    let path_bytes = path.len() * size_of::<u16>();

    let access = PROCESS_CREATE_THREAD
        | PROCESS_QUERY_INFORMATION
        | PROCESS_VM_OPERATION
        | PROCESS_VM_READ
        | PROCESS_VM_WRITE;
    // SAFETY: no pointers involved.
    let process = unsafe { OpenProcess(access, FALSE, pid) };
    if process.is_null() {
        return Err(last_error("Opening the game's process"));
    }
    let process = Handle(process);

    // SAFETY: no pointers of ours are passed.
    let addr = unsafe { VirtualAllocEx(process.0, null_mut(), path_bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
    if addr.is_null() {
        return Err(last_error("Allocating memory in the game"));
    }
    let buf = RemoteAlloc { process: &process, addr };

    let mut written = 0;
    // SAFETY: `path` is `path_bytes` long, and `buf` is that big.
    let ok = unsafe { WriteProcessMemory(process.0, buf.addr, path.as_ptr().cast(), path_bytes, &mut written) };
    if ok == FALSE || written != path_bytes {
        return Err(last_error("Writing the DLL's path into the game"));
    }

    // SAFETY: `load_library` is LoadLibraryW in the game, which takes one pointer argument
    // and returns a value that fits a register, as a thread start routine does.
    let start: LPTHREAD_START_ROUTINE = unsafe { std::mem::transmute::<usize, LPTHREAD_START_ROUTINE>(load_library) };
    // SAFETY: the start routine and its argument are both addresses in the game.
    let thread = unsafe { CreateRemoteThread(process.0, null_mut(), 0, start, buf.addr, 0, null_mut()) };
    if thread.is_null() {
        return Err(last_error("Starting a thread in the game"));
    }
    let thread = Handle(thread);

    // the path must stay allocated until LoadLibraryW has returned
    // SAFETY: no pointers involved.
    if unsafe { WaitForSingleObject(thread.0, INFINITE) } != WAIT_OBJECT_0 {
        // leak the buffer rather than free it under a thread that may still read it
        std::mem::forget(buf);
        return Err(last_error("Waiting for the game to load the DLL"));
    }
    let mut exit_code: DWORD = 0;
    // SAFETY: `exit_code` is a DWORD that lives for the call.
    if unsafe { GetExitCodeThread(thread.0, &mut exit_code) } == FALSE {
        return Err(last_error("Reading the result of LoadLibraryW"));
    }
    // the exit code is the low 32 bits of the HMODULE, so zero almost always means loading
    // failed: a module at a multiple of 4 GiB is the exception, which the module list settles
    let file_name = dll_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let loaded = || modules(pid).is_some_and(|ms| ms.iter().any(|m| m.name.eq_ignore_ascii_case(&file_name)));
    if exit_code == 0 && !loaded() {
        return Err(format!(
            "The game couldn't load {} (LoadLibraryW returned null). Check that the file is \
             readable from the game, and that nothing (e.g. an antivirus) blocks it.",
            dll_path.display()
        ));
    }
    Ok(())
}

/// The address of `LoadLibraryW` in process `pid`.
fn remote_load_library(pid: DWORD) -> Result<usize, String> {
    let kernel32: Vec<u16> = OsStr::new("kernel32.dll").encode_wide().chain(Some(0)).collect();
    // SAFETY: both names are NUL-terminated and live for the calls.
    let local = unsafe {
        let module = GetModuleHandleW(kernel32.as_ptr());
        if module.is_null() {
            return Err(last_error("Finding kernel32.dll"));
        }
        GetProcAddress(module, c"LoadLibraryW".as_ptr())
    };
    if local.is_null() {
        return Err(last_error("Finding LoadLibraryW"));
    }
    let local = local as usize;

    // GetProcAddress follows forwarders, so the function may be in kernelbase.dll or another
    // module than kernel32.dll: find the one it is in
    let here = own_module(local)?;

    // where that module is in the game; if that can't be told, the address it has here is the
    // best guess (it is the same on Windows and Proton)
    let Some(game) = modules(pid) else {
        println!("{}; assuming LoadLibraryW is where it is here", last_error("Listing the game's modules"));
        return Ok(local);
    };
    let Some(there) = game.iter().find(|m| m.name.eq_ignore_ascii_case(&here.name)) else {
        println!("The game's modules don't include {}; assuming LoadLibraryW is where it is here", here.name);
        return Ok(local);
    };
    if there.size != here.size {
        return Err(format!(
            "The game's {} isn't the same as the injector's ({} bytes against {}): run the \
             injector in the same Wine prefix / Windows install as the game",
            here.name, there.size, here.size
        ));
    }

    let remote = there.base + (local - here.base);
    if there.base != here.base {
        println!(
            "{} is at {:#x} in the game but {:#x} here: LoadLibraryW is at {remote:#x} in the game",
            here.name, there.base, here.base
        );
    }
    Ok(remote)
}

/// The module of the injector that `addr` is in. Asked of the loader directly: a toolhelp
/// snapshot of the injector's own modules fails under some Proton builds.
fn own_module(addr: usize) -> Result<Module, String> {
    let mut module: HMODULE = null_mut();
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    // SAFETY: a lookup by address; `module` lives for the call.
    if unsafe { GetModuleHandleExW(flags, addr as LPCWSTR, &mut module) } == FALSE {
        return Err(last_error(&format!("Finding the module LoadLibraryW ({addr:#x}) is in")));
    }
    let mut buf = [0u16; 260];
    // SAFETY: `buf` lives for the call, and its length is passed with it.
    let len = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as DWORD) } as usize;
    let path = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
    let name = path.rsplit(['\\', '/']).next().unwrap_or_default().to_owned();
    let base = module as usize;
    // SAFETY: `module` is loaded in this process, so its PE headers are mapped at its base.
    let size = unsafe {
        let dos = &*(base as *const IMAGE_DOS_HEADER);
        let nt = &*((base + dos.e_lfanew as usize) as *const IMAGE_NT_HEADERS64);
        nt.OptionalHeader.SizeOfImage as usize
    };
    Ok(Module { name, base, size })
}
