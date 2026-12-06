//! Keeping the DLL mapped while its code is still running.
//!
//! Ejecting frees the DLL. Any thread that is inside it at that moment, or returns into it
//! later, crashes the game. Disabling the hooks stops new calls, but not what is already
//! under way:
//!
//! - a thread of ours (a file picker waiting for the user, the profiler writing its report);
//! - a hook that wraps a long call on one of the game's threads (`load_save` runs for many
//!   seconds on the loading thread, and returns into its hook afterwards).
//!
//! Both are counted here, and the eject waits for the count to reach zero. Start threads with
//! [`spawn`], and hold a [`Busy`] in any hook whose original can run for longer than a frame.
//!
//! What isn't counted (every other hook, on whichever thread the game calls it) is looked for
//! instead: [`wait_until_outside`] walks the stack of every thread and waits until none has a
//! frame in the DLL. That covers the main thread being held up with a hook of ours on its
//! stack, for however long.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use winapi::um::handleapi::{CloseHandle, INVALID_HANDLE_VALUE};
use winapi::um::processthreadsapi::{GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread};
use winapi::um::tlhelp32::{CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32};
use winapi::um::winnt::{THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME};

use crate::stack::{self, End};

/// Frames looked at per thread before the rest of its stack is searched instead.
const MAX_FRAMES: usize = 256;
/// How long [`wait_until_outside`] waits before it lets the eject go ahead regardless.
const OUTSIDE_TIMEOUT: Duration = Duration::from_secs(15);

static BUSY: AtomicUsize = AtomicUsize::new(0);

/// While one of these is alive the DLL is not freed.
pub struct Busy(());

impl Busy {
    #[must_use]
    pub fn enter() -> Self {
        BUSY.fetch_add(1, Ordering::AcqRel);
        Self(())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, Ordering::AcqRel);
    }
}

/// `std::thread::Builder::spawn` for a thread the eject has to wait for (so: every thread of
/// ours). It counts as busy from this call until `f` returns.
pub fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> std::io::Result<JoinHandle<()>> {
    // taken here, not on the new thread, so there is no moment in which it isn't counted; if
    // the spawn fails the closure is dropped, and the count with it
    let busy = Busy::enter();
    std::thread::Builder::new().name(name.to_owned()).spawn(move || {
        let _busy = busy;
        f();
    })
}

/// Blocks until nothing counted is running. After the count reaches zero a thread still has
/// its last few instructions in the DLL to go (returning from the closure or the hook), which
/// is what the pause at the end is for.
pub fn wait_until_idle() {
    while BUSY.load(Ordering::Acquire) > 0 {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(100));
}

/// Whether the suspended thread has a frame in `dll`, or (where its stack can't be walked to
/// the end) anything on the rest of its stack that points into it.
///
/// # Safety
/// As for [`stack::suspended_context`]. Must not allocate or lock: the thread is suspended.
unsafe fn inside(thread: winapi::um::winnt::HANDLE, teb: usize, modules: &[(u64, u64)], dll: (u64, u64)) -> bool {
    let in_dll = |addr: u64| addr >= dll.0 && addr < dll.1;
    // no context, no answer: don't hold the eject up over it
    let Some((mut ctx, bounds)) = stack::suspended_context(thread, teb, modules) else { return false };
    let mut found = false;
    let end = stack::walk(&mut ctx.0, &bounds, MAX_FRAMES, |pc, _| found |= in_dll(pc));
    if found {
        return true;
    }
    match end {
        End::Base => false,
        // The walk stopped early (a trampoline or other code without unwind data). Whatever
        // is above could return into the DLL, so look at every slot from here up. An old
        // value left in an unused slot counts too: better to wait than to guess.
        End::Lost { rsp } => {
            let mut at = (rsp + 7) & !7;
            while bounds.in_stack(at, 8) {
                if in_dll(*(at as *const u64)) {
                    return true;
                }
                at += 8;
            }
            false
        },
    }
}

/// Whether any thread but the calling one is inside the module at `dll`.
fn any_thread_inside(modules: &[(u64, u64)], dll: (u64, u64)) -> bool {
    let mut found = false;
    // SAFETY: plain Win32 calls on handles we own. Between suspending a thread and resuming
    // it only `inside` runs, which doesn't allocate or lock.
    unsafe {
        let (pid, me) = (GetCurrentProcessId(), GetCurrentThreadId());
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut te: THREADENTRY32 = std::mem::zeroed();
        #[allow(clippy::cast_possible_truncation)]
        {
            te.dwSize = size_of::<THREADENTRY32>() as u32;
        }
        let mut more = Thread32First(snap, &raw mut te);
        while more != 0 && !found {
            if te.th32OwnerProcessID == pid && te.th32ThreadID != me {
                let access = THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION;
                let thread = OpenThread(access, 0, te.th32ThreadID);
                if !thread.is_null() {
                    let teb = stack::thread_teb(thread);
                    if teb != 0 && SuspendThread(thread) != u32::MAX {
                        found = inside(thread, teb, modules, dll);
                        ResumeThread(thread);
                    }
                    CloseHandle(thread);
                }
            }
            more = Thread32Next(snap, &raw mut te);
        }
        CloseHandle(snap);
    }
    found
}

/// Blocks until no other thread is executing in this DLL or has a call into it to return to,
/// or until [`OUTSIDE_TIMEOUT`]. Call it with the hooks disabled, so nothing new comes in.
///
/// The timeout is for a stack that can't be walked and has an old pointer into the DLL left
/// on it, which would otherwise hold the eject up for good.
pub fn wait_until_outside() {
    let modules = stack::module_ranges();
    let here = wait_until_outside as *const () as u64;
    let Some(&dll) = modules.iter().find(|&&(a, b)| here >= a && here < b) else { return };
    let started = Instant::now();
    while any_thread_inside(&modules, dll) && started.elapsed() < OUTSIDE_TIMEOUT {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Runs `hudhook::eject()` from a thread of ours and ends that thread. Call it last: nothing
/// after it runs unless the DLL wasn't loaded the usual way.
///
/// `eject()` frees the DLL on a thread of its own, while the caller still has to return
/// through this DLL's code. So the caller takes a second reference to the DLL first, and gives
/// it up with `FreeLibraryAndExitThread`, the one way for a thread to free the code it is
/// running. Whichever of the two threads is last unmaps the DLL.
pub fn eject_and_exit_thread() {
    use winapi::um::libloaderapi::{FreeLibraryAndExitThread, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS};

    let mut module = std::ptr::null_mut();
    let inside = (eject_and_exit_thread as *const ()).cast::<u16>();
    // SAFETY: `module` is a valid out pointer; with this flag the "name" is an address to look
    // up, and the module's reference count is raised.
    let held = unsafe { GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, inside, &raw mut module) } != 0;
    hudhook::eject();
    if held && !module.is_null() {
        // SAFETY: the reference is ours, taken above. Does not return; the thread's Rust
        // clean-up is skipped, which only leaks what it would have freed.
        unsafe { FreeLibraryAndExitThread(module, 0) };
    }
}
