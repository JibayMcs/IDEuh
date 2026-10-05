# IDEuh

Workbench de développement léger : **éditeur + Git + terminal + Claude Code**, inspiré de l'ergonomie JetBrains sans en avoir le poids.

```
┌──────────────┬───────────────────────────┬──────────────────┐
│ Changes      │                           │  Claude Code     │
│ Files        │   Éditeur / Diff (Monaco) │  (vrai `claude`  │
│ Conversations│                           │   dans un PTY)   │
├──────────────┴───────────────────────────┴──────────────────┤
│ Terminal (shell utilisateur dans un PTY)                     │
└──────────────────────────────────────────────────────────────┘
```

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
| `Alt+1` / `Alt+2` / `Alt+3` (`Alt+F12`) | Explorateur / Claude / Terminal |
| `Ctrl+P` | Rechercher un fichier (sans requête : fichiers récents) |
| `Ctrl+S` | Enregistrer |
| `Ctrl+W` | Fermer l'onglet |
| `Ctrl+O` | Ouvrir un dossier |
| `Ctrl+,` | Préférences |
| `Ctrl+Maj+N` | Nouvelle conversation Claude |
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
- **`src/`** (TypeScript, SolidJS) : l'interface. Monaco pour l'éditeur et le diff, xterm.js pour les terminaux.

## Conversations Claude

À l'ouverture d'un projet, IDEuh crée `.conversations/index.json` et l'exclut de Git via `.git/info/exclude` (local, aucun fichier versionné modifié).

- **Nouvelle conversation** : IDEuh génère l'UUID et lance `claude --session-id <uuid>`, ce qui permet de connaître l'identifiant immédiatement.
- **Reprise** : `claude --resume <uuid>` dès que Claude a écrit un transcript.
- **Titres** : lus dans les transcripts de Claude (`~/.claude/projects/<chemin-encodé>/<uuid>.jsonl`) : titre `/rename` > titre généré par Claude > premier prompt. Un titre donné dans IDEuh (double-clic) est prioritaire.
- Les sessions lancées hors d'IDEuh (ex. `claude` dans un terminal) apparaissent aussi, en italique.
- Le stockage interne de Claude n'est jamais modifié, seulement lu.

Le binaire `claude` est cherché dans le `PATH`, puis dans `~/.local/bin`, `~/.claude/local`… La variable `IDEUH_CLAUDE_BIN` permet de forcer un chemin.

## Dépannage

- **Terminal lent ou rendu cassé** : le rendu WebGL de xterm peut poser problème sous WebKitGTK. Désactiver `terminal.webgl` dans les préférences.
- **Comportement étrange d'un programme dans un terminal** : lancer avec `IDEUH_TRACE_PTY=1` pour afficher sur la sortie d'erreur tout ce qu'IDEuh envoie aux process.
