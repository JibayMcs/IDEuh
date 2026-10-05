# Idéeuh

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
npm run tauri build                       # paquets .deb / .AppImage
```

## Raccourcis

| Raccourci | Action |
|---|---|
| `Alt+1` / `Alt+2` / `Alt+3` (`Alt+F12`) | Explorateur / Claude / Terminal |
| `Ctrl+S` | Enregistrer |
| `Ctrl+W` | Fermer l'onglet |
| `Ctrl+O` | Ouvrir un dossier |
| `Ctrl+Maj+N` | Nouvelle conversation Claude |
| `Ctrl+Maj+C` / `Ctrl+Maj+V` | Copier / coller dans un terminal |

Les raccourcis `Ctrl+…` sont ignorés quand le focus est dans un terminal (`Ctrl+S`, `Ctrl+W` y ont déjà un sens).

## Architecture

- **`src-tauri/`** (Rust, Tauri 2) : tout ce qui touche au système.
  - `pty.rs` : pseudo-terminaux (`portable-pty`), sortie streamée via un `Channel` Tauri, décodage UTF-8 en flux.
  - `git.rs` : statut et contenu HEAD (`git2`), pour la liste des changements et les diffs.
  - `fs.rs` : lecture de dossiers (avec détection des fichiers ignorés), lecture/écriture de fichiers.
  - `project.rs` : ouverture de projet, watchers (`notify`), projets récents.
  - `conversations.rs` : registre `.conversations/` et lecture des transcripts Claude.
- **`src/`** (TypeScript, SolidJS) : l'interface. Monaco pour l'éditeur et le diff, xterm.js pour les terminaux.

## Conversations Claude

À l'ouverture d'un projet, Idéeuh crée `.conversations/index.json` et l'exclut de Git via `.git/info/exclude` (local, aucun fichier versionné modifié).

- **Nouvelle conversation** : Idéeuh génère l'UUID et lance `claude --session-id <uuid>`, ce qui permet de connaître l'identifiant immédiatement.
- **Reprise** : `claude --resume <uuid>` dès que Claude a écrit un transcript.
- **Titres** : lus dans les transcripts de Claude (`~/.claude/projects/<chemin-encodé>/<uuid>.jsonl`) : titre `/rename` > titre généré par Claude > premier prompt. Un titre donné dans Idéeuh (double-clic) est prioritaire.
- Les sessions lancées hors d'Idéeuh (ex. `claude` dans un terminal) apparaissent aussi, en italique.
- Le stockage interne de Claude n'est jamais modifié, seulement lu.

Le binaire `claude` est cherché dans le `PATH`, puis dans `~/.local/bin`, `~/.claude/local`… La variable `IDEEUH_CLAUDE_BIN` permet de forcer un chemin.

## Dépannage

- **Terminal lent ou rendu cassé** : le rendu WebGL de xterm peut poser problème sous WebKitGTK. Pour forcer le rendu DOM, exécuter `localStorage.setItem("ideeuh.webgl", "off")` dans la console (clic droit > Inspecter en dev), puis recharger.
