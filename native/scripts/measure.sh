#!/usr/bin/env bash
# Mesures du prototype natif, comparées à la version Tauri (voir native/PROTO.md).
#
#   native/scripts/measure.sh [--runs N] [--skip-tauri] [--skip-build] [--out fichier.json]
#
# Linux sous X11, sur le vrai écran : des fenêtres s'ouvrent et prennent le focus pendant environ
# un quart d'heure. Ne pas utiliser la machine pendant ce temps.
#
# Variables : IDEUH_ROOT (racine du dépôt principal), TAURI_BIN (binaire Tauri déjà construit,
# avec l'identifiant fr.jibaymcs.ideuh.mesure).
set -euo pipefail

# Environnement reconstruit : rien ne doit venir d'un IDEuh qui aurait lancé ce script
# (LD_LIBRARY_PATH d'une AppImage, variables IDEUH_*, modules GTK).
if [[ -z "${MEASURE_CLEAN_ENV:-}" ]]; then
    node_dir="$(dirname "$(command -v node)")"
    exec env -i MEASURE_CLEAN_ENV=1 \
        HOME="$HOME" USER="${USER:-$(id -un)}" LANG="${LANG:-C.UTF-8}" \
        PATH="$node_dir:$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin" \
        DISPLAY="${DISPLAY:-}" XAUTHORITY="${XAUTHORITY:-}" \
        XDG_SESSION_TYPE="${XDG_SESSION_TYPE:-}" \
        XDG_CURRENT_DESKTOP="${XDG_CURRENT_DESKTOP:-}" \
        IDEUH_ROOT="${IDEUH_ROOT:-}" TAURI_BIN="${TAURI_BIN:-}" \
        bash "${BASH_SOURCE[0]}" "$@"
fi

native="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
repo="$(dirname "$native")"
root="${IDEUH_ROOT:-$repo}"
target="$root/.ideuh/native-target"

skip_build=0
skip_tauri=0
args=()
for arg in "$@"; do
    case "$arg" in
        --skip-build) skip_build=1 ;;
        --skip-tauri) skip_tauri=1 args+=("$arg") ;;
        *) args+=("$arg") ;;
    esac
done

if [[ "$skip_build" == 0 ]]; then
    (cd "$native" && CARGO_TARGET_DIR="$target" cargo build --release --bin ideuh-native-proto)
    if [[ "$skip_tauri" == 0 && -z "${TAURI_BIN:-}" ]]; then
        # Identifiant distinct : données, stockage web et instance unique à part de l'IDEuh
        # installé. Dossier de construction propre à la mesure.
        (cd "$repo" && CARGO_TARGET_DIR="$target/tauri" npm run tauri build -- --no-bundle \
            --config '{"identifier":"fr.jibaymcs.ideuh.mesure"}')
    fi
fi

python3 -B -I "$native/scripts/measure.py" \
    --native "$target/release/ideuh-native-proto" \
    --tauri "${TAURI_BIN:-$target/tauri/release/ideuh}" \
    "${args[@]}"

# Le JSON du dépôt suit le formatage du projet.
if [[ -f "$native/results/measures.json" && -x "$repo/node_modules/.bin/prettier" ]]; then
    "$repo/node_modules/.bin/prettier" --write "$native/results/measures.json" >/dev/null
fi
