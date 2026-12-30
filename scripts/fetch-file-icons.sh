#!/usr/bin/env bash
# Icônes de fichiers et de dossiers de JetBrains (nouvelle interface « expUI »), licence
# Apache 2.0, copiées depuis intellij-community à un commit figé. Relancer pour mettre à jour
# (changer SHA), puis vérifier native/assets/icons/files/.
# Une icône ajoutée se déclare aussi dans native/src/ui/explorer/icons.rs.
set -euo pipefail
SHA=4eb884634d759f0170ef3e1614822330bf59f949
BASE="https://raw.githubusercontent.com/JetBrains/intellij-community/$SHA"
OUT="$(dirname "$0")/../native/assets/icons/files"
mkdir -p "$OUT"

fetch() { # <chemin dans le dépôt> <nom local>, variantes claire et sombre
  local src=$1 name=$2
  curl -fsSL "$BASE/$src.svg" -o "$OUT/$name.svg"
  # Pas de variante sombre pour quelques icônes : la claire sert aux deux thèmes.
  curl -fsSL "$BASE/${src}_dark.svg" -o "$OUT/${name}_dark.svg" 2>/dev/null || rm -f "$OUT/${name}_dark.svg"
}

for f in css html javaScript typeScript json jsonSchema markdown yaml toml xml xhtml text unknown image archive \
  shell docker gitignore ignored editorConfig java javaClass Csharp c cpp h sql csv properties gradle groovy \
  config font vue graphql http jupyter patch swiftLang terraform manifest sourceMap binaryData perl rst \
  microsoftWindows regexp; do
  fetch "platform/icons/src/expui/fileTypes/$f" "$f"
done
for f in rust kotlin python go ruby scala; do
  fetch "platform/icons/src/language/$f" "$f"
done
fetch "platform/icons/src/expui/language/php" php
fetch "plugins/kotlin/base/resources/resources/org/jetbrains/kotlin/idea/icons/wizard/react" react
for f in folder sourceRoot testRoot resourcesRoot excludeRoot folderGithub libraryFolder webFolder logFolder; do
  fetch "platform/icons/src/expui/nodes/$f" "$f"
done
echo "$(ls "$OUT" | wc -l) icônes dans $OUT"
