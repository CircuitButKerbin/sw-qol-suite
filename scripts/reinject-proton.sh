#!/bin/bash
# Inject a freshly built swqols.dll into an already running Stormworks (under Proton),
# without restarting the game.
#
# The injector is run with the game's own Proton wine, in the game's prefix, so it talks to the
# game's wineserver and can see stormworks64.exe. (protontricks-launch would do this too, but
# it can't read the newer Steam appcache/appinfo/ layout.)
#
# Workflow: click "Eject" in the swQolSuite window -> rebuild -> run this script.
# The in-game version line shows "build <hash>", so you can check the new build is the one
# that's loaded.
#
# Each injection uses a copy with a unique name (in <game dir>/swqols-dev/), because:
#  - Wine maps the DLL from the file, so overwriting a loaded DLL in place can crash the game;
#  - LoadLibrary on the same path while an old copy is still loaded just returns the old
#    module and the new code never runs.
#
# Usage: scripts/reinject-proton.sh [path/to/swqols.dll]
#
# Environment overrides:
#   PROFILE         cargo profile to take the DLL and injector from   default: release
#   TARGET_DIR      cargo target dir for x86_64-pc-windows-msvc       default: <repo>/target/x86_64-pc-windows-msvc
#   SWQOLS_INJECT   injector exe                                      default: $TARGET_DIR/$PROFILE/swqols-inject.exe
#   PROTON_FILES    Proton "files" dir (has bin/wine)                 default: from the game's running wineserver
#   STEAM_PATH      Steam install                                     default: auto-detected
#   STORMWORKS_DIR  game directory                                    default: <steam library>/steamapps/common/Stormworks
set -euo pipefail

APPID=573090

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROFILE="${PROFILE:-release}"
TARGET_DIR="${TARGET_DIR:-$REPO_DIR/target/x86_64-pc-windows-msvc}"
SRC_DLL="${1:-$TARGET_DIR/$PROFILE/swqols.dll}"
SWQOLS_INJECT="${SWQOLS_INJECT:-$TARGET_DIR/$PROFILE/swqols-inject.exe}"

err() { echo "Error: $*" >&2; exit 1; }

if [ -z "${STEAM_PATH:-}" ]; then
    for p in "$HOME/.local/share/Steam" "$HOME/.steam/steam" "$HOME/.var/app/com.valvesoftware.Steam/data/Steam"; do
        if [ -d "$p/steamapps" ]; then STEAM_PATH="$p"; break; fi
    done
fi
: "${STEAM_PATH:?Could not find Steam; set STEAM_PATH}"

# Find the library folder holding a given steamapps/common/<name>
find_in_libraries() {
    local name="$1" lib
    local libs=("$STEAM_PATH")
    local vdf="$STEAM_PATH/steamapps/libraryfolders.vdf"
    if [ -f "$vdf" ]; then
        while IFS= read -r line; do
            [[ $line =~ \"path\"[[:space:]]+\"([^\"]+)\" ]] && libs+=("${BASH_REMATCH[1]}")
        done < "$vdf"
    fi
    for lib in "${libs[@]}"; do
        if [ -e "$lib/steamapps/common/$name" ]; then
            echo "$lib/steamapps/common/$name"
            return 0
        fi
    done
    return 1
}

STORMWORKS_DIR="${STORMWORKS_DIR:-$(find_in_libraries Stormworks || true)}"

[ -d "$STORMWORKS_DIR" ] || err "Stormworks not found at '$STORMWORKS_DIR' (set STORMWORKS_DIR)"
[ -f "$SRC_DLL" ]        || err "DLL not found: $SRC_DLL"
[ -f "$SWQOLS_INJECT" ]  || err "injector not found: $SWQOLS_INJECT (build the swqols-inject bin, or set SWQOLS_INJECT)"
pgrep -f stormworks64.exe >/dev/null || err "stormworks64.exe isn't running"

PREFIX="$STEAM_PATH/steamapps/compatdata/$APPID/pfx"
[ -d "$PREFIX" ] || err "game prefix not found at $PREFIX"

# Find the game's wineserver: it has to be the same wine build, with the same sync mode.
proc_env() { tr '\0' '\n' < "/proc/$1/environ" 2>/dev/null | sed -n "s/^$2=//p"; }
SERVER_PID=""
for pid in $(pgrep -x wineserver); do
    if [ "$(realpath -m "$(proc_env "$pid" WINEPREFIX)")" = "$(realpath -m "$PREFIX")" ]; then
        SERVER_PID="$pid"; break
    fi
done
[ -n "$SERVER_PID" ] || err "no wineserver running for $PREFIX"
if [ -z "${PROTON_FILES:-}" ]; then
    PROTON_FILES="$(realpath "$(dirname "$(readlink -f "/proc/$SERVER_PID/exe")")/..")"
fi
WINE="$PROTON_FILES/bin/wine"
[ -x "$WINE" ] || err "wine not found at $WINE (set PROTON_FILES)"

DEV_DIR="$STORMWORKS_DIR/swqols-dev"
mkdir -p "$DEV_DIR"
# Old copies are unloaded after Eject; deleting a still-mapped file is harmless on Linux anyway.
rm -f "$DEV_DIR"/swqols-*.dll
DLL="$DEV_DIR/swqols-$(date +%Y%m%d-%H%M%S).dll"
cp "$SRC_DLL" "$DLL"

# Proton prefixes map / to Z:
WIN_DLL="Z:${DLL//\//\\}"
echo "Injecting $WIN_DLL"

env WINEPREFIX="$PREFIX" \
    WINEFSYNC="$(proc_env "$SERVER_PID" WINEFSYNC)" \
    WINEESYNC="$(proc_env "$SERVER_PID" WINEESYNC)" \
    WINEDLLPATH="$PROTON_FILES/lib/wine" \
    WINEDEBUG=-all \
    "$WINE" "$SWQOLS_INJECT" "$WIN_DLL"
