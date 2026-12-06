//! Stopping the game's other threads while code they may be running is rewritten.
//!
//! Only built with the `suspend-on-patch` feature. A detour is put in and taken out by copying
//! bytes over the first instructions of a function. A thread that is fetching those bytes
//! during the copy, or that has run the first of those instructions and is about to run the
//! next, executes garbage. So: suspend every other thread, check that none of them is at one
//! of those instructions (if one is, let them all run for a moment and try again), copy, and
//! resume.
//!
//! A suspended thread may hold any lock. The one that matters is the process heap's, since
//! the patching allocates: it is taken before the threads are stopped, so none of them can be
//! holding it. Nothing else may be locked or printed while a [`Stopped`] is alive.

use std::time::Duration;

use winapi::um::handleapi::{CloseHandle, INVALID_HANDLE_VALUE};
use winapi::um::heapapi::{GetProcessHeap, HeapLock, HeapUnlock};
use winapi::um::processthreadsapi::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetThreadContext, GetThreadId, OpenThread,
    ResumeThread, SuspendThread,
};
use winapi::um::tlhelp32::{CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32};
use winapi::um::winnt::{CONTEXT_CONTROL, HANDLE, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME};

use crate::stack::AlignedContext;

/// Times the threads are stopped and let go again because one was in the code to be patched,
/// before the patch goes ahead with them running (as it does without the feature). Each try
/// costs a few milliseconds on Windows and one to two dozen under Wine.
const TRIES: u32 = 10;

/// Every other thread of the process, suspended, with the process heap locked. Dropping it
/// lets them go.
struct Stopped {
    /// null for a thread that couldn't be suspended
    threads: Vec<HANDLE>,
    heap: HANDLE,
    heap_locked: bool,
}

impl Stopped {
    fn new() -> Self {
        // everything that allocates comes first
        let mut threads = other_threads();
        // SAFETY: plain Win32 calls on handles we own.
        unsafe {
            let heap = GetProcessHeap();
            let heap_locked = !heap.is_null() && HeapLock(heap) != 0;
            for thread in &mut threads {
                if SuspendThread(*thread) == u32::MAX {
                    CloseHandle(*thread);
                    *thread = std::ptr::null_mut();
                }
            }
            Self { threads, heap, heap_locked }
        }
    }

    /// Whether a stopped thread is about to execute an instruction in one of `ranges`
    /// (`(start, end)` addresses).
    fn any_at(&self, ranges: &[(usize, usize)]) -> bool {
        self.threads.iter().filter(|t| !t.is_null()).any(|&thread| {
            // SAFETY: the handle is open with get-context access, and the thread is suspended.
            let rip = unsafe {
                let mut ctx: AlignedContext = std::mem::zeroed();
                ctx.0.ContextFlags = CONTEXT_CONTROL;
                if GetThreadContext(thread, &raw mut ctx.0) == 0 {
                    return false;
                }
                ctx.0.Rip
            };
            ranges.iter().any(|&(start, end)| rip >= start as u64 && rip < end as u64)
        })
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        // SAFETY: the handles are ours, and the heap lock (if taken) is this thread's.
        unsafe {
            for &thread in self.threads.iter().filter(|t| !t.is_null()) {
                ResumeThread(thread);
            }
            if self.heap_locked {
                HeapUnlock(self.heap);
            }
            for &thread in self.threads.iter().filter(|t| !t.is_null()) {
                CloseHandle(thread);
            }
        }
    }
}

#[link(name = "ntdll")]
extern "system" {
    /// The thread of `process` after `thread` (the first, for null), as a new handle.
    fn NtGetNextThread(
        process: HANDLE,
        thread: HANDLE,
        access: u32,
        attributes: u32,
        flags: u32,
        next: *mut HANDLE,
    ) -> i32;
}

const THREAD_ACCESS: u32 = THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION;

/// Handles to every thread of the process but the calling one.
///
/// Through `NtGetNextThread`, which hands out the handles directly. A toolhelp snapshot lists
/// the threads of every process on the system, which under Wine takes longer than everything
/// else here together; it is only the fallback.
fn other_threads() -> Vec<HANDLE> {
    let mut out = Vec::new();
    // SAFETY: plain system calls; every handle is either kept in `out` or closed.
    unsafe {
        let (process, me) = (GetCurrentProcess(), GetCurrentThreadId());
        let mut thread: HANDLE = std::ptr::null_mut();
        loop {
            let mut next: HANDLE = std::ptr::null_mut();
            let status = NtGetNextThread(process, thread, THREAD_ACCESS, 0, 0, &raw mut next);
            // the previous handle was only needed to ask for the one after it
            if !thread.is_null() && GetThreadId(thread) == me {
                CloseHandle(thread);
            } else if !thread.is_null() {
                out.push(thread);
            }
            if status < 0 || next.is_null() {
                // STATUS_NO_MORE_ENTRIES at the end; anything else with nothing found means
                // the call isn't there
                if out.is_empty() && thread.is_null() {
                    return snapshot_threads();
                }
                return out;
            }
            thread = next;
        }
    }
}

/// [`other_threads`] by toolhelp snapshot.
fn snapshot_threads() -> Vec<HANDLE> {
    let mut out = Vec::new();
    // SAFETY: plain Win32 calls; the snapshot handle is closed before returning.
    unsafe {
        let (pid, me) = (GetCurrentProcessId(), GetCurrentThreadId());
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut te: THREADENTRY32 = std::mem::zeroed();
        #[allow(clippy::cast_possible_truncation)]
        {
            te.dwSize = size_of::<THREADENTRY32>() as u32;
        }
        let mut more = Thread32First(snap, &raw mut te);
        while more != 0 {
            if te.th32OwnerProcessID == pid && te.th32ThreadID != me {
                let thread = OpenThread(THREAD_ACCESS, 0, te.th32ThreadID);
                if !thread.is_null() {
                    out.push(thread);
                }
            }
            more = Thread32Next(snap, &raw mut te);
        }
        CloseHandle(snap);
    }
    out
}

/// Runs `patch` with every other thread suspended and none of them at an instruction in
/// `ranges` (`(start, end)` addresses of the code `patch` rewrites).
///
/// `patch` may allocate, but must not take a lock a game thread could hold, print, or wait
/// for another thread.
pub fn with_others_stopped<R>(ranges: &[(usize, usize)], patch: impl FnOnce() -> R) -> R {
    let stopped = (0..TRIES).find_map(|_| {
        let stopped = Stopped::new();
        if stopped.any_at(ranges) {
            drop(stopped);
            std::thread::sleep(Duration::from_millis(1));
            None
        } else {
            Some(stopped)
        }
    });
    let result = patch();
    drop(stopped);
    result
}
