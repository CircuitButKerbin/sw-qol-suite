# hudhook 0.7.1, patched

A copy of [hudhook](https://github.com/veeenu/hudhook) 0.7.1 from crates.io (MIT, see
`LICENSE`), used through `[patch.crates-io]` in the suite's `Cargo.toml`. Only what is listed
here differs from the published crate (the crate's `tests/` and `hudbook/` are left out).

## `src/renderer/backend/opengl3.rs`

- The shader sources are passed without their trailing NUL in the length: the published
  crate gave `VS.len()`, which counts the `\0` the strings end with for C.
- Shader compile and program link status are checked, and failures logged (with the info
  log) through `tracing`, which the suite writes to `swQolSuite.log`.
- With the `tracing` target `swqols_opengl_debug` enabled (the suite enables it when the user
  creates `swqol-opengl-debug.txt`, and writes its events there): the program's uniform and
  attribute locations are logged, and for the first 3 frames every step of the draw is
  checked with `glGetError`, errors logged with the step they followed. Without it, none of
  these checks run.

Why: on macOS (Wine with WineMetalGL) the overlay drew nothing: no error, and
`GL_INVALID_VALUE` pending after each frame.

## `src/renderer/msg_filter.rs`, `src/renderer/pipeline.rs`

- The release of a key or mouse button always reaches the program if its press did, whatever
  `message_filter` blocks by then (`HeldInputs`).

Why: a key let go while the cursor was over an overlay window stayed held in the game until it
was pressed again. The game (GLFW) knows which keys are down only from these messages.
