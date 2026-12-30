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
npm run tauri build -- --bundles deb     # paquet .deb (~6 Mo) dans target/release/bundle/deb/
npm run tauri build -- --bundles appimage  # AppImage (WebKitGTK embarqué) dans target/release/bundle/appimage/
```

### Windows

Prérequis : Windows 10 (1803) ou plus récent, [Build Tools de Visual Studio](https://visualstudio.microsoft.com/fr/visual-cpp-build-tools/) (« Développement Desktop en C++ »), WebView2 (fourni avec Windows 11), Rust, Node.js et [Git pour Windows](https://git-scm.com/download/win), dont le bash sert aussi à Claude Code.

```powershell
npm install
npm run tauri dev
npm run tauri build -- --bundles nsis    # installateur .exe dans target\release\bundle\nsis\
```

Différences avec Linux (tout est isolé dans `crates/ideuh-core/src/platform.rs` et `src/lib/platform.ts`) :

- Chemins : le backend les envoie à l'interface avec des `/` (`C:/Users/moi/projet/src/a.rs`), comme Claude Code les écrit dans `~/.claude.json`.
- Réglages dans `%APPDATA%\ideuh\` (`settings.toml`, `layout.json`), boîte à outils dans `%LOCALAPPDATA%\ideuh\toolchain\` (versions Windows des serveurs et runtimes, mêmes versions qu'ailleurs).
- Terminaux : PowerShell 7 (`pwsh`) s'il est installé, sinon Windows PowerShell ; un autre shell se règle dans les Préférences.
- Gates, `setup` des worktrees et commandes `sh` : bash de Git pour Windows (`CLAUDE_CODE_GIT_BASH_PATH`, sinon à côté de `git.exe`).
- Processus (agents, serveurs de langage, débogueurs) arrêtés avec tous leurs descendants par `taskkill /T` ; ressources de la machine lues par les API du système (pas de charge moyenne).
- Le bac à sable de Claude Code (autonomie « auto » des graphes) n'existe pas sous Windows : choisir « bypass ».

## Publier une version

```bash
scripts/release.sh 1.0.0  # version mise à jour partout, commit « Version 1.0.0 » et tag v1.0.0
git push --follow-tags    # la CI construit, signe et publie la version native dans les Releases
```

Le script (bash, sans node) refuse un arbre modifié, un tag existant ou une version d'un autre format que `X.Y.Z` ou `X.Y.Z-beta.N`. Il change la version des deux applications, `native/Cargo.toml` et `native/Cargo.lock` compris. Il lui faut cargo et les dépendances déjà en cache (`--offline`).

La CI de release (`.github/workflows/release.yml`) publie la **version native** : `IDEuh-<version>-x86_64.AppImage` (construite sur Ubuntu 22.04, pour sa glibc ancienne), l'installateur `IDEuh-<version>-x64-setup.exe` (NSIS, par utilisateur), leurs signatures `.sig` et `SHA256SUMS`, avec des notes tirées des commits. La release reste un brouillon, que le serveur de mises à jour ignore, jusqu'à ce que ces cinq fichiers y soient. Elle refuse un tag qui ne correspond pas à la version, et ne modifie jamais une release déjà publiée. Une bêta est publiée en préversion : le serveur ne la propose pas tant que `INCLUDE_PRERELEASES` vaut `false`. Lancée à la main depuis l'onglet Actions, elle construit et signe sans rien publier (artefacts du run).

### Mises à jour automatiques

Le dépôt étant privé, les releases sont servies par `https://ideuh.jibaymcs.fr` (dépôt `service-developpement/ideuh-backend`, hébergé sur Dokploy), qui exige une clé d'accès. IDEuh cherche une nouvelle version au démarrage puis toutes les six heures (`crates/ideuh-core/src/updater.rs`) ; la version courante s'affiche dans la barre de titre, devient « Mise à jour X.Y.Z » quand il y en a une, et l'installation (téléchargement, vérification de la signature, remplacement de l'AppImage, redémarrage) se fait à la demande.

- **Signature** : la CI signe l'AppImage et l'installateur avec `scripts/sign-release.sh` (binaire officiel `minisign`, épinglé par empreinte), au format de `tauri signer sign`, que vérifient les versions 0.4.x (plugin de Tauri) comme la version native ; la signature porte la version. Une release sans signature n'est pas proposée. Clé publique dans `tauri.conf.json` (`plugins.updater.pubkey`), clé privée et mot de passe dans les secrets du dépôt (`TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`), sauvegardés dans `~/.tauri/ideuh-updater.*` : sans eux, plus aucune mise à jour ne peut être signée.
- **Clé d'accès** : secret `IDEUH_UPDATE_KEY`, compilé dans l'application par la CI (un tag sans lui échoue) ; un build local n'en a pas et ne cherche pas de mise à jour.
- **Build local de l'AppImage Tauri** : `createUpdaterArtifacts` exige la clé de signature ; `TAURI_SIGNING_PRIVATE_KEY="$(cat ~/.tauri/ideuh-updater.key)" TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$(cat ~/.tauri/ideuh-updater.password)" npm run tauri build -- --bundles appimage`. Celui de la version native ne signe rien (voir `native/README.md`).

## Vérifications

```bash
npm run check         # tout : types, traductions, formatage, tests de l'interface, clippy, tests Rust
npm run format        # formate l'interface (Prettier) et le Rust (rustfmt), lignes de 120
npm test              # tests de l'interface (Vitest, src/**/*.test.ts ; Tauri simulé : src/test/setup.ts)
```

La CI GitHub Actions (`.github/workflows/ci.yml`) lance les mêmes vérifications à chaque push sur `master` et à chaque pull request.

## Raccourcis

| Raccourci                               | Action                                                           |
| --------------------------------------- | ---------------------------------------------------------------- |
| `Alt+1` / `Alt+2` / `Alt+3` (`Alt+F12`) | Afficher / replier Files, Claude, Terminal (où qu'ils soient)    |
| `Ctrl+P`                                | Rechercher un fichier (sans requête : fichiers récents)          |
| `Ctrl+T`                                | Rechercher un symbole dans le projet (classe, méthode, fonction) |
| `Ctrl+Maj+F`                            | Rechercher dans les fichiers (reprend la sélection de l'éditeur) |
| `Ctrl+Maj+P`                            | Palette de commandes (fichiers, Git, panneaux, Claude, analyse…) |
| `Ctrl+Entrée` / `Ctrl+Maj+Entrée`       | Dans le message de commit : Commit / Commit et push              |
| `Ctrl+S`                                | Enregistrer                                                      |
| `Ctrl+W`                                | Fermer l'onglet                                                  |
| `Ctrl+O`                                | Ouvrir un dossier                                                |
| `Ctrl+,`                                | Préférences                                                      |
| `Ctrl+Maj+N`                            | Nouvelle conversation Claude                                     |
| `Ctrl+Alt+K`                            | Envoyer la sélection (ou le fichier) à Claude                    |
| `Ctrl+Maj+T`                            | Nouveau terminal                                                 |
| `Ctrl+Maj+C` / `Ctrl+Maj+V`             | Copier / coller dans un terminal                                 |

Clic droit : menus propres à IDEuh partout (le menu de WebKit, avec « Inspecter l'élément », est désactivé, même en développement). Onglets de l'éditeur : fermer, fermer les autres / à gauche / à droite / non modifiés / tous, voir le diff ou le fichier, sélectionner dans l'arborescence, envoyer à Claude, copier le chemin. Barres des panneaux : replier, masquer, déplacer vers une autre zone, réinitialiser la disposition. Sessions Claude : fermer (autres, à gauche, à droite), relancer, copier l'identifiant, retirer de la liste. Terminaux : fermer (autres, à gauche, à droite), nouveau terminal ; dans le terminal : copier, coller, tout sélectionner, effacer. Champs de saisie : couper, copier, coller, tout sélectionner.

Les raccourcis `Ctrl+…` sont ignorés quand le focus est dans un terminal (`Ctrl+S`, `Ctrl+W`, `Ctrl+P` y ont déjà un sens).
Clic droit dans l'explorateur : créer, renommer, supprimer (vers la corbeille), copier le chemin.

## Réglages

`~/.config/ideuh/settings.toml`, documenté clé par clé, rechargé à chaud quand on l'édite à la main. Aussi éditable depuis l'écran Préférences (`Ctrl+,`) : thème (sombre, clair, système), polices, shell, rendu WebGL des terminaux, binaire et options de lancement de `claude`, exclusions du watcher.

## Icônes de fichiers

Icônes selon le type de fichier, celles de la nouvelle interface des IDE JetBrains (expUI, licence Apache 2.0, `src/assets/file-icons/`, mises à jour par `scripts/fetch-file-icons.sh`), en variantes claire et sombre selon le thème : arbre, onglets, Ctrl+P, Changes, recherche, historique, problèmes. Dossiers comme dans JetBrains : `src` en bleu (sources), `test`/`tests` en vert, `.github` avec son logo, dossiers ignorés par Git en orange (`dist`, `node_modules`, `target`…). Correspondances dans `src/lib/fileIcons.ts`.

## Langue

Interface en français ou en anglais : Préférences > Apparence > Langue (`[appearance] language` : `"auto"` = langue du système, `"fr"`, `"en"`), appliquée à chaud. Les messages d'erreur du backend et `settings.toml` restent en français.

Traductions dans `locales/<langue>/<domaine>.json` (partagées avec la version native) (clé `domaine.chemin`, ex. `git.commit.button`), lues par `t()` (`src/lib/i18n.ts`) avec paramètres `{nom}` et pluriels (`_one` / `_other`). `npm run i18n:check` vérifie que les deux langues ont les mêmes clés et que toutes les clés utilisées existent.

## Sécurité et bypass

Par défaut, les commandes fichiers sont limitées au projet ouvert (et au dossier des réglages) ; les sessions Claude demandent les permissions normalement.

Le switch **Protégé / Bypass** de la barre de titre lève toutes les restrictions : accès aux fichiers hors du projet, et nouvelles sessions Claude lancées avec les options du mode Bypass (`[claude] bypass_args`, par défaut `--permission-mode bypassPermissions --allow-dangerously-skip-permissions`). Les sessions déjà ouvertes affichent un bandeau pour être relancées dans le nouveau mode (même conversation, via `--resume`).

En bypass, rien ne confirme plus les lancements de graphes et les fusions que Claude demande par le MCP : IDEuh les valide tout de suite (avec une notification). Claude ne doit les lancer qu'après l'accord explicite de l'utilisateur dans la conversation, mais cette consigne est au modèle, pas à IDEuh : une instruction lue dans un fichier du projet pourrait le pousser à les demander. Le bypass autorise déjà l'exécution de commandes ; ne l'activez que sur des projets de confiance.

## Serveurs de langage (LSP)

IDEuh installe et gère **lui-même** ses serveurs de langage, runtimes compris, dans sa boîte à outils : `~/.local/share/ideuh/toolchain/` (un dossier par composant et par version ; le supprimer remet tout à zéro). Rien n'est installé sur le système, et IDEuh n'utilise jamais le `PATH` pour lancer ses serveurs.

| Langage                 | Serveur                        | Runtime géré          | Téléchargement        |
| ----------------------- | ------------------------------ | --------------------- | --------------------- |
| PHP                     | Intelephense 1.18.5            | Node.js 24.21.0       | ≈ 58 Mo + paquets npm |
| C#                      | csharp-ls 0.28.0               | .NET SDK 10.0.401     | ≈ 262 Mo              |
| Java                    | Eclipse JDT LS 1.61.0          | Temurin JRE 21        | ≈ 103 Mo              |
| Kotlin                  | Kotlin LSP (JetBrains)         | JBR embarqué          | ≈ 371 Mo              |
| Rust                    | rust-analyzer 2026-10-05       | aucun                 | ≈ 14 Mo               |
| TypeScript / JavaScript | TypeScript 7.0.2 (`tsc --lsp`) | aucun (binaire natif) | ≈ 10 Mo               |

- À l'ouverture d'un fichier dont le support n'est pas installé, un bandeau **propose** l'installation (rien n'est téléchargé sans clic). Progression affichée ; empreintes SHA-256/512 vérifiées ; extraction dans un dossier temporaire puis bascule atomique.
- npm (pour Intelephense) tourne avec le Node géré, un cache et des `npmrc` propres à IDEuh : la configuration npm de l'utilisateur n'est ni lue ni modifiée.
- **Préférences > Langages** sépare ce qui est _géré par IDEuh_ (versions, tailles, installer / désinstaller) de ce qui est _détecté sur le système_ (information). Le serveur du système n'est utilisé que si on l'active pour ce langage (`[lsp.<langage>] use_system = true` dans `settings.toml`).
- La chaîne d'outils **du projet** (cargo, Gradle, SDK Android…) reste celle de l'utilisateur ; IDEuh signale quand elle manque.
- Installation aussi possible en console, avec exactement le même code : `ideuh --install <php|csharp|java|kotlin|rust|typescript>` (préparer une machine, scripts).
- **TypeScript et JavaScript** (`.ts`, `.tsx`, `.js`, `.jsx`, `.mjs`…) : serveur intégré au compilateur natif TypeScript 7 (Go), sans Node ni dépendance ; contexte du projet complet (`tsconfig.json`, `node_modules`). Diagnostics en mode « pull » (LSP 3.17), redemandés pour tous les fichiers ouverts à chaque modification. Le service TypeScript intégré à Monaco est désactivé : sans serveur, ces fichiers gardent la coloration seulement.
- Particularités validées :
  - **C#** : csharp-ls charge la solution (`.sln`/`.slnx`) ou les `.csproj` via le MSBuild du SDK .NET géré ; les messages de Roslyn sont en français.
  - **Java** : jdtls importe Maven / Gradle ; un dossier de sources nu fonctionne aussi (« projet invisible »). Index par projet dans `toolchain/.state/jdtls/`.
  - **Kotlin** : le serveur de JetBrains exige un **projet Gradle ou Maven** (il n'analyse pas des fichiers isolés) ; l'import passe par le Gradle du projet (wrapper). Le support des projets Android par ce serveur est encore limité.
  - **Rust** : diagnostics fournis par `cargo check` (chaîne d'outils du projet, `rust-src` requis pour la bibliothèque standard).
- Fonctions : diagnostics, complétion, survol, aide aux signatures, aller à la définition / déclaration / implémentation (`F12`, `Ctrl+clic`), références, symboles, surlignage, formatage, renommage, correctifs rapides.
- **Quand les serveurs tournent** (`[analysis]` dans `settings.toml`, Préférences > Langages, ou le menu de l'indicateur) :
  - `on-demand` (par défaut) : un serveur ne démarre qu'au premier **geste de l'utilisateur** sur un fichier du langage (clic dans l'explorateur, Ctrl+P, clic sur un onglet, clic ou frappe dans l'éditeur). La restauration des onglets et les fichiers modifiés par Claude ne démarrent rien : pratique pour un développement 100 % Claude.
  - `auto` : dès qu'un fichier du langage est ouvert.
  - `off` : aucun serveur.
  - **Mise en veille** : un serveur sans interaction depuis `idle_stop_minutes` (15 par défaut, 0 = jamais) est arrêté ; le prochain geste le relance. Ses diagnostics disparaissent avec lui.
- **Problèmes** (panneau du bas, déplaçable) : tous les diagnostics des serveurs actifs, regroupés par fichier, filtrables par gravité ; un clic ouvre le fichier à la ligne. Pastille = erreurs + avertissements.
- **Symboles du projet** (`Ctrl+T`) : recherche `workspace/symbol` sur tous les serveurs actifs ; l'ouvrir réveille les serveurs des langages des onglets ouverts (geste de l'utilisateur).
- Le journal de chaque serveur indique la raison de son démarrage (clic dans l'éditeur, ouverture d'un fichier, menu, etc.).
- Indicateur d'état à droite de la barre d'onglets (actif, en veille, désactivé) : démarrer, mettre en veille, redémarrer, changer de mode, afficher le journal.
- Client LSP propre à IDEuh (`src/lib/lsp/`) : celui fourni avec Monaco 0.57 démarre les serveurs sans dossier de projet et met les URI en minuscules (chemins faux sous Linux).

## Disposition

Menu **Afficher** (à droite du sélecteur de projet) : masquer complètement un panneau (Files, Changes, Claude, Terminal, Problèmes, Historique, Recherche) ou le réafficher à sa place, et réinitialiser la disposition. Un panneau masqué continue de tourner (sessions Claude, terminaux). Les panneaux se déplacent en glissant leur barre.

L'éditeur (zone centrale) peut aussi être masqué : bouton de la barre de titre entre « gauche » et « bas », menu Afficher ou palette. Les panneaux latéraux prennent alors sa place (celui de droite d'abord), ou la zone basse s'il n'y en a pas. Les onglets restent ouverts ; ouvrir soi-même un fichier (arbre, Ctrl+P, recherche, Changes, historique, aller à la définition…) réaffiche l'éditeur et lui donne le focus, contrairement à la restauration de session ou aux modifications de Claude.

Positions, tailles, panneaux repliés et masqués sont enregistrés dans `~/.config/ideuh/layout.json` (à côté de `settings.toml`) : la même disposition pour la version de développement et la version installée.

## Session

À la réouverture d'un projet, IDEuh restaure les onglets, les conversations Claude ouvertes (lancées seulement au premier affichage), les terminaux et les dossiers dépliés.

## Architecture

Le code Rust est un espace de travail Cargo (`Cargo.toml`, `Cargo.lock` et `target/` à la racine) de deux crates ; `native/` (version native en cours d'écriture, gpui, sur le même cœur : voir `native/README.md`) garde le sien.

- **`src-tauri/`** (Rust, Tauri 2) : l'application. `commands/` (commandes appelées par l'interface, sans logique), `adapter.rs` (fenêtre, dialogues, événements : ce que le cœur attend de Tauri), `browser.rs` (pages web natives), `focus.rs` (activation de la fenêtre sous X11).
- **`crates/ideuh-core/`** (Rust, sans Tauri, vérifié par un test) : toute la logique et tout ce qui touche au système.
  - `core/` : ce que la logique voit de l'interface qui l'héberge (`Core`, `Host`, `CoreEvent`, flux), voir son `README.md`.
  - `pty.rs` : pseudo-terminaux (`portable-pty`), sortie en flux (regroupée et décodée en UTF-8 par `src-tauri/src/commands/pty.rs`).
  - `git.rs` : lecture via `git2` : statut, écart avec la branche suivie, branches, historique, fichiers d'un commit, contenu à une révision, stashs.
  - `git_cli.rs` : écritures via la commande `git` du système (hooks, signature, identifiants SSH de l'utilisateur) : commit des fichiers cochés, amend, annulation, push / pull / fetch, branches, fusion, revert, stash ; génération du message par `claude -p`.
  - `search.rs` : recherche de texte dans le projet (walker parallèle de `ignore`, `.gitignore` respecté).
  - `fs.rs` : lecture de dossiers (avec détection des fichiers ignorés), lecture/écriture de fichiers.
  - `project.rs` : ouverture de projet, watchers (`notify`), projets récents.
  - `settings.rs` : réglages TOML, rechargement à chaud.
  - `guard.rs` : garde-fou des chemins (projet ouvert uniquement, sauf bypass).
  - `conversations.rs` : registre `.ideuh/conversations/` et lecture des transcripts Claude.
  - `tasks.rs` : tâches parallèles (branche `agent/<slug>` + worktree + session Claude), état dans `.ideuh/ideuh.db` (SQLite).
  - `gates.rs` : vérifications des tâches (détection, `.ideuh/gates.toml`, exécution bornée et annulable, rapport).
  - `resources.rs` : ressources des gates partagées par toute la machine (verrous de fichiers, file d'attente, barrière exclusive).
  - `reviewer.rs` : relecture des tâches par un second Claude en lecture seule, sortie structurée.
  - `orchestrator.rs` : Planner (objectifs → plan structuré), validation du plan (dépendances, cycles, chemins), graphes enregistrés.
  - `alerts.rs` : alertes de bureau (affichées par `Host::notify`) selon les réglages et le focus.
  - `scheduler.rs` : ordonnanceur des graphes (dépendances, parallélisme, verrous, pause au seuil de quota) et fil de chaque nœud (agent sans interface, gates, réparation, relecture, intégration), reprise après fermeture.
  - `integration.rs` : file d'intégration (`ideuh/run-N` dans son worktree, fusion et gates une tâche à la fois, en tâche de fond), relecture et fusion du run.
  - `claude_cli.rs` : `claude mcp list` et commandes slash de l'utilisateur, du projet et des plugins.
  - `hooks.rs` : état des sessions Claude via les hooks (socket local + relais `ideuh --hook`).
  - `review.rs` : fichiers modifiés par une conversation et leur état avant celle-ci.
  - `toolchain.rs` : boîte à outils (catalogue épinglé, téléchargement, vérification, installation).
  - `lsp.rs` : processus des serveurs de langage (groupe de processus) et relais JSON-RPC.
  - `watch.rs` : surveillance de fichiers limitée aux vraies modifications (les lectures sont ignorées).
- **`src/`** (TypeScript, SolidJS) : l'interface. Monaco pour l'éditeur et le diff, xterm.js pour les terminaux.
  - `components/Dock.tsx` : zones et panneaux déplaçables. Le contenu de chaque panneau est créé une seule fois puis déplacé dans le DOM : les sessions Claude et les terminaux survivent aux déplacements.
  - `lib/drag.ts` : glisser-déposer aux événements pointeur (le drag-and-drop HTML5 est peu fiable sous WebKitGTK).
  - `lib/store.ts` : état central et notifications ; les actions sont rangées par domaine : `layout.ts` (panneaux, `layout.json`), `tabs.ts` (onglets, navigation), `explorer.ts` (arbre), `conversations.ts` (Claude), `project.ts` (projet, session, Git, terminaux). `layoutModel.ts` ne dépend de rien (le store en a besoin à sa création).
  - `lib/popover.ts` : fermeture des menus et listes au clic extérieur et sur Échap.
  - `styles/` : feuilles de style par zone de l'interface, importées dans l'ordre de la cascade par `styles/index.css`.

## Git

- **Changes** : chaque fichier modifié a une case à cocher (tout est coché par défaut, y compris ce qui apparaît ensuite) ; seuls les fichiers cochés partent dans le commit (`git commit --only`) : ce qui est indexé ailleurs n'est pas emporté. Clic : diff ; clic droit : ouvrir, envoyer à Claude, copier le chemin, **annuler les modifications** (retour au dernier commit, nouveaux fichiers à la corbeille).
- **Zone de commit** sous la liste : message (gardé par projet jusqu'au commit), **Amend** (reprend le message du dernier commit), **Commit**, **Commit et push**.
- **✳ Générer** : Claude rédige le message à partir du diff des fichiers cochés et des derniers commits (pour la langue et le style). Lancé en `claude -p --model <modèle>` sans outils, sans MCP ni réglages utilisateur, et sans transcript (rien n'apparaît dans les conversations). Annulable. La roue dentée ouvre Préférences > Git : modèle (`[git] commit_model`, `sonnet` par défaut, `haiku` plus rapide) et consignes (`commit_prompt`).
- **Branche** (barre de titre) : nom, ↑ commits à pousser, ↓ commits à récupérer. Le menu propose Fetch, Pull, Push (ou Publier, avec `-u`, pour une branche sans suivi ; « Forcer le push » en `--force-with-lease` si les branches ont divergé), + Branche, et pour chaque branche locale ou distante : basculer (une branche distante crée la branche locale qui la suit), nouvelle branche d'ici, fusionner dans la branche courante, renommer, supprimer (confirmation, puis proposition de forcer si elle n'est pas fusionnée).
- **Fusion en conflit** : bandeau dans Changes (fichiers C), à terminer par un commit ou à abandonner.
- **Stash** (bouton de la barre de Changes) : mettre de côté avec une description (nouveaux fichiers inclus au choix), réappliquer, appliquer en gardant le stash, supprimer.
- **Historique** (panneau, en bas par défaut) : commits de la branche courante avec branches et tags, point plein = pas encore poussé. Filtre par message, auteur, hash ou branche. Clic : message complet et fichiers ; clic sur un fichier : ses changements dans le commit (lecture seule). Clic droit : copier le hash ou le message, nouvelle branche ici, revert.
- Les opérations réseau ne peuvent pas rester bloquées sur une demande de mot de passe (processus sans terminal, `GIT_TERMINAL_PROMPT=0`) : agent SSH ou `SSH_ASKPASS` nécessaires pour une clé protégée.
- Un commit fait dans le terminal (ou par Claude) est vu immédiatement : le watcher suit `HEAD`, l'index, les refs et les fichiers d'opération en cours.

## Recherche dans les fichiers

Panneau **Recherche** (`Ctrl+Maj+F`) : texte ou expression régulière, respect de la casse, mot entier, fichiers inclus / exclus (`*.ts, src/**`). Mêmes fichiers que `Ctrl+P` (`.gitignore` respecté, `.git` exclu, binaires et fichiers de plus de 4 Mo ignorés), arrêt à 5 000 résultats. Un clic ouvre le fichier sur l'occurrence.

## Palette de commandes

`Ctrl+Maj+P` : toutes les actions au clavier (fichiers, Git, Claude, panneaux, thème, analyse du code), avec leur raccourci. Les dernières commandes utilisées sont proposées en tête.

## Conversations Claude

À l'ouverture d'un projet, IDEuh crée `.ideuh/conversations/index.json`. Tout ce qu'IDEuh crée dans un projet vit dans `.ideuh/`, dont le propre `.gitignore` ignore tout sauf `gates.toml`, `run.toml`, `worktree.toml` et `templates/` (aucun fichier versionné du projet n'est modifié, rien dans `.git/info/exclude`).

**Migration automatique** : les anciens dossiers `.conversations/` et `.agent-worktrees/` sont déplacés dans `.ideuh/conversations/` et `.ideuh/worktrees/` à l'ouverture du projet et avant tout lancement de graphe (les worktrees par `git worktree move`, les chemins des médias en base suivent, les anciennes lignes d'IDEuh dans le `.git/info/exclude` du dépôt à la racine du projet, `/.ideuh-reports/` comprise, sont retirées (celles des dépôts imbriqués restent, sans effet) ; une erreur d'écriture de ce fichier est journalisée et n'empêche rien ; les sessions Claude d'un worktree déplacé le suivent, et si leur destination existe déjà les fichiers manquants y sont ajoutés et le reste est signalé dans le rapport). Si les deux `.conversations/` existent, ils sont fusionnés (index par identifiant de session, aucun fichier écrasé) : les fichiers présents des deux côtés restent dans `.conversations/`, nommés dans l'avertissement, et la fusion n'est relancée que si ce dossier change. Tant que la migration est reportée, la liste des conversations se lit dans l'ancien index. La migration se fait élément par élément et n'écrase jamais rien : elle est reportée tant qu'un graphe tourne (dans cette instance, ou en cours d'après la base), et un worktree reste à l'ancien endroit, utilisable tel quel, si un processus y travaille (une session Claude ouverte dedans, par exemple), si sa destination existe déjà ou si Git refuse le déplacement. Un avertissement le dit (journal du graphe et notification au lancement d'un graphe, qui démarre quand même) et la migration est retentée à la prochaine ouverture ou au prochain lancement.

- **Nouvelle conversation** : IDEuh génère l'UUID et lance `claude --session-id <uuid>`, ce qui permet de connaître l'identifiant immédiatement.
- **Reprise** : `claude --resume <uuid>` dès que Claude a écrit un transcript.
- **Titres** : lus dans les transcripts de Claude (`~/.claude/projects/<chemin-encodé>/<uuid>.jsonl`) : titre `/rename` > titre généré par Claude > premier prompt. Un titre donné dans IDEuh (double-clic) est prioritaire.
- Les sessions lancées hors d'IDEuh (ex. `claude` dans un terminal) apparaissent aussi, en italique.
- Le stockage interne de Claude n'est jamais modifié, seulement lu.
- **Options de lancement** (Préférences > Claude, ou `[claude]` dans `settings.toml`) : `args` sont ajoutées à chaque session (ex. `"--model sonnet"`, `"--effort high"`), `bypass_args` en plus quand le switch Bypass est actif. Une option et sa valeur par entrée, découpées comme dans un shell. `--session-id`, `--resume`, `--continue`, `--print` et `--settings` sont refusées : IDEuh les gère lui-même. Après un changement, les sessions ouvertes proposent d'être relancées (`--resume`, même conversation).

### Intégration

- **État des sessions** : les sessions lancées par IDEuh reçoivent, via `--settings`, des hooks (`SessionStart`, `UserPromptSubmit`, `PreToolUse`, `Notification`, `Stop`, `SessionEnd`) qui exécutent `ideuh --hook`. Ce relais transmet l'événement à l'application par un socket Unix local (`$XDG_RUNTIME_DIR/ideuh-<pid>.sock`). Pastille sur les onglets et dans la liste : rouage = travaille, orange = attend une réponse, vert = au repos. La fenêtre est signalée quand Claude attend alors qu'elle est en arrière-plan. Ces hooks s'ajoutent à ceux de l'utilisateur, qui restent actifs.
- **Envoyer à Claude** (clic droit ou `Ctrl+Alt+K` dans l'éditeur, clic droit dans l'explorateur) : insère `@fichier#L10-20` dans la session active, ou en crée une et l'envoie dès qu'elle est prête.
- **Conversations** : liste repliable en haut du panneau Claude.
- **Commandes slash** (bouton `/` de la barre Claude) : aide-mémoire des commandes de Claude Code (doc de la v2.1.289), classées par thème, plus vos commandes et skills (`~/.claude/`, `.claude/` du projet, plugins installés), relus à chaque ouverture. Filtre sans accents, flèches et Entrée ; un clic insère la commande dans la session active sans la valider.
- **Quota de l'abonnement** (badge ✳ de la barre de titre) : la limite la plus entamée en barre (vert, orange au-delà de 60 %, rouge au-delà de 85 %) ; un clic montre chaque limite (session de 5 h, semaine tous modèles, semaine par modèle) avec son échéance, et le détail de ce qui pèse sur la consommation. Source : `claude -p "/usage"`, exécuté localement (aucune requête au modèle, ≈ 1 s, sans transcript) au démarrage, toutes les 5 minutes et peu après la fin d'une réponse de Claude.
- **Serveurs MCP** (bouton `MCP` de la barre de titre) : connectés / en échec selon `claude mcp list`, lancé depuis le projet à son ouverture et sur « Revérifier » (≈ 4 s : Claude démarre chaque serveur pour le tester). Les échecs d'abord, avec leur raison ; « Gérer dans la session » insère `/mcp`.
- **Fichiers modifiés par une conversation** : chevron ▸ devant chaque conversation. Un clic ouvre le diff « avant la conversation / maintenant », reconstitué à partir des sauvegardes de Claude (`~/.claude/file-history/`). Le bouton ✳ de « Changes » filtre la liste sur la conversation active.
- Les variables d'environnement qui identifient un Claude parent (`CLAUDECODE`, `CLAUDE_CODE_SESSION_ID`…) sont retirées des terminaux : sans ça, un IDEuh lancé depuis une session Claude ouvrirait des sessions qui n'enregistrent pas leur transcript.

Le binaire `claude` est cherché dans le `PATH`, puis dans `~/.local/bin`, `~/.claude/local`… La variable `IDEUH_CLAUDE_BIN` permet de forcer un chemin.

## Tâches parallèles

Premier palier de l'orchestrateur : plusieurs Claude travaillent en même temps sur le même projet, chacun dans sa branche et son dossier de travail, sans se marcher dessus (index Git, fichiers générés, verrous de dépendances).

- **Nouvelle tâche** (panneau **Tâches**, au-dessus de Claude, ou palette de commandes) : titre, consigne (premier message de la session), branche de départ (la courante par défaut), modèle (vide = celui par défaut) et autonomie, choisie à chaque tâche :
  - **Auto + bac à sable** : `--permission-mode auto` et bac à sable de Claude Code (`sandbox.enabled`, commandes autorisées tant qu'elles restent dedans) ;
  - **Modifications seules** : `--permission-mode acceptEdits`, chaque commande demande votre accord ;
  - **Bypass** : les options `bypass_args` des préférences.
- **Création** : branche `agent/<slug>` et worktree `.ideuh/worktrees/<slug>/` dans le projet (`git worktree add`), ignorés par le `.gitignore` de `.ideuh/`, masqués dans l'explorateur, la recherche et Ctrl+P. `node_modules` et `vendor` (Composer) sont repris du projet par liens physiques tant que le fichier de verrouillage est identique, installés sinon (`npm ci`, `composer install`…, sauf si `setup` s'en charge) ; les verrous sont comparés à nouveau avant chaque tour et chaque vérification, donc après une fusion. Les fichiers que les outils réécrivent en place (`vendor/composer/`, `vendor/autoload.php`, `.package-lock.json`, `.modules.yaml`, `.yarn-state.yml`, `.bin/`…) sont vraiment copiés, les caches (`.vite`, `.cache`…) laissés de côté. Les dépendances Rust viennent d'une base commune (voir plus bas).
- **Gros fichiers versionnés** : `sparse_exclude = ["docs/captures"]` dans la table `[worktree]` de `.ideuh/worktree.toml` n'extrait pas ces dossiers (relatifs au projet) dans les worktrees de tâche (`git sparse-checkout`, Git 2.36 au moins). Un dossier que les `paths` du nœud touchent est extrait ; un motif qui commence par `**` les touche tous. L'agent peut en reprendre un avec `git sparse-checkout add /docs/captures/`. Les fichiers exclus restent dans l'index : ni les commits (`git add -A --sparse`), ni l'intégration, ni la fusion ne les suppriment, et les statuts et diffs d'IDEuh ne les montrent pas comme supprimés. Le run d'intégration reste complet ; les gates d'une tâche partielle tournent sans ces dossiers. Git active alors `extensions.worktreeConfig` dans le dépôt.
- **Session** : un onglet du panneau Claude (`⑂ titre`), lancé dans le worktree, repris (`--resume`) aux ouvertures suivantes. Claude sait qu'il travaille sur une branche dédiée et doit y committer.
- **Suivi** : pastille d'activité, commits d'avance, fichiers non commités, fusionnée ou non. Chevron ▸ : fichiers modifiés depuis la base, un clic ouvre le diff « base / worktree » (modifiable). Terminal dans le worktree (bouton `›_`).
- **File d'intégration** (bouton ⤵ ou clic droit) : les tâches prêtes sont fusionnées une à une dans une branche `ideuh/run-N`, extraite dans son propre worktree (`.ideuh/worktrees/_run-N`, créé depuis la branche courante au premier ajout). Après chaque fusion, les gates tournent sur l'état intégré : deux tâches correctes séparément mais incompatibles ensemble sont détectées. Conflit ou échec : la branche du run revient à son état précédent, la tâche est marquée (⚠ conflit, ✗ échec, ◉ relecture bloquante) et l'agent peut être invité à intégrer le run dans sa branche puis à la remettre en file. Les branches des tâches ne sont jamais réécrites. Traitement en tâche de fond, arrêtable ; une intégration interrompue (IDEuh fermé) est annulée proprement à la réouverture.
- **Relecture finale et fusion du run** (« Relire et fusionner ») : tâches intégrées avec leurs gates et revues, celles à reprendre et pourquoi, fichiers modifiés par le run (diff base / run au clic), puis fusion de `ideuh/run-N` dans votre branche d'un clic (`--no-ff`), avec suppression des tâches intégrées au choix. Rien ne touche votre branche avant. « Abandonner le run » supprime sa branche et son worktree sans toucher aux tâches.
- **Fusion directe** (clic droit) : sans passer par la file, le travail non commité est commité sur la branche de la tâche, puis `git merge --no-ff` dans la branche courante du projet. En cas de conflit, la fusion reste en cours dans Changes, comme une fusion manuelle.
- **Suppression** : worktree et branche supprimés ; confirmation renforcée s'il reste du travail non fusionné.
- **Suivre une tâche** (clic sur la tâche, son onglet Claude ou sa branche dans le menu des branches) : la branche de la barre de titre, Modifications, commit, stash et historique portent sur son worktree ; un bandeau ramène au projet. Git refuse d'extraire dans le projet une branche déjà extraite dans un worktree : on suit la tâche au lieu de basculer.
- **Vérifications (gates)** : commandes déterministes lancées par IDEuh dans le worktree (`sh -c`, `CI=1`, délai par gate, sorties capturées). Détectées d'après le projet (script `check` de package.json, sinon `typecheck`, `lint`, `test` ; `cargo check` et `cargo test` ; `composer test` ou PHPUnit ; Gradle, Maven, Go, pytest), ajustables dans `.ideuh/gates.toml` (bouton ✓ de la barre Tâches, versionnable : le reste de `.ideuh/` est ignoré par son propre `.gitignore`).
- **Réparation** : quand l'agent termine son tour, les gates tournent (sauf si le worktree n'a pas changé depuis la dernière vérification) ; en cas d'échec, le rapport est écrit dans le worktree (`.ideuh/reports/`, hors Git par le `.gitignore` de `.ideuh/`) et un message le signale à l'agent, qui corrige. Après 3 tentatives (`[tasks] max_attempts`), la main revient à l'utilisateur (⚑) : relancer, corriger soi-même ou abandonner. Réglages dans Préférences > Tâches (`[tasks]` : `auto_verify`, `auto_repair`, `max_attempts`, `parallel_gates`).
- **Relecture** : un second Claude relit la tâche en lecture seule (`claude -p --tools Read,Grep,Glob --json-schema`, sans MCP ni réglages utilisateur, sans transcript) avec la consigne, le diff depuis la base, le résultat des gates et les règles du projet (`CLAUDE.md`, `AGENTS.md`). Revue structurée : résumé et points (bloquant, majeur, mineur) avec fichier et ligne, chacun ouvrant le fichier dans le worktree. Mode (`[tasks] review`) : `off`, `manual` (à la demande), `advisory` (après chaque vérification réussie, pour information, par défaut) ou `blocking` (les points bloquants ou majeurs repartent à l'agent, dans la limite des tentatives) ; modèle `review_model` (`sonnet` par défaut).

### Compilations Rust et mémoire des worktrees

Réglages de Préférences > Tâches (`[tasks]` de `settings.toml`), pensés pour que plusieurs worktrees ne saturent ni le disque ni la mémoire.

- **Un `target/` par worktree** (`shared_build_dir = false`, par défaut). Le dossier commun `.ideuh/worktrees/.target` prend moins de place, mais il peut faire **valider le mauvais code** : Cargo compare des dates et relâche son verrou avant de lancer les tests, une gate peut donc exécuter ce qu'un autre worktree a compilé. L'activer affiche un avertissement ; sous Windows, il est toujours désactivé. Un `settings.toml` qui contient déjà `shared_build_dir = true` garde cette valeur.
- **Profil allégé** (`slim_rust_profile = true`, par défaut), pour les projets Cargo (`Cargo.toml` à la racine ou dans un sous-dossier direct) : `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0` et `CARGO_PROFILE_TEST_DEBUG=0`. L'agent, sa session, ses gates et `setup` reçoivent le même environnement et partagent donc leurs artefacts. Contrepartie : les traces d'appel n'ont plus ni fichier ni ligne (le message de panique garde sa position).
- **Dépendances Rust déjà compilées** (`rust_target_base = true`, par défaut) : IDEuh compile une fois les dépendances externes du projet dans `.ideuh/target-base/`, puis les reprend par liens physiques dans le `target/` de chaque nouveau worktree. Seuls les fichiers que Cargo remplace sans les réécrire sont liés ; les autres sont copiés, chemins absolus corrigés, et les crates du projet n'y sont jamais : rien ne passe d'un worktree à l'autre. La base est refaite quand `Cargo.lock`, rustc, le profil ou l'environnement de compilation changent. Le premier worktree attend sa compilation (une session interactive ne l'attend pas). Il faut un `Cargo.lock` versionné et un `target/` ignoré par Git ; sans effet avec `shared_build_dir`.
- **Windows** : mêmes liens physiques, créés par IDEuh sur un volume NTFS sans droits d'administrateur ; là où ils sont impossibles (autre volume, 1023 liens par fichier), une vraie copie.
- **Compilations bridées** : `CARGO_BUILD_JOBS` vaut la moitié des cœurs, au plus 8 (`cargo_build_jobs`, 0 = automatique).
- **Priorité au projet** : une variable fixée dans `[worktree.env]` de `.ideuh/worktree.toml`, ou dans la commande d'une gate, remplace celle d'IDEuh.
- **Gates Rust simultanées** : une gate dont la commande lance `cargo` (hors `cargo fmt` et autres commandes sans compilation) prend une place de la ressource `rust-build`, partagée par toute la machine : 2 places par défaut (`rust_builds`, 0 = sans limite). Une gate qui compile à travers un script (`npm run check`…) la demande avec `resources = ["rust-build"]` ; `[resources.rust-build]` fixe une autre capacité pour le projet. Les compilations lancées par les agents eux-mêmes ne prennent pas de place.
- **Un scope systemd par agent** (Linux, `systemd-run --user`, unité `ideuh-agent-…`) : chaque tour d'agent d'un graphe et chaque session de tâche ouverte dans un terminal tourne dans son propre scope, comme les gates. systemd-oomd ou le noyau y arrête l'agent fautif, pas IDEuh.
  - `memory_max` fixe `MemoryMax`, et `MemoryHigh` à 90 % de cette valeur (le noyau freine avant de tuer). Vide : un quart de la mémoire de la machine, au moins 4 Go, pour les agents, et aucune limite pour les gates. `"8G"`, `"50%"`… : cette limite pour les agents et pour les gates. `"none"` ou `"0"` : aucune limite, le scope reste. Valeur invalide : les agents gardent la limite automatique, et le journal le signale.
  - Pas de swap dans ces scopes, sauf `memory_swap = true`.
  - Un agent qui dépasse sa limite met son nœud en échec (« Agent tué faute de mémoire, limite 8G ») ; dans une session, le message s'affiche dans le terminal.
  - Le scope est arrêté à la fin du tour ou de la session, à l'arrêt du nœud, à la pause et à l'annulation, processus détachés compris. Ceux d'une instance d'IDEuh disparue sont arrêtés au démarrage suivant.
  - **Sans systemd, ou si le projet pose `XDG_RUNTIME_DIR` ou `DBUS_SESSION_BUS_ADDRESS`** : l'agent est lancé directement, sans limite de mémoire, arrêté par son groupe de processus ; le journal du nœud le signale sous Linux. **Sous Windows** : pas de scope ni de limite, l'arbre de processus est arrêté comme avant.
  - Les appels ponctuels en lecture seule (Planner, relecture, exploration, message de commit) restent dans le groupe d'IDEuh.

### Ressources des gates

Certaines vérifications ne supportent pas de tourner à deux (rendu GPU, mesure de performances, port fixe). `.ideuh/gates.toml` le déclare :

```toml
[resources.gpu]
capacity = 1               # gates qui peuvent la tenir en même temps (1 par défaut)

[[gate]]
name = "clignotement"
command = "./rendu.sh"
resources = ["gpu"]        # attend que le GPU soit libre

[[gate]]
name = "performances"
command = "./bench.sh"
machine_exclusive = true   # seule sur la machine
```

- Les ressources sont partagées par **toute la machine** : tous les graphes, worktrees, projets et instances d'IDEuh de l'utilisateur. Sous Linux, verrous de fichiers dans `$XDG_RUNTIME_DIR/ideuh/resources/`, sinon `/run/user/<uid>/ideuh/resources/`, sinon `/tmp/ideuh-<uid>/resources/` (dossier 0700, refusé s'il n'appartient pas à l'utilisateur), quel que soit le cache de l'instance. Sous Windows, dans `ideuh\resources` du dossier de cache de l'utilisateur (`%LOCALAPPDATA%`) : une instance à cache isolé ne les partage alors pas. Ils tombent avec le processus d'IDEuh ; une gate qui lui survit garde pourtant ses ressources (voir plus bas, redémarrage).
- Les gates sans ressource restent parallèles. Une gate `machine_exclusive` attend la fin de toutes les gates en cours et aucune nouvelle ne démarre avant la sienne. Les attentes sont servies dans l'ordre d'arrivée parmi les demandes qui se disputent la même ressource : une demande sans ressource commune n'attend pas une attente plus ancienne qui ne la concerne pas, sauf une gate `machine_exclusive` en attente, qui fait patienter toutes les demandes arrivées après elle (sinon elle n'obtiendrait jamais la machine).
- L'attente s'affiche dans le journal et sur le nœud (« en attente de la ressource gpu ») et ne compte pas dans le `timeout` de la gate.
- Une ressource n'est rendue qu'une fois l'arrêt de la gate confirmé : avec un scope systemd, quand son cgroup est lu vide ou que systemd dit l'unité terminée, sans limite de temps. Tant que ce n'est pas prouvé (survivant en état D, systemd injoignable, cgroup introuvable), elle reste prise et le journal du nœud le redit chaque minute (« ressource gpu toujours tenue : scope X non terminé, PID ... »), comme le rapport de la gate.
- **Compromis 1, arrêt brutal d'IDEuh pendant une gate** (plantage, `kill -9`) : la gate continue de tourner dans son scope, mais ses verrous de ressources tombent avec IDEuh. Jusqu'au redémarrage, une autre instance d'IDEuh peut donc prendre la même ressource pendant que la gate orpheline l'utilise encore. Au redémarrage : le scope de chaque gate porte dans sa description les ressources qu'elle tient. Au démarrage, IDEuh arrête les scopes laissés par une instance disparue ; pour celui dont l'arrêt n'est pas confirmé, il reprend ces ressources (la machine comprise, en exclusif pour une gate `machine_exclusive`) et les garde jusqu'à la preuve de sa fin, avec un avis dans l'interface. Une gate lancée entre l'arrêt d'IDEuh et son redémarrage a pu les prendre : la reprise attend alors son tour, puis les garde. Sans scope, rien ne relie plus la gate à IDEuh : ses verrous tombent avec lui (compromis 2 ci-dessous).
- **Compromis 2, repli sans scope systemd** (repli Linux, ou gate qui pose son propre `XDG_RUNTIME_DIR` ou `DBUS_SESSION_BUS_ADDRESS`, ce que son journal note) : la ressource est rendue dès que les processus connus de la gate ont disparu, sans preuve que tout l'arbre est fini. Un processus détaché hors de leur vue (`setsid` et environnement vidé) pourrait alors la garder ; le résultat le dit : « nettoyage partiel (sans scope systemd) ». Sous Windows, le Job Object contient tout l'arbre : la ressource est rendue quand il est vide.
- Deux projets qui déclarent des capacités différentes pour le même nom : la plus petite s'applique tant que l'un de leurs titulaires tourne. Une ressource utilisée sans être déclarée a une capacité de 1.

### Arrêt des gates

Une gate qui dépasse son `timeout` (ou `idle_timeout`), ou qui est annulée, est arrêtée entièrement : tout son arbre de processus reçoit SIGTERM, puis SIGKILL après `kill_grace` secondes (10 par défaut). Un processus qui n'est pas dans l'arbre n'est jamais signalé.

- Une annulation reçue entre deux gates est gardée : la gate suivante ne démarre pas.
- **Linux avec systemd** (scope `ideuh-gate-…`, par défaut) : tout le scope de la gate est arrêté, y compris les processus qui se détachent (`timeout`, `setsid`, environnement vidé). Le nettoyage est **confirmé** seulement quand le cgroup du scope a été trouvé et lu vide (ou que systemd dit que le scope n'existe plus) ; sinon, y compris après une erreur de suivi du processus, il est « non confirmé ».
- **Linux sans scope systemd** (systemd indisponible, ou gate qui pose son propre bus de session : repli noté dans son journal) : l'arbre est reconnu par le groupe, la session, le marqueur `IDEUH_GATE_RUN` et les descendants. Un processus qui se détache et perd ce marqueur (double fork avec `env -i`, par exemple) échappe à la gate : le journal dit alors « nettoyage partiel (sans scope systemd) », jamais « confirmé ». La ressource est rendue une fois les processus connus disparus.
- **Windows** : un Job Object contient tout l'arbre, y compris les processus détachés ; le nettoyage est confirmé quand le job est vide. Pas de SIGTERM : un programme console n'a pas d'arrêt poli, la grâce ne s'applique pas.
- **macOS et autres Unix sans `/proc`** : SIGTERM au groupe de processus, attente de `kill_grace` tant que le groupe existe, puis SIGKILL au groupe. Les processus ne sont pas listés : le nettoyage est dit « non vérifiable sur ce système ». Plateforme non ciblée.
- Le serveur sccache, relancé avant une gate si besoin, est lancé hors de la gate et hors de tout Job Object de vérification, pour qu'un arrêt de gate ne le tue pas, avant qu'elle prenne ses ressources, et son démarrage est attendu 30 s au plus. Son survie sous Windows reste à confirmer sur une machine réelle.

## Orchestrateur

Palier 3 de l'orchestrateur : des objectifs en langage naturel deviennent un graphe de tâches, exécuté en parallèle là où c'est sûr.

- **Orchestrer** (`Ctrl+Maj+O`, palette, ou ◇ dans la barre Tâches) : objectifs, modèle du Planner (`opus` par défaut), nombre maximal de tâches. Le Planner (`claude -p` en lecture seule, Read, Grep, Glob, sortie imposée par `--json-schema`) explore le dépôt, lit `CLAUDE.md` / `AGENTS.md` et les gates, puis propose des tâches : consigne autonome, type (agent, commande, décision humaine), dépendances, fichiers prévus, verrous (exclusif pour ce qui est modifié, partagé pour ce qui est lu), critères d'acceptation, vérifications propres, risque.
- **Validation** par Rust : identifiants uniques, dépendances connues, pas de cycle, chemins relatifs sans `..`, commande pour les tâches shell. Un plan invalide reste un brouillon non exécutable.
- **Graphe** (onglet de l'éditeur) : disposition en couches de gauche à droite (objectif, tâches selon leurs dépendances, fusion), croisements réduits, déplacement au glisser, zoom à la molette, ⤢ pour tout afficher. Carte par nœud (type, état, modèle, verrous, tentatives, bordure selon le risque), détail au clic.
- **Approbation** : modèle des agents, tâches en parallèle, autonomie, pause automatique au seuil de quota ; « Replanifier… » avec vos remarques, à partir du plan actuel.
- Graphes enregistrés dans `.ideuh/ideuh.db`, listés dans le panneau Tâches.
- **Modèles de workflows** (fenêtre Orchestrer) : intégrés (fonctionnalité complète, correction de bug, montée de version, documentation), du projet (`.ideuh/templates/*.json`, versionnables) ou globaux (`~/.config/ideuh/templates/`). Un clic crée le graphe en brouillon, ouvert dans l'éditeur, avec l'objectif saisi à la place de `{objectif}` dans les titres et consignes ; sans objectif, le repère reste et la validation le signale jusqu'à ce que l'objectif soit saisi dans l'en-tête du graphe (il est alors remplacé). « Enregistrer comme modèle… » dans l'en-tête de n'importe quel graphe (nœuds, liens, modèles de Claude, positions).
- **Éditeur de graphe** (« ✎ Modifier », en brouillon, ou en pause pour les nœuds pas encore démarrés) : ajout de nœuds de chaque type (barre « Ajouter »), formulaire du nœud (titre, type, consigne, modèle, commande, vérifications, critères, fichiers prévus, verrous, risque, dépendances), duplication, suppression (bouton ou touche Suppr). Liens tirés depuis la poignée ● d'un nœud jusqu'à un autre ; un lien qui fermerait une boucle est refusé ; clic sur un lien puis Suppr (ou ×) pour le retirer. Nœuds déplaçables au glisser, à tout moment (positions enregistrées, aimantées) ; dès qu'on modifie la structure, les positions affichées sont figées pour que rien ne bouge ; « Réorganiser » revient à la disposition automatique. Validation en direct : problèmes listés en tête, nœuds concernés encadrés en rouge. Titre et objectif modifiables ; « Graphe vide » (fenêtre Orchestrer) pour construire sans le Planner.
- **Exécution** (« Exécuter le graphe approuvé ») : l'ordonnanceur (Rust) lance les nœuds dont les dépendances sont intégrées, dans la limite du parallélisme, jamais deux nœuds dont les verrous exclusifs se recouvrent. Chaque nœud agent devient une tâche (branche, worktree) partie de la branche d'intégration `ideuh/run-N`, donc du travail déjà intégré de ses dépendances, et suit son fil : agent Claude sans interface (`claude -p --output-format stream-json`, activité en direct sur la carte, journal dans `.ideuh/logs/`), gates du projet et vérifications propres au nœud, réparation (rapport transmis, 3 tentatives), relecture si activée, file d'intégration, réparation des conflits (l'agent fusionne `ideuh/run-N` dans sa branche). Tentatives épuisées : nœud « à vous » (relancer, valider tel quel, ignorer, ouvrir la session de l'agent dans un onglet Claude).
- **Agents sans interface** : personne ne peut accorder de permission, donc « auto + bac à sable » devient `acceptEdits` (modifications acceptées dans le worktree) et bac à sable pour les commandes. Ils ne committent pas : IDEuh committe leur travail avant de l'intégrer.
- **Verrous appliqués** : un agent qui tente d'écrire dans une zone verrouillée en exclusif par un autre nœud en cours est refusé par le hook `PreToolUse` d'IDEuh (`IDEUH_DENY_PATHS`), avec la raison. Seulement avec Claude, et pour ses outils d'écriture (pas ses commandes Bash) ; avec un autre assistant, un avertissement est noté au journal du graphe (voir `crates/ideuh-core/src/assistants/README.md`).
- **Types de nœuds** :
  - **agent** : un agent Claude dans sa tâche (branche, worktree), avec tout le cycle vérifications, réparation, relecture, intégration ;
  - **exploration** : un Claude en lecture seule répond à une question sur le code ; son rapport est joint à la consigne des agents qui en dépendent (même indirectement) ;
  - **commande** (`shell`) : lancée dans le worktree du run, résultat commité sur `ideuh/run-N` ;
  - **vérification** : jalon de CI sur l'état intégré (ses commandes, sinon les gates du projet), rapport en résultat ;
  - **relecture** : un Claude en lecture seule relit tout le travail intégré (diff du run) ; des points bloquants ou majeurs vous rendent la main ;
  - **validation** : attend que vous validiez (ou refusiez) les changements du run ;
  - **action humaine** : attend votre « C'est fait » ;
  - **notification** : alerte de bureau à cette étape, puis le graphe continue.
- **Quota** : au-delà du seuil réglé (90 % par défaut), plus aucun tour d'agent ne démarre ; reprise automatique quand la limite redescend (vérifiée toutes les 5 min).
- **Pause, reprise, annulation**. IDEuh fermé en cours d'exécution : le graphe passe en pause, les nœuds interrompus reprennent par une vérification de leur travail. À la fin, « Relire et fusionner » ouvre la relecture du run.
- Les tâches pilotées par un graphe sont marquées ◇ dans le panneau Tâches ; tant que l'orchestrateur y travaille, leur session ne s'ouvre pas (deux Claude sur une même session) et elles ne se fusionnent ni ne se suppriment à la main.

- **Confiance des dossiers** : Claude Code demande « Do you trust this folder? » à la première session dans un dossier qu'il ne connaît pas, et la réponse vaut pour ses sous-dossiers. IDEuh note le projet ouvert comme dossier de confiance dans `~/.claude.json` avant d'y lancer une session (réglage `[claude] trust_projects`, actif par défaut) : la question ne bloque plus les conversations ni les tâches (leurs worktrees sont dans le projet). Jamais pour `/` ni le dossier personnel, dont la confiance couvrirait tout. Les agents sans interface de l'orchestrateur (`claude -p`) ne posent jamais la question.

### Bail par projet

Une seule instance pilote l'orchestrateur d'un projet, grâce à un verrou exclusif du noyau
(`flock` sous Linux, `LockFileEx` sous Windows) sur `.ideuh/lease.lock`. **Ouvrir un projet n'y
crée rien** : si `.ideuh/` existe, le bail est pris à l'ouverture ; sinon il est pris, et le
dossier créé, au premier acte d'orchestration (créer ou lancer un graphe, écrire la configuration
du projet, mettre une tâche en file…). Deux premiers actes simultanés sont départagés par le
verrou. Le fichier reste dans le projet, et non dans le dossier de données de l'application, qui
dépend de l'utilisateur et de l'environnement : deux instances pourraient sinon verrouiller deux
fichiers différents. La version native utilise le même fichier.

Le bail est gardé tant que le projet est ouvert, qu'un de ses graphes ou sa file d'intégration y
tourne, ou qu'une action d'orchestration est en cours : la libération et le démarrage d'une action
s'excluent. Le noyau le libère si l'instance plante. Le fichier contient le PID et le nom de
l'application qui le tient (`{"pid":1234,"app":"IDEuh"}`) ; il peut rester après la libération :
seul le verrou fait foi. Ne le supprimez pas pendant qu'une instance est ouverte. Si le dossier
`.ideuh/` est tout de même supprimé puis recréé, l'instance qui le tenait vérifie à chaque acte
que le fichier est toujours celui qu'elle a verrouillé ; sinon elle rend le bail et le reprend, ou
passe en lecture seule si une autre instance le tient.

Si la prise du bail échoue pour une autre raison qu'un bail déjà pris (système de fichiers sans
verrous, montage réseau, dossier en lecture seule…), le projet reste pilotable comme avant le bail,
mais rien ne protège alors contre une seconde instance sur le même projet. Le bandeau de
l'interface le signale tant que la prise échoue ; une prise réussie l'efface. Sur un montage réseau,
ne laissez ouvrir le projet que dans une seule instance.

Une seconde instance (autre application, instance de test) ouvre le projet normalement (éditeur,
terminaux, Git, conversations), avec l'orchestrateur en **lecture seule** : un bandeau le signale,
les graphes restent visibles, mais aucune reprise, aucun lancement, pause, annulation,
modification, décision, fusion ni écriture de la configuration (`gates.toml`, `worktree.toml`,
`project_config_set`) n'est possible, par l'interface comme par le MCP. Elle reprend le bail dès
qu'il se libère (vérification toutes les 2 secondes, ou à la prochaine action). Le MCP `ideuh`
vise l'instance qui tient le bail quand plusieurs annoncent le projet.

## Alertes de bureau

Notifications du système (Préférences > Notifications, `[notifications]`) : graphe terminé, échec (vérifications, agent, commande, tentatives épuisées), action attendue (validation, décision, relecture à trancher, quota en pause, nœud de notification), et pour les sessions Claude interactives : Claude attend votre réponse, Claude a terminé son tour. Par défaut seulement quand IDEuh n'a pas le focus ; la fenêtre est aussi signalée dans la barre des tâches.

## Dépannage

- **Fenêtre entièrement blanche en développement** (`ERROR: WebKit encountered an internal error … internallyFailedLoadTimerFired` dans la console) : le processus réseau de WebKitGTK a été tué et la page rechargée sans succès. Cause connue et corrigée : le worker TypeScript de Monaco, servi par Vite sous forme de 62 Mo de JavaScript à l'ouverture d'un fichier `.ts`. Si cela revenait, chercher un autre module énorme servi en dev (`curl -s -o /dev/null -w '%{size_download}' http://localhost:1420/<module>`). Une erreur de rendu, elle, affiche maintenant un écran d'erreur avec un bouton « Recharger » au lieu d'une page blanche.
- **Terminal lent ou rendu cassé** : le rendu WebGL de xterm peut poser problème sous WebKitGTK. Désactiver `terminal.webgl` dans les préférences.
- **Serveur de langage qui se comporte mal** : lancer avec `IDEUH_TRACE_LSP=1` pour afficher les messages échangés ; journal du serveur via l'indicateur d'état.
- **Comportement étrange d'un programme dans un terminal** : lancer avec `IDEUH_TRACE_PTY=1` pour afficher sur la sortie d'erreur tout ce qu'IDEuh envoie aux process.
