//! Shared helpers for reading the game's memory and calling its functions.
//!
//! Everything a tweak needs to poke at raw addresses lives here, so the `unsafe` that can't be
//! avoided is written (and bounds-checked) once. Nothing here knows about a particular game
//! structure: that's [`crate::internals`].

use std::marker::PhantomData;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use hudhook::windows::Win32::System::Memory::{
    VirtualAlloc, VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_GUARD,
    PAGE_NOACCESS, PAGE_READWRITE,
};
use retour::{Function, GenericDetour};

/// Whether `addr` could be a user-mode pointer at all. Says nothing about it being mapped.
#[must_use]
pub fn ok(addr: usize) -> bool {
    (0x10000..0x7fff_ffff_0000).contains(&addr)
}

/// Whether `len` bytes at `addr` are committed and readable right now.
///
/// A system call, so not for hot paths: it's for pointers we kept across frames and can't
/// otherwise tell are still mapped. It can't tell whether the memory still holds the same
/// object, so pair it with a check of the contents (e.g. the vtable).
#[must_use]
pub fn readable(addr: usize, len: usize) -> bool {
    if !ok(addr) || len == 0 {
        return false;
    }
    let Some(end) = addr.checked_add(len) else { return false };
    let mut at = addr;
    while at < end {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `info` is a valid out buffer of the size passed; any address may be queried.
        let got = unsafe { VirtualQuery(Some(at as *const _), &raw mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
        if got == 0 || info.State != MEM_COMMIT || (info.Protect & (PAGE_NOACCESS | PAGE_GUARD)).0 != 0 {
            return false;
        }
        at = (info.BaseAddress as usize).saturating_add(info.RegionSize);
    }
    true
}

/// Wine's version (e.g. `10.0`), if the game is running under Wine (so: Proton on Linux or
/// macOS) and not on Windows.
#[must_use]
pub fn wine_version() -> Option<String> {
    use winapi::um::libloaderapi::{GetModuleHandleA, GetProcAddress};
    // SAFETY: both names are NUL-terminated; ntdll is always loaded. Wine's ntdll exports
    // `const char *wine_get_version(void)`, Windows' doesn't.
    unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr());
        if ntdll.is_null() {
            return None;
        }
        let export = GetProcAddress(ntdll, c"wine_get_version".as_ptr());
        if export.is_null() {
            return None;
        }
        let get: extern "C" fn() -> *const std::ffi::c_char = std::mem::transmute(export);
        let version = get();
        if version.is_null() {
            return Some(String::new());
        }
        Some(std::ffi::CStr::from_ptr(version).to_string_lossy().into_owned())
    }
}

/// Whether the game is running under Wine.
#[must_use]
pub fn under_wine() -> bool {
    wine_version().is_some()
}

/// # Safety
/// `addr` must be readable for `size_of::<T>()` bytes, and those bytes a valid `T`.
#[must_use]
pub unsafe fn rd<T: Copy>(addr: usize) -> T {
    std::ptr::read_unaligned(addr as *const T)
}

/// # Safety
/// `addr` must be writable for `size_of::<T>()` bytes.
pub unsafe fn wr<T: Copy>(addr: usize, v: T) {
    std::ptr::write_unaligned(addr as *mut T, v);
}

/// Little-endian read of `size` (≤ 16) bytes.
///
/// # Safety
/// `ptr` must be readable for `size` bytes.
#[must_use]
pub unsafe fn read_bits(ptr: usize, size: usize) -> u128 {
    let mut b = [0u8; 16];
    std::ptr::copy_nonoverlapping(ptr as *const u8, b.as_mut_ptr(), size.min(16));
    u128::from_le_bytes(b)
}

/// Replaces the bits of `mask` in the `size` (≤ 16) bytes at `ptr` with those of `bits`.
///
/// # Safety
/// `ptr` must be readable and writable for `size` bytes.
pub unsafe fn write_bits(ptr: usize, size: usize, mask: u128, bits: u128) {
    let new = (read_bits(ptr, size) & !mask) | (bits & mask);
    std::ptr::copy_nonoverlapping(new.to_le_bytes().as_ptr(), ptr as *mut u8, size.min(16));
}

/// Target of the `call rel32` instruction at `at`.
///
/// # Safety
/// `at` must be readable for 5 bytes.
pub unsafe fn call_target(at: usize) -> anyhow::Result<usize> {
    anyhow::ensure!(rd::<u8>(at) == 0xe8, "expected a call at {at:#x}");
    let rel: i32 = rd(at + 1);
    Ok((at + 5).wrapping_add_signed(rel as isize))
}

/// Pages of [`near_slot`]s: `(next free, end)` of each.
static NEAR_PAGES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

/// An 8-byte slot holding `value`, within `rel32` reach of `near` from anywhere in the 64 KiB
/// around it: for redirecting a `call [rip+rel32]` (or `jmp`) by changing only its `rel32`, so
/// every instruction stays where it was and a thread returning into the code mid-patch still
/// lands on an instruction. Slots are never freed, so a thread that already read one can still
/// follow it.
pub fn near_slot(near: usize, value: usize) -> anyhow::Result<usize> {
    const PAGE: usize = 4096;
    const STEP: usize = 0x1_0000; // allocation granularity
    const REACH: usize = 0x7000_0000; // well inside ±2 GiB, from anywhere near `near`
    let in_reach = |a: usize| a.abs_diff(near) < REACH;

    let mut pages = NEAR_PAGES.lock().unwrap_or_else(PoisonError::into_inner);
    let found = pages.iter_mut().find(|(next, end)| in_reach(*next) && *next + 8 <= *end);
    let slot = if let Some((next, _)) = found {
        let slot = *next;
        *next += 8;
        slot
    } else {
        let base = near & !(STEP - 1);
        let page = (1..REACH / STEP)
            .flat_map(|k| [base.checked_sub(k * STEP), base.checked_add(k * STEP)])
            .flatten()
            .filter(|&a| ok(a))
            .find_map(|a| {
                // SAFETY: asks for fresh memory at a free address; fails (null) if it isn't free.
                let got = unsafe { VirtualAlloc(Some(a as *const _), PAGE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as usize;
                (got != 0).then_some(got)
            })
            .filter(|&p| in_reach(p))
            .ok_or_else(|| anyhow::anyhow!("couldn't allocate memory within reach of {near:#x}"))?;
        pages.push((page + 8, page + PAGE));
        page
    };
    // SAFETY: 8 unused bytes of our own allocation.
    unsafe { wr(slot, value) };
    Ok(slot)
}

/// Entry `offset` (in bytes) of the vtable of the object at `obj`, as a function pointer.
///
/// # Safety
/// `obj` must be a live polymorphic object whose vtable has a function of type `F` there.
#[must_use]
pub unsafe fn vfunc<F: Function>(obj: usize, offset: usize) -> F {
    F::from_ptr(rd::<usize>(rd::<usize>(obj) + offset) as *const ())
}

/// A detour, as [`Hook`] and the lists below hold it.
trait Kept: Send + Sync {
    /// Address of the detoured function.
    #[cfg(feature = "suspend-on-patch")]
    fn target(&self) -> usize;

    /// # Safety
    /// As for [`Hook::enable`] and [`Hook::disable`].
    unsafe fn toggle(&self, on: bool) -> retour::Result<()>;
}

struct Detoured<F: Function> {
    detour: GenericDetour<F>,
    #[cfg(feature = "suspend-on-patch")]
    target: usize,
}

impl<F: Function> Kept for Detoured<F>
where
    GenericDetour<F>: Send + Sync,
{
    #[cfg(feature = "suspend-on-patch")]
    fn target(&self) -> usize {
        self.target
    }

    unsafe fn toggle(&self, on: bool) -> retour::Result<()> {
        if on {
            self.detour.enable()
        } else {
            self.detour.disable()
        }
    }
}

/// A detour in swml's hook chain (see [`crate::swml`]): hooked once, through a [`swml_stub`]
/// whose flag says whether the detour runs. Switching it never changes the chain, so a detour
/// another mod chained on top of ours, or the original swml handed us, stays valid.
struct SwmlDetoured {
    /// the stub's on/off byte
    flag: usize,
    #[cfg(feature = "suspend-on-patch")]
    target: usize,
}

impl Kept for SwmlDetoured {
    #[cfg(feature = "suspend-on-patch")]
    fn target(&self) -> usize {
        self.target
    }

    unsafe fn toggle(&self, on: bool) -> retour::Result<()> {
        // SAFETY: the flag is the stub's own byte, never freed; the stub only ever reads it.
        unsafe { (*(self.flag as *const std::sync::atomic::AtomicU8)).store(u8::from(on), Ordering::Release) };
        Ok(())
    }
}

/// Size of a [`swml_stub`], rounded up to keep the next one's pointers aligned.
const STUB_SIZE: usize = 40;
/// Offset of the on/off byte in a [`swml_stub`].
const STUB_FLAG: u8 = 35;

/// Executable memory the stubs are carved from: (next free byte, end). Never freed: a game
/// thread may be inside a stub at any time.
static STUB_POOL: Mutex<(usize, usize)> = Mutex::new((0, 0));

/// Writes a stub that swml's hook chain enters in place of `detour`, and returns its address.
/// It goes to `detour` while its flag (off at first) is set, and otherwise to whatever
/// `original` holds: the next link of the chain, which swml keeps up to date there.
///
/// ```text
///  0  80 3D rel32 00        cmp  byte [rip+flag], 0
///  7  75 0C                 jnz  +12 (to 21)
///  9  48 A1 <original>      mov  rax, [original]     (RAX: free at a function's entry)
/// 19  FF E0                 jmp  rax
/// 21  FF 25 00000000        jmp  [rip+0]
/// 27  <detour>              (8 bytes)
/// 35  <flag>                (1 byte)
/// ```
fn swml_stub(detour: usize, original: *const usize) -> anyhow::Result<usize> {
    let mut code = Vec::with_capacity(STUB_SIZE);
    code.extend_from_slice(&[0x80, 0x3d]);
    code.extend_from_slice(&u32::from(STUB_FLAG - 7).to_le_bytes()); // rel32 from the next instruction
    code.extend_from_slice(&[0x00, 0x75, 0x0c, 0x48, 0xa1]);
    code.extend_from_slice(&(original as usize).to_le_bytes());
    code.extend_from_slice(&[0xff, 0xe0, 0xff, 0x25, 0x00, 0x00, 0x00, 0x00]);
    code.extend_from_slice(&detour.to_le_bytes());
    debug_assert_eq!(code.len(), usize::from(STUB_FLAG));
    code.resize(STUB_SIZE, 0); // the flag (off) and padding

    let mut pool = STUB_POOL.lock().unwrap_or_else(PoisonError::into_inner);
    if pool.0 + STUB_SIZE > pool.1 {
        const PAGE: usize = 4096;
        // SAFETY: a fresh allocation, kept for the life of the process.
        let page = unsafe { VirtualAlloc(None, PAGE, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) } as usize;
        anyhow::ensure!(page != 0, "couldn't allocate memory for a swml hook stub");
        *pool = (page, page + PAGE);
    }
    let stub = pool.0;
    pool.0 += STUB_SIZE;
    // SAFETY: `stub` is the start of STUB_SIZE unused bytes of our own executable allocation,
    // which nothing runs until swml hooks it in.
    unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, STUB_SIZE) };
    Ok(stub)
}

/// Keeps every detour's trampoline allocated for good (see [`Hook`]).
static KEPT: Mutex<Vec<Arc<dyn Kept>>> = Mutex::new(Vec::new());

/// A detour and whether it is to be switched on.
#[cfg(feature = "suspend-on-patch")]
type Toggle = (Arc<dyn Kept>, bool);

/// Toggles collected by the running [`batch`], in order; `None` when there is none.
#[cfg(feature = "suspend-on-patch")]
static QUEUE: Mutex<Option<Vec<Toggle>>> = Mutex::new(None);

/// Bytes from a detoured function's entry that a toggle may rewrite (a jump and its padding;
/// more than it ever is, which only costs a retry).
#[cfg(feature = "suspend-on-patch")]
const PATCH_SPAN: usize = 32;

/// Applies `toggles` in order, with the game's other threads stopped for all of them at once.
#[cfg(feature = "suspend-on-patch")]
fn apply_stopped(toggles: &[Toggle]) -> retour::Result<()> {
    if toggles.is_empty() {
        return Ok(());
    }
    let ranges: Vec<(usize, usize)> =
        toggles.iter().map(|(hook, _)| (hook.target(), hook.target().saturating_add(PATCH_SPAN))).collect();
    crate::suspend::with_others_stopped(&ranges, || {
        let mut result = Ok(());
        for (hook, on) in toggles {
            // SAFETY: every other thread is stopped, and none is in the bytes to be rewritten.
            let this = unsafe { hook.toggle(*on) };
            if result.is_ok() {
                result = this;
            }
        }
        result
    })
}

/// Switches `hook` on or off: straight away, or when the running [`batch`] ends.
fn toggle(hook: &Arc<dyn Kept>, on: bool) -> retour::Result<()> {
    #[cfg(feature = "suspend-on-patch")]
    {
        if let Some(queue) = QUEUE.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
            queue.push((hook.clone(), on));
            return Ok(());
        }
        apply_stopped(&[(hook.clone(), on)])
    }
    #[cfg(not(feature = "suspend-on-patch"))]
    // SAFETY: the caller of `Hook::enable`/`disable` accepted the unsynchronised rewrite.
    unsafe {
        hook.toggle(on)
    }
}

/// Ends a [`batch`] when dropped.
#[must_use = "the batch ends when this is dropped"]
pub struct Batch {
    /// this is the outermost batch, which applies the toggles
    #[cfg(feature = "suspend-on-patch")]
    outermost: bool,
}

/// Starts a batch of detour toggles (injection, eject, "reset everything"): with the
/// `suspend-on-patch` feature the toggles made until the returned guard is dropped are applied
/// together then, so the game's threads are stopped once for all of them and not once each.
/// Until then a toggled [`Hook`] is still in its old state. Without the feature this does
/// nothing.
pub fn batch() -> Batch {
    #[cfg(feature = "suspend-on-patch")]
    {
        let mut queue = QUEUE.lock().unwrap_or_else(PoisonError::into_inner);
        let outermost = queue.is_none();
        if outermost {
            *queue = Some(Vec::new());
        }
        Batch { outermost }
    }
    #[cfg(not(feature = "suspend-on-patch"))]
    Batch {}
}

impl Drop for Batch {
    fn drop(&mut self) {
        #[cfg(feature = "suspend-on-patch")]
        if self.outermost {
            let toggles = QUEUE.lock().unwrap_or_else(PoisonError::into_inner).take().unwrap_or_default();
            if let Err(e) = apply_stopped(&toggles) {
                hudhook::tracing::error!("couldn't toggle a detour: {e}");
            }
        }
    }
}

/// A detour made by [`FnSlot::detour`] / [`FnSlot::hook`]. Dropping it disables it.
///
/// Unlike a bare `GenericDetour`, dropping it does not free the trampoline (the copy of the
/// function's first instructions that "the original" is called through). A thread of the game
/// can be inside the hook, about to call the original, at the moment the detour is removed;
/// with the trampoline freed it would jump into freed memory. That matters most on eject,
/// when every detour goes at once while the game's other threads keep running. Trampolines
/// live outside the DLL and are a few dozen bytes each, so they are simply never freed.
///
/// With the `suspend-on-patch` feature the game's other threads are stopped while the
/// function's first bytes are rewritten (see [`crate::suspend`]), and inside a [`batch`] the
/// rewrite happens when the batch ends.
pub struct Hook<F: Function>(Arc<dyn Kept>, PhantomData<F>);

impl<F: Function> Hook<F> {
    /// # Safety
    /// The hook starts running on the game's threads. Without the `suspend-on-patch` feature
    /// the function's first bytes are rewritten without stopping those threads.
    pub unsafe fn enable(&self) -> retour::Result<()> {
        toggle(&self.0, true)
    }

    /// # Safety
    /// Without the `suspend-on-patch` feature the function's first bytes are rewritten without
    /// stopping the game's threads.
    pub unsafe fn disable(&self) -> retour::Result<()> {
        toggle(&self.0, false)
    }
}

impl<F: Function> Drop for Hook<F> {
    fn drop(&mut self) {
        // nothing to be done about a failure here
        let _ = toggle(&self.0, false);
    }
}

/// A game function found at runtime: either one we call directly, or the trampoline of one we
/// detoured (i.e. "the original").
///
/// Replaces `static mut FOO: Option<fn(..)>` plus a `transmute` at every use. Typical use:
///
/// ```ignore
/// type UpdateFn = extern "system" fn(usize, usize);
/// static UPDATE_FN: FnSlot<UpdateFn> = FnSlot::new();
///
/// extern "system" fn update_hook(a: usize, b: usize) {
///     UPDATE_FN.get()(a, b);
/// }
///
/// let detour = unsafe { UPDATE_FN.hook(addr, update_hook)? };
/// ```
pub struct FnSlot<F> {
    addr: AtomicUsize,
    _fn: PhantomData<F>,
}

impl<F> FnSlot<F> {
    #[must_use]
    pub const fn new() -> Self {
        Self { addr: AtomicUsize::new(0), _fn: PhantomData }
    }
}

impl<F> Default for FnSlot<F> {
    fn default() -> Self {
        Self::new()
    }
}

impl<F: Function> FnSlot<F> {
    /// # Safety
    /// `addr` must be a function with `F`'s signature and calling convention, and stay one for
    /// as long as the slot may be read. Everything [`get`](Self::get) hands out relies on this.
    pub unsafe fn set(&self, addr: usize) {
        self.addr.store(addr, Ordering::Release);
    }

    /// The function, if the slot has been set.
    #[must_use]
    pub fn try_get(&self) -> Option<F> {
        let addr = self.addr.load(Ordering::Acquire);
        // SAFETY: a non-zero address was vouched for by the caller of `set`.
        (addr != 0).then(|| unsafe { F::from_ptr(addr as *const ()) })
    }

    /// The function.
    ///
    /// # Panics
    /// If the slot was never set. A detour's slot is set before the detour is enabled, so its
    /// hook can rely on this.
    #[must_use]
    pub fn get(&self) -> F {
        self.try_get().expect("FnSlot read before it was set")
    }

    /// Detours the function at `addr` to `hook` and stores the trampoline (the way to call the
    /// original) in this slot. The detour is returned disabled; dropping it disables it.
    ///
    /// When swml loaded the suite, the detour goes into swml's hook chain instead (see
    /// [`crate::swml`]): this slot then holds the chain's next link, which swml keeps up to date,
    /// which is why the slot has to be a `static`.
    ///
    /// # Safety
    /// `addr` must be the entry of a function with `F`'s signature and calling convention.
    pub unsafe fn detour(&'static self, addr: usize, hook: F) -> anyhow::Result<Hook<F>> {
        if crate::swml::loaded() {
            let stub = swml_stub(hook.to_ptr() as usize, self.addr.as_ptr())?;
            // SAFETY: `addr` is the function's entry (our caller's promise); the stub has its
            // signature as it only jumps; the slot is a static and `hook` reads it to call the
            // original.
            unsafe { crate::swml::hook(addr, stub, self.addr.as_ptr(), &format!("swQolSuite detour at {addr:#x}"))? };
            let kept: Arc<dyn Kept> = Arc::new(SwmlDetoured {
                flag: stub + usize::from(STUB_FLAG),
                #[cfg(feature = "suspend-on-patch")]
                target: addr,
            });
            KEPT.lock().unwrap_or_else(PoisonError::into_inner).push(kept.clone());
            return Ok(Hook(kept, PhantomData));
        }
        let detour = GenericDetour::new(F::from_ptr(addr as *const ()), hook)?;
        self.set(std::ptr::from_ref::<()>(detour.trampoline()) as usize);
        let kept: Arc<dyn Kept> = Arc::new(Detoured {
            detour,
            #[cfg(feature = "suspend-on-patch")]
            target: addr,
        });
        KEPT.lock().unwrap_or_else(PoisonError::into_inner).push(kept.clone());
        Ok(Hook(kept, PhantomData))
    }

    /// [`detour`](Self::detour), enabled straight away.
    ///
    /// # Safety
    /// As for [`detour`](Self::detour); also, `hook` starts running on the game's threads
    /// immediately.
    pub unsafe fn hook(&'static self, addr: usize, hook: F) -> anyhow::Result<Hook<F>> {
        let detour = self.detour(addr, hook)?;
        detour.enable()?;
        Ok(detour)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn original(x: i32) -> i32 {
        x + 1
    }

    extern "C" fn detour(x: i32) -> i32 {
        x * 10
    }

    /// What swml may write into the slot later (another mod's detour joining the chain).
    extern "C" fn other(x: i32) -> i32 {
        x - 1
    }

    /// The stub swml's chain enters: off, it goes to what the slot holds (and follows the slot
    /// when swml rewrites it); on, to the detour.
    #[test]
    fn swml_stub_follows_its_flag_and_slot() {
        static SLOT: AtomicUsize = AtomicUsize::new(0);
        SLOT.store(original as *const () as usize, Ordering::Release);
        let stub = swml_stub(detour as *const () as usize, SLOT.as_ptr()).expect("stub");
        // SAFETY: the stub only jumps, so it has the signature of what it jumps to.
        let call: extern "C" fn(i32) -> i32 = unsafe { std::mem::transmute(stub) };
        let flag = SwmlDetoured {
            flag: stub + usize::from(STUB_FLAG),
            #[cfg(feature = "suspend-on-patch")]
            target: 0,
        };

        assert_eq!(call(4), 5, "off: the slot's function");
        unsafe { flag.toggle(true).unwrap() };
        assert_eq!(call(4), 40, "on: the detour");
        unsafe { flag.toggle(false).unwrap() };
        SLOT.store(other as *const () as usize, Ordering::Release);
        assert_eq!(call(4), 3, "off: what the slot holds now");

        // a second stub from the same page
        let second = swml_stub(detour as *const () as usize, SLOT.as_ptr()).expect("second stub");
        assert_eq!(second, stub + STUB_SIZE);
    }

    /// A slot near this test's own code: in reach for a `rel32`, holding the value, and a
    /// `call [rip+rel32]` through it reaches the function.
    #[test]
    fn near_slot_in_reach() {
        let code = original as *const () as usize;
        let a = near_slot(code, detour as *const () as usize).expect("slot");
        let b = near_slot(code, 7).expect("second slot");
        for slot in [a, b] {
            assert!(i32::try_from(slot as isize - code as isize).is_ok(), "{slot:#x} out of reach of {code:#x}");
        }
        assert_eq!(b, a + 8, "same page");
        // SAFETY: both slots were just written.
        unsafe {
            assert_eq!(rd::<usize>(b), 7);
            let f: extern "C" fn(i32) -> i32 = std::mem::transmute(rd::<usize>(a));
            assert_eq!(f(4), 40);
        }
    }
}
