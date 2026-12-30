# Fondation du cœur

Ce dossier est la fondation d'`ideuh-core` : ce que la logique voit de l'application qui l'héberge.
La crate ne dépend pas de `tauri` (le test `boundary.rs` le vérifie dans le graphe de Cargo).
L'implémentation pour Tauri est dans `src-tauri/src/adapter.rs` ; celle de la version native
(gpui), avec les mêmes traits, dans `native/src/app/host.rs` (voir `native/README.md`).

| Élément                               | Remplace                                                                      |
| ------------------------------------- | ----------------------------------------------------------------------------- |
| `Core` (un `Arc`, à cloner librement) | `AppHandle`, `State<...>`                                                     |
| `CoreEvent`, `ProjectEvent`           | `app.emit(...)`, `emit_to(...)`                                               |
| `Sink<T>`, `StreamSink<T>`            | `tauri::ipc::Channel<T>`                                                      |
| `Host`, `Views`                       | dialogues, notifications, fenêtre, vues web, `asset_protocol_scope`           |
| `AppPaths` (`core.paths`)             | `app.path()` ; `AppPaths::system()` donne les mêmes dossiers sans Tauri       |
| `WorkspaceId`                         | le label de la vue web, propriétaire d'onglets, de terminaux et de sessions   |
| `executor`, `error::blocking`         | `tauri::async_runtime`                                                        |

## Ajouter une commande

1. **Logique** : dans un module du cœur. Elle prend `&Core` (ou `Core`, cloné, pour un fil).
2. **Commande** : une enveloppe dans `src-tauri/src/commands/<domaine>.rs`, qui ne fait que
   convertir les arguments, appeler la fonction du cœur avec `&core` et rendre son résultat
   (`error::Error` se sérialise en chaîne). Son nom, les noms et les types JSON de ses arguments
   sont le contrat avec `src/`.
3. **Enregistrement** : `commands::domaine::ma_commande` dans `src-tauri/src/lib.rs`, dans le groupe
   du domaine.

```rust
// commands/exemple.rs
#[tauri::command]
pub async fn exemple_lire(root: String, core: State<'_, Core>) -> Result<Vec<String>> {
    exemple::lire(&core, &root).await
}

// exemple.rs
pub async fn lire(core: &Core, root: &str) -> Result<Vec<String>> {
    let root = guard::check(core, root)?;
    blocking(move || lister(&root)).await
}
```

Une commande `async` qui prend un `State` doit rendre un `Result` (contrainte de Tauri). Une
commande synchrone tourne sur le fil principal, une commande `async` non : ne pas passer de l'une à
l'autre sans raison.

### Événements

```rust
tabs::emit_project(core, &root, ProjectEvent::GraphChanged { graph_id }); // un projet
core.emit(CoreEvent::SettingsError(message)); // toute l'application
```

Le nom et la charge JSON de chaque variante sont figés par un test dans `event.rs`.

### Questions à l'utilisateur

Une demande qui attend l'accord de l'utilisateur est une variante de `question::Question`, posée par
`question::ask(core, &root, &question, deadline)`, bloquant. Le cœur décide seul :

- du bypass des permissions : `Question::skipped_in_bypass` dit quelles confirmations il saute ; la
  réponse est alors `Answer::Auto`, que l'appelant signale par `ProjectEvent::McpAuto` ;
- du délai (`ASK_TIMEOUT`, 15 minutes par demande) : au-delà, `ask` rend une erreur et
  `ProjectEvent::McpExpired` fait refermer la boîte.

L'interface affiche `ProjectEvent::McpAsk` et répond par `question::reply` (`mcp_reply`).

### Flux

La fonction du cœur prend un `StreamSink<T>` et l'enveloppe lui donne le canal de Tauri par
`adapter::sink` : `lsp::start(&core, &root, &language, sink(on_event), &owner)`. Un
`mpsc::Sender<T>` convient aussi (tests, version native). `send` rend `Err(Closed)` quand le
destinataire est parti.

### Propriétaire

Une commande qui a besoin de savoir quelle vue l'appelle prend `webview: tauri::Webview` et passe
`WorkspaceId::new(webview.label())` au cœur.

### Tests

`core::testing::core_in(dossier)` donne un `Core` complet et un `Recorder`, interface factice qui
note les appels à `Host` et `Views` et les événements émis.

## Particularités

- Traductions : `i18n/` embarque `locales/` (racine du dépôt, partagé avec `src/`), listé par
  `build.rs`.
- Réglages : `settings.toml` est régénéré à chaque écriture ; les clés inconnues sont reprises de
  l'ancien fichier (`render_keeping`).
- Mises à jour : `updater.rs` cherche, télécharge et vérifie la signature. Son état (`UpdateState`)
  reste hors de `Core`, confié à l'interface, qui fournit aussi la version, les points d'accès et la
  clé publique (`UpdateConfig`, `core.set_update_config`). `updater::install` remplace l'AppImage ou
  prépare l'installateur Windows, et rend un `Restart` à lancer à la sortie ; seule la version native
  s'en sert (`native/src/app/updates.rs`), Tauri installe par son plugin
  (`src-tauri/src/commands/updater.rs`).
- Refactorings : `refactor/` planifie (`Plan`) et applique en entier ou pas du tout
  (`refactor::apply`, `refactor::undo`) ; l'interface fournit ses documents ouverts (`Buffers`).
- Les pages web natives sont des vues de Tauri (`src-tauri/src/browser.rs`) : le cœur n'en voit que
  les méthodes de `Views`, les règles d'adresse, de navigation et de nouvelle fenêtre et la
  propriété des pages (`web_page.rs`, `core.web_pages`). La fonction « Page web » est
  abandonnée dans la version native.
- Le flux d'un terminal (`pty::PtyEvent`) porte les octets bruts : `pty::forward` les regroupe et
  les décode en UTF-8 pour l'interface (`pty::PtyMessage`), pour toutes les interfaces.
- Une commande de lancement de tâche Codex n'a rien à suivre elle-même : `tasks::task_launch` lance
  le suivi de la session (`codex_sessions::follow`) avant de rendre la commande.
- Après le tour d'un agent, vérification, réparation et relecture s'enchaînent dans `tasks/auto.rs`,
  sans interface. Un seul point d'entrée : `hooks::announce` (hooks de Claude, journal de Codex), qui
  émet aussi `ClaudeHook`. L'interface affiche `tasks:gate` et `tasks:step`, et ne décide de rien. Les
  rapports sont tapés dans le terminal lancé avec `IDEUH_TASK_SESSION` (donné par `task_launch`).
- La passation (`/ideuh:handoff` puis `/ideuh:reprise`) est menée par `handoff/` : machine à états
  (`machine.rs`), puis sessions, attente et reprise (`live.rs`). Elle connaît une session par le
  terminal lancé avec `IDEUH_CONVERSATION` ou `IDEUH_TASK_SESSION`. L'interface affiche
  `handoff:changed` et `handoff:failed`, et ouvre l'onglet demandé par `handoff:resume`.
- La fusion d'un run est menée par `integration::merge_for_user`, à la demande de l'utilisateur
  (`run_merge`) ou de Claude (MCP) : question sur les modifications locales, mise de côté, fusion,
  nettoyage. L'interface suit `run:merge` : elle ferme les vues qui disparaissent et montre le message.
- Prise en main d'un agent de graphe : `orchestrator/takeover.rs` arrête son tour, rend la session à
  ouvrir, puis relance le nœud quand elle se ferme (`SessionEnd`, reçu par `hooks::announce`).
- `tabs.rs` appelle `Views` en tenant le verrou des onglets : une implémentation ne doit pas revenir
  vers `tabs` pendant l'appel.
- `EventSink::send` (donc `core.emit` et `tabs::emit_project`) ne doit jamais être appelé en tenant
  `core.tabs` : pour un événement de projet, l'interface cherche les destinataires par
  `tabs::loaded_on`, qui reprend ce verrou, non réentrant, et le fil se bloquerait. Relâcher le verrou
  avant d'émettre. Seule exception, interne à `tabs.rs` : `TabsChanged`, de portée `App`, que `send`
  doit transmettre sans revenir vers `tabs`.
- Le presse-papiers passe par `arboard` (`clipboard.rs`), sans Tauri : `Host` n'en a pas.
