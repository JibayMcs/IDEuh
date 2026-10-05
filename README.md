# IDEuh

Workbench de développement léger : **éditeur + Git + terminal + Claude Code**, inspiré de l'ergonomie JetBrains sans en avoir le poids.

```
┌──────────────┬───────────────────────────┬──────────────────┐
│ Files        │                           │ Claude  [onglets]│
│              │   Éditeur / Diff (Monaco) │ ▾ Conversations  │
│──────────────│                           │ (vrai `claude`   │
│ Changes      │                           │   dans un PTY)   │
├──────────────┴───────────────────────────┴──────────────────┤
│ Terminal  [onglets]                                          │
└──────────────────────────────────────────────────────────────┘
```

Disposition par défaut : chaque panneau (Files, Changes, Claude, Terminal) se **déplace en glissant sa barre** vers la zone gauche, droite ou basse, à la position voulue, et se **replie** d'un clic sur son titre. Les onglets (éditeur, sessions Claude, terminaux) se réordonnent au glisser. Toutes les barres ont la même hauteur.

## Lancer

Prérequis Linux : `webkit2gtk-4.1`, `libsoup-3.0` (voir [prérequis Tauri](https://v2.tauri.app/start/prerequisites/)).

```bash
npm install
npm run tauri dev                         # rouvre le dernier projet
npm run tauri dev -- -- ~/mon/projet      # ouvre un dossier précis
npm run tauri build -- --bundles deb     # paquet .deb (~6 Mo) dans src-tauri/target/release/bundle/deb/
```

## Raccourcis

| Raccourci | Action |
|---|---|
| `Alt+1` / `Alt+2` / `Alt+3` (`Alt+F12`) | Afficher / replier Files, Claude, Terminal (où qu'ils soient) |
| `Ctrl+P` | Rechercher un fichier (sans requête : fichiers récents) |
| `Ctrl+S` | Enregistrer |
| `Ctrl+W` | Fermer l'onglet |
| `Ctrl+O` | Ouvrir un dossier |
| `Ctrl+,` | Préférences |
| `Ctrl+Maj+N` | Nouvelle conversation Claude |
| `Ctrl+Alt+K` | Envoyer la sélection (ou le fichier) à Claude |
| `Ctrl+Maj+T` | Nouveau terminal |
| `Ctrl+Maj+C` / `Ctrl+Maj+V` | Copier / coller dans un terminal |

Les raccourcis `Ctrl+…` sont ignorés quand le focus est dans un terminal (`Ctrl+S`, `Ctrl+W`, `Ctrl+P` y ont déjà un sens).
Clic droit dans l'explorateur : créer, renommer, supprimer (vers la corbeille), copier le chemin.

## Réglages

`~/.config/ideuh/settings.toml`, documenté clé par clé, rechargé à chaud quand on l'édite à la main. Aussi éditable depuis l'écran Préférences (`Ctrl+,`) : thème (sombre, clair, système), polices, shell, rendu WebGL des terminaux, binaire `claude`, exclusions du watcher.

## Sécurité et bypass

Par défaut, les commandes fichiers sont limitées au projet ouvert (et au dossier des réglages) ; les sessions Claude demandent les permissions normalement.

Le switch **Protégé / Bypass** de la barre de titre lève toutes les restrictions : accès aux fichiers hors du projet, et nouvelles sessions Claude lancées avec `--permission-mode bypassPermissions --allow-dangerously-skip-permissions`. Les sessions déjà ouvertes affichent un bandeau pour être relancées dans le nouveau mode (même conversation, via `--resume`).

## Session

À la réouverture d'un projet, IDEuh restaure les onglets, les conversations Claude ouvertes (lancées seulement au premier affichage), les terminaux et les dossiers dépliés.

## Architecture

- **`src-tauri/`** (Rust, Tauri 2) : tout ce qui touche au système.
  - `pty.rs` : pseudo-terminaux (`portable-pty`), sortie streamée via un `Channel` Tauri, décodage UTF-8 en flux.
  - `git.rs` : statut et contenu HEAD (`git2`), pour la liste des changements et les diffs.
  - `fs.rs` : lecture de dossiers (avec détection des fichiers ignorés), lecture/écriture de fichiers.
  - `project.rs` : ouverture de projet, watchers (`notify`), projets récents.
  - `settings.rs` : réglages TOML, rechargement à chaud.
  - `guard.rs` : garde-fou des chemins (projet ouvert uniquement, sauf bypass).
  - `conversations.rs` : registre `.conversations/` et lecture des transcripts Claude.
  - `hooks.rs` : état des sessions Claude via les hooks (socket local + relais `ideuh --hook`).
  - `review.rs` : fichiers modifiés par une conversation et leur état avant celle-ci.
- **`src/`** (TypeScript, SolidJS) : l'interface. Monaco pour l'éditeur et le diff, xterm.js pour les terminaux.
  - `components/Dock.tsx` : zones et panneaux déplaçables. Le contenu de chaque panneau est créé une seule fois puis déplacé dans le DOM : les sessions Claude et les terminaux survivent aux déplacements.
  - `lib/drag.ts` : glisser-déposer aux événements pointeur (le drag-and-drop HTML5 est peu fiable sous WebKitGTK).

## Conversations Claude

À l'ouverture d'un projet, IDEuh crée `.conversations/index.json` et l'exclut de Git via `.git/info/exclude` (local, aucun fichier versionné modifié).

- **Nouvelle conversation** : IDEuh génère l'UUID et lance `claude --session-id <uuid>`, ce qui permet de connaître l'identifiant immédiatement.
- **Reprise** : `claude --resume <uuid>` dès que Claude a écrit un transcript.
- **Titres** : lus dans les transcripts de Claude (`~/.claude/projects/<chemin-encodé>/<uuid>.jsonl`) : titre `/rename` > titre généré par Claude > premier prompt. Un titre donné dans IDEuh (double-clic) est prioritaire.
- Les sessions lancées hors d'IDEuh (ex. `claude` dans un terminal) apparaissent aussi, en italique.
- Le stockage interne de Claude n'est jamais modifié, seulement lu.

### Intégration

- **État des sessions** : les sessions lancées par IDEuh reçoivent, via `--settings`, des hooks (`SessionStart`, `UserPromptSubmit`, `PreToolUse`, `Notification`, `Stop`, `SessionEnd`) qui exécutent `ideuh --hook`. Ce relais transmet l'événement à l'application par un socket Unix local (`$XDG_RUNTIME_DIR/ideuh-<pid>.sock`). Pastille sur les onglets et dans la liste : rouage = travaille, orange = attend une réponse, vert = au repos. La fenêtre est signalée quand Claude attend alors qu'elle est en arrière-plan. Ces hooks s'ajoutent à ceux de l'utilisateur, qui restent actifs.
- **Envoyer à Claude** (clic droit ou `Ctrl+Alt+K` dans l'éditeur, clic droit dans l'explorateur) : insère `@fichier#L10-20` dans la session active, ou en crée une et l'envoie dès qu'elle est prête.
- **Conversations** : liste repliable en haut du panneau Claude.
- **Fichiers modifiés par une conversation** : chevron ▸ devant chaque conversation. Un clic ouvre le diff « avant la conversation / maintenant », reconstitué à partir des sauvegardes de Claude (`~/.claude/file-history/`). Le bouton ✳ de « Changes » filtre la liste sur la conversation active.
- Les variables d'environnement qui identifient un Claude parent (`CLAUDECODE`, `CLAUDE_CODE_SESSION_ID`…) sont retirées des terminaux : sans ça, un IDEuh lancé depuis une session Claude ouvrirait des sessions qui n'enregistrent pas leur transcript.

Le binaire `claude` est cherché dans le `PATH`, puis dans `~/.local/bin`, `~/.claude/local`… La variable `IDEUH_CLAUDE_BIN` permet de forcer un chemin.

## Dépannage

- **Terminal lent ou rendu cassé** : le rendu WebGL de xterm peut poser problème sous WebKitGTK. Désactiver `terminal.webgl` dans les préférences.
- **Comportement étrange d'un programme dans un terminal** : lancer avec `IDEUH_TRACE_PTY=1` pour afficher sur la sortie d'erreur tout ce qu'IDEuh envoie aux process.
