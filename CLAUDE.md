# swQolSuite

A DLL injected into Stormworks (`stormworks64.exe`) that patches and hooks the game. The code is
split by what it knows:

| Where | Knows about |
|---|---|
| `src/tweaks/` | What each tweak does: its hooks, state, settings and UI. |
| `src/internals/` | How the game is built: byte patterns (`aob.rs`) and structure layouts (everything else). |
| `src/mem.rs` | Raw memory access and calling game functions. Nothing game-specific. |
| `src/stack.rs` | Walking another thread's stack. Nothing game-specific. |
| `src/unload.rs` | What an eject has to wait for before the DLL can be freed. |
| `src/log.rs` | The log files in the game's folder: `swQolSuite.log` (start-up steps, load failures, hudhook's `tracing` errors, for when there is no overlay to show them) and, when the user creates it, `swqol-opengl-debug.txt`. Nothing game-specific. |
| `src/gl_diag.rs` | The overlay's OpenGL diagnostics: whether its shaders compile, the state the game leaves at swap time. Only with `swqol-opengl-debug.txt`. Nothing game-specific. |
| `src/swml.rs` | Running as a mod of the swml loader: its API table, `swml_mod_init`, its hook chain. Nothing game-specific. |
| `src/keybinds.rs` | Keys the user can rebind: `Keybind`, the Keybinds window, the `[keybinds]` config table. Nothing game-specific. |
| `src/overlay.rs` | Drawing over the 3D view: `Camera` (projection), `Painter`, colours. Knows nothing about the editor or where the camera comes from. |

Overlays drawn over the vehicle editor are `Layer`s in `src/tweaks/editor_overlay/`, one module
each, owned by `EditorOverlayTweak` (which snapshots the vehicle once for all of them). An
overlay elsewhere (e.g. in the world) builds its own `overlay::Camera` and `Painter`.

## Keys

A tweak never names a key it listens for. It declares a `static` `Keybind` (`src/keybinds.rs`)
with the key as its default, registers it at the end of `Tweak::new`, and asks the bind:

```rust
static COPY: Keybind = Keybind::press("sign_paint_copy", mark("Sign Paint"), mark("Copy"), Chord::key(Key::C).ctrl());
// in new(), once nothing can fail any more:  keybinds::register(&[&COPY]);
// in render/constant_render:                 if COPY.pressed(ui) { .. }
```

- `Keybind::press` is for a key that does something when it goes down (`pressed(ui)`, or
  `repeated(ui)` to follow key repeat). `Keybind::hold` is for a modifier of a click or of
  another key (`held()`); it can be Ctrl/Shift/Alt alone, and `held()` can be asked from a hook
  on any thread.
- The `id` is the bind's key in the config's `[keybinds]` table: unique, and never renamed.
- Text that mentions the key shows the current one: `tr1("Copy ({}).", COPY.display())`.
- Not binds: keys of a widget that has the mouse or the focus (Enter/Escape in a dialog, arrow
  keys over a preview, Ctrl/Shift+click on a widget), and the game's own keys.
- A private tweak's binds live in `private/` like the rest of it.

## Private tweaks

`private/` holds tweaks that aren't released. It is a **separate git repository**, listed in
`.gitignore`, and may be missing (public clones, CI). `build.rs` sets the `swqols_private` cfg when
`private/mod.rs` exists; `lib.rs` then includes it as `crate::private` and calls
`private::register`, and the version gets `.private` on the end. Reverse-engineering notes are not
in this repository: they live in the shared `~/git/stormworks-internals` (see "Game internals"
below); `private/docs/` is only a stub pointing there.

- Nothing outside `private/` may name a private tweak, its settings or its strings: the public
  code must build and read the same without the folder. Check both (`clippy` with and without
  `private/`: `SWQOLS_NO_PRIVATE=1` leaves it out of a build).
- Private tweaks follow the same rules, with their game knowledge kept inside `private/`: byte
  patterns in `private/aob.rs` (same `Aob` form), structures in their own module there. They use
  the public `crate::internals`, `crate::mem` and `crate::tweaks` freely.
- Never `git add -f` anything under `private/` in the public repository. A pre-push hook in the
  public clone refuses pushes that do.

A game update should be fixable by editing `src/internals/` alone. Keep it that way: a tweak
never contains a byte pattern or a structure offset.

## `unsafe` in tweaks

Tweaks need `unsafe` to read game memory and call game code. Everything else has a safe
wrapper in `src/mem.rs`; use it instead of writing the raw form.

| Don't write | Use |
|---|---|
| `static mut FOO: Option<fn(..)>` | `static FOO: FnSlot<FooFn> = FnSlot::new();` |
| `transmute::<usize, FooFn>(addr)` | `FOO.set(addr)`, then `FOO.get()` / `FOO.try_get()` |
| `GenericDetour::new(..)` + storing the trampoline | `FOO.hook(addr, hook)` (or `.detour(..)` to enable it later) |
| `*((p + OFF) as *const T)` and `*(.. as *mut T) = v` | `rd::<T>(p + OFF)` and `wr::<T>(p + OFF, v)` |
| transmuting a vtable entry | `vfunc::<F>(obj, offset)` |
| decoding a `call rel32` by hand | `call_target(at)` |
| any other `static mut` | an atomic, `AtomicPtr`, or `Mutex` |

Rules:

- **Check a pointer before following it.** `ok(addr)` rejects values that can't be user-mode
  pointers; use it on every pointer read out of the game before dereferencing. For a pointer kept
  across frames (in a static, or in tweak state) that the game may have freed, use
  `readable(addr, len)` and then check the contents (usually the vtable) before trusting it.
- **Don't keep game pointers longer than you can prove they're alive.** Clear them when their
  owner dies (see `editor_destructor.rs` and `on_editor_destroyed`), or only use them while the
  hook that captured them ran recently (see `LAST_UPDATE_MS` in `microcontroller_size.rs`).
  `uninit` is where stale pointers bite: the editor or menu may have closed long ago.
- **Set a `FnSlot` before the hook that reads it can run.** `hook`/`detour` do this for
  trampolines. `get()` panics if the slot is empty; use `try_get()` for optional functions.
- **A panic inside a hook aborts the game.** Hooks are `extern "system"`/`extern "C"`, so no
  `unwrap`/`expect`, no unchecked arithmetic on values read from the game (`wrapping_add`, checked
  division), no indexing that can go out of bounds. On anything unexpected, call the original
  and return.
- **Code the game jumps into that isn't a normal function is `#[unsafe(naked)]`** with
  `naked_asm!` (or `global_asm!`). Never use `asm!` inside an ordinary function to read or leave
  values in registers, or to touch the caller's stack: the compiler's prologue and register use
  aren't yours to assume. If the injected call site can put the values in RCX/RDX/R8/R9, declare
  a normal `extern "system" fn` with arguments instead (see `hook_ctrl_click`).
- **Nothing of ours may still be running when the DLL is freed.** Start threads with
  `unload::spawn` (never `std::thread::spawn`), and hold an `unload::Busy` in a hook whose
  original can run for longer than a frame (`load_save`). The eject waits for both, and then
  for every thread's stack to be clear of the DLL (`unload::wait_until_outside`).
- **Keep detours as the `mem::Hook` that `FnSlot::hook`/`detour` return**, never a bare
  `GenericDetour`: a `Hook` is disabled when dropped but its trampoline is never freed, so a
  thread that is in the hook when it is removed can still call the original.
- **Mark a function `unsafe` only if it has a real safety contract**, and say what it is in a
  `# Safety` section. A function that just flips atomics is safe. Put a `// SAFETY:` comment on
  `unsafe` blocks whose justification isn't obvious from the line above (e.g. "the pattern
  matches the entry of X" before hooking it).
- No `#[no_mangle]` on hooks, and no `unsafe impl Send/Sync`: use `Arc` and plain addresses
  (`usize`) so the tweak is `Send + Sync` on its own.

### `suspend-on-patch`

A Cargo feature, off by default (`--features suspend-on-patch`). With it, `mem::Hook` stops the
game's other threads while a detour is put in or taken out (`src/suspend.rs`), and
`mem::batch()` collects the toggles made while its guard is alive so that they are applied
under one stop: use it around anything that toggles many detours at once. Check a change to
`mem.rs` both ways (`clippy` with and without the feature). A build with it sets the
`sw-qol.suspend-on-patch` crash note to `true`.

## swml

The suite can also run as a mod of the swml mod loader (`src/swml.rs`, `mod.ini` written by
`build.rs`, the `-swml.zip` from CI). When swml loaded it (`swml::loaded()`):

- `swml_mod_init` builds the tweaks synchronously, before swml enables other mods' hooks, and
  `DllMain` does nothing.
- `FnSlot::detour`/`hook` put the detour into swml's hook chain, through a stub with an on/off
  flag; `Hook::enable`/`disable` only flip the flag. This is why a `FnSlot` that is hooked must
  be a `static`: swml writes the chain's next link into it whenever the chain changes.
- There is no eject: swml keeps its mods loaded, and its other mods' hooks may sit on ours.
- Byte injections are not part of the chain: one only conflicts with a mod patching the same
  bytes.

Plain injection behaves as before. Check a change to start-up or to `mem::FnSlot` for both.
The stub has a unit test that runs on the Windows target under Wine
(`CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=wine cargo xwin test --target x86_64-pc-windows-msvc
--lib -- mem::tests`). `scripts/install-swml-proton.sh` installs a build into swml's folder in
the game's Proton prefix.

## Byte patterns (AOBs)

Every pattern lives in `src/internals/aob.rs` (or `private/aob.rs` for a private tweak) as a
`pub const NAME: Aob`, grouped under the tweak that uses it:

```rust
#[rustfmt::skip]
pub const EDITOR_UPDATE: Aob = Aob {
    finds: "entry of `c_game_state_vehicle_editor`'s per-frame update (`FUN_1407d6740`, vtable slot 6)",
    version: version::V1_15_27,
    build: || generate_aob_pattern![
        0x48, 0x8b, 0xc4,                               // MOV  RAX,RSP
        0x55, 0x53, 0x56, 0x57,                         // PUSH RBP,RBX,RSI,RDI
        // ...
    ],
};
```

- `finds` completes the sentence "Couldn't find …": it is shown to the user when the pattern
  fails. Name the function or instruction, with its Ghidra name if known.
- `version` is the game build the bytes were taken from, as
  `major.minor.patch-steam.<depot>.<manifest>`, using a constant from `aob::version` (add one for
  a new build). Use `unknown` for parts that aren't known; never guess. When you change a
  pattern's bytes for a new build, update its `version`.
- Keep the disassembly in comments beside the bytes. `_` is a wildcard: use it for anything that
  moves between builds (relative addresses, stack frame sizes, struct displacements).
- In a tweak, use `aob::NAME.find(builder.region)?` (exactly one match), `find_all`, or pass
  `&aob::NAME` to `builder.injection(..)` / `number_injection(..)`. Don't add `.context("Error
  finding …")`: the error already says what was being looked for and for which version. For a
  custom failure use `aob::NAME.error("…")`.
- Never write `generate_aob_pattern!` outside `aob.rs`.
- An injection can be turned on while a game thread is inside the code it patches (sleeping in
  a call there, or between two of its instructions). If it moves an instruction boundary, that
  thread resumes in the middle of the new bytes and the game crashes. Keep every boundary a
  thread can be at, above all a call's return address, where it was: to redirect a
  `call [rip+rel32]`, change only its `rel32` to a `mem::near_slot` (see
  `invalid_position_fixes/mission_move.rs`).

## Game structures

Anything that encodes how a game object is laid out goes in the `src/internals/` module for that
object (`editor`, `vehicle`, `properties`, `paint_ui`, `ui`, `microcontroller`, `translation`,
`rtti`, plus the shared `ring` and `mm_string` types). Add a module for a new kind of
object rather than putting it in a tweak.

- **Offsets** are constants in the module's `pub mod off`, prefixed by the structure they index
  (`ED_` editor, `COMP_` component, `DEF_` definition, `BODY_`, …), each with a comment giving
  the field's type and meaning. No bare `0x…` offsets in a tweak, including one-off ones.
- **Readers and writers** for a structure (walk a list, read a snapshot, compute a layout) are
  functions in that module, taking addresses as `usize`. The tweak decides *when* to call them
  and what to do with the result; the module knows *how* the data is stored. Prefer copying what
  you need into an owned snapshot (`read_bodies` → `BodySnap`) over holding live pointers.
- **Lists** are the game's ring buffer: use `Ring::at(addr)` and `.elems(stride)` / `.ptrs()`.
  Never read `data/cap/start/count` by hand; `Ring` does the sanity checks. Apply a tighter bound
  where you know one: `Ring::at(a).filter(|r| r.len() <= MAX)`.
- **Strings** are `mm_string`: `mm_string::read(addr, max_len)` for an owned copy,
  `mm_string::bytes(addr)` for a borrowed one in hot paths. They are UTF-8.
- **Class names** come from `rtti::rtti_name` / `rtti::demangle`.
- **Typed views** (`#[repr(C)]` structs such as `Transform`) are only for pointers the game hands
  to our hooks; they live in the same modules.
- State that belongs to a tweak (which editor is current, what was captured by a hook, caches)
  stays in the tweak, not in `internals`.
- Offsets are for the build named at the top of the module (currently 1.15.32). When one changes,
  fix it there and nowhere else.

## Checking a change

This targets `x86_64-pc-windows-msvc` and is built on Linux with `cargo xwin build --release`.
The game runs under Proton, so the DLL must load under Wine. After changing modules or
dependencies, check `llvm-objdump -p swqols.dll | grep 'DLL Name'` shows no `vertdll.dll` (see the
`#[link(name = "synchronization")]` note in `src/lib.rs`): a DLL that fails to load injects with
no visible effect and no error.

## Branches, versions and releases

`CONTRIBUTING` describes the scheme for the remote repository (in force since 2026-12-15); this
is how to work by it. If the two disagree, `CONTRIBUTING` is right: say so and fix this section.

`nightly` supersedes `main` (2026-12-25): where `CONTRIBUTING` says `origin/main`, read
`origin/nightly`. `main` stays where it was and takes no new work.

| Branch | Holds |
|---|---|
| `nightly` | The rolling nightly (beta/experimental). Its version is `X.Y.0-nightly`: a nightly has no patch version. Every commit pushed to it compiles. |
| `vX.Y.x` | A released version, branched off `nightly`. Takes only bug fixes, cherry-picked over, until the next version is released. |
| `feat/<name>` | One feature in progress. |
| `fix/<name>` | One bug fix in progress. |

**Working on something**

- Never work directly on `nightly`, `development` or a `vX.Y.x` branch. Before the first edit,
  create `feat/<short-kebab-name>` or `fix/<short-kebab-name>` (`feat/session-recording`).
- One feature or fix per branch. When something unrelated turns up on the way (a bug elsewhere, a
  second feature), it gets its own branch from the base, not a commit on the current one. If it
  can't be separated because the work depends on it, say so before mixing them.
- Branch from `nightly`, not from another `feat/*` branch, unless the work needs that branch's code.
  Then stack it on that branch and name the dependency when reporting the work.
- `feat/*` and `fix/*` branches are pushed to the `forgejo` remote only, never to GitHub (`origin`).
- They are **squash-merged**: one commit per feature or fix, with a message that describes the
  whole of it. After a branch is squashed, move the ones stacked on it:
  `git rebase --onto nightly <old parent tip> <branch>`.
- `development` and other testing branches are for trying things together. They stay separate:
  nothing is merged from them, and work found there is split into `feat/*` and `fix/*` branches.
  `development` is never pushed to GitHub (the pre-push hook refuses it).
- With `private/` present, a branch only compiles if it has the public code `private/` uses (now
  `src/keybinds.rs`). Check other branches with `SWQOLS_NO_PRIVATE=1`, or in a worktree, which has
  no `private/`.
- If uncommitted changes that belong to something else are in the tree, don't carry them onto the
  new branch: ask, or use a separate worktree.
- Check that a branch compiles before it is merged to the nightly. Merging and pushing are the
  user's call.

**Committing**

- Commit freely, without asking, on `feat/*`, `fix/*` and `development`.
- Ask before committing or merging anything to `nightly`.
- Commits on `feat/*` and `fix/*` can be unsigned (`git commit --no-gpg-sign`): they are squashed
  before they are integrated.

**Fixing a released version**: make the fix on `fix/*`, squash-merge it to `nightly`,
then `git cherry-pick -x` that commit onto the `vX.Y.x` branch. Never merge the nightly into a release branch.

**Releasing** (only when asked), for example `0.4.0` from a `nightly` at `0.4.0-nightly`:

1. Branch `v0.4.x` off `nightly`.
2. On `v0.4.x`, commit the version bump to `0.4.0`. The tag `v0.4.0` points at this commit, never
   at one on `nightly`.
3. On `nightly`, commit the bump to `0.5.0-nightly`.

A later `0.4.1` is a bump commit and tag on the same `v0.4.x` branch. `Cargo.toml` has the version
without the `v`, and with the `+XG-JEB` build part. Building, signing and publishing are in
`RELEASE.md`.

## Tasks (Vikunja)

Planned and in-progress work is tracked in the `SWQ` project on the maintainer's Vikunja
instance, reached with the user-level `vikunja` skill (`~/.claude/skills/vikunja/`). It isn't
part of this repository and may not be set up on another machine: skip this section there.

- **Name the task in the commit.** Put its identifier in the subject or body: `feat: copy sign
  paint (SWQ-12)`. Write `closes SWQ-12` when the commit finishes it. Don't invent identifiers:
  look the task up (`vikunja.py tasks --project SWQ`) or, if there is none, offer to create one
  before starting work the user describes.
- **After committing**, run `vikunja.py git-sync` (add `--close` only if the commit says
  closes/fixes). It comments the hash, `repo@branch` and subject on each task mentioned, and is
  safe to repeat. Use `--dry-run` first if unsure.
- **Keep progress current.** While a task is in flight, set `vikunja.py edit SWQ-n --percent N`;
  mark it done when it ships. Vikunja's Gantt/Kanban views and `vikunja.py progress SWQ` read
  these.
- A commit that predates the convention can be linked with `vikunja.py comment SWQ-n "<p>Commit
  <code>abc1234567</code> on <code>repo@branch</code>: subject</p>"`; never rewrite history to
  add an identifier.
- Private tweaks' tasks stay in Vikunja under their own identifiers, never named in public
  files (same rule as everything else about them).

## Game internals (shared notes)

What is known about the game (structures, functions, events, timings) is written up in
`~/git/stormworks-internals`, shared with the coral-loader project: read it before reverse
engineering something, and write new findings there (one note per topic, with the build and a
confidence mark), not under `src/` or `private/`. Its index:

@~/git/stormworks-internals/INDEX.md
