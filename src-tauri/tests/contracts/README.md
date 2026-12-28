# Contrats de la migration Rust native

Ce dossier fige, par des tests, les protocoles qu'IDEuh doit garder à l'identique pendant la
réécriture en Rust natif : une version future doit passer les mêmes exemples sans changer
une ligne de ces fichiers.

## Hooks

Claude Code appelle `ideuh --hook` à chaque événement de hook. Le relais lit l'événement sur
stdin, décide d'une éventuelle permission (stdout), et transmet l'événement à l'instance d'IDEuh
par le socket Unix dont le chemin est dans `IDEUH_HOOK_SOCKET`.

Fichiers :

- `hooks/<cas>.json` : un exemple par cas, avec les champs suivants.
  - `description` : ce que le cas figé.
  - `env` (facultatif) : variables d'environnement de la session (`IDEUH_DENY_PATHS`,
    `IDEUH_ALLOW_MCP`). Les autres variables du protocole sont retirées avant chaque cas.
  - `stdin` : l'entrée envoyée par Claude Code au hook.
  - `socket` : la ligne JSON attendue sur le socket, ou `null` si rien ne doit être envoyé.
  - `stdout` : la ligne JSON attendue sur stdout (décision de permission), ou `null` si stdout
    doit rester vide.
  - `exit_code` : le code de retour attendu, toujours `0` (un hook ne bloque jamais Claude).
- `../hooks_contract.rs` : le test qui lance le binaire `ideuh --hook` pour chaque exemple et
  compare le socket, stdout et le code de retour. Il lance aussi les cas de socket absent et de
  socket muet.

Règles figées :

- Chaque événement suivi (`SessionStart`, `UserPromptSubmit`, `PreToolUse`, `Notification`,
  `Stop`, `SessionEnd`) a au moins un exemple. Le test échoue si l'un manque.
- Le message du socket est une ligne JSON, terminée par un saut de ligne, avec les clés
  `sessionId`, `event`, et `message` et `notificationType` seulement quand Claude les fournit.
- La décision sur stdout est une ligne JSON `hookSpecificOutput` (`permissionDecision` `deny`
  pour une écriture dans un fichier verrouillé, `allow` pour un outil MCP en agent de tâche).
  Sans décision, stdout est vide : Claude l'ajouterait au contexte pour certains événements.
- Une écriture verrouillée envoie quand même son événement `PreToolUse` à IDEuh.
- Socket absent, socket écouté mais muet, ou message plus gros que les tampons du noyau :
  le relais sort en succès en moins de dix secondes (son délai d'écriture est d'une seconde).
  Il ne doit jamais bloquer Claude Code.

Ajouter un cas : créer un fichier `hooks/<cas>.json` ; si la sortie change, c'est un changement
de protocole, à faire en connaissance de cause et à reporter dans les deux implémentations.
