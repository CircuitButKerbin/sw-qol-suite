#!/bin/bash
# Install a built swqols.dll as a swml mod in Stormworks' Proton prefix, for testing the swml
# mode (src/swml.rs) without going through a release zip.
#
# It copies the DLL and the mod.ini the build wrote next to it into
# <prefix>/drive_c/users/steamuser/AppData/Local/swml/mods/swqols/, where swml's Linux installer
# (linux/install_linux.sh in the swml repository) puts its root. Run that installer first.
# Start the game from Steam afterwards (with swml's launch option): swml's mod window lists
# swQolSuite, and logs\mods\swqols.log in the swml folder shows its start-up line.
#
# swml keeps a loaded mod for the life of the game and Wine maps the DLL from the file, so the
# game must not be running while the DLL is replaced.
#
# Usage: scripts/install-swml-proton.sh [path/to/swqols.dll]
#
# Environment overrides:
#   PROFILE      cargo profile to take the DLL from               default: release
#   TARGET_DIR   cargo target dir for x86_64-pc-windows-msvc      default: <repo>/target/x86_64-pc-windows-msvc
#   STEAM_PATH   Steam install                                    default: auto-detected
#   PREFIX       Stormworks' Proton prefix (the "pfx" folder)     default: <steam library>/steamapps/compatdata/573090/pfx
set -euo pipefail

APPID=573090

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROFILE="${PROFILE:-release}"
TARGET_DIR="${TARGET_DIR:-$REPO_DIR/target/x86_64-pc-windows-msvc}"
SRC_DLL="${1:-$TARGET_DIR/$PROFILE/swqols.dll}"
SRC_INI="$(dirname "$SRC_DLL")/mod.ini"

err() { echo "Error: $*" >&2; exit 1; }

[ -f "$SRC_DLL" ] || err "no DLL at $SRC_DLL (build with: cargo xwin build --release)"
[ -f "$SRC_INI" ] || err "no mod.ini next to the DLL ($SRC_INI); it's written by build.rs on every build"

if pgrep -f '[\\]stormworks64\.exe' >/dev/null; then
    err "Stormworks is running; close it first (swml keeps the DLL loaded, and replacing a loaded DLL can crash the game)"
fi

if [ -z "${PREFIX:-}" ]; then
    if [ -z "${STEAM_PATH:-}" ]; then
        for p in "$HOME/.local/share/Steam" "$HOME/.steam/steam" "$HOME/.var/app/com.valvesoftware.Steam/data/Steam"; do
            if [ -d "$p/steamapps" ]; then STEAM_PATH="$p"; break; fi
        done
    fi
    : "${STEAM_PATH:?Could not find Steam; set STEAM_PATH or PREFIX}"
    libs=("$STEAM_PATH")
    vdf="$STEAM_PATH/steamapps/libraryfolders.vdf"
    if [ -f "$vdf" ]; then
        while IFS= read -r line; do
            [[ $line =~ \"path\"[[:space:]]+\"([^\"]+)\" ]] && libs+=("${BASH_REMATCH[1]}")
        done < "$vdf"
    fi
    for lib in "${libs[@]}"; do
        if [ -d "$lib/steamapps/compatdata/$APPID/pfx/drive_c" ]; then PREFIX="$lib/steamapps/compatdata/$APPID/pfx"; break; fi
    done
    : "${PREFIX:?Could not find the Proton prefix of Stormworks; run the game once with Proton, or set PREFIX}"
fi

SWML_ROOT="$PREFIX/drive_c/users/steamuser/AppData/Local/swml"
[ -f "$SWML_ROOT/swml_core.dll" ] || err "swml isn't installed in $PREFIX (no $SWML_ROOT/swml_core.dll); run swml's linux/install_linux.sh first"

DEST="$SWML_ROOT/mods/swqols"
mkdir -p "$DEST"
# copy beside, then rename over: never a half-written DLL for swml to find
cp "$SRC_DLL" "$DEST/swqols.dll.new" && mv -f "$DEST/swqols.dll.new" "$DEST/swqols.dll"
cp "$SRC_INI" "$DEST/mod.ini.new" && mv -f "$DEST/mod.ini.new" "$DEST/mod.ini"

echo "Installed $(grep -m1 '^version=' "$DEST/mod.ini" | cut -d= -f2) into $DEST"
echo "Start Stormworks from Steam; swml's log for the suite is $SWML_ROOT/logs/mods/swqols.log"
# a fresh Linux install of swml leaves mods it doesn't list off ([profile] default_disabled=1)
if tr -d '\r' < "$SWML_ROOT/swml.ini" 2>/dev/null | grep -q '^default_disabled=1' \
    && ! tr -d '\r' < "$SWML_ROOT/swml.ini" | grep -q '^swqols=1'; then
    echo "Note: swml starts mods it doesn't list switched off; tick swQolSuite in swml's mod window before Play."
fi
