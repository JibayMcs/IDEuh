---
description: Écrit la passation de la session (état, décisions, reprise) pour qu'une nouvelle session puisse continuer
argument-hint: "[consignes complémentaires]"
---

Prépare la passation de cette session vers une nouvelle session Claude. Réponds en français.

Documents de ce projet (chemins relatifs à la racine du dépôt) :
- passation : `{handoff}`
- décisions : `{decisions}`

Marche à suivre :

1. Analyse la conversation et l'état ACTUEL du dépôt (`git status`, `git diff`, `git log` récent, fichiers touchés). Ne te fie pas à ta mémoire de la conversation pour l'état du code : le dépôt fait foi.
2. Distingue explicitement :
   - ce qui est réellement implémenté ;
   - ce qui est décidé mais pas implémenté ;
   - ce qui reste à faire ;
   - les hypothèses non vérifiées.
3. Vérifie dans le code (lecture des fichiers, commandes de vérification légères) tout ce que tu comptes affirmer. Ce que tu n'as pas pu vérifier va dans les hypothèses.
4. Crée ou réécris le document de passation `{handoff}` : état de la session et travail à reprendre. Il contient : le dernier objectif, les modifications faites, les fichiers concernés, l'état des tests, les problèmes ouverts et la prochaine action.
5. Crée ou mets à jour le document des décisions `{decisions}` : les décisions durables et leurs justifications. Ne supprime pas celles qui restent pertinentes ; retire ou marque comme obsolètes seulement celles que la session a invalidées.
6. Mets à jour `CLAUDE.md` seulement s'il manque une instruction permanente utile à toute session future ; sinon n'y touche pas.

Règles :
- Ne modifie pas le code métier : tu n'écris que les documents ci-dessus (et `CLAUDE.md` si nécessaire).
- N'invente rien : si une information manque, dis-le.
- Renvoie aux fichiers (`chemin:ligne`) plutôt que de copier du code.
- Crée les dossiers manquants pour les deux documents.

Termine par un prompt de reprise court (quelques lignes) que l'utilisateur pourra coller dans une nouvelle session, ou remplacer par la commande `/ideuh:reprise`.

Consignes complémentaires de l'utilisateur : $ARGUMENTS
