//! Workbench World Thread: keeps a multiplayer client's world running on its own thread while the
//! player is in the workbench, and makes the client step's catch-up limits adjustable.
//!
//! A client runs one world tick per server update it has received (stormworks-internals
//! `notes/client-tick-queue.md`). In the world the step that runs them has its own update
//! thread. Every other sub-state, the workbench included, stops that thread, and the main
//! thread runs the step once per frame, one after the other with the workbench's own update and
//! render. When the two don't fit in the main thread's frames, the client falls behind the
//! server, and the backlog lasts until the main thread has time to spare.
//!
//! **Keeping the thread.** Our hook on the sub-state switch ([`aob::SUBSTATE_SWITCH`]) hides
//! the "thread running" flag while the switch leaves the world for the workbench, so the switch
//! doesn't stop the thread; coming back, it hides the "thread allowed" flag, so the switch
//! doesn't start a second one. Leaving the workbench for anything else (or turning the setting
//! off) stops the thread as the game would have. Only as a client: a host runs the server step.
//!
//! While the thread is kept ([`KEPT`]):
//! - The main thread no longer steps ([`step_hook`] on the step selector returns early) but still
//!   runs the sub-state's own per-frame update (slot 6), which the client step would have run.
//!   The client step on the update thread skips that call: `paint_copy`'s hook on the editor's
//!   update (the only hook on it, which it lends) asks [`skip_editor_update`].
//! - The workbench's code was never meant to run beside the world's tick, so the two never do: a
//!   [`Gate`] lets either the main thread's frame (from the start of the frame until the game
//!   state's render returns) or a step on the update thread run, never both. The step gets the
//!   main thread's swap of buffers and whatever else the main thread spends outside its own
//!   work, which is where the gain comes from; when the main thread never waits there, the two
//!   take turns and the result is no worse than the game's own.
//!
//! The gate is held by the main thread while it may itself wait for the update thread, so the
//! step gives up its turn (and catches up at its next one) instead of waiting, when:
//! - the thread is being stopped (`thread+0x70`): the main thread is joining it;
//! - the main thread waits for the update thread's ticket lock (the game's command handler).
//!
//! **Limits.** The client step accounts for at most 100 ms per call and runs at most 10 ticks
//! per call ([`aob::STEP_TIME_CAP`], [`aob::STEP_TICK_CAP`]). Raising them lets the client
//! work off a backlog faster (in longer steps).
//!
//! **Network Fixes** (a swml mod) paces the client's world in the workbench itself, by hooking
//! the step selector and taking over the tick cap. With it loaded the thread is never kept (the
//! two haven't been tried together), and when it has taken the tick cap that slider does nothing.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hudhook::imgui::Ui;
use hudhook::windows::core::w;
use hudhook::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use winapi::um::processthreadsapi::GetCurrentThreadId;

use crate::i18n::{tr, tr1};
use crate::internals::aob;
use crate::internals::game_step::{self, off};
use crate::mem::{call_target, ok, rd, vfunc, wr, FnSlot, Hook};

use super::{Defaults, InjectAt, Tweak, TweakConfig};

const KEEP_DEFAULTS: Defaults<bool> = Defaults::new(false, false);
const TIME_CAP_DEFAULTS: Defaults<u32> = Defaults::new(100, 100);
const TICK_CAP_DEFAULTS: Defaults<u32> = Defaults::new(10, 10);

/// The step selector, `(game, _, application, network)`.
type StepFn = extern "system" fn(usize, usize, usize, usize) -> usize;
/// The sub-state switch, `(game, _, application)`.
type SwitchFn = extern "system" fn(usize, usize, usize) -> usize;
/// The update thread's stop, `(game)`.
type StopFn = extern "system" fn(usize) -> usize;
/// The application's frame, `(application, window)`.
type FrameFn = extern "system" fn(usize, usize) -> usize;
/// The game state's render, `(game, _, application)`.
type RenderFn = extern "system" fn(usize, usize, usize) -> usize;
/// A sub-state's per-frame update (vtable slot 6).
type StateUpdateFn = extern "system" fn(usize, usize, usize, usize, usize, usize);

static STEP_FN: FnSlot<StepFn> = FnSlot::new();
static SWITCH_FN: FnSlot<SwitchFn> = FnSlot::new();
static STOP_FN: FnSlot<StopFn> = FnSlot::new();
static FRAME_FN: FnSlot<FrameFn> = FnSlot::new();
static RENDER_FN: FnSlot<RenderFn> = FnSlot::new();

/// The setting.
static ENABLED: AtomicBool = AtomicBool::new(false);
/// The update thread is running while the sub-state isn't the simulation, because we kept it.
static KEPT: AtomicBool = AtomicBool::new(false);
/// The game state, as the hooks last saw it (it lives as long as the process).
static GAME: AtomicUsize = AtomicUsize::new(0);
/// Address of the "is server" byte (singleplayer or hosting).
static IS_SERVER: AtomicUsize = AtomicUsize::new(0);
/// The main thread's id (the thread that runs the application's frame).
static MAIN_THREAD: AtomicU32 = AtomicU32::new(0);

/// How long the main thread waits for its turn before going ahead anyway, if no step is
/// running (a step that wanted its turn and then never took it).
const MAIN_WAIT: Duration = Duration::from_millis(100);
/// How often a waiting step looks again at the conditions for giving up its turn.
const STEP_POLL: Duration = Duration::from_millis(2);

/// Who may run: the main thread's frame or a step, never both. See the module comment.
struct Gate {
    /// The main thread holds the gate.
    main_in: bool,
    /// A step is running.
    step_in: bool,
    /// A step waits for its turn: the main thread lets it go first.
    step_waiting: bool,
}

static GATE: Mutex<Gate> = Mutex::new(Gate { main_in: false, step_in: false, step_waiting: false });
static GATE_CHANGED: Condvar = Condvar::new();
/// Set and read only on the main thread: it holds the gate.
static MAIN_HOLDS: AtomicBool = AtomicBool::new(false);

fn gate() -> MutexGuard<'static, Gate> {
    GATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Main thread: takes the gate (if it doesn't hold it), after any step that runs or waits.
fn main_enter() {
    if MAIN_HOLDS.load(Ordering::Relaxed) {
        return;
    }
    let mut g = gate();
    while g.step_in || g.step_waiting {
        let (next, timeout) =
            GATE_CHANGED.wait_timeout(g, MAIN_WAIT).unwrap_or_else(PoisonError::into_inner);
        g = next;
        if timeout.timed_out() && !g.step_in {
            break;
        }
    }
    g.main_in = true;
    MAIN_HOLDS.store(true, Ordering::Relaxed);
}

/// Main thread: lets go of the gate, if it holds it.
fn main_leave() {
    if !MAIN_HOLDS.swap(false, Ordering::Relaxed) {
        return;
    }
    gate().main_in = false;
    GATE_CHANGED.notify_all();
}

/// Update thread: waits for a step's turn. `false` when it should give up the turn instead (see
/// the module comment); the main thread may be waiting for this thread.
fn step_enter(game: usize) -> bool {
    let mut g = gate();
    g.step_waiting = true;
    loop {
        if !g.main_in {
            g.step_in = true;
            g.step_waiting = false;
            return true;
        }
        // SAFETY: `game` is the live game state the step selector was called with.
        if unsafe { game_step::thread_stopping(game) || game_step::ticket_wanted(game) } {
            g.step_waiting = false;
            drop(g);
            GATE_CHANGED.notify_all();
            return false;
        }
        g = GATE_CHANGED.wait_timeout(g, STEP_POLL).unwrap_or_else(PoisonError::into_inner).0;
    }
}

fn step_leave() {
    gate().step_in = false;
    GATE_CHANGED.notify_all();
}

fn on_main_thread() -> bool {
    // SAFETY: no preconditions.
    let me = unsafe { GetCurrentThreadId() };
    MAIN_THREAD.load(Ordering::Relaxed) == me
}

/// The game is a client's (a host or singleplayer runs the server step).
fn is_client() -> bool {
    let addr = IS_SERVER.load(Ordering::Relaxed);
    // SAFETY: the address was decoded from the step selector's test of that byte, in the image.
    ok(addr) && unsafe { rd::<u8>(addr) } == 0
}

/// Whether the swml mod Network Fixes is loaded (see the module comment).
fn network_fixes_loaded() -> bool {
    // SAFETY: a plain module lookup; the handle isn't kept.
    unsafe { GetModuleHandleW(w!("network_fixes.dll")) }.is_ok()
}

/// Whether the vehicle editor's per-frame update should do nothing: it was called by the client
/// step on the update thread, and the main thread runs it instead. Asked by the one hook on that
/// update (`paint_copy`).
pub(crate) fn skip_editor_update() -> bool {
    KEPT.load(Ordering::Acquire) && !on_main_thread()
}

/// Leaves kept mode by stopping the update thread, as the game would have when it left the
/// world. Main thread, not holding the gate.
fn stop_kept(game: usize) {
    if KEPT.swap(false, Ordering::AcqRel) {
        // SAFETY: `game` is the live game state; the stop is the game's own, run where the
        // sub-state switch would have run it (the main thread, outside the frame's work).
        unsafe {
            if rd::<u8>(game + off::GAME_THREAD_RUNNING) != 0 {
                STOP_FN.get()(game);
            }
        }
    }
}

/// Runs the current sub-state's per-frame update, as the client step does at its end.
///
/// # Safety
/// `game` must be the live game state, and the arguments those of the step selector.
unsafe fn run_state_update(game: usize, a2: usize, application: usize) {
    let state: usize = rd(game + off::GAME_SUBSTATE);
    let sim: usize = rd(game + off::GAME_SIMULATION_STATE);
    let index = game + off::GAME_SUBSTATE_INDEX;
    if !ok(state) || state == sim || !ok(rd::<usize>(state)) {
        return;
    }
    if rd::<u32>(game + off::GAME_SUBSTATE_WANTED) != rd::<u32>(index) {
        return;
    }
    // SAFETY: a sub-state's vtable has its per-frame update in slot 6.
    let update: StateUpdateFn = vfunc(state, off::STATE_UPDATE);
    update(state, a2, application, index, game + off::GAME_EVENTS_TO_LOGIC, game + off::GAME_EVENTS_TO_GAME);
}

extern "system" fn step_hook(game: usize, a2: usize, application: usize, network: usize) -> usize {
    GAME.store(game, Ordering::Relaxed);
    if on_main_thread() {
        if KEPT.load(Ordering::Acquire) {
            // the update thread steps; the main thread holds the gate here (frame start)
            // SAFETY: called by the frame update with the game and its arguments.
            unsafe { run_state_update(game, a2, application) };
            return 0;
        }
        return STEP_FN.get()(game, a2, application, network);
    }
    // the update thread (or, before the first frame has been seen, either thread: the gate is
    // free then, so this just runs)
    if !step_enter(game) {
        return 0;
    }
    let ret = STEP_FN.get()(game, a2, application, network);
    step_leave();
    ret
}

extern "system" fn switch_hook(game: usize, a2: usize, application: usize) -> usize {
    GAME.store(game, Ordering::Relaxed);
    // SAFETY: the switch's first argument is the live game state; we read what it reads.
    unsafe {
        let index: u32 = rd(game + off::GAME_SUBSTATE_INDEX);
        let wanted: u32 = rd(game + off::GAME_SUBSTATE_WANTED);
        if index == wanted {
            return SWITCH_FN.get()(game, a2, application);
        }
        let cur: usize = rd(game + off::GAME_SUBSTATE);
        let sim: usize = rd(game + off::GAME_SIMULATION_STATE);
        let next = game_step::substate(game, wanted);
        let running = rd::<u8>(game + off::GAME_THREAD_RUNNING) != 0;

        if KEPT.load(Ordering::Acquire) {
            if next == Some(sim) && running {
                // back to the world: the thread carries on; don't let the switch start another
                main_enter();
                let allowed: u8 = rd(game + off::GAME_THREAD_ALLOWED);
                wr::<u8>(game + off::GAME_THREAD_ALLOWED, 0);
                let ret = SWITCH_FN.get()(game, a2, application);
                wr::<u8>(game + off::GAME_THREAD_ALLOWED, allowed);
                KEPT.store(false, Ordering::Release);
                return ret;
            }
            // anywhere else: stop the thread first, as the game did when it left the world
            main_leave();
            stop_kept(game);
            return SWITCH_FN.get()(game, a2, application);
        }

        let keep = ENABLED.load(Ordering::Relaxed)
            && cur == sim
            && ok(cur)
            && running
            && is_client()
            && !network_fixes_loaded()
            && super::paint_copy::editor_update_hooked()
            && next.is_some_and(|s| game_step::is_vehicle_editor(s));
        if !keep {
            return SWITCH_FN.get()(game, a2, application);
        }
        // to the workbench: wait for the step in progress, then hide the thread from the switch
        // so it doesn't stop it. The gate is held until the frame's render is done.
        main_enter();
        wr::<u8>(game + off::GAME_THREAD_RUNNING, 0);
        let ret = SWITCH_FN.get()(game, a2, application);
        wr::<u8>(game + off::GAME_THREAD_RUNNING, 1);
        KEPT.store(true, Ordering::Release);
        ret
    }
}

extern "system" fn frame_hook(application: usize, window: usize) -> usize {
    // SAFETY: no preconditions.
    MAIN_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
    if KEPT.load(Ordering::Acquire) {
        let game = GAME.load(Ordering::Relaxed);
        // SAFETY: checked to be the game state before reading it.
        let running = unsafe { game_step::checked_game(game).is_some_and(|g| rd::<u8>(g + off::GAME_THREAD_RUNNING) != 0) };
        if !running {
            // the game stopped it (the world was unloaded)
            KEPT.store(false, Ordering::Release);
        } else if !ENABLED.load(Ordering::Relaxed) {
            stop_kept(game);
        }
    }
    if KEPT.load(Ordering::Acquire) {
        main_enter();
    }
    let ret = FRAME_FN.get()(application, window);
    main_leave();
    ret
}

extern "system" fn render_hook(game: usize, a2: usize, application: usize) -> usize {
    let ret = RENDER_FN.get()(game, a2, application);
    // the buffer swap and what follows the frame's work are the step's
    main_leave();
    ret
}

pub struct WorkbenchThreadTweak {
    _step: Hook<StepFn>,
    _switch: Hook<SwitchFn>,
    _frame: Hook<FrameFn>,
    _render: Hook<RenderFn>,
}

impl TweakConfig for WorkbenchThreadTweak {
    const CONFIG_ID: &'static str = "workbench_thread";
}

impl Tweak for WorkbenchThreadTweak {
    fn new(builder: &mut super::TweakBuilder) -> anyhow::Result<Self>
    where
        Self: Sized,
    {
        builder.set_category(Some("Multiplayer"));

        let check = aob::IS_SERVER_CHECK.find(builder.region)?.wrapping_add(aob::IS_SERVER_CMP);
        // SAFETY: the pattern matched `80 3D rel32 00` here.
        let is_server = unsafe {
            let rel: i32 = rd(check + 2);
            (check + 7).wrapping_add_signed(rel as isize)
        };
        IS_SERVER.store(is_server, Ordering::Relaxed);

        let switch = aob::SUBSTATE_SWITCH.find(builder.region)?;
        // SAFETY: the pattern matched an `E8 rel32` there, the switch's call of the stop.
        let stop = unsafe { call_target(switch + aob::SUBSTATE_SWITCH_STOP_CALL)? };
        // SAFETY: the update thread's stop is `void(game)`.
        unsafe { STOP_FN.set(stop) };

        let selector = aob::STEP_SELECTOR.find(builder.region)?;
        let frame = aob::APP_FRAME.find(builder.region)?;
        let render = aob::GAME_STATE_RENDER.find(builder.region)?;
        // SAFETY: each pattern matches the entry of the function its hook is typed for. The
        // hooks do nothing different until the setting keeps the thread, except that the update
        // thread's steps go through the (then always free) gate.
        let (selector, switch, frame, render) = unsafe {
            (
                STEP_FN.hook(selector, step_hook)?,
                SWITCH_FN.hook(switch, switch_hook)?,
                FRAME_FN.hook(frame, frame_hook)?,
                RENDER_FN.hook(render, render_hook)?,
            )
        };

        builder
            .toggle("Keep World Thread in Workbench", KEEP_DEFAULTS)
            .tooltip(
                "Experimental. In multiplayer, a client in the workbench runs the world's ticks on\n\
                 its main thread, between the workbench's frames, and can fall behind the server.\n\
                 This keeps the world on its own thread there, as it is outside the workbench:\n\
                 its ticks then run while the main thread waits for the frame to be shown.\n\
                 Only as a client; takes effect the next time you enter a workbench.\n\
                 Not available with the SWML mod Network Fixes, which does its own catching up.",
            )
            .config_key("keep_update_thread")
            .on_value_changed(|on| ENABLED.store(on, Ordering::Relaxed))
            .disabled_when(network_fixes_loaded)
            .build()?;

        let time_cap = builder.number_injection::<u32>(
            &aob::STEP_TIME_CAP,
            InjectAt::StartOffset(aob::STEP_TIME_CAP_VALUE.try_into()?),
        )?;
        builder
            .slider("Catch-up Time per Step (ms)", TIME_CAP_DEFAULTS, 100, 1000)
            .tooltip(
                "How much time one step of the client's world may account for (the game: 100 ms).\n\
                 Time beyond it is made up for later. Higher lets a client that fell behind the\n\
                 server catch up sooner after a hitch.",
            )
            .config_key("step_time_cap_ms")
            .injection(time_cap)
            .build()?;

        // another mod's cap is left alone; the slider stays, greyed out, so that its saved value does
        let tick_cap = if aob::STEP_TICK_CAP_TAKEN.find(builder.region).is_ok() {
            crate::log::line("workbench thread: another mod sets the world ticks per step; leaving that to it");
            None
        } else {
            Some(builder.number_injection::<u32>(
                &aob::STEP_TICK_CAP,
                InjectAt::StartOffset(aob::STEP_TICK_CAP_VALUE.try_into()?),
            )?)
        };
        let taken = tick_cap.is_none();
        let mut slider = builder
            .slider("World Ticks per Step", TICK_CAP_DEFAULTS, 10, 60)
            .tooltip(
                "The most server updates the client's world runs in one step (the game: 10).\n\
                 Higher catches up faster, in longer steps.\n\
                 Greyed out when another mod (Network Fixes) sets this.",
            )
            .config_key("step_tick_cap")
            .disabled_when(move || taken);
        if let Some(tick_cap) = tick_cap {
            slider = slider.injection(tick_cap);
        }
        slider.build()?;

        Ok(Self { _step: selector, _switch: switch, _frame: frame, _render: render })
    }

    fn render(&mut self, ui: &Ui) -> anyhow::Result<()> {
        let game = GAME.load(Ordering::Relaxed);
        if !is_client() {
            return Ok(());
        }
        // SAFETY: checked to be the game state before reading it.
        let queued = unsafe { game_step::checked_game(game).and_then(|g| game_step::tick_queue_len(g)) };
        if let Some(queued) = queued {
            ui.text_disabled(tr1("Server updates waiting: {}", format!("{queued} / {}", game_step::TICK_QUEUE_TARGET)));
            if KEPT.load(Ordering::Acquire) {
                ui.same_line();
                ui.text_disabled(tr("(world thread kept)"));
            }
        }
        Ok(())
    }

    fn uninit(&mut self) -> anyhow::Result<()> {
        end_kept()
    }
}

/// Turns the setting off and, if the update thread is kept, stops it, so that the game steps on
/// its main thread again. For an eject: called by this tweak's uninit and by `paint_copy`'s
/// (whose hook kept mode relies on), whichever comes first.
pub(crate) fn end_kept() -> anyhow::Result<()> {
    ENABLED.store(false, Ordering::Relaxed);
    if !KEPT.load(Ordering::Acquire) {
        return Ok(());
    }
    if on_main_thread() {
        // outside the frame's work (the eject runs in the buffer swap)
        main_leave();
        stop_kept(GAME.load(Ordering::Relaxed));
        return Ok(());
    }
    // the next frame stops it (`frame_hook` sees the setting off)
    for _ in 0..100 {
        if !KEPT.load(Ordering::Acquire) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    anyhow::bail!("the world's update thread is still kept in the workbench")
}
