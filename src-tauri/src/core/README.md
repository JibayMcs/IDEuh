# Cœur d'IDEuh sans Tauri

Ce dossier est la fondation commune : ce que la logique voit de l'application qui l'héberge. Rien
ici n'importe `tauri`. L'implémentation pour Tauri est dans `../adapter.rs` ; celle de la version
native (gpui) viendra à côté, avec les mêmes traits.

| Élément                               | Remplace                                                                      |
| ------------------------------------- | ----------------------------------------------------------------------------- |
| `Core` (un `Arc`, à cloner librement) | `AppHandle`, `State<...>`                                                     |
| `CoreEvent`, `ProjectEvent`           | `app.emit(...)`, `emit_to(...)`                                               |
| `Sink<T>`, `StreamSink<T>`            | `tauri::ipc::Channel<T>`                                                      |
| `Host`, `Views`                       | dialogues, notifications, fenêtre, vues web, `asset_protocol_scope`           |
| `AppPaths` (`core.paths`)             | `app.path()`                                                                  |
| `WorkspaceId`                         | le label de la vue web, propriétaire d'onglets, de terminaux et de sessions   |
| `executor`, `error::blocking`         | `tauri::async_runtime`                                                        |

## Migrer un domaine

1. **Commandes** : déplacer les `#[tauri::command]` du module dans `../commands/<domaine>.rs`,
   déclaré dans `../commands/mod.rs`. Une enveloppe ne fait que convertir les arguments, appeler la
   fonction du cœur avec `&Core` et rendre son résultat (`crate::error::Error` se sérialise déjà
   comme avant). Garder le nom de la commande, les noms et les types JSON de ses arguments : c'est
   le contrat avec `src/`.
2. **Logique** : elle reste dans le module et prend `&Core` (ou `Core`, cloné, pour un fil). Jamais
   `AppHandle`, `State`, `Window`, `Webview` ni `Channel`.
3. **Enregistrement** : dans `../lib.rs`, remplacer `domaine::ma_commande` par
   `commands::domaine::ma_commande`, dans le groupe du domaine et lui seul.
4. **Liste d'exceptions** : retirer les fichiers migrés de `tauri_exceptions.txt` (trié, un chemin
   par ligne). Le test `core_sans_tauri` échoue si un fichier non listé importe `tauri`, et aussi si
   un fichier listé ne l'importe plus.
5. **États** : quand plus aucune commande ne demande `State<'_, MonEtat>`, retirer son
   `app.manage(...)` de `adapter::init`. L'état reste un champ de `Core`.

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
l'autre en migrant.

### Appeler le cœur depuis un module pas encore migré

`guard::check`, `alerts::alert`, `tabs::emit_project`, `tabs::roots`... prennent `&impl AsCore`, que
`Core` et `AppHandle` implémentent : le même appel marche avant et après la migration du module.
`app.core()` donne le contexte à partir d'un `AppHandle` (importer `crate::core::AsCore`).

### Événements

```rust
crate::tabs::emit_project(core, &root, ProjectEvent::GraphChanged { graph_id }); // un projet
core.emit(CoreEvent::SettingsError(message)); // toute l'application
```

Le nom et la charge JSON de chaque variante sont figés par un test dans `event.rs`.

### Flux

La fonction du cœur prend un `StreamSink<T>` et l'enveloppe lui donne le canal, qui implémente déjà
`Sink<T>` : `pty::spawn(&core, req, Arc::new(on_event), &owner)`. Un `mpsc::Sender<T>` convient
aussi (tests, version native). `send` rend `Err(Closed)` quand le destinataire est parti.

### Propriétaire

Une commande qui a besoin de savoir quelle vue l'appelle prend `webview: tauri::Webview` et passe
`WorkspaceId::new(webview.label())` au cœur.

### Tests

`core::testing::core_in(dossier)` donne un `Core` complet et un `Recorder`, interface factice qui
note les appels à `Host` et `Views` et les événements émis.

## Particularités

- `updater::UpdateState` garde un objet du plugin de mise à jour de Tauri : il ne peut pas être dans
  `Core` et reste confié à Tauri. Seuls `UpdateInfo` et `UpdateProgress` sont au cœur ; la mise à
  jour est à déplacer du côté de l'adaptateur.
- `browser.rs` manipule des vues web : c'est une implémentation de `Views`, dont le cœur ne voit que
  les méthodes sur les pages. Seuls ses propriétaires (`core.web_pages`) sont dans `Core`. Il reste
  une exception de `tauri_exceptions.txt`, avec ses commandes : la fonction « Page web » est
  abandonnée dans la version native.
- Le flux d'un terminal (`pty::PtyEvent`) porte les octets bruts : le regroupement et le décodage
  UTF-8 pour la page sont dans `commands/pty.rs`.
- `tabs.rs` appelle `Views` en tenant le verrou des onglets : une implémentation ne doit pas revenir
  vers `tabs` pendant l'appel.
- Le presse-papiers passe par `arboard` (`clipboard.rs`), sans Tauri : `Host` n'en a pas.
