//! A small sampling profiler (Developer category).
//!
//! Two things can be profiled, each armed with a button and started by a hook:
//! - **Workbench entry**: starts when `c_game_state_vehicle_editor` is entered (vtable `+0x18`,
//!   `FUN_1407d3570`, run each time you use a workbench) and runs for a fixed window. All game
//!   states are built once at startup (`FUN_14084b0d0`), so the editor's init (`+0x08`,
//!   `FUN_1407cca80`) never runs on workbench use; `+0x18` is the per-entry "enter" and `+0x20`
//!   (`FUN_1407d4000`) the "exit".
//! - **World load**: starts when the game asks for a transition (the loading screen, see
//!   [`crate::internals::transition`]), e.g. on creating or loading a world, and runs until
//!   the loading screen is done plus the window, to catch spawning and the first frames in the
//!   world. Each loading screen and each stretch after one is a separate phase of the report.
//!
//! What is sampled: the thread the hook ran on (the game's main thread), always, so its samples
//! are wall-clock time and include waiting; and every other thread of the process while it is
//! busy (it used at least [`HOT_SHARE`] of a core over the last [`REFRESH`]), so their samples
//! are roughly CPU time, until one has [`STICKY_SAMPLES`] of them: after that it is sampled all
//! the time as well, so a loader thread's waiting shows up. Threads are looked at again every
//! [`REFRESH`], so loader threads that start mid-way are picked up.
//!
//! Each sample suspends the thread, grabs its context, walks the stack with the x64 unwind
//! tables (`RtlLookupFunctionEntry`/`RtlVirtualUnwind`) and resumes it. Frames are keyed by
//! the start of the function they're in, so for `stormworks64.exe` the report lists the same
//! `FUN_14xxxxxxx` addresses Ghidra uses. The report (top exclusive/inclusive functions per
//! phase and thread) is written to `swQolSuite-profile.txt` next to the config and shown in the
//! panel.
//!
//! Two more files go with the report, for digging further: `swQolSuite-profile-stacks.txt` has
//! every distinct stack with its sample count, and `swQolSuite-profile-files.txt` every file
//! the game opened during the profile, with how often, how many of those failed and how long
//! they took (from the shared hook on the C runtime's `_fsopen`, `crt_fsopen.rs`, while a profile runs).
//!
//! Nothing is allocated while a thread is suspended (it might hold the heap lock); frames go
//! into a fixed buffer and are aggregated after it's resumed. For the same reason the phase list
//! (a mutex the hooks take on the main thread) is never touched while anything is suspended.
//!
//! The unwinder trusts the context it's given: unwinding a frame whose stack or frame pointer
//! is bogus (code without unwind data, or walking past the last real frame) makes it read
//! garbage. Under Wine that crashed in `RtlVirtualUnwind2` reading `0x8`. So every frame is
//! checked first: the pc must be inside a module loaded when sampling started, and `rsp` and
//! the function's frame register (from its `UNWIND_INFO`) must lie inside the sampled thread's
//! stack, which is read from its TEB. The walk stops at the first frame that fails, and also
//! when `rsp` stops increasing.

use std::collections::HashMap;
use std::ffi::{c_char, CStr};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use retour::GenericDetour;
use winapi::shared::minwindef::FILETIME;
use winapi::um::handleapi::{CloseHandle, INVALID_HANDLE_VALUE};
use winapi::um::processthreadsapi::{
    GetCurrentProcessId, GetCurrentThreadId, GetThreadContext, GetThreadTimes, OpenThread, ResumeThread,
    SuspendThread,
};
use winapi::um::tlhelp32::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Thread32First, Thread32Next, MODULEENTRY32W,
    TH32CS_SNAPMODULE, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use winapi::um::winnt::{
    RtlLookupFunctionEntry, RtlVirtualUnwind, CONTEXT, CONTEXT_FULL, HANDLE, THREAD_GET_CONTEXT,
    THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME, UNW_FLAG_NHANDLER,
};

use super::{now_ms, Tweak, TweakConfig};
use crate::i18n::tr;
use crate::internals::{aob, transition};
use crate::mem::{rd, FnSlot};

const MAX_FRAMES: usize = 64;
const SAMPLE_INTERVAL: Duration = Duration::from_millis(1);
const REPORT_FILE: &str = "swQolSuite-profile.txt";
/// Every distinct stack with its sample count, one per line, outermost frame first
/// (`phase;thread;frame;frame;... count`: the "folded" format flame graph tools read).
const STACKS_FILE: &str = "swQolSuite-profile-stacks.txt";
/// Every file opened during the profile: `microseconds opens failed answered wrong path`,
/// slowest first.
const FILES_FILE: &str = "swQolSuite-profile-files.txt";
/// Directories and files listed in the report's file section.
const TOP_N_FILES: usize = 25;
/// Functions listed per table for the main thread, and for the others.
const TOP_N_MAIN: usize = 40;
const TOP_N_OTHER: usize = 40;
/// How often the process's threads are listed again and their CPU use is measured.
const REFRESH: Duration = Duration::from_millis(250);
/// Share of a core a thread (other than the main one) must have used over the last [`REFRESH`]
/// to be sampled over the next.
const HOT_SHARE: f64 = 0.1;
/// A thread that has been sampled this often is doing real work, and is sampled all the time
/// from then on (like the main thread), so that what it waits for shows up too.
const STICKY_SAMPLES: u32 = 500;
/// A world load profile gives up after this long, in case the loading screen never reports done.
const MAX_SESSION: Duration = Duration::from_secs(600);
/// Threads with fewer samples than this share of a phase's busiest thread are left out of the
/// report.
const MIN_THREAD_SHARE: f64 = 0.02;

/// `NT_TIB.StackBase` and `TEB.DeallocationStack`: the top and the bottom of a thread's stack.
const TEB_STACK_BASE: usize = 0x8;
const TEB_DEALLOCATION_STACK: usize = 0x1478;

/// What the next/current profile is of.
const MODE_WORKBENCH: u8 = 0;
const MODE_WORLD_LOAD: u8 = 1;

/// Armed: the next workbench entry / transition starts a profile.
static ARMED: AtomicBool = AtomicBool::new(false);
static ARMED_LOAD: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);
static MODE: AtomicU8 = AtomicU8::new(MODE_WORKBENCH);
static WINDOW_MS: AtomicU64 = AtomicU64::new(3000);
static INIT_US: AtomicU64 = AtomicU64::new(0);
static REPORT: Mutex<Option<String>> = Mutex::new(None);
/// While profiling, send the opens the missing-file checks (`missing_files.rs`) would answer to the system
/// anyway, to check its answers (which makes the load as slow as without that tweak).
static VERIFY_FILES: AtomicBool = AtomicBool::new(false);

/// The running profile's phases: what each is, and when it started. Samples go to the last one.
static PHASES: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());
/// `PHASES.len() - 1`, for the sampler (which must not take the lock at the wrong moment).
static PHASE: AtomicUsize = AtomicUsize::new(0);
/// Whether a loading screen is up (kept by the transition hook, profile or not).
static LOADING: AtomicBool = AtomicBool::new(false);
/// [`now_ms`] when the last loading screen finished; 0 if none has during this profile.
static LOAD_DONE_MS: AtomicU64 = AtomicU64::new(0);

type EditorInitFn = extern "C" fn(usize, usize, usize, usize);
static EDITOR_INIT_FN: FnSlot<EditorInitFn> = FnSlot::new();
/// Notes of the running profile's probes (hooks that time one game function, see [`probe`]),
/// for the report.
static PROBES: Mutex<Vec<String>> = Mutex::new(Vec::new());
type TransitionUpdateFn = extern "system" fn(usize, usize, usize);
static TRANSITION_UPDATE_FN: FnSlot<TransitionUpdateFn> = FnSlot::new();

/// What happened to one path during the profile.
#[derive(Default, Clone, Copy)]
struct FileStat {
    opens: u64,
    failed: u64,
    micros: u64,
    /// opens `missing_files` would have answered as "no such file"
    answered: u64,
    /// ... of which the file was there after all
    wrong: u64,
}

/// Files opened during the running profile, by path as the game gave it.
static FILES: Mutex<Option<HashMap<String, FileStat>>> = Mutex::new(None);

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
struct AlignedContext(CONTEXT);

#[derive(Default)]
struct Samples {
    count: u64,
    exclusive: HashMap<u64, u64>,
    inclusive: HashMap<u64, u64>,
    /// whole stacks, innermost frame first
    stacks: HashMap<Box<[u64]>, u64>,
    /// times the thread was to be sampled but no stack could be had from it
    unreadable: u64,
    /// when the first and the last sample were taken, in ms since the profile started
    first_ms: u64,
    last_ms: u64,
}

/// A thread of the process, as the sampler tracks it.
struct Target {
    id: u32,
    handle: HANDLE,
    teb: usize,
    /// kernel + user time so far, in 100 ns units
    cpu: u64,
    /// sampled until the next refresh
    hot: bool,
    /// stacks taken of it so far
    samples: u32,
    /// still there as of the last refresh
    seen: bool,
}

/// Loaded module address ranges `(start, end)`, taken before sampling (looking modules up
/// while the target is suspended could need the loader lock it holds).
fn module_ranges() -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, 0);
        if snap.is_null() || snap == winapi::um::handleapi::INVALID_HANDLE_VALUE {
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
struct Bounds<'a> {
    stack_lo: u64,
    stack_hi: u64,
    modules: &'a [(u64, u64)],
}

impl Bounds<'_> {
    fn in_stack(&self, p: u64, len: u64) -> bool {
        p >= self.stack_lo && p.saturating_add(len) <= self.stack_hi
    }

    fn in_module(&self, pc: u64) -> bool {
        self.modules.iter().any(|&(a, b)| pc >= a && pc < b)
    }
}

/// Register `n` (x64 encoding: 0 = rax, 1 = rcx, ... 15 = r15) of `c`.
unsafe fn reg(c: &CONTEXT, n: u8) -> u64 {
    *std::ptr::addr_of!(c.Rax).add(usize::from(n))
}

/// Captures one stack of `thread` into `frames` (function starts, innermost first).
///
/// # Safety
/// `thread.handle` must be an open thread handle with suspend and get-context access, and
/// `thread.teb` that thread's TEB.
unsafe fn capture(thread: &Target, modules: &[(u64, u64)], frames: &mut [u64; MAX_FRAMES]) -> usize {
    let thread_handle = thread.handle;
    if SuspendThread(thread_handle) == u32::MAX {
        return 0;
    }
    // Read once it's suspended: the same range `GetCurrentThreadStackLimits` gives.
    let b = &Bounds {
        stack_lo: rd::<u64>(thread.teb + TEB_DEALLOCATION_STACK),
        stack_hi: rd::<u64>(thread.teb + TEB_STACK_BASE),
        modules,
    };
    let thread = thread_handle;
    let mut ctx: AlignedContext = std::mem::zeroed();
    ctx.0.ContextFlags = CONTEXT_FULL;
    let mut n = 0;
    if GetThreadContext(thread, &raw mut ctx.0) != 0 {
        let c = &mut ctx.0;
        while n < MAX_FRAMES && b.in_module(c.Rip) && b.in_stack(c.Rsp, 8) {
            let pc = c.Rip;
            let rsp = c.Rsp;
            let mut base = 0u64;
            let rf = RtlLookupFunctionEntry(pc, &raw mut base, std::ptr::null_mut());
            if rf.is_null() {
                // Leaf function: return address is at [rsp].
                frames[n] = pc;
                n += 1;
                c.Rip = *(rsp as *const u64);
                c.Rsp = rsp + 8;
                continue;
            }
            frames[n] = base + u64::from((*rf).BeginAddress);
            n += 1;

            // UNWIND_INFO (RUNTIME_FUNCTION.UnwindData; low bit set = chained entry, which
            // we don't follow): byte 3 low nibble = frame register, 0 = none.
            let unwind = *(rf as *const u32).add(2);
            if unwind & 1 == 0 {
                let frame_reg = *((base + u64::from(unwind) + 3) as *const u8) & 0x0f;
                if frame_reg != 0 && !b.in_stack(reg(c, frame_reg), 8) {
                    break;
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
                break;
            }
        }
    }
    ResumeThread(thread);
    n
}

/// Kernel + user time `thread` has used, in 100 ns units.
unsafe fn thread_cpu(thread: HANDLE) -> u64 {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    if GetThreadTimes(thread, &raw mut created, &raw mut exited, &raw mut kernel, &raw mut user) == 0 {
        return 0;
    }
    let t = |f: FILETIME| u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime);
    t(kernel) + t(user)
}

/// Address of `thread`'s TEB; 0 if it can't be had.
unsafe fn thread_teb(thread: HANDLE) -> usize {
    let mut info: ThreadBasicInformation = std::mem::zeroed();
    #[allow(clippy::cast_possible_truncation)]
    let len = size_of::<ThreadBasicInformation>() as u32;
    let status = NtQueryInformationThread(thread, 0, (&raw mut info).cast(), len, std::ptr::null_mut());
    if status < 0 {
        return 0;
    }
    info.teb
}

/// Brings `targets` up to date with the process's threads, and picks the ones to sample until
/// the next refresh: `main`, and those that used [`HOT_SHARE`] of a core over `since`.
/// `skip` (the sampler itself) is left out.
fn refresh_targets(targets: &mut Vec<Target>, main: u32, skip: u32, since: Duration) {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let hot_cpu = (since.as_secs_f64() * 1e7 * HOT_SHARE) as u64;
    for t in targets.iter_mut() {
        t.seen = false;
    }
    // SAFETY: plain Win32 calls on handles we own; nothing is suspended here.
    unsafe {
        let pid = GetCurrentProcessId();
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return;
        }
        let mut te: THREADENTRY32 = std::mem::zeroed();
        #[allow(clippy::cast_possible_truncation)]
        {
            te.dwSize = size_of::<THREADENTRY32>() as u32;
        }
        let mut more = Thread32First(snap, &raw mut te);
        while more != 0 {
            let id = te.th32ThreadID;
            if te.th32OwnerProcessID == pid && id != skip {
                if let Some(t) = targets.iter_mut().find(|t| t.id == id) {
                    t.seen = true;
                } else {
                    let handle =
                        OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION, 0, id);
                    let teb = if handle.is_null() { 0 } else { thread_teb(handle) };
                    if teb == 0 {
                        if !handle.is_null() {
                            CloseHandle(handle);
                        }
                    } else {
                        // new threads start cold (unless it's the main one): no CPU history yet
                        targets.push(Target { id, handle, teb, cpu: thread_cpu(handle), hot: false, samples: 0, seen: true });
                    }
                }
            }
            more = Thread32Next(snap, &raw mut te);
        }
        CloseHandle(snap);

        targets.retain(|t| {
            if !t.seen {
                CloseHandle(t.handle);
            }
            t.seen
        });
        for t in targets.iter_mut() {
            let cpu = thread_cpu(t.handle);
            t.hot = t.id == main || t.samples >= STICKY_SAMPLES || cpu.saturating_sub(t.cpu) >= hot_cpu;
            t.cpu = cpu;
        }
    }
}

/// Whether the running profile has what it came for.
fn session_over(started: Instant, window: Duration) -> bool {
    let elapsed = started.elapsed();
    if MODE.load(Ordering::Relaxed) == MODE_WORKBENCH {
        return elapsed >= window;
    }
    // world load: `window` after the last loading screen finished, unless another is up
    let done = LOAD_DONE_MS.load(Ordering::Acquire);
    let settled = done != 0
        && !LOADING.load(Ordering::Acquire)
        && now_ms().saturating_sub(done) >= u64::try_from(window.as_millis()).unwrap_or(u64::MAX);
    settled || elapsed >= MAX_SESSION
}

/// Samples the process until the profile is over or cancelled. Returns the samples by
/// `(phase, thread id)`.
fn sample(main: u32, window: Duration) -> HashMap<(usize, u32), Samples> {
    let mut out: HashMap<(usize, u32), Samples> = HashMap::new();
    let modules = module_ranges();
    // SAFETY: no preconditions.
    let me = unsafe { GetCurrentThreadId() };
    let mut targets: Vec<Target> = Vec::new();
    refresh_targets(&mut targets, main, me, REFRESH);
    let mut refreshed = Instant::now();

    let mut frames = [0u64; MAX_FRAMES];
    let mut seen: Vec<u64> = Vec::with_capacity(MAX_FRAMES);
    let start = Instant::now();
    let mut next = start;
    while RUNNING.load(Ordering::Relaxed) && !session_over(start, window) {
        if refreshed.elapsed() >= REFRESH {
            refresh_targets(&mut targets, main, me, refreshed.elapsed());
            refreshed = Instant::now();
        }
        let phase = PHASE.load(Ordering::Acquire);
        for t in targets.iter_mut().filter(|t| t.hot) {
            // SAFETY: the handle and TEB are this thread's, from `refresh_targets`.
            let n = unsafe { capture(t, &modules, &mut frames) };
            let s = out.entry((phase, t.id)).or_default();
            if n == 0 {
                s.unreadable += 1;
                continue;
            }
            t.samples = t.samples.saturating_add(1);
            let at = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
            if s.count == 0 {
                s.first_ms = at;
            }
            s.last_ms = at;
            s.count += 1;
            *s.exclusive.entry(frames[0]).or_default() += 1;
            if let Some(n) = s.stacks.get_mut(&frames[..n]) {
                *n += 1;
            } else {
                s.stacks.insert(frames[..n].into(), 1);
            }
            seen.clear();
            for &f in &frames[..n] {
                if !seen.contains(&f) {
                    seen.push(f);
                    *s.inclusive.entry(f).or_default() += 1;
                }
            }
        }
        // Sleep has ~15 ms granularity on Windows; spin for a steady ~1 kHz.
        next += SAMPLE_INTERVAL;
        let now = Instant::now();
        if next < now {
            // sampling took longer than the interval: don't try to catch up
            next = now;
        }
        while Instant::now() < next {
            std::hint::spin_loop();
        }
    }
    for t in targets {
        // SAFETY: opened by `refresh_targets`, not used again.
        unsafe { CloseHandle(t.handle) };
    }
    out
}

/// `stormworks64.exe` addresses as Ghidra shows them, other modules as `name+offset`.
fn describe(addr: u64, exe: (u64, u64)) -> String {
    if addr >= exe.0 && addr < exe.0 + exe.1 {
        return format!("FUN_{:x}", 0x1_4000_0000 + (addr - exe.0));
    }
    let mut base: *mut winapi::ctypes::c_void = std::ptr::null_mut();
    unsafe {
        winapi::um::winnt::RtlPcToFileHeader(addr as *mut _, &raw mut base);
    }
    if base.is_null() {
        return format!("{addr:#x}");
    }
    let mut buf = [0u16; 260];
    let len = unsafe {
        winapi::um::libloaderapi::GetModuleFileNameW(base.cast(), buf.as_mut_ptr(), 260)
    } as usize;
    let path = String::from_utf16_lossy(&buf[..len]);
    let name = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_owned();
    format!("{name}+{:#x}", addr - base as u64)
}

fn exe_range() -> (u64, u64) {
    unsafe {
        let base = winapi::um::libloaderapi::GetModuleHandleW(std::ptr::null()) as u64;
        if base == 0 {
            return (0, 0);
        }
        let pe = base + u64::from(*((base + 0x3c) as *const u32));
        let size = *((pe + 0x18 + 0x38) as *const u32); // OptionalHeader.SizeOfImage
        (base, u64::from(size))
    }
}

#[allow(clippy::cast_precision_loss)]
fn report(
    main: u32,
    samples: &HashMap<(usize, u32), Samples>,
    files: &HashMap<String, FileStat>,
    ended: Instant,
) -> String {
    let exe = exe_range();
    let phases = PHASES.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let world = MODE.load(Ordering::Relaxed) == MODE_WORLD_LOAD;
    let mut out = String::new();
    let _ = writeln!(out, "{}", if world { "World load" } else { "Workbench entry (sampling starts at editor enter)" });
    let init = INIT_US.load(Ordering::Relaxed);
    if !world && init != 0 {
        let _ = writeln!(out, "editor enter (FUN_1407d3570) took {:.1} ms", init as f64 / 1000.0);
    }
    let _ = writeln!(
        out,
        "One sample is ~1 ms. The main thread is sampled all the time (so: wall-clock time,\n\
         waiting included); other threads only while they are busy (so: roughly CPU time),\n\
         until they have {STICKY_SAMPLES} samples: from then on they are sampled all the time too.\n"
    );
    if world {
        let _ = writeln!(out, "Phases:");
        for (i, (label, start)) in phases.iter().enumerate() {
            let end = phases.get(i + 1).map_or(ended, |p| p.1);
            let _ = writeln!(out, "  {}. {label}: {:.2} s", i + 1, end.duration_since(*start).as_secs_f64());
        }
        let _ = writeln!(out);
    }

    for (i, (label, start)) in phases.iter().enumerate() {
        let end = phases.get(i + 1).map_or(ended, |p| p.1);
        let mut threads: Vec<(u32, &Samples)> =
            samples.iter().filter(|((phase, _), _)| *phase == i).map(|((_, id), s)| (*id, s)).collect();
        // the main thread first, then the busiest
        threads.sort_unstable_by_key(|&(id, s)| (id != main, std::cmp::Reverse(s.count)));
        let busiest = threads.iter().map(|(_, s)| s.count).max().unwrap_or(0);
        let _ = writeln!(
            out,
            "=== Phase {}: {label} ({:.2} s) ===\n",
            i + 1,
            end.duration_since(*start).as_secs_f64()
        );
        for (id, s) in threads {
            if id != main && (s.count as f64) < busiest as f64 * MIN_THREAD_SHARE {
                continue;
            }
            let (name, top) = if id == main { ("Main thread", TOP_N_MAIN) } else { ("Thread", TOP_N_OTHER) };
            let _ = writeln!(
                out,
                "--- {name} {id}: {} samples, from {:.2} s to {:.2} s into the profile; no stack to be had {} more times ---",
                s.count,
                s.first_ms as f64 / 1000.0,
                s.last_ms as f64 / 1000.0,
                s.unreadable
            );
            for (name, map) in [
                ("Exclusive (time in the function itself)", &s.exclusive),
                ("Inclusive (time in the function and its callees)", &s.inclusive),
            ] {
                let _ = writeln!(out, "{name}:");
                let mut v: Vec<_> = map.iter().collect();
                v.sort_unstable_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
                for (addr, n) in v.into_iter().take(top) {
                    let pct = *n as f64 * 100.0 / s.count.max(1) as f64;
                    let _ = writeln!(out, "  {n:6}  {pct:5.1}%  {}", describe(*addr, exe));
                }
                let _ = writeln!(out);
            }
        }
    }
    let probes = PROBES.lock().unwrap_or_else(PoisonError::into_inner);
    if !probes.is_empty() {
        let _ = writeln!(out, "=== Probes ===\n");
        for line in probes.iter() {
            let _ = writeln!(out, "  {line}");
        }
        let _ = writeln!(out);
    }
    drop(probes);
    files_report(&mut out, files);
    out
}

/// The report's section on file opens.
#[allow(clippy::cast_precision_loss)]
fn files_report(out: &mut String, files: &HashMap<String, FileStat>) {
    if files.is_empty() {
        return;
    }
    let total = files.values().fold(FileStat::default(), |a, f| FileStat {
        opens: a.opens + f.opens,
        failed: a.failed + f.failed,
        micros: a.micros + f.micros,
        answered: a.answered + f.answered,
        wrong: a.wrong + f.wrong,
    });
    let _ = writeln!(
        out,
        "=== File opens (fopen), whole profile ===\n\n\
         {} opens of {} paths, {} failed, {:.2} s in total. Everything is in {FILES_FILE}.\n",
        total.opens,
        files.len(),
        total.failed,
        total.micros as f64 / 1e6
    );
    if total.answered != 0 {
        let answered_micros: u64 = files.values().filter(|f| f.answered != 0).map(|f| f.micros).sum();
        let _ = writeln!(
            out,
            "The missing-file checks (\"Loading Optimizations\") answered {} opens{}.\n",
            total.answered,
            if VERIFY_FILES.load(Ordering::Relaxed) {
                format!(
                    " (checked, not applied: they took {:.2} s, and {} were WRONG, the file exists)",
                    answered_micros as f64 / 1e6,
                    total.wrong
                )
            } else {
                String::new()
            }
        );
        let mut wrong: Vec<_> = files.iter().filter(|(_, f)| f.wrong != 0).collect();
        wrong.sort_unstable_by(|a, b| a.0.cmp(b.0));
        for (path, f) in wrong.into_iter().take(200) {
            let _ = writeln!(out, "  wrong {} of {} times: {path}", f.wrong, f.answered);
        }
    }
    let mut dirs: HashMap<&str, FileStat> = HashMap::new();
    for (path, f) in files {
        let dir = path.rfind(['/', '\\']).map_or("", |i| &path[..i]);
        let d = dirs.entry(dir).or_default();
        d.opens += f.opens;
        d.failed += f.failed;
        d.micros += f.micros;
    }
    let line = |out: &mut String, name: &str, f: &FileStat| {
        let _ = writeln!(out, "  {:9.1} ms  {:7} opens  {:7} failed  {name}", f.micros as f64 / 1000.0, f.opens, f.failed);
    };
    let _ = writeln!(out, "By folder, slowest first:");
    let mut v: Vec<_> = dirs.iter().collect();
    v.sort_unstable_by(|a, b| b.1.micros.cmp(&a.1.micros).then(a.0.cmp(b.0)));
    for (dir, f) in v.into_iter().take(TOP_N_FILES) {
        line(out, dir, f);
    }
    let _ = writeln!(out, "\nMost opened files:");
    let mut v: Vec<_> = files.iter().collect();
    v.sort_unstable_by(|a, b| b.1.opens.cmp(&a.1.opens).then(a.0.cmp(b.0)));
    for (path, f) in v.into_iter().take(TOP_N_FILES) {
        line(out, path, f);
    }
    let _ = writeln!(out);
}

/// [`FILES_FILE`]: every path, slowest first.
fn files_listing(files: &HashMap<String, FileStat>) -> String {
    let mut v: Vec<_> = files.iter().collect();
    v.sort_unstable_by(|a, b| b.1.micros.cmp(&a.1.micros).then(a.0.cmp(b.0)));
    let mut out = String::from("microseconds opens failed answered wrong path\n");
    for (path, f) in v {
        let _ = writeln!(out, "{} {} {} {} {} {path}", f.micros, f.opens, f.failed, f.answered, f.wrong);
    }
    out
}

/// [`STACKS_FILE`]: every stack, outermost frame first.
fn stacks_listing(main: u32, samples: &HashMap<(usize, u32), Samples>) -> String {
    let exe = exe_range();
    let mut names: HashMap<u64, String> = HashMap::new();
    let mut keys: Vec<_> = samples.keys().copied().collect();
    keys.sort_unstable();
    let mut out = String::new();
    for key in keys {
        let (phase, id) = key;
        let mut stacks: Vec<_> = samples[&key].stacks.iter().collect();
        stacks.sort_unstable_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        for (stack, n) in stacks {
            let _ = write!(out, "phase{};{}{id}", phase + 1, if id == main { "main" } else { "thread" });
            for &addr in stack.iter().rev() {
                let name = names.entry(addr).or_insert_with(|| describe(addr, exe));
                let _ = write!(out, ";{name}");
            }
            let _ = writeln!(out, " {n}");
        }
    }
    out
}

/// Starts a new phase of the running profile; samples from here on go to it.
fn begin_phase(label: String) {
    let mut phases = PHASES.lock().unwrap_or_else(PoisonError::into_inner);
    phases.push((label, Instant::now()));
    PHASE.store(phases.len() - 1, Ordering::Release);
}

/// Starts a profile of `mode`, with the calling thread as the main thread, on a background
/// thread. Does nothing if one is running.
fn start_on_current_thread(mode: u8, first_phase: String) {
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    MODE.store(mode, Ordering::Release);
    LOAD_DONE_MS.store(0, Ordering::Release);
    PHASES.lock().unwrap_or_else(PoisonError::into_inner).clear();
    PROBES.lock().unwrap_or_else(PoisonError::into_inner).clear();
    *FILES.lock().unwrap_or_else(PoisonError::into_inner) = Some(HashMap::new());
    begin_phase(first_phase);
    let window = Duration::from_millis(WINDOW_MS.load(Ordering::Relaxed));
    // SAFETY: no preconditions.
    let main = unsafe { GetCurrentThreadId() };
    std::thread::spawn(move || {
        let samples = sample(main, window);
        let ended = Instant::now();
        // taking the list also stops the open hook recording (our own writes below included)
        let files = FILES.lock().unwrap_or_else(PoisonError::into_inner).take().unwrap_or_default();
        let text = report(main, &samples, &files, ended);
        let _ = std::fs::write(REPORT_FILE, &text);
        let _ = std::fs::write(STACKS_FILE, stacks_listing(main, &samples));
        let _ = std::fs::write(FILES_FILE, files_listing(&files));
        RUNNING.store(false, Ordering::Release);
        *REPORT.lock().unwrap_or_else(PoisonError::into_inner) = Some(text);
    });
}

fn world_load_running() -> bool {
    RUNNING.load(Ordering::Acquire) && MODE.load(Ordering::Acquire) == MODE_WORLD_LOAD
}

extern "C" fn editor_init_hook(a0: usize, a1: usize, a2: usize, a3: usize) {
    let armed = ARMED.swap(false, Ordering::AcqRel);
    if armed {
        INIT_US.store(0, Ordering::Relaxed);
        start_on_current_thread(MODE_WORKBENCH, "workbench entry".to_owned());
    }
    let started = Instant::now();
    EDITOR_INIT_FN.get()(a0, a1, a2, a3);
    if armed {
        #[allow(clippy::cast_possible_truncation)]
        INIT_US.store(started.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
}

/// Adds a line to the running profile's report (nothing if none is running). For hooks
/// elsewhere that time one game function.
pub(crate) fn probe(line: String) {
    if recording() {
        PROBES.lock().unwrap_or_else(PoisonError::into_inner).push(line);
    }
}

/// Runs every frame on the main thread. Notes when a loading screen starts (the game asked
/// for a transition) and when it finishes, which is what starts a world load profile and
/// splits it into phases.
extern "system" fn transition_update_hook(this: usize, a2: usize, app: usize) {
    // Before the original, which clears the request.
    // SAFETY: `app` is the application the game passed.
    if let Some(state) = unsafe { transition::pending(app) } {
        let label = format!("loading screen (to game state {state})");
        if ARMED_LOAD.swap(false, Ordering::AcqRel) {
            start_on_current_thread(MODE_WORLD_LOAD, label);
        } else if world_load_running() {
            begin_phase(label);
        }
        LOADING.store(true, Ordering::Release);
    }

    TRANSITION_UPDATE_FN.get()(this, a2, app);

    // SAFETY: `this` is the transition the game passed.
    if LOADING.load(Ordering::Acquire) && !unsafe { transition::loading(this) } {
        LOADING.store(false, Ordering::Release);
        if world_load_running() {
            begin_phase("after the loading screen".to_owned());
            LOAD_DONE_MS.store(now_ms().max(1), Ordering::Release);
        }
    }
}

/// Whether the running profile double-checks the missing-file checks (see `crt_fsopen.rs`).
pub(crate) fn verifying() -> bool {
    recording() && VERIFY_FILES.load(Ordering::Relaxed)
}

/// Whether file opens are being recorded (see `crt_fsopen.rs`).
pub(crate) fn recording() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

/// Records an `fopen` of `name` that took `micros`, if a profile is running. Called on
/// whichever thread opened the file. `answered_missing`: `missing_files` would have failed
/// this open without asking the system (while a profile runs it only says so, see
/// `crt_fsopen.rs`).
///
/// # Safety
/// `name` must be a C string.
pub(crate) unsafe fn on_fopen(name: *const c_char, opened: bool, micros: u64, answered_missing: bool) {
    if !recording() {
        return;
    }
    let path = CStr::from_ptr(name).to_string_lossy();
    if let Some(files) = FILES.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
        let f = if let Some(f) = files.get_mut(path.as_ref()) { f } else { files.entry(path.into_owned()).or_default() };
        f.opens += 1;
        f.failed += u64::from(!opened);
        f.micros = f.micros.saturating_add(micros);
        f.answered += u64::from(answered_missing);
        f.wrong += u64::from(answered_missing && opened);
    }
}

pub struct ProfilerTweak {
    _init: GenericDetour<EditorInitFn>,
    transition: GenericDetour<TransitionUpdateFn>,
    window_ms: i32,
}

impl TweakConfig for ProfilerTweak {
    const CONFIG_ID: &'static str = "profiler";
}

impl Tweak for ProfilerTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        builder.set_category(Some("Developer"));

        // c_game_state_vehicle_editor::enter(this, game, _, world) (vtable +0x18)
        let addr = aob::EDITOR_ENTER.find(builder.region)?;
        // SAFETY: the pattern matches the entry of the vehicle editor's enter function.
        let init = unsafe { EDITOR_INIT_FN.hook(addr, editor_init_hook)? };

        // c_application_transition::update(this, _, application) (vtable +0x18)
        let addr = aob::TRANSITION_UPDATE.find(builder.region)?;
        // SAFETY: the pattern matches the entry of the transition's update.
        let transition = unsafe { TRANSITION_UPDATE_FN.hook(addr, transition_update_hook)? };

        // times file opens while a profile runs; shared with missing_files
        super::crt_fsopen::acquire(builder.region)?;

        Ok(Self { _init: init, transition, window_ms: 3000 })
    }

    fn render(&mut self, ui: &hudhook::imgui::Ui) -> anyhow::Result<()> {
        let running = RUNNING.load(Ordering::Acquire);
        let world = MODE.load(Ordering::Acquire) == MODE_WORLD_LOAD;
        let armed = ARMED.load(Ordering::Acquire);
        let armed_load = ARMED_LOAD.load(Ordering::Acquire);

        ui.set_next_item_width(120.0);
        if ui.slider(tr("Profile Window (ms)"), 500, 10000, &mut self.window_ms) {
            #[allow(clippy::cast_sign_loss)]
            WINDOW_MS.store(self.window_ms.max(1) as u64, Ordering::Relaxed);
        }

        let label = if running && !world {
            tr("Profiling...")
        } else if armed {
            tr("Waiting for workbench... (click to cancel)")
        } else {
            tr("Profile Next Workbench Entry")
        };
        if ui.button(format!("{label}###swqols_profile_workbench")) && !running {
            ARMED.store(!armed, Ordering::Release);
            ARMED_LOAD.store(false, Ordering::Release);
        }
        if ui.is_item_hovered() {
            ui.tooltip_text(
                tr("Samples the game's main thread from the moment the vehicle editor is entered\n\
                 (using a workbench) for the window above, and reports which\n\
                 game functions the time went into. Saved to swQolSuite-profile.txt."),
            );
        }

        let label = if running && world {
            tr("Profiling world load... (click to stop)")
        } else if armed_load {
            tr("Waiting for a loading screen... (click to cancel)")
        } else {
            tr("Profile Next World Load")
        };
        if ui.button(format!("{label}###swqols_profile_world")) {
            if running && world {
                // the sampler notices, and writes the report of what it has
                RUNNING.store(false, Ordering::Release);
            } else if !running {
                ARMED_LOAD.store(!armed_load, Ordering::Release);
                ARMED.store(false, Ordering::Release);
            }
        }
        if ui.is_item_hovered() {
            ui.tooltip_text(
                tr("Click, then create or load a world. Sampling starts with the loading screen and\n\
                 stops by itself once loading has finished and the window above has passed\n\
                 (to catch spawning in). Samples the main thread and every busy thread, and\n\
                 reports which game functions the time went into, per phase and thread.\n\
                 Saved to swQolSuite-profile.txt."),
            );
        }

        let mut verify = VERIFY_FILES.load(Ordering::Relaxed);
        if ui.checkbox(tr("Check missing-file answers while profiling"), &mut verify) {
            VERIFY_FILES.store(verify, Ordering::Relaxed);
        }
        if ui.is_item_hovered() {
            ui.tooltip_text(tr("While a profile runs, files that \"Loading Optimizations\" would report missing\n\
                 are looked up anyway, and the report lists any that do exist. This makes\n\
                 the profiled load as slow as it is without that tweak."));
        }

        if let Some(text) = REPORT.lock().ok().and_then(|r| r.clone()) {
            if let Some(_t) = ui.tree_node(format!("{}###swqols_profile", tr("Last Profile"))) {
                ui.text_wrapped(&text);
            }
        }
        Ok(())
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        ARMED.store(false, Ordering::Release);
        ARMED_LOAD.store(false, Ordering::Release);
        RUNNING.store(false, Ordering::Release);
        // SAFETY: the detour is ours; nothing else patches this function.
        unsafe { self.transition.disable()? };
        super::crt_fsopen::release()?;
        Ok(())
    }
}
