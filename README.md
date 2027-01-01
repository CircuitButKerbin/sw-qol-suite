# sw-qol-suite
This is a mod for [Stormworks: Build and Rescue](https://store.steampowered.com/app/573090/Stormworks_Build_and_Rescue/) , that adds performance improvements, and quality-of-life features to the game. Unlike the original, this fork aims to have full support with proton/linux.

This is an fork of the [Xenograph Branch](https://github.com/HvTcCore/swQolSuite)
The original copy of both of these derivatives is archived at https://github.com/PieKing1215/.

## Features
This fork includes improvents for running within proton, and several utilities for improving the workbench editing experience.
- Component Property Editor (Less-Invasive SWRIPE)
- Importing/Exporting PNG's to/from paintblocks. 
- Fixes for mirroring and flipping XML edited components.
- Overlays for pipes, and modular component connections.

## READ THIS FIRST
swQolSuite uses low level techniques (DLL injection + runtime patching) to modify the game since there's no other way to do it.

Due to the nature of these methods, there is **NO** guarantee about stability.

### SWML Users
SWML support is currently experimental, and only on the nightly branch (0.5.0-nightly).

### Note to users of mod-loading frameworks
swQolSuite can make no guarentees about its stability when used alongside other injected mods. 

<br/>

**If you experience crashes or bugs while using swQolSuite alongside these frameworks, ensure your bug can be reproduced without them before reporting.**
<br/>

**If something goes wrong it will most likely crash your game, so please save your work often.**
<br/>

Stablity during injecting/ejection has been improved, but may still be unstable. Note that setting some values outside of their vanilla ranges may cause the game to crash when the value is entered, or when the vehicle is spawned. **Save before trying extreme values.**<br/>

**swQolSuite will likely be flagged by your Windows/antivirus** (`Trojan:Win32/Wacatac.B!ml`) due to the tool needing to modify the memory of the game's process. You can verify the safety of the tool through building from source, and ensuring you have a release build that is signed. See the [Download](#download) section on how to verify a copy of a release build.

**swQolSuite is not a cheating/griefing tool, please do not request features that give you an advantage over other players in multiplayer.**

## Download
For releases, see [Releases](../../releases).<br/>
For dev builds: sign in to GitHub, go [here](https://github.com/CircuitButKerbin/sw-qol-suite/actions/workflows/autobuild.yml?query=branch%3Anightly+is%3Asuccess), click the latest one, scroll down to "Artifacts" and download it.<br/>
Or download the latest nightly build at https://nightly.link/CircuitButKerbin/sw-qol-suite/workflows/autobuild/nightly<br/>
For SWML, download the zip with `swml` in the name, and install it like anyother SWML mod.
For standalone users, unzip and run swqols-inject.exe to inject the mod into the game.

To check that a download was built by this repository's GitHub workflow, run `gh attestation verify <file> -R CircuitButKerbin/sw-qol-suite` on the zip, DLL file, or the injector (requires the [GitHub CLI](https://cli.github.com)).

### Versioning
Versions use the format _major_._minor_._patch_-_stage_+XG-JEB.git._git-revision_._build-hash_.

Nightly are versioned based on git revision. For example, `0.5.0-nightly+XG-JEB.git.34aa249.d6be5ab5` and `0.5.0-nightly+XG-JEB.git.9fa96b4.93fee0a3` are both `0.5.0-nightly`, but `9fa96b4` is newer than `34aa249`.

For those unfamilar with git, you can check by seeing if your revision matches the latest at https://github.com/CircuitButKerbin/sw-qol-suite/commit/nightly

### Building on NixOS
`shell.nix` has all the nixpkgs needed to build. Run `nix-shell`, then `cargo xwin build --release`. The build artifiacts can be found in `target/x86_64-pc-windows-msvc/release`.

## Basic Usage
Launch Stormworks, and run `swqols-inject.exe`<br/>
These windows should appear ingame:
- swQolSuite: shows the verison number, a button for ejecting, then a dropdown for selecting the UI language.<br/>
- Tweaks (Coral): has all the functions of the tool under their respective tabs.<br/>
- Errors: if there were any errors loading features, they will be shown in this window (hidden if no errors).<br/>

*Note: swQolSuite does not modify any Stormworks files on disk, so if you close & reopen the game you have to re-run the injector exe*

You can press the grave/backtick/tilde key [`` `~ ``] to toggle the visibility of the menus.

Every key mentioned here is a default: the Keybinds button in the General tab opens a window where each can be changed or unbound (click the key, then press the new one). They are saved with Save Config.

### Full Menus

The main window can open the following windows:
- Preferences: holds any preference settings for the UI.
- Keybinds: lists the keys the tool listens for, and lets you change them.
- Credits: displays contributors and the libraries the tool depends on.
- Component Properties: displays when a block is selected and a tweak is enabled. Used to xml properties.
- Sign Paint: turns on sign selection, shows the selected and copied paint, and copies, pastes, imports and exports it. Also opens when a sign is selected, unless Open on Selection is off.
- Overlays: turns the editor overlays on and off.
- Overlay Settings: the options of each overlay, opened with the Settings button in the Overlays window.
- Paint Color: color picker and palettes for the editor's paint color. RGB can be shown in percent, and HSV in degrees and percent, instead of 0 to 255. The square beside the wheel shows the color as the game rounds it (as does the hex value); the wheel and the numbers show it as you selected it.

### Cheat Sheet
  Numpad controls the placement transform. Each key maps to the 3x3 matrix. Holding LAlt and pressing decreases the value. Regular presses increases it. Pressing U, I, O while holding shift does a corrected (global) flip of the transform, you can also use the buttons under the transform panel.

  The color wheel can be changed from an square to a triangle by right-clicking. Save Config remembers the choice.
  
  The paintblock selection tool is easy to miss: open it with the Sign Paint button at the bottom of the Editor Tools tab.

  If you prefer the old location of placement transform matrix, toggle "Placement Transform Below Tweaks" in Preferences.

  You can quick-load/import vehicle files anywhere on disk using the Load File and Import File buttons in the Editor Tools tab.

  Overlays are switched on and off in their own window, opened with the Overlays button in the Editor Tools tab. The Settings button below them opens a window with a tab for each overlay.

## Game Updates
Patches are configured so they should be portable across updates; if they fail to port, the "Errors" window will show what patches failed to apply and the tweaks that depended on the patch.

## Licenses
Licensed under either of
 * Apache License, Version 2.0
   ([LICENSE-APACHE](LICENSE-APACHE) or http://www.apache.org/licenses/LICENSE-2.0)
 * MIT license
   ([LICENSE-MIT](LICENSE-MIT) or http://opensource.org/licenses/MIT)

at your option.

## Supporting
If you like this project, and would like to support its development, consider buying me an coffee on [Ko-Fi](https://Ko-fi.com/khaumi)

## Contribution
Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.

## Disclaimer
This project is not affiliated with Stormworks: Build and Rescue or Geometa, nor has Stormworks: Build and Rescue or Geometa endorsed this product.<br/>
Stormworks: Build and Rescue and any of its content or materials are the property of their respective owners.
