#!/usr/bin/env bash
# Construit IDEuh-{version}-x64-setup.exe, l'installateur Windows de l'application native, sans
# Tauri ni npm. Sous Git Bash (Windows) ou Linux avec makensis. Ne signe rien. Voir native/README.md.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage : build-installer.sh [--binary CHEMIN] [--version X.Y.Z] [--output DOSSIER]

  --binary CHEMIN   ideuh-native.exe déjà construit (sinon : cargo build --release, sous Windows)
  --version X.Y.Z   version installée, ou X.Y.Z-beta.N (sinon : native/Cargo.toml)
  --output DOSSIER  dossier de sortie (sinon : native/target/installer)

MAKENSIS : chemin de makensis s'il n'est pas dans le PATH.
EOF
}

die() {
    echo "build-installer : $*" >&2
    exit 1
}

binary=
version=
output=
while [ $# -gt 0 ]; do
    case "$1" in
    --binary | --version | --output)
        [ $# -ge 2 ] && [ -n "$2" ] || die "$1 attend une valeur"
        case "$1" in
        --binary) binary=$2 ;;
        --version) version=$2 ;;
        --output) output=$2 ;;
        esac
        shift 2
        ;;
    -h | --help)
        usage
        exit 0
        ;;
    *) die "argument inconnu : $1 (voir --help)" ;;
    esac
done

here=$(cd "$(dirname "$0")" && pwd)
native=$(cd "$here/../.." && pwd)
makensis=${MAKENSIS:-makensis}
command -v "$makensis" >/dev/null || die "outil manquant : makensis"

[ -n "$version" ] || version=$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' "$native/Cargo.toml" | head -n 1)
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-beta\.[0-9]+)?$ ]] ||
    die "version attendue sous la forme X.Y.Z ou X.Y.Z-beta.N : « $version »"
[ -n "$output" ] || output=$native/target/installer

if [ -z "$binary" ]; then
    case "$(uname -s)" in
    MINGW* | MSYS*) ;;
    *) die "hors de Windows, donner l'exécutable avec --binary" ;;
    esac
    # Runtime C++ lié dans l'exécutable, comme la version Tauri : rien d'autre à installer.
    (cd "$native" && RUSTFLAGS="-C target-feature=+crt-static" cargo build --release --locked --bin ideuh-native)
    binary=${CARGO_TARGET_DIR:-$native/target}/release/ideuh-native.exe
fi
[ -f "$binary" ] || die "exécutable introuvable : $binary"

mkdir -p "$output"
binary=$(cd "$(dirname "$binary")" && pwd)/$(basename "$binary")
output=$(cd "$output" && pwd)
# makensis est un programme Windows : il lui faut des chemins Windows.
if command -v cygpath >/dev/null; then
    binary=$(cygpath -w "$binary")
    out=$(cygpath -w "$output/IDEuh-$version-x64-setup.exe")
else
    out=$output/IDEuh-$version-x64-setup.exe
fi

# `-D` et non `/D` : Git Bash prendrait ce dernier pour un chemin. -WX : un avertissement arrête.
(cd "$here" && "$makensis" -WX -V2 -INPUTCHARSET UTF8 \
    "-DVERSION=$version" "-DVERSIONWITHBUILD=${version%%-*}.0" "-DEXE=$binary" "-DOUTFILE=$out" installer.nsi)
echo "$output/IDEuh-$version-x64-setup.exe"
