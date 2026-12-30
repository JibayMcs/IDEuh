#!/usr/bin/env bash
# Prépare une release : met la version à jour partout, commite et pose le tag vX.Y.Z.
# Usage : scripts/release.sh 1.0.0   (ou 1.0.0-beta.1, publiée en préversion)
# puis git push --follow-tags : la CI construit, signe et publie. Sans node.
set -euo pipefail

die() {
    echo "release : $*" >&2
    exit 1
}

version=${1:-}
number='(0|[1-9][0-9]*)'
[[ $# -eq 1 && $version =~ ^$number\.$number\.$number(-beta\.$number)?$ ]] ||
    die "usage : scripts/release.sh <version>   (ex. 1.0.0 ou 1.0.0-beta.1)"

cd "$(dirname "${BASH_SOURCE[0]}")/.."
[ -z "$(git status --porcelain)" ] ||
    die "des modifications ne sont pas commitées : committer ou mettre de côté avant la release."
git rev-parse -q --verify "refs/tags/v$version" >/dev/null && die "le tag v$version existe déjà"

manifests=(src-tauri/Cargo.toml crates/ideuh-core/Cargo.toml native/Cargo.toml)
files=(package.json package-lock.json src-tauri/tauri.conf.json Cargo.lock native/Cargo.lock "${manifests[@]}")

# L'arbre était propre : en cas d'échec avant le commit, tout est remis en état.
restore() {
    git restore --staged --worktree -- "${files[@]}" && echo "release : fichiers remis en état" >&2
}
trap restore EXIT

# Remplace dans un fichier la première ligne qui correspond au motif.
first_line() { # fichier motif remplacement
    sed -i "0,/$2/s//$3/" "$1"
    grep -qF "$version" "$1" || die "version non écrite dans $1"
}
first_line package.json '^  "version": "[^"]*"' "  \"version\": \"$version\""
first_line src-tauri/tauri.conf.json '^  "version": "[^"]*"' "  \"version\": \"$version\""
# Les crates ont toutes la version de l'application.
for manifest in "${manifests[@]}"; do
    first_line "$manifest" '^version = "[^"]*"' "version = \"$version\""
done

# package-lock.json : les deux versions de l'application précèdent celles des dépendances.
lock=$(mktemp)
awk -v version="$version" '
    /"node_modules\// { done = 1 }
    !done && /^ *"version": "/ { sub(/"version": "[^"]*"/, "\"version\": \"" version "\""); count++ }
    { print }
    END { exit count != 2 }
' package-lock.json >"$lock" || { rm -f "$lock"; die "package-lock.json : format inattendu"; }
cat "$lock" >package-lock.json
rm -f "$lock"

# Les deux Cargo.lock (native/ a le sien, et sa version de Rust).
cargo update --workspace --offline --quiet
(cd native && cargo update --workspace --offline --quiet)
for cargo_lock in Cargo.lock native/Cargo.lock; do
    grep -A1 '^name = "ideuh-core"$' "$cargo_lock" | grep -qxF "version = \"$version\"" ||
        die "version non écrite dans $cargo_lock"
done

git add -- "${files[@]}"
git commit -q -m "Version $version"
trap - EXIT
git tag -a "v$version" -m "IDEuh $version"
printf '\nVersion %s prête. Publier : git push --follow-tags\n' "$version"
