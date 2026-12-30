#!/usr/bin/env bash
# Signe les fichiers d'une release pour la mise à jour intégrée : FICHIER -> FICHIER.sig, au format
# de `tauri signer sign` (signature minisign préhachée, encodée en base64), que vérifient le plugin
# de Tauri (versions 0.4.x) et le cœur (crates/ideuh-core/src/updater.rs). Linux x86_64, sans npm.
# Chaque signature est aussitôt revérifiée avec la clé publique de l'application : une clé privée
# qui ne lui correspond pas arrête tout.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage : sign-release.sh --version X.Y.Z[-beta.N] FICHIER...

  TAURI_SIGNING_PRIVATE_KEY           clé privée (fichier de `tauri signer generate`, en base64)
  TAURI_SIGNING_PRIVATE_KEY_PASSWORD  son mot de passe
  IDEUH_UPDATE_PUBKEY                 essais seulement : clé publique (en base64) à la place de
                                      celle de crates/ideuh-core/tests/contracts/updater.json
EOF
}

die() {
    echo "sign-release : $*" >&2
    exit 1
}

# Signataire officiel, binaire statique : version et empreinte à changer ensemble.
MINISIGN_URL=https://github.com/jedisct1/minisign/releases/download/0.12/minisign-0.12-linux.tar.gz
MINISIGN_SHA256=9a599b48ba6eb7b1e80f12f36b94ceca7c00b7a5173c95c3efc88d9822957e73

version=
files=()
while [ $# -gt 0 ]; do
    case "$1" in
    --version)
        [ $# -ge 2 ] || die "--version attend une valeur"
        version=$2
        shift 2
        ;;
    -h | --help)
        usage
        exit 0
        ;;
    -*) die "argument inconnu : $1 (voir --help)" ;;
    *)
        files+=("$1")
        shift
        ;;
    esac
done
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-beta\.[0-9]+)?$ ]] || die "version invalide : « $version »"
[ ${#files[@]} -gt 0 ] || die "aucun fichier à signer"
for file in "${files[@]}"; do
    [ -f "$file" ] || die "fichier introuvable : $file"
done
[ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ] || die "TAURI_SIGNING_PRIVATE_KEY est vide"

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
# La clé de l'application est celle de l'instantané, que les tests comparent à celle compilée.
pubkey=${IDEUH_UPDATE_PUBKEY:-$(sed -n '/"cle_publique"/,/}/s/.*"base64": *"\([^"]*\)".*/\1/p' "$repo/crates/ideuh-core/tests/contracts/updater.json")}
[ -n "$pubkey" ] || die "clé publique introuvable"

# La clé privée n'est écrite que dans ce dossier, lisible de nous seuls et supprimé à la sortie.
umask 077
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

curl -fsSL --retry 3 -o "$work/minisign.tar.gz" "$MINISIGN_URL" || die "téléchargement de minisign impossible"
echo "$MINISIGN_SHA256  $work/minisign.tar.gz" | sha256sum --check --status || die "empreinte de minisign inattendue"
tar -xzf "$work/minisign.tar.gz" -C "$work" minisign-linux/x86_64/minisign 2>/dev/null || die "archive de minisign illisible"
minisign=$work/minisign-linux/x86_64/minisign
chmod 700 "$minisign"

printf '%s' "$pubkey" | base64 -d >"$work/key.pub" || die "clé publique illisible"
# Jamais en argument d'un programme externe (visible dans la liste des processus) ni à l'écran.
printf '%s' "$TAURI_SIGNING_PRIVATE_KEY" | base64 -d >"$work/key" 2>/dev/null ||
    die "TAURI_SIGNING_PRIVATE_KEY n'est pas en base64"

for file in "${files[@]}"; do
    # `version:` : le cœur et le plugin refusent alors une annonce d'une autre version.
    comment=$(printf 'timestamp:%s\tfile:%s\tversion:%s' "$(date +%s)" "$(basename "$file")" "$version")
    # Le mot de passe est lu sur l'entrée standard (`printf` est interne au shell).
    printf '%s\n' "${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}" |
        "$minisign" -S -s "$work/key" -m "$file" -x "$work/sig" \
            -c "signature from tauri secret key" -t "$comment" >/dev/null ||
        die "signature de $(basename "$file") impossible (clé ou mot de passe)"
    "$minisign" -V -q -p "$work/key.pub" -m "$file" -x "$work/sig" ||
        die "la clé privée ne correspond pas à la clé publique de l'application"
    base64 -w0 "$work/sig" >"$work/sig.b64"
    install -m644 "$work/sig.b64" "$file.sig"
    rm -f "$work/sig" "$work/sig.b64"
    echo "Signé : $file.sig"
done
