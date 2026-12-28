# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org).

## [0.4.4] - 2026-12-28

### Added
- `swQolSuite.log` to log information if the mod rendering is broken. (OpenGL debugging is enabled by creating an `swqol-opengl-debug.txt` in the game root.)
- "Vanilla bugfixes" tweak patching some vanilla bugs (listed in Fixed)

### Changed
- Updated for Stormworks v1.15.32 and v1.15.33 (Map Lag Tweak failed to load on v1.15.33).
- Previous log is retained as "swQolSuite.log.1"

### Fixed
- The injector crashing the game on launch on macOS (Wine).
- The menu not appearing on macOS (WineMetalGL): the overlay's shaders were handed to OpenGL with a stray character at the end.
- The SRB Performance window showing wrong values on v1.15.32.
- Vanilla: hang-on-join due to an excessive wait waiting for an steam ticket.
- Vanilla: server list emptying on refresh (keeps stale entries until new ones arrive).
- Vanilla: edge-case hang in vanilla with tracks at the edge of an vehicle octree.
- Vanilla: crashes and hangs relating to the player being in an out-of-bounds position.
- Vanilla: oxygen and temperature flickering when in an moving compartment
- Vanilla: crash when an missing collider (.phys) is loaded for an tile
- Sign Paint's hook on the workbench's per-frame update passed the game's update only five of its six arguments; the sixth (the queue of events from the world) was whatever happened to be on the stack.
- Keys and mouse buttons staying held in the game (the camera moving on by itself) when they were let go with the cursor over one of the suite's windows, until they were pressed again.

## [0.4.3-rc.1] - 2026-12-09

### Added
- Experimental feature `suspend-on-patch` for improved safety when toggling tweaks.
- Workbench overlays and the component properties window hide while the vehicle browser, the save menu, a dialog or the inventory is open, and the overlays hide in logic view.

### Changed
- Updated for Stormworks v1.15.28. Tweaks that failed to load on it (editor camera, overlays, placement checks, mirror and Ctrl+Click eyedrop, translations, loading screen, multithreaded loading, dev mode) work again, and the vehicle editor, vehicle bodies, solid rockets and the loading screen are read at their new layouts.
- Workbench overlays and windows disappear as soon as the editor is left, instead of up to half a second later.

### Fixed
- Crash when exiting from a world to the main menu shortly after using the vehicle editor.
- The component properties window closing when its title bar was clicked while the suite's menu was hidden with [~].

## [0.4.2] - 2026-12-06

### Fixed
- Typing a value into a component property slider (Ctrl+click or double-click) correctly accepts `inf` and `-inf`.
- Crash when ejecting while a file picker was open, a profile was being written or a world was loading with Experimental Loading Optimizations.
- Ejecting now waits until no game thread is still inside the suite, instead of a fixed second, and no longer frees code a game thread may be about to call.

## [0.4.1] - 2026-12-05

### Fixed
- Out of bounds read related crash with viewing components.

## [0.4.0] - 2026-12-05

### Added
- Paint block utilities (experimental)
- Tweaks for working with XML components more efficently.
- Pipe and Coupler overlay in workbench.
- Voxel highlighter for "invisible" components.
- Improved property editing. (Works on proton!)
- Info section on some components with properties. (SRB & Radars)
- Color wheel for workbench, with saving custom pallet.
- Quick Load/Import for vehicle XML with a file selector.
- Preferences menu for UI preferences. (Barebones currently).
- Support for localization (i18n, experimental).
- Credits window.

### Changed
- Unlock Microcontroller Size now scales the preview of the microcontroller.
- Reorganized performance tweaks into broader groups.

### Fixed
- Some crashes related to ejecting/injecting.

### Removed
- SWRIPE, use new property editor instead.
