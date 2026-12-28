# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org).

## [Unreleased]

### Added
- The suite can be loaded by the [swml](https://github.com/kiVts/swml) mod loader: add `swQolSuite-<version>-swml.zip` with swml's "Add mods". Its hooks share swml's hook chain with other swml mods, and it can't be ejected while swml runs it. Experimental.
- Keybinds window (General tab): every key the suite listens for can be changed or unbound. Saved under `[keybinds]` with Save Config.
- Preference "Show Percentages as Decimals": component property sliders that show a percentage (`100%`) can show the fraction the game stores (`1.00`) instead.
- Copy and Paste in the component properties window: copies a component's settings and pastes them into another component of the same type. Unbound keys for both can be set in Keybinds.
- Vehicle Properties window (Properties, beside Load/Import File in Editor Tools): dry and wet mass, size in blocks, and a Resources section listing the capacity and set fill of every tank, battery and fluid spawner. A fluid spawner's compartment is worked out the way the game builds compartments.
- Compartment overlay (Alt+C, or its checkbox in the Overlays window): outlines the compartment the camera is in, with its capacity, and marks the holes that keep it from sealing. Doors (hatches, sliding doors and custom doors) count as closed, as the game builds them, and are outlined in orange; stretched or skewed parts lose the walls the game drops for them.
- Drag Glitch overlay (Overlay Settings window, off by default): marks the outside faces of a body that the game won't find. The game finds a body's outer skin by spreading from one starting face, chosen from the first part's column, over faces that share an edge. When that start lands on a part cut off from the hull (often a stray block that was placed first), the rest gets no drag, lift or buoyancy, and compartments inside it don't work for most parts (a fluid spawner fills nothing). Shows where the game's search starts and how many faces it misses.
- Recentre (Editor tab, Vehicle File tool): moves the workbench's vehicle so its parts sit around the middle of the voxel grid, which runs from -256 to 255 on each axis. A vehicle built against an edge of the grid can't be built on past it, and linear tracks touching the edge freeze the game when it spawns. The vehicle is reloaded the way Load File does it, with every voxel position moved.
- Keep World Thread in Workbench (Multiplayer tab, experimental, off by default): a client in the workbench no longer has to run the world on its main thread between the workbench's frames, where it could fall behind the server. The world's own thread, which the game stops when you enter a workbench, keeps running; its ticks take turns with the workbench's frames and run while the frame is being shown. The tab also shows how many of the server's updates are waiting.
- Catch-up Time per Step and World Ticks per Step (Multiplayer tab, the game's 100 ms and 10 by default): how much of a backlog of server updates the client's world may work off at a time. Higher catches up sooner after a hitch, in longer steps.

### Changed
- Overlays, Paint Color and Sign Paint are windows of their own, opened and closed with buttons in the Editor Tools tab. The overlays' settings have a window too, opened with the Settings button in Overlays. In Paint Color, the color wheel is always shown; the palette and the presets each fold away on their own. The color can be entered as HSV as well as RGB and hex, with toggles to show RGB in percent and HSV in degrees and percent. The selected color is no longer rounded to what the game can store, so the hue stays put while dragging saturation and value; the square beside the wheel shows the color the game rounds it to. Save Config remembers whether the picker is a square or a triangle. Sign Paint's tools and previews are one window, which also opens when a sign is selected (Open on Selection, formerly Preview Window).
- Disable Placement Support Check and Disable Merge Check are now hooks that share the game's function with other mods, instead of overwriting its start.
- The suite's keys no longer fire while typing into one of its text fields, and left and right Ctrl/Shift/Alt are treated the same.
- Compartments (Compartment overlay, Vehicle Properties' spawner capacities) are worked out from the pieces' shapes, the way the game's room crawl bounds them: sloped surfaces (wedges, pyramids, sloped windows) now close a compartment, and a triangle covers only its half of a face, so a gap beside it is found. The overlay looks on the camera's side of a slope.
- Compartment overlay, Find holes: the holes are the fewest faces that part the compartment from the outside, found the same wherever in the compartment the camera is. A missing block shows as its one open face, not as a wall of holes across the compartment that moved with the camera. Gaps up to 5 voxels across count as holes; a wider opening is open space.
- Invisible Blocks overlay: blocks are coloured by the body (subgrid) they are on, in the Merge tool's colours (option "Colour by body").
- Pipe Network overlay: networks that run through the same voxels (stretched pipes passing each other), or where one turns on another's path, are drawn side by side a few pixels apart instead of on top of each other.

### Fixed
- Placement Transform Editing failing to load as a swml mod alongside Performance Mod, which fixes the same hang in the same place; its fix is now used.
- The Multiplayer tab's workbench settings failing to load as a swml mod alongside Network Fixes. World Ticks per Step and Keep World Thread in Workbench are greyed out with it, as it does its own catching up.
- The map screen being distorted, and cut off or not filling the window, when the window is resized while the map is open. (Vanilla Bugfixes)
- Disable Placement Support Check doing nothing as a swml mod alongside Editor QOLs (Smart Piping), and turning it off then likely crashing the game.
- Compartment overlay and Vehicle Properties showing fluid volumes ten times too small: the game shows 15.625 L per voxel, not 1.5625.
- Compartment overlay disagreeing with the game around hand-edited parts and custom doors: a part whose transform isn't a plain rotation (stretched, sheared) gives no walls at all in the game, and now none here either; custom door frames are traced round the way the game traces them, from their first corner, and an opening is left open, as in the game, when a wall piece already lies inside it.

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
