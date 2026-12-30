#!/usr/bin/env bash
# Construit IDEuh-{version}-x86_64.AppImage pour l'application native, sans Tauri ni npm.
# En local comme en CI (Ubuntu 22.04). Ne signe rien. Voir native/README.md.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage : build-appimage.sh [--binary CHEMIN] [--version X.Y.Z] [--output DOSSIER]

  --binary CHEMIN   binaire ideuh-native déjà construit (sinon : cargo build --release)
  --version X.Y.Z   version du nom du fichier (sinon : src-tauri/tauri.conf.json)
  --output DOSSIER  dossier de sortie (sinon : native/target/appimage)

IDEUH_APPIMAGE_CACHE : cache des outils (sinon ~/.cache/ideuh-appimage).
EOF
}

die() {
    echo "build-appimage : $*" >&2
    exit 1
}

# Outils externes : versions épinglées et empreintes. Changer les deux ensemble.
APPIMAGETOOL_URL=https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage
APPIMAGETOOL_SHA256=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
RUNTIME_URL=https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
PATCHELF_URL=https://github.com/NixOS/patchelf/releases/download/0.18.0/patchelf-0.18.0-x86_64.tar.gz
PATCHELF_SHA256=ce84f2447fb7a8679e58bc54a20dc2b01b37b5802e12c57eece772a6f14bf3f0

APP_ID=fr.jibaymcs.ideuh
BIN=ideuh-native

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

[ "$(uname -m)" = x86_64 ] || die "seul x86_64 est pris en charge"
for tool in curl sha256sum tar file ldd; do
    command -v "$tool" >/dev/null || die "outil manquant : $tool"
done

here=$(cd "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")" && pwd)
native=$(cd "$here/../.." && pwd)
repo=$(cd "$native/.." && pwd)

if [ -z "$version" ]; then
    version=$(sed -n 's/^  "version": *"\([^"]*\)".*/\1/p' "$repo/src-tauri/tauri.conf.json")
fi
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+([.+-][0-9A-Za-z.+-]+)?$ ]] || die "version invalide : « $version »"

output=$(realpath -m "${output:-$native/target/appimage}")
cache=$(realpath -m "${IDEUH_APPIMAGE_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/ideuh-appimage}")
case "$cache/" in
"$repo"/*) die "le cache des outils doit être hors du dépôt : $cache" ;;
esac

if [ -z "$binary" ]; then
    # Depuis native/ : rustup y lit rust-toolchain.toml.
    (cd "$native" && cargo build --release --locked --bin "$BIN")
    target=$(cd "$native" && cargo metadata --format-version 1 --no-deps |
        sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
    binary=$target/release/$BIN
fi
[ -f "$binary" ] || die "binaire introuvable : $binary"
file -Lb "$binary" | grep -q '^ELF 64-bit.*x86-64' || die "pas un binaire Linux x86_64 : $binary"

# Télécharge dans le cache (nom lié à l'empreinte) et vérifie à chaque usage.
fetch() { # url sha256 nom
    local dest="$cache/$2-$3" tmp
    if [ ! -f "$dest" ]; then
        tmp=$(mktemp "$cache/.telechargement.XXXXXX")
        curl -fsSL --retry 3 -o "$tmp" "$1" || {
            rm -f "$tmp"
            die "téléchargement impossible : $1"
        }
        mv "$tmp" "$dest"
    fi
    echo "$2  $dest" | sha256sum --check --status || {
        rm -f "$dest"
        die "empreinte sha256 inattendue pour $1 (fichier retiré du cache)"
    }
    chmod +x "$dest"
    echo "$dest"
}

mkdir -p "$cache"
appimagetool=$(fetch "$APPIMAGETOOL_URL" "$APPIMAGETOOL_SHA256" appimagetool)
runtime=$(fetch "$RUNTIME_URL" "$RUNTIME_SHA256" runtime)
patchelf_archive=$(fetch "$PATCHELF_URL" "$PATCHELF_SHA256" patchelf.tar.gz)

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/patchelf"
tar -xzf "$patchelf_archive" -C "$work/patchelf" ./bin/patchelf
patchelf=$work/patchelf/bin/patchelf

appdir=$work/IDEuh.AppDir
install -Dm755 "$binary" "$appdir/usr/bin/$BIN"
# Les bibliothèques embarquées sont trouvées par le binaire lui-même (DT_RPATH, qui vaut aussi
# pour leurs propres dépendances) : l'AppImage ne pose aucun LD_LIBRARY_PATH, rien ne peut donc
# fuir vers les programmes lancés par IDEuh.
"$patchelf" --force-rpath --set-rpath '$ORIGIN/../lib' "$appdir/usr/bin/$BIN"

# Fournies par le système : glibc et le compilateur, pilotes graphiques et libvulkan, serveur
# d'affichage, polices (leur configuration est celle de la machine).
from_system() {
    case "$1" in
    ld-linux* | libc.so.* | libm.so.* | libdl.so.* | libpthread.so.* | librt.so.* | \
        libresolv.so.* | libutil.so.* | libgcc_s.so.* | libstdc++.so.* | \
        libvulkan.so.* | libGL*.so.* | libEGL*.so.* | libdrm*.so.* | libgbm.so.* | \
        libwayland-*.so.* | libX11.so.* | libX11-xcb.so.* | libxcb.so.* | \
        libfontconfig.so.* | libfreetype.so.* | libz.so.*) return 0 ;;
    *) return 1 ;;
    esac
}
# Embarquées : absentes d'une partie des bureaux. Toute autre dépendance arrête la construction,
# à classer ici après examen.
to_bundle() {
    case "$1" in
    libxkbcommon.so.* | libxkbcommon-x11.so.* | libxcb-xkb.so.*) return 0 ;;
    *) return 1 ;;
    esac
}

resolved=$(env -u LD_LIBRARY_PATH ldd "$binary")
grep -q 'not found' <<<"$resolved" && die "bibliothèques introuvables sur cette machine :
$(grep 'not found' <<<"$resolved")"

bundle() { # fichier ELF dont examiner les dépendances directes
    local name path
    for name in $("$patchelf" --print-needed "$1"); do
        from_system "$name" && continue
        to_bundle "$name" || die "dépendance non classée : $name (voir from_system et to_bundle)"
        [ -e "$appdir/usr/lib/$name" ] && continue
        path=$(awk -v n="$name" '$1 == n && $2 == "=>" { print $3; exit }' <<<"$resolved")
        [ -n "$path" ] || die "$name : chemin inconnu"
        install -Dm644 "$(readlink -f "$path")" "$appdir/usr/lib/$name"
        licence "$path"
        bundle "$appdir/usr/lib/$name"
    done
}
# Notice de licence du paquet Debian d'une bibliothèque embarquée.
licence() {
    command -v dpkg-query >/dev/null || return 0
    local package
    package=$(dpkg-query -S "*/$(basename "$(readlink -f "$1")")" 2>/dev/null | head -n1 | cut -d: -f1) || return 0
    [ -n "$package" ] && [ -f "/usr/share/doc/$package/copyright" ] || return 0
    install -Dm644 "/usr/share/doc/$package/copyright" "$appdir/usr/share/doc/$package/copyright"
}
bundle "$appdir/usr/bin/$BIN"

# Lien, et non script : aucun environnement modifié, arguments (%F) transmis tels quels. Le
# runtime pose APPIMAGE (mise à jour), APPDIR, ARGV0 et OWD, que le cœur retire des enfants.
ln -s "usr/bin/$BIN" "$appdir/AppRun"

desktop=$here/$APP_ID.desktop
command -v desktop-file-validate >/dev/null && desktop-file-validate "$desktop"
install -Dm644 "$desktop" "$appdir/usr/share/applications/$APP_ID.desktop"
ln -s "usr/share/applications/$APP_ID.desktop" "$appdir/$APP_ID.desktop"
for size in 32 64 128 256 512; do
    install -Dm644 "$native/packaging/icons/${size}x$size.png" \
        "$appdir/usr/share/icons/hicolor/${size}x$size/apps/$APP_ID.png"
done
ln -s "usr/share/icons/hicolor/256x256/apps/$APP_ID.png" "$appdir/$APP_ID.png"
ln -s "$APP_ID.png" "$appdir/.DirIcon"

mkdir -p "$output"
image=$output/IDEuh-$version-x86_64.AppImage
# APPIMAGE_EXTRACT_AND_RUN : appimagetool tourne sans FUSE (runners de CI, conteneurs).
ARCH=x86_64 VERSION=$version APPIMAGE_EXTRACT_AND_RUN=1 \
    "$appimagetool" --no-appstream --runtime-file "$runtime" "$appdir" "$work/image"
chmod 755 "$work/image"
mv "$work/image" "$image"

glibc=$(grep -ao 'GLIBC_2\.[0-9]*' "$appdir/usr/bin/$BIN" | sort -uV | tail -n1)
echo
echo "AppImage : $image"
echo "Bibliothèques embarquées : $(ls "$appdir/usr/lib" 2>/dev/null | tr '\n' ' ')"
echo "glibc minimale : ${glibc#GLIBC_}"
