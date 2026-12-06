//! Walking the stack of another thread of the process (suspended by the caller).
//!
//! Used by the profiler to sample what the game is doing, and by [`crate::unload`] to tell
//! whether a thread is still inside this DLL. Nothing here knows about the game.
//!
//! While a thread is suspended it may hold any lock, the heap's included: between
//! `SuspendThread` and `ResumeThread` do not allocate, print or take a lock.

#![allow(clippy::missing_safety_doc)]

use winapi::um::handleapi::{CloseHandle, INVALID_HANDLE_VALUE};
use winapi::um::processthreadsapi::GetThreadContext;
use winapi::um::tlhelp32::{CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W, TH32CS_SNAPMODULE};
use winapi::um::winnt::{RtlLookupFunctionEntry, RtlVirtualUnwind, CONTEXT, CONTEXT_FULL, HANDLE, UNW_FLAG_NHANDLER};

use crate::mem::rd;

/// `NT_TIB.StackBase` and `TEB.DeallocationStack`: the top and the bottom of a thread's stack.
const TEB_STACK_BASE: usize = 0x8;
const TEB_DEALLOCATION_STACK: usize = 0x1478;

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationThread(
        thread: HANDLE,
        class: u32,
        info: *mut std::ffi::c_void,
        len: u32,
        returned: *mut u32,
    ) -> i32;
}

/// `THREAD_BASIC_INFORMATION` (`NtQueryInformationThread` class 0).
#[repr(C)]
struct ThreadBasicInformation {
    exit_status: i32,
    teb: usize,
    client_id: [usize; 2],
    affinity: usize,
    priority: i32,
    base_priority: i32,
}

#[repr(C, align(16))]
pub struct AlignedContext(pub CONTEXT);

/// Address of `thread`'s TEB; 0 if it can't be had.
///
/// # Safety
/// `thread` must be an open thread handle with query access.
pub unsafe fn thread_teb(thread: HANDLE) -> usize {
    let mut info: ThreadBasicInformation = std::mem::zeroed();
    #[allow(clippy::cast_possible_truncation)]
    let len = size_of::<ThreadBasicInformation>() as u32;
    let status = NtQueryInformationThread(thread, 0, (&raw mut info).cast(), len, std::ptr::null_mut());
    if status < 0 {
        return 0;
    }
    info.teb
}

/// Loaded module address ranges `(start, end)`. Take them before suspending anything (looking
/// modules up while the target is suspended could need the loader lock it holds).
#[must_use]
pub fn module_ranges() -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut me: MODULEENTRY32W = std::mem::zeroed();
        #[allow(clippy::cast_possible_truncation)]
        {
            me.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        }
        let mut ok = Module32FirstW(snap, &raw mut me);
        while ok != 0 {
            let start = me.modBaseAddr as u64;
            out.push((start, start + u64::from(me.modBaseSize)));
            ok = Module32NextW(snap, &raw mut me);
        }
        CloseHandle(snap);
    }
    out
}

/// What a stack walk may touch.
pub struct Bounds<'a> {
    pub stack_lo: u64,
    pub stack_hi: u64,
    pub modules: &'a [(u64, u64)],
}

impl Bounds<'_> {
    #[must_use]
    pub fn in_stack(&self, p: u64, len: u64) -> bool {
        p >= self.stack_lo && p.saturating_add(len) <= self.stack_hi
    }

    #[must_use]
    pub fn in_module(&self, pc: u64) -> bool {
        self.modules.iter().any(|&(a, b)| pc >= a && pc < b)
    }
}

/// Register `n` (x64 encoding: 0 = rax, 1 = rcx, ... 15 = r15) of `c`.
unsafe fn reg(c: &CONTEXT, n: u8) -> u64 {
    *std::ptr::addr_of!(c.Rax).add(usize::from(n))
}

/// The registers and the stack range of a thread that the caller has suspended.
///
/// # Safety
/// `thread` must be an open handle with get-context access to a thread that is suspended, and
/// `teb` that thread's TEB.
#[must_use]
pub unsafe fn suspended_context(thread: HANDLE, teb: usize, modules: &[(u64, u64)]) -> Option<(AlignedContext, Bounds<'_>)> {
    // Read once it's suspended: the same range `GetCurrentThreadStackLimits` gives.
    let bounds = Bounds {
        stack_lo: rd::<u64>(teb + TEB_DEALLOCATION_STACK),
        stack_hi: rd::<u64>(teb + TEB_STACK_BASE),
        modules,
    };
    let mut ctx: AlignedContext = std::mem::zeroed();
    ctx.0.ContextFlags = CONTEXT_FULL;
    (GetThreadContext(thread, &raw mut ctx.0) != 0).then_some((ctx, bounds))
}

/// How a [`walk`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// At the thread's first frame: every frame was seen.
    Base,
    /// Before that (code without unwind data, a broken frame, or `max` frames). The frames
    /// above `rsp` were not seen.
    Lost { rsp: u64 },
}

/// Walks the stack from `c`, innermost frame first, calling `frame(pc, function_start)` for up
/// to `max` frames. `c` is left at the frame the walk stopped at.
///
/// # Safety
/// `c` and `b` must be a suspended thread's, from [`suspended_context`], and the thread must
/// stay suspended for the call.
pub unsafe fn walk(c: &mut CONTEXT, b: &Bounds, max: usize, mut frame: impl FnMut(u64, u64)) -> End {
    let mut n = 0;
    loop {
        let pc = c.Rip;
        let rsp = c.Rsp;
        if pc == 0 && n > 0 {
            return End::Base;
        }
        if n >= max || !b.in_module(pc) || !b.in_stack(rsp, 8) {
            return End::Lost { rsp };
        }
        n += 1;
        let mut base = 0u64;
        let rf = RtlLookupFunctionEntry(pc, &raw mut base, std::ptr::null_mut());
        if rf.is_null() {
            // Leaf function: return address is at [rsp].
            frame(pc, pc);
            c.Rip = *(rsp as *const u64);
            c.Rsp = rsp + 8;
            continue;
        }
        frame(pc, base + u64::from((*rf).BeginAddress));

        // UNWIND_INFO (RUNTIME_FUNCTION.UnwindData; low bit set = chained entry, which
        // we don't follow): byte 3 low nibble = frame register, 0 = none.
        let unwind = *(rf as *const u32).add(2);
        if unwind & 1 == 0 {
            let frame_reg = *((base + u64::from(unwind) + 3) as *const u8) & 0x0f;
            if frame_reg != 0 && !b.in_stack(reg(c, frame_reg), 8) {
                return End::Lost { rsp };
            }
        }

        let mut handler = std::ptr::null_mut();
        let mut establisher = 0u64;
        RtlVirtualUnwind(
            UNW_FLAG_NHANDLER,
            base,
            pc,
            rf,
            c,
            &raw mut handler,
            &raw mut establisher,
            std::ptr::null_mut(),
        );
        // Each caller frame is higher up the stack; anything else means we're lost.
        if c.Rsp <= rsp {
            return End::Lost { rsp };
        }
    }
}
