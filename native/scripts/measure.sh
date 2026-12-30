#!/usr/bin/env bash
# Mesures du prototype natif, comparées à la version Tauri (voir native/PROTO.md).
#
#   native/scripts/measure.sh [--runs N] [--skip-tauri] [--skip-build] [--out fichier.json]
#
# Linux sous X11, sur le vrai écran : des fenêtres s'ouvrent et prennent le focus pendant environ
# un quart d'heure. Ne pas utiliser la machine pendant ce temps.
#
# Variables : IDEUH_ROOT (racine du dépôt principal), TAURI_BIN (binaire d'une version 0.4.x déjà
# construit avec l'identifiant fr.jibaymcs.ideuh.mesure ; sans lui, seul le natif est mesuré).
set -euo pipefail

# Environnement reconstruit : rien ne doit venir d'un IDEuh qui aurait lancé ce script
# (LD_LIBRARY_PATH d'une AppImage, variables IDEUH_*, modules GTK).
if [[ -z "${MEASURE_CLEAN_ENV:-}" ]]; then
    exec env -i MEASURE_CLEAN_ENV=1 \
        HOME="$HOME" USER="${USER:-$(id -un)}" LANG="${LANG:-C.UTF-8}" \
        PATH="$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin" \
        DISPLAY="${DISPLAY:-}" XAUTHORITY="${XAUTHORITY:-}" \
        XDG_SESSION_TYPE="${XDG_SESSION_TYPE:-}" \
        XDG_CURRENT_DESKTOP="${XDG_CURRENT_DESKTOP:-}" \
        IDEUH_ROOT="${IDEUH_ROOT:-}" TAURI_BIN="${TAURI_BIN:-}" \
        bash "${BASH_SOURCE[0]}" "$@"
fi

native="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
root="${IDEUH_ROOT:-$(dirname "$native")}"
target="$root/.ideuh/native-target"

skip_build=0
skip_tauri=0
args=()
for arg in "$@"; do
    case "$arg" in
        --skip-build) skip_build=1 ;;
        --skip-tauri) skip_tauri=1 ;;
        *) args+=("$arg") ;;
    esac
done
[[ -n "${TAURI_BIN:-}" ]] || skip_tauri=1
[[ "$skip_tauri" == 0 ]] || args+=(--skip-tauri)

if [[ "$skip_build" == 0 ]]; then
    (cd "$native" && CARGO_TARGET_DIR="$target" cargo build --release --bin ideuh-native-proto)
fi

python3 -B -I "$native/scripts/measure.py" \
    --native "$target/release/ideuh-native-proto" \
    --tauri "${TAURI_BIN:-aucun}" \
    "${args[@]}"
