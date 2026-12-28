---
description: Reprend le travail d'une session précédente à partir de CLAUDE.md et des documents de passation
argument-hint: "[précisions]"
---

Reprends le travail d'une session précédente. Réponds en français.

Documents de ce projet (chemins relatifs à la racine du dépôt) :
- passation : `{handoff}`
- décisions : `{decisions}`

Marche à suivre :

1. Lis `CLAUDE.md`, puis `{handoff}` et `{decisions}`. Si un document manque, dis-le et travaille avec ce qui existe.
2. Confronte-les à l'état réel du dépôt (`git status`, `git log` récent, fichiers cités). Signale toute incohérence : fichier disparu, travail annoncé mais absent, décision contredite par le code, état des tests différent.
3. Présente en quelques lignes : où en est le travail, ce qui est décidé, les problèmes ouverts, puis la prochaine étape que tu proposes.
4. Ne modifie rien avant l'accord de l'utilisateur.

Précisions de l'utilisateur : $ARGUMENTS
