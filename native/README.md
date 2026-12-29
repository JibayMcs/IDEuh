# IDEuh natif

Version native d'IDEuh : une interface [gpui](https://crates.io/crates/gpui) et
[gpui-component](https://crates.io/crates/gpui-component) sur le même cœur que la version Tauri
(`../crates/ideuh-core`, voir son `src/core/README.md`). La logique est dans le cœur : ici, il n'y a
que l'interface et son branchement.

`native/` est un projet Cargo indépendant (son espace de travail, son `Cargo.lock`, sa version de
Rust). Deux binaires :

| Binaire              | Rôle                                                                   |
| -------------------- | ---------------------------------------------------------------------- |
| `ideuh-native`       | l'application : `ideuh-native [dossier]`                               |
| `ideuh-native-proto` | le prototype de J1 et ses bancs de mesure, inchangés (voir `PROTO.md`) |

```sh
cd native        # rustup y lit rust-toolchain.toml : depuis la racine, une autre version de Rust serait prise
cargo run        # l'application
cargo run --bin ideuh-native-proto -- --bench-graph
```

`ideuh-native` accepte aussi `--hook`, `--mcp` et `--install <langage>` : le cœur relance l'exécutable
courant dans ces modes pour les conversations. Ils sont traités dans `main.rs`, avant tout le reste.

## Organisation

| Chemin                               | Rôle                                                                      |
| ------------------------------------ | ------------------------------------------------------------------------- |
| `src/main.rs`                        | modes sans fenêtre, puis `app::run`                                       |
| `src/app/mod.rs`                     | démarrage, services du cœur, arrêt                                        |
| `src/app/instance.rs`                | instance unique                                                           |
| `src/app/host.rs`                    | `Host`, `Views` et `EventSink` pour gpui : un canal vers le fil principal |
| `src/app/state.rs`                   | `AppState` et `Workspace` : onglets, projets, distribution des événements |
| `src/app/commands/`                  | registre des commandes, raccourcis, recherche floue                       |
| `src/app/home.rs`                    | `Home` : projets récents, poids disque, nettoyage                         |
| `src/app/tests.rs`                   | tests de l'application sans affichage                                     |
| `src/ui/mod.rs`                      | initialisation des vues, ouverture de la fenêtre principale               |
| `src/ui/main_window.rs`              | barre des onglets et contenu de l'onglet actif                            |
| `src/ui/tabs/`                       | barre des onglets de projet                                               |
| `src/ui/home/`                       | accueil : cartes, graphique des poids, confirmation du nettoyage          |
| `src/ui/workspace/`                  | projet d'un onglet et son dock à trois volets                             |
| `src/ui/commands.rs`                 | actions et routage des raccourcis                                         |
| `src/ui/palette/`                    | palette, recherche de fichier et de symbole                               |
| `src/ui/search/`                     | recherche dans les fichiers                                               |
| `src/ui/i18n.rs`, `locales/*.json`   | traductions                                                               |
| `src/ui/icons.rs`                    | icônes Lucide embarquées                                                  |
| `src/{shell,editor,terminal,graph}*` | volets du prototype, à reprendre dans `ui/` quand leur tour vient         |

`app/` ne dessine rien ; `ui/` n'a pas d'état métier et ne parle pas au cœur sur le fil principal.

## Du cœur aux vues

```text
fils du cœur ──(Host, Views, EventSink)──> canal ──> AppState (fil principal)
                                                       ├─ Scope::App         -> AppState émet le CoreEvent
                                                       ├─ Scope::Project     -> chaque Workspace de ce projet
                                                       └─ Scope::Workspaces  -> chaque Workspace cité
```

- **Un seul canal, donc un seul ordre** : l'ouverture d'un onglet est toujours traitée avant ses
  événements. Le cœur n'attend jamais le fil principal, sauf pour un dialogue, qu'il demande depuis
  un autre fil (sur le fil principal, l'appel est refusé au lieu de tout bloquer).
- **`AppState`** (`app::state(cx)`) suit les onglets du cœur (`ideuh_core::tabs` en reste
  propriétaire) et porte les commandes : `open_folder`, `pick_folder`, `new_tab`, `activate`,
  `close_tab`. Leur échec est émis en `CommandFailed`, affiché par la fenêtre.
- **`Workspace`** est le projet d'un onglet : racine, état de l'ouverture, bail. Son `id()` est le
  propriétaire à donner au cœur pour un terminal, un serveur de langage ou un débogueur, qui
  s'arrêtent alors avec l'onglet.

## Ajouter

### Une vue

Un fichier dans `src/ui/`, une structure qui implémente `Render`. Elle reçoit l'entité dont elle
dépend et s'y abonne : `cx.observe` pour se redessiner quand l'état change, `cx.subscribe` pour
réagir à un événement précis.

```rust
pub struct GraphList { workspace: Entity<Workspace>, /* … */ }

impl GraphList {
    pub fn new(workspace: Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        // Seulement les événements de ce projet : la portée est déjà respectée.
        cx.subscribe(&workspace, |this, _, event: &CoreEvent, cx| {
            if let CoreEvent::Project { event: ProjectEvent::GraphChanged { graph_id }, .. } = event {
                this.reload(*graph_id, cx);
            }
        })
        .detach();
        // …
    }
}
```

Une vue de projet se place dans `WorkspaceView` (`ui/workspace/`, les volets du dock dans `panels.rs`), qui vit aussi longtemps que son
onglet : l'état d'une vue survit au changement d'onglet. Une vue de toute l'application (réglages,
palette) se place dans `MainWindow` et s'abonne à `AppState`.

Une lecture du cœur se fait hors du fil principal, puis revient par `cx.spawn` (exemple :
`Home::reload`). `executor::spawn_blocking` pour une fonction ordinaire, `executor::spawn` pour
une fonction `async` du cœur : ses futures ont besoin de son exécuteur, pas de celui de gpui.

### Une commande

Une action dans `actions!` de `src/ui/commands.rs`, une ligne au registre `src/app/commands/mod.rs`
(identifiant, clé du titre, catégorie, raccourcis par défaut, active ou non dans un terminal), et un
écouteur : `cx.on_action` pour une commande globale, `ui/palette/tools.rs` pour une commande de la
fenêtre, `.on_action(cx.listener(...))` pour celle d'une vue. Les boutons l'envoient par
`window.dispatch_action(Box::new(MaCommande), cx)` : clavier, boutons et palette passent par le même
chemin.

Les identifiants et raccourcis sont ceux de la version Tauri, personnalisables par `[keys]` de
`settings.toml`. **Sans écouteur, une commande reste inactive** : absente de la palette, et son
raccourci n'est pas intercepté. C'est le cas de `file.save`, `claude.new`, `terminal.new`,
`symbol.file`, `orchestrator.open`, `web.*` et `app.preferences` tant que leur fonction n'est pas
portée. Ne pas passer par `cx.bind_keys` pour une commande du registre : les réglages ne la
verraient pas.

### Ouvrir un fichier

Ctrl+P, Ctrl+T et la recherche (Ctrl+Maj+F) émettent `app::commands::OpenFile` sur le `Workspace`
du projet : la vue de l'éditeur s'y abonne. En attendant elle, le volet central affiche le fichier
demandé.

### Une traduction

La même clé dans `locales/fr.json` et `locales/en.json` (un test compare les deux), puis `t("ma.cle")`,
ou `t_with("ma.cle", &[("nom", valeur)])` pour un texte contenant `{nom}`. Aucun texte affiché en dur
dans une vue.

### Une icône

Uniquement des SVG de [Lucide](https://lucide.dev), jamais d'emoji. Ajouter son nom à `icon_assets!` dans
`src/ui/icons.rs` (`folder-open.svg` devient `FolderOpen`), l'ajouter au test du même fichier, puis
`IconName::FolderOpen`.

## Cohabitation avec la version Tauri

- **Données** : les mêmes dossiers (`AppPaths::system`, identifiant `fr.jibaymcs.ideuh`) et les mêmes
  réglages (`ideuh`). Les onglets et projets récents sont donc communs ; si les deux versions sont
  ouvertes ensemble, la dernière qui les enregistre l'emporte.
- **Instance unique** : propre au natif (`native-instance.lock` et `.sock` dans le dossier de
  configuration). Un second `ideuh-native dossier` ouvre le dossier dans la fenêtre existante ; la
  version Tauri n'est pas concernée.
- **Bail par projet** : le même fichier `.ideuh/lease.lock`. Si l'autre version pilote le projet, il
  s'ouvre ici avec un bandeau et un orchestrateur en lecture seule ; le bail est repris dès qu'il se
  libère.

Isoler une instance d'essai : `XDG_CONFIG_HOME`, `XDG_CACHE_HOME` et `XDG_RUNTIME_DIR` temporaires.

## Pas encore là

- Demandes de confirmation du MCP (`ProjectEvent::McpAsk`) : refusées aussitôt, au lieu de laisser
  l'agent attendre. À remplacer par un dialogue dans `Workspace::receive`.
- Mises à jour : la recherche n'est pas lancée, elle proposerait les versions Tauri.
- Fermeture de la fenêtre : elle ne demande pas confirmation (fermer un onglet occupé, si).
- Dialogue d'enregistrement : gpui ne permet ni titre ni filtre par type de fichier.
- X11 : gpui demande l'activation de la fenêtre sans horodatage ; GNOME peut la signaler au lieu de la
  mettre au premier plan.

## Vérifications

La gate « natif » (`.ideuh/gates.toml`) lance, depuis `native/` : formatage, clippy pour Linux et
pour Windows (cible GNU), tests. La CI (job `native`) refait formatage, clippy et tests sous Linux et
sous Windows MSVC, puis construit les deux binaires.
