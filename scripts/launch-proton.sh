#!/bin/bash
# Launch Stormworks under Proton and inject swqols.dll with proton-injector
# (https://github.com/jokelbaf/proton-injector).
#
# Usage: scripts/launch-proton.sh [injector args...] [-- game args...]
#   e.g. scripts/launch-proton.sh --method apc
#
# Environment overrides:
#   PROTON_INJECTOR_DIR  proton-injector checkout (built with `make`)   default: ~/git/proton-injector
#   STEAM_PATH           Steam install                                  default: auto-detected
#   STORMWORKS_DIR       game directory                                 default: <steam library>/steamapps/common/Stormworks
#   SWQOLS_DLL           DLL to inject                                  default: $STORMWORKS_DIR/swqols.dll
#   PROTON_PATH          proton executable                              default: Proton - Experimental (what Steam uses for Stormworks)
#   SLEEP                ms to wait before injecting                    default: 0
set -euo pipefail

APPID=573090

PROTON_INJECTOR_DIR="${PROTON_INJECTOR_DIR:-$HOME/git/proton-injector}"
INJECT_SH="$PROTON_INJECTOR_DIR/scripts/inject.sh"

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
GAME_EXE="$STORMWORKS_DIR/stormworks64.exe"
SWQOLS_DLL="${SWQOLS_DLL:-$STORMWORKS_DIR/swqols.dll}"

if [ -z "${PROTON_PATH:-}" ]; then
    PROTON_DIR="$(find_in_libraries "Proton - Experimental" || true)"
    PROTON_PATH="$PROTON_DIR/proton"
fi

err() { echo "Error: $*" >&2; exit 1; }
[ -x "$INJECT_SH" ]       || err "proton-injector not found at $PROTON_INJECTOR_DIR (set PROTON_INJECTOR_DIR)"
[ -f "$PROTON_INJECTOR_DIR/bin/injector64.exe" ] || err "injector64.exe missing; run 'make' in $PROTON_INJECTOR_DIR"
[ -f "$GAME_EXE" ]        || err "stormworks64.exe not found in '$STORMWORKS_DIR' (set STORMWORKS_DIR)"
[ -f "$SWQOLS_DLL" ]      || err "DLL not found: $SWQOLS_DLL (set SWQOLS_DLL)"
[ -x "$PROTON_PATH" ]     || err "Proton not found at '$PROTON_PATH' (set PROTON_PATH)"

# The game needs the Steam client running for Steam API auth.
if ! pgrep -x steam >/dev/null 2>&1 && ! pgrep -f 'ubuntu12_32/steam' >/dev/null 2>&1; then
    echo "Warning: Steam doesn't seem to be running; the game may fail to start." >&2
fi

# swQolSuite reads/writes swQolSuite.toml in the working directory, so run from the game dir.
cd "$STORMWORKS_DIR"

APPID="$APPID" \
STEAM_COMPAT_CLIENT_INSTALL_PATH="$STEAM_PATH" \
PROTON_PATH="$PROTON_PATH" \
    exec "$INJECT_SH" "$GAME_EXE" "$SWQOLS_DLL" "$@"
