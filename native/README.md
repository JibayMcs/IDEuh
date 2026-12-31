# IDEuh : l'application

Interface [gpui](https://crates.io/crates/gpui) et
[gpui-component](https://crates.io/crates/gpui-component) d'IDEuh, sur son cœur
(`../crates/ideuh-core`, voir son `src/core/README.md`). La logique est dans le cœur : ici, il n'y a
que l'interface et son branchement.

`native/` est un projet Cargo indépendant (son espace de travail, son `Cargo.lock`, sa version de
Rust). Trois binaires, dont seul le premier est le produit :

| Binaire              | Rôle                                                                   |
| -------------------- | ---------------------------------------------------------------------- |
| `ideuh-native`       | l'application : `ideuh-native [dossier]`                               |
| `ideuh-native-proto` | le prototype de J1 et ses bancs de mesure, inchangés (voir `PROTO.md`) |
| `ideuh-native-demo`  | prépare un projet de démonstration isolé (voir plus bas)               |

```sh
cd native        # rustup y lit rust-toolchain.toml : depuis la racine, une autre version de Rust serait prise
cargo run        # l'application
cargo run --bin ideuh-native-proto -- --bench-graph
```

`ideuh-native` accepte aussi `--hook`, `--mcp` et `--install <langage>` : le cœur relance l'exécutable
courant dans ces modes pour les conversations. Ils sont traités dans `main.rs`, avant tout le reste.

## Organisation

| Chemin                   | Rôle                                                                      |
| ------------------------ | ------------------------------------------------------------------------- |
| `src/main.rs`            | modes sans fenêtre, puis `app::run`                                       |
| `src/app/mod.rs`         | démarrage, services du cœur, arrêt                                        |
| `src/app/instance.rs`    | instance unique                                                           |
| `src/app/host.rs`        | `Host`, `Views` et `EventSink` pour gpui : un canal vers le fil principal |
| `src/app/closing.rs`     | fermeture protégée : décision, pause puis sortie, confirmation forcée     |
| `src/app/updates.rs`     | mises à jour : configuration, installation, redémarrage                   |
| `src/app/state.rs`       | `AppState` et `Workspace` : onglets, projets, distribution des événements |
| `src/app/commands/`      | registre des commandes, raccourcis, recherche floue                       |
| `src/app/layout.rs`      | disposition des panneaux : lecture au démarrage, écriture différée        |
| `src/app/saver.rs`       | `Saver` : écritures hors du fil principal, la plus récente en dernier     |
| `src/app/alerts/`        | alerte de quota proche, son des alertes                                   |
| `src/app/terminals.rs`   | demandes adressées au volet terminal (`TerminalRequest`)                  |
| `src/app/asks.rs`        | questions du cœur en attente (confirmations MCP)                          |
| `src/app/home.rs`        | `Home` : projets récents, poids disque, nettoyage                         |
| `src/app/tests.rs`       | tests de l'application sans affichage                                     |
| `src/ui/mod.rs`          | initialisation des vues, ouverture de la fenêtre principale               |
| `src/ui/main_window.rs`  | assemblage : barre de titre, barre d'activité, onglet actif, dialogues    |
| `src/ui/activity_bar.rs` | barre d'activité : une icône par vue, accueil et aide                     |
| `src/ui/help.rs`         | aide : raccourcis en vigueur, accès à la palette et aux préférences       |
| `src/ui/close/`          | boîte de la fermeture refusée                                             |
| `src/ui/confirm.rs`      | rendu des `window.prompt` (confirmations du cœur) : clavier, action rouge |
| `src/ui/tabs/`           | onglets de projet et leur indicateur d'activité (`activity`)              |
| `src/ui/titlebar.rs`     | barre de titre : onglets, Commandes, bypass, zones, thème, réglages       |
| `src/ui/statusbar/`      | barre d'état ; `fit` : ce qui tient, `quotas` : résumé et détail          |
| `src/ui/status/`         | widgets de la barre d'état : serveurs MCP, ressources de la machine       |
| `src/ui/web.rs`          | ouvrir une URL dans le navigateur du système                              |
| `src/ui/home/`           | accueil : cartes, graphique des poids, confirmation du nettoyage          |
| `src/ui/workspace/`      | projet d'un onglet, son dock (`chrome`) et sa disposition (`layout`)      |
| `src/ui/commands.rs`     | actions et routage des raccourcis                                         |
| `src/ui/palette/`        | palette, recherche de fichier et de symbole, plan du fichier              |
| `src/ui/search/`         | recherche et remplacement dans les fichiers                               |
| `src/ui/symbols/`        | état de l'index, icônes par genre, filtre du plan du fichier              |
| `src/ui/refactor/`       | aperçu, application et annulation des refactorisations ; renommage        |
| `src/ui/explorer/`       | volet explorateur : `tree` (état sans affichage), vue, actions, icônes    |
| `src/ui/git/`            | état Git ; `changes/`, `diff/`, `history/`, `rebase/`… : ses vues         |
| `src/ui/conversations/`  | conversations : liste, état, jauge, reprise, suppression, `usage`, `/`    |
| `src/ui/handoff/`        | passation : état, blocages, échecs, bandeau                               |
| `src/ui/terminal/`       | volet Terminal : onglets, recherche, cloche, persistance                  |
| `src/ui/debug/`          | débogage : configurations, points d'arrêt, pile, variables, console       |
| `src/ui/tasks/`          | panneau Tâches : graphes, tâches manuelles, files d'intégration           |
| `src/ui/node/`           | panneau du nœud sélectionné ; règles des actions, de la correction        |
| `src/ui/media/`          | visionneuse d'images, fiche des autres fichiers, visionneuse d'un nœud    |
| `src/ui/run/`            | vue d'un run : tâches, vérifications, fusion, abandon                     |
| `src/ui/orchestrate/`    | boîte « Orchestrer » (Planner, modèles de graphe) ; `planner` : son état  |
| `src/ui/ask/`            | boîte des questions du cœur                                               |
| `src/ui/graph/`          | onglets du centre (graphes, pages), canevas ; `state` : sans affichage    |
| `src/terminal/`          | un terminal : session, grille, souris, liens (aussi pour le prototype)    |
| `src/ui/settings/`       | panneau des réglages (`settings.toml`, par le cœur)                       |
| `src/i18n/`              | langue courante ; textes dans `../locales/`                               |
| `src/theme/`             | thèmes clair et sombre ; `roles` : surfaces, sélection, focus, tons       |
| `src/ui/state_style.rs`  | mot, icône et ton de chaque état (nœud, tâche, graphe, run)               |
| `src/ui/motion.rs`       | ce qui bouge : cadence commune, arrêt sans focus                          |
| `src/ui/style/`          | espacements, rayons, dimensions initiales du cadre                        |
| `src/ui/icons.rs`        | icônes Lucide embarquées                                                  |
| `src/editor/`            | éditeur : onglets de fichiers, disque, marges, langages ; et le prototype |
| `src/ui/lsp/`            | serveurs de langage : état, badge, journal, installation                  |
| `src/ui/problems/`       | panneau Problèmes, en bas à côté des terminaux                            |
| `src/{shell,graph}*`     | volets du prototype, à reprendre dans `ui/` quand leur tour vient         |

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

## Fermeture protégée

La croix de la fenêtre, la commande `Quit` et la fermeture d'un onglet passent par
`AppState::request_close`. `orchestrator::activity` du cœur interroge les projets (graphes,
vérifications, intégration, fusion), quel que soit l'onglet actif, projets encore actifs sans onglet
compris. Si quelque chose tourne, rien ne se ferme : aller à l'onglet, mettre en pause puis fermer
(la fermeture attend que plus rien ne tourne), ou forcer après confirmation. Une nouvelle façon de
quitter doit passer par `request_close`, jamais par `cx.quit()`.

Le redémarrage après une mise à jour (`CloseTarget::Restart`) suit le même chemin et demande en plus
l'accord avant d'arrêter ce qui tourne dans les terminaux. La nouvelle version n'est lancée qu'à la fin
de `app::run`, services arrêtés ; elle attend le verrou de l'instance unique, rendu avec le processus.

## Projet de démonstration

`ideuh-native-demo` prépare, dans un dossier neuf, de quoi revoir l'interface et refaire les mêmes
captures. Il n'appelle aucun fournisseur externe : seulement `git` en local et des fichiers. Il refuse
un dossier qui n'est pas vide.

```sh
cargo run --bin ideuh-native-demo -- /tmp/ideuh-demo           # --etats avant le dossier : un graphe de plus
```

Il affiche ensuite la commande qui ouvre le projet dans une instance à part, avec ses propres
dossiers de configuration, de cache et de données. Ces variables (`XDG_*`) ne valent que sous Linux :
ailleurs, l'application garderait les réglages de l'utilisateur. Thème, taille du texte et langue se
changent dans `config/ideuh/settings.toml` du dossier préparé.

| Graphe                          | Ce qu'il couvre                                                          |
| ------------------------------- | ------------------------------------------------------------------------ |
| Démo : graphe vide              | aucun nœud                                                               |
| Démo : ajout d'une API          | brouillon de cinq nœuds, celui des captures d'origine                    |
| Démo : recherche instantanée    | large, en pause : validation hors champ à droite, vérification en échec, |
|                                 | titre long, consigne d'un caractère et consigne plus haute que le volet  |
| Démo : 200 nœuds                | affichage et fluidité, une décision au milieu                            |
| Démo : tous les états `--etats` | un nœud par état ; terminé, donc jamais remis en pause à l'ouverture     |

`README.md` y est modifié et pas commité. Une modification **non enregistrée** ne survit pas à la
fermeture de l'éditeur, elle ne peut donc pas être préparée : `src/main.rs` s'ouvre au lancement, y
taper un caractère suffit.

Pour un projet en lecture seule, tenir son bail avant de l'ouvrir :

```sh
cargo run --bin ideuh-native-demo -- --lecture-seule /tmp/ideuh-demo/projet-demo
```

Ne pas exécuter ces graphes depuis l'application : « Exécuter » et « Reprendre » lancent de vrais agents.

## Couleurs, états et rythme

- **Surfaces** : `cx.theme()`, rempli par `theme::roles` ; `theme::roles(cx)` pour un rôle que
  gpui-component ne nomme pas. `theme::palette(cx)` reste réservée aux couleurs à sens précis
  (états Git, Claude, avertissements), qu'un test compare à `theme/web_theme.css`.
- **États** : `ui::state_style` donne `label()`, `icon(cx)` et `color(cx)`. Une vue ne choisit jamais
  elle-même la couleur d'un état, et ne la montre jamais sans son mot ou son icône.
- **Mouvement** : `StateStyle::mark(taille, cx)` montre l'icône d'un état, animée si le travail est en
  cours ; `icon(cx)` reste immobile. Tout passe par `ui::motion` : douze pas par seconde sur une
  horloge commune (`motion::steady`), et rien du tout quand aucune fenêtre n'a le focus. Chaque
  nouvelle fenêtre annonce donc le sien à `motion::window_changed`. Le canevas du graphe reçoit
  l'heure du cycle dans `Scene::motion` ; `None` : rien ne bouge.
- **Rythme** : `ui::style`. `Frame::of(taille)` donne des dimensions de départ, pas des tailles figées.

## Barre d'état

`ui::statusbar` ne mesure rien : elle observe le projet à l'écran (Git, serveurs de langage, tâches,
MCP) et les quotas communs (`ui::conversations::usage`), qui ont leurs propres minuteries. Accueil et
réglages ne gardent que les quotas et la machine. Une mesure manquante s'écrit, elle ne vaut jamais
zéro ; sans serveur prêt, les compteurs montrent un tiret. Le coût suit `appearance.show_costs`, la
machine `appearance.show_system`. Quand la place manque, `fit` envoie la machine, le coût puis MCP
dans le menu de débordement, et retire enfin les jauges des quotas, jamais leur pourcentage, puis le
langage du fichier. La branche et le serveur se tronquent. Un assistant qui n'est pas installé n'est que
dans le détail des quotas. C'est la seule barre d'état : l'éditeur n'en a pas, il donne la position du
curseur par `EditorView::caret`. Un clic sur un compteur affiche sa vue (`WorkspaceView::show`), sans
jamais la replier. Un élément dont le détail est ouvert reste dans la barre : c'est lui qui le porte.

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
raccourci n'est pas intercepté. Ne pas passer par `cx.bind_keys` pour une commande du registre : les
réglages ne la verraient pas.

Une action peut porter une valeur (`ToggleView(View::Changes)`) ; le titre reçoit alors la sienne
entre accolades au registre, et `Command::label()` donne le titre complet. Les commandes d'un projet
sont écoutées dans `ui/palette/project.rs`. `ui/palette/offer.rs` retire de la palette celles qui
n'auraient rien à faire (aucun dépôt, thème déjà actif…) et donne leur titre à celles qui basculent.

### La disposition des panneaux

`WorkspaceView::layout()` place les panneaux : `show`, `hide`, `toggle`, `toggle_zone`, `reset`. Ne
pas agir sur le `DockArea` directement : `ui/workspace/layout.rs` y applique la disposition
(`arrangement.rs`, un modèle sans affichage) et la relit après chaque geste de l'utilisateur. Un
panneau masqué quitte le dock sans perdre son état. L'éditeur masqué laisse sa place à la zone de
droite, sinon de gauche, sinon du bas ; ouvrir un fichier, un graphe ou une page le réaffiche.

La disposition est commune à tous les projets et enregistrée sous la clé `native` de
`~/.config/ideuh/layout.json` ; le reste du fichier vient d'une installation Tauri, et sert de
disposition de départ tant que la clé n'existe pas. Un nouveau panneau s'ajoute à `View` et à la liste
de `panels.rs` : les dispositions déjà enregistrées le reçoivent dans sa zone par défaut. Son icône,
son titre et sa commande se déclarent dans `ui/workspace/identity.rs`, que lisent la barre d'activité
et l'habillage du dock (`chrome.rs`).

Sans disposition enregistrée, `Arrangement::first` replie Conversations et réduit le bas à ses
onglets. Conversations se déplie si le projet a déjà des sessions, tant que l'utilisateur n'a touché à
rien ; ensuite seuls ses choix comptent. Replier un volet n'arrête jamais un terminal.

La barre centrale (`ui/graph/tabs.rs`) réunit graphes, pages et fichiers. Il n'y a pas d'onglet
« Éditeur », mais le panneau garde son nom enregistré `ideuh.editor`.

### Ouvrir un fichier

Ctrl+P, Ctrl+T et la recherche (Ctrl+Maj+F) émettent `app::commands::OpenFile` sur le `Workspace`
du projet ; l'éditeur du projet l'ouvre dans un onglet (`ui/workspace/panels.rs`), à la position
donnée. Ctrl+W referme le fichier affiché, et ferme l'onglet du projet quand il n'y en a pas.

### L'éditeur

`editor::EditorView` (`WorkspaceView::editor()`) tient les fichiers ouverts d'un projet, un
`EditorState` de gpui-component par onglet. L'état des tampons vient de `ideuh_core::documents`.

- **Disque** : à chaque `fs:changed`, et quand on revient sur un onglet, le fichier est relu. Sans
  modification locale il est rechargé (annulable, curseur et défilement gardés) ; sinon un bandeau
  propose de recharger ou de garder. Un fichier modifié supprimé ou déplacé reste ouvert, marqué «
  supprimé sur le disque » : « Enregistrer » le recrée, « Fermer » demande confirmation
  (`removed`, `is_gone`), que la suppression vienne d'IDEuh ou d'ailleurs ; un fichier non modifié se
  ferme. Un fichier introuvable est relu 200 ms plus tard avant d'être tenu pour supprimé : beaucoup
  d'outils remplacent un fichier en deux temps. Un renommage suit le tampon. Si le nouveau nom est déjà pris par un tampon
  modifié d'un fichier disparu, ce tampon reste à son ancien chemin, marqué.
- **Longueurs** : `ideuh_core::documents` reçoit la longueur en octets avec chaque texte (`edited`,
  `saved`). Deux textes de longueurs différentes ne sont pas comparés caractère par caractère : la
  frappe ne coûte pas une comparaison de tout le fichier.
- **Fermeture** : un fichier modifié demande confirmation, y compris quand on ferme l'onglet du
  projet ou l'application (`Workspace::unsaved`, `app/closing.rs`).
- **Session** : onglets et fichier affiché sont dans `ideuh.session:<racine>`
  (`local_store::{editor_tabs, save_editor_tabs}`), sous les clés de la version Tauri. Un onglet restauré
  n'est lu que lorsqu'on l'affiche.
- **Recherche** : Ctrl+F et Ctrl+H ouvrent le panneau de gpui-component, Ctrl+G va à une `ligne` ou
  `ligne:colonne`.
- **Langages** (`languages.rs`) : les grammaires de gpui-component. Go, Kotlin, Python et GDScript
  viennent du cœur : deux versions d'une grammaire auraient les mêmes symboles C. JavaScript est
  la version 0.23 de gpui-component, aussi celle du cœur (un seul symbole `tree_sitter_javascript`
  dans le binaire, testé par `javascript_and_typescript_files_are_colored`). Ne pas activer leurs
  features ni `tree-sitter-languages`. Les requêtes de Kotlin et de GDScript sont
  écrites ici. `.env`, INI et fichiers de scène Godot sont coloriés ligne par ligne (`lines.rs`). XML
  et Vue empruntent la grammaire HTML, SCSS et Less celle de CSS ; les autres restent en texte.

Pour les fonctions qui s'ajoutent à l'éditeur (serveurs de langage, blame, marges Git, débogage) :

| Besoin                    | API                                                                                  |
| ------------------------- | ------------------------------------------------------------------------------------ |
| ouvrir à une position     | `open_at(path, Some(Target), …)` : lignes et colonnes à partir de 1, colonnes UTF-16 |
| le texte d'un fichier     | `state(path)`, `active_state()` : `None` tant qu'il n'est pas lu                     |
| remplacer un texte        | `replace_text(path, text, …)` : annulable, reste à enregistrer                       |
| suivre les fichiers       | `EditorEvent::{Loaded, Edited, Saved, Renamed, Closed}`                              |
| marges et fonds de lignes | `set_marks(path, Layer, Vec<LineMark>)`, `marks(path, Layer)` : icône, bande, fond   |
| texte à gauche des lignes | `set_annotations(path, Vec<Annotation>)`                                             |
| bandeau d'un fichier      | `set_notice(path, Some(Notice))` : un texte et un bouton                             |
| lire, enregistrer à côté  | `load(path, …)`, `save_path(path, …)` : sans changer le fichier affiché              |
| montrer un texte ailleurs | `side_text(path, …)` : une autre version ; `surface(&state)` : avec la police réglée |
| clic dans la marge        | `EditorEvent::GutterClicked { path, line, area }`                                    |

Chaque fonction pose sa couche (`Layer`) sans connaître les autres : sur une ligne, l'icône et le fond
viennent de la dernière couche qui en a. Les marques valent aussi pour un fichier fermé et suivent
leurs lignes pendant la frappe ; `MarksMoved` le signale à qui doit les enregistrer.

#### Markdown

Un fichier `.md`, `.markdown` ou `.mdx` a trois présentations : source, côte à côte, aperçu seul (trois
boutons au bout des onglets, commandes `markdown.*` de la palette). Le mode vaut pour tous les projets
et se retient dans `ideuh.markdownMode`.

- `ui/markdown/blocks.rs` découpe le texte en blocs avec pulldown-cmark, hors du fil principal, et au
  plus une fois toutes les 120 ms pendant la frappe. `preview.rs` les montre dans une liste : seuls
  ceux à l'écran sont dessinés (`TextView` de gpui-component), et une frappe ne redessine que les
  siens. Un seul bloc de code ou tableau de plusieurs milliers de lignes reste dessiné d'un tenant.
- Chaque bloc connaît sa ligne : le côté que l'on fait défiler mène, l'autre suit
  (`editor/markdown.rs`).
- `links.rs` : le web s'ouvre par `Host::open_url`, un chemin relatif dans un onglet s'il est dans le
  projet (`guard::check`, `#L12` va à la ligne), `#titre` défile ; rien d'autre ne s'ouvre. Les images
  relatives sont lues sur le disque ; celles du web ne sont pas téléchargées.
- Le HTML brut s'affiche comme du texte ; ses commentaires sont ignorés.
- `ui::markdown::message` met en forme les messages d'agent du panneau de nœud.

#### Gros fichiers

gpui-component calcule les plis par une fonction récursive, un appel par niveau de l'arbre
syntaxique, y compris sur le fil principal. Une instruction incomplète en cours de frappe suffit à
tree-sitter pour imbriquer tout le reste du fichier (profondeur 5 800 sur un fichier Rust d'1 Mo,
contre 3 quand il est valide) : la pile débordait. Trois parades :

- `editor/syntax.rs` fournit la coloration et les plis de tous les éditeurs : l'arbre y est parcouru
  sans récursion, la pile des fils n'a donc pas à être agrandie. Testé sur un fil de 2 Mio
  (`the_deepest_tree_fits_in_a_small_stack`, `the_deepest_file_is_edited_with_a_small_stack`) ;
- `editor/large.rs` : au-delà de 20 000 lignes ou 2 Mo, ni analyse syntaxique ni plis, et la barre
  d'état le signale (« gros fichier »). Le mode vaut aussi après un collage qui franchit le seuil, et
  pour les versions d'un conflit ;
- marges, annotations et diagnostics : une image ne parcourt que les lignes visibles, une frappe ne
  décale les suivantes qu'à la lecture (`editor/sliding.rs`), et seuls les diagnostics à moins de 200
  lignes de l'écran sont soulignés.

Mesure du 29/12/2026 (`--bench-editor`, build release, écran virtuel xvfb avec rendu logiciel,
machine occupée par d'autres compilations), en millisecondes, du clavier à l'image soumise :

| Fichier                             | Ouverture | Frappe médiane / p95 | Défilement médiane / p95 |
| ----------------------------------- | --------- | -------------------- | ------------------------ |
| 1 Mo, 11 750 lignes, avec analyse   | 67        | 17 / 39              | 14 / 19                  |
| 1 Mo, 19 700 lignes, avec analyse   | 59        | 19 / 58              | 15 / 39                  |
| 10 Mo, 114 857 lignes, gros fichier | 53        | 15 / 28              | 14 / 18                  |

### Images et autres fichiers

`ui::media::MediaView` remplace le texte pour les images (ajuster, taille réelle, zoom, déplacement,
copie) et affiche une fiche pour les vidéos, sons, PDF et autres binaires connus. « Ouvrir avec
l'application par défaut » passe par `ideuh_core::open::open_file`, qui refuse les programmes et les
fichiers hors des dossiers autorisés.

### Serveurs de langage

`ui::lsp::LspProject` (`EditorView::lsp()`) porte les serveurs d'un projet : ceux de
`ideuh_core::lsp_client`, avec les réglages et la boîte à outils du cœur. L'éditeur lui
transmet la vie des fichiers (`editor/lsp.rs`) ; il annonce en retour `LspUpdate`, sur le fil
principal. `client_for(path)` donne le client prêt d'un fichier, à appeler depuis `cx.spawn`.

- **Démarrage** : au premier clic, à la première frappe ou à l'ouverture d'un fichier par un geste
  (mode « à la demande ») ; les onglets rouverts par la session n'en lancent aucun.
- **Au fil de la frappe** (`editor/providers.rs`) : complétion (Ctrl+Espace), survol, définition (F12,
  Ctrl+clic ; l'index du projet sans serveur), signature (Ctrl+Maj+Espace), correctifs (Ctrl+.).
  La requête part de la tâche rendue, jamais de l'appel : l'éditeur appelle avant que la frappe ne
  soit transmise au serveur.
- **Colonnes** : octets dans le cœur, caractères dans gpui-component, UTF-16 pour la recherche et
  l'index (`editor/columns.rs`, `Target::unit`).
- **Diagnostics** : gpui-component efface les siens à chaque modification. Ils sont gardés par
  fichier, déplacés avec le texte et reposés ; la marge est la couche `Layer::Diagnostics`.
- **Éditions d'un serveur** : `EditorView::apply_edits` pour un fichier ouvert (une étape
  d'annulation), `RefactorView` pour le reste. Formater : Alt+Maj+F.
- **État** : pastille en bas de l'éditeur (veille, démarrage, mode d'analyse, journal) et bandeau
  d'installation.

Dans les tests, aucun serveur de la machine n'est lancé (`ui/lsp/tests.rs` en fournit un factice).
Avec les vrais, s'ils sont installés : `cargo test --lib real_servers -- --ignored --nocapture`.

### Skills

`ui/skills/` est une page du centre, une par projet (commande `view.skills` : barre d'activité, palette,
menu Affichage ; lien dans Préférences > plugin Claude). Elle liste les skills d'`ideuh_core::skills`
et les montre avec le texte et l'aperçu de l'éditeur ; ceux des plugins sont en lecture seule. Un texte
pas enregistré est déclaré à la fermeture protégée (`Workspace::set_draft`), et un fichier changé sur
le disque n'est jamais écrasé sans choix. Les skills hors du projet n'étant pas surveillés, la page
relit le disque toutes les 2 s tant qu'elle est affichée.

### Recherche et remplacement

Ctrl+Maj+F (la sélection de l'éditeur, sur une ligne, devient la recherche) : texte ou expression
régulière, casse, mot entier, filtres inclure et exclure, par `ideuh_core::search`. Le chevron ouvre
le remplacement : chaque occurrence montre l'ancien et le nouveau texte, se remplace seule, par
fichier ou toutes (Ctrl+Entrée, avec confirmation), et peut être écartée. Une occurrence écartée le
reste d'une recherche à l'autre et n'est jamais remplacée par « Tout remplacer » (`search/excluded.rs`).
C'est la demande qui a donné
les résultats affichés qui est écrite ; les fichiers ouverts avec des modifications non enregistrées
sont laissés de côté, les autres onglets sont relus.

### Symboles

Ctrl+T cherche dans l'index du cœur, Ctrl+F12 liste les symboles du fichier ouvert (texte de
l'éditeur, enregistré ou non, sans index). L'état de l'index (`index:status`) est au pied de Ctrl+T :
`ui::symbols::IndexIndicator` s'abonne au `Workspace`.

### Refactorisations

Une vue qui produit un plan (`ideuh_core::refactor::Plan`, depuis un `WorkspaceEdit` de serveur de
langage par exemple) émet `ui::refactor::PreviewRefactor` sur le `Workspace`. L'aperçu lit les
fichiers, coche tout, puis applique les changements retenus en entier ou pas du tout ; un fichier
changé depuis l'aperçu fait tout refuser. Les fichiers ouverts, affichés ou non, sont modifiés
dans l'éditeur (`refactor/buffers.rs`, à enregistrer, annulable), les autres sur le disque. La vérification et
l'écriture se font hors du fil principal, qui ne prête que les textes ouverts ; une frappe dans un
fichier concerné pendant l'opération la fait refuser. « Annuler le dernier
refactoring » est dans la notification et la palette.

F2 dans l'éditeur renomme avec le serveur de langage s'il est prêt : aussitôt si seul le fichier affiché
change, après l'aperçu sinon. Sans serveur, c'est un renommage textuel (mot entier, même casse, fichiers
du même langage), toujours montré avant.

### Git

`ui::git::GitProject` est l'état Git d'un projet, commun aux vues Git (`ChangesView::git()`) : dépôts,
dépôt affiché (choix gardé, `ideuh.activeRepo:<racine>`), statut relu sur `fs:changed`, et
récupération en arrière-plan (`[git] auto_fetch_minutes`, dernier échec dans l'infobulle de
« Fetch »).

- **Une écriture** passe par `GitProject::run` (ou `perform` quand il n'y a que la réussite à
  annoncer), avec une fonction de `ideuh_core::git_cli` : le `git` du système, jamais git2. Une
  opération à la fois (`git_model::queue`), l'état est relu avant que le résultat ne soit rendu.
  `GitProject::hold` garde la file pour plusieurs opérations de suite (`run_held`) : rien ne passe
  entre un commit et son push. La récupération automatique (fetch en arrière-plan) reste hors de
  cette file : elle ne fait rien refuser, et seuls fetch, pull et push attendent qu'elle finisse.
- **Textes non enregistrés** : bascule, pull, stash, fusion et rebase changent les fichiers sur le
  disque. Si l'éditeur a des modifications non enregistrées dans le dépôt, ils demandent d'abord
  confirmation en nommant ces fichiers (`unsaved_warning`). « Abandonner » nomme ceux en conflit.
- **Panneau Modifications** (`changes/`), à côté des fichiers. Il n'a pas
  d'index à part : cocher un fichier, c'est le mettre dans le prochain commit, et le cœur l'indexe à
  ce moment-là. Commit, amend, commit et push (Ctrl+Entrée, Ctrl+Maj+Entrée), message rédigé par
  l'assistant (annulable), fetch, pull, push (« Forcer » si les branches ont divergé), annulation d'un
  fichier (refusée tant que son texte n'est pas enregistré, sous l'ancien nom compris, comme un
  bloc), ignorer, stash. Les règles du commit et le message gardé par dépôt sont ceux du cœur
  (`git_model::draft`). Pendant une fusion, un rebase, un cherry-pick ou un revert, ou si un fichier
  coché est en conflit, les boutons de commit sont désactivés et la raison est écrite au-dessus
  (`Draft::can_commit`) ; « Continuer » conclut l'opération. Un fichier qui entre en conflit est
  décoché, puis recoché une fois résolu s'il l'était avant. Le filtre « seulement cette conversation »
  (`filter.rs`, retenu dans `ideuh.changesFilter`) ne change pas ce que prend le commit : les fichiers
  cochés qu'il masque sont annoncés.
- **Diff** (`diff/`) : un onglet du centre par fichier (`diff::open`, `Source::working` ou
  `Source::commit`, `Source::conversation`), avec le composant `Diff` de gpui-component : deux colonnes ou une seule, contexte
  ou fichier entier, F7 et Maj+F7 d'un bloc à l'autre, et les deux versions au choix (disque, HEAD,
  commits du fichier). Sous chaque bloc d'un fichier modifié : l'écarter du commit, ou l'annuler. Les
  blocs et le patch affiché viennent du cœur (`git_model::file_diff`).
- **Marges** (`diff/margins.rs`) : lignes ajoutées, modifiées et supprimées depuis HEAD, d'après le
  texte de l'éditeur, enregistré ou non.
- **Conflits** (`conflicts/`) : un onglet pour le projet (`conflicts::open`). Fichiers en conflit,
  version actuelle, résultat et version entrante. Le résultat est l'éditeur du fichier lui-même :
  garder l'une, l'autre ou les deux s'annule par Ctrl+Z, et « Marquer comme résolu » l'enregistre
  d'abord. « Tout prendre » attend que les deux versions soient lues, pour annoncer une suppression.
  Le bandeau de l'opération en cours (`conflicts::banner`), commun au panneau, porte
  « Continuer » et « Abandonner ».
- **Rebase interactif** (`rebase/`) : boîte ouverte depuis le panneau (`rebase::open`, jusqu'à un
  commit au choix ou sur les commits à pousser) : garder, reformuler, fusionner, supprimer, déplacer.
  Il s'arrête à la première fusion rencontrée dans l'historique. Lancer une liste qui supprime
  (drop, squash, fixup) ou réécrit un commit déjà poussé demande d'abord confirmation, avec ces
  commits (`rebase::plan::at_risk`). La question s'affiche par-dessus la boîte : refuser y ramène,
  avec la liste préparée.
- **Branches, tags et commits** (`ops.rs`) : les opérations de `GitProject` communes aux vues
  (bascule, création, renommage, suppression, fusion, revert, cherry-pick, tags), avec leurs questions.
  Une branche non fusionnée demande une seconde confirmation, et seulement si Git la refuse pour cette
  raison (`git_cli::git_branch_unmerged`) ; une autre erreur est simplement affichée. Un conflit laissé
  par une fusion, un revert ou un cherry-pick est annoncé.
- **Menu des branches** (`branches/`) : `BranchButton`, la branche courante d'une barre, ouvre la liste
  des branches locales et distantes ; un clic montre les actions d'une branche, un double-clic y
  bascule.
- **Historique** (`history/`), à côté des modifications : journal lu par pages de 300, graphe des
  commits (voies de `git_model::commit_graph`), toutes les branches ou une seule, filtre, historique
  du fichier ouvert. Un clic sur un commit montre son message et ses fichiers, un clic sur un fichier
  ouvre son diff dans un onglet ; le reste est dans le menu contextuel, dont le rebase interactif
  jusqu'à ce commit. Il n'est lu que lorsque le panneau est affiché.
- **Annotations** (`history/blame.rs`) : le bouton du panneau Historique montre ou masque le blame du
  fichier ouvert dans la marge de l'éditeur (`set_annotations`), groupes et étiquettes du cœur. Il est
  relu quand l'état Git change et à l'enregistrement ; un clic dans la colonne montre le commit de la
  ligne, sauf tant que le texte est modifié.

### Débogage

`ui::debug::DebugView`, onglet Débogage à côté du Terminal, affiche la session du cœur
(`ideuh_core::dap_session`), qui parle à l'adaptateur et l'installe au besoin, après confirmation. La
vue garde une copie de l'état, relue à chaque `DebugEvent::Changed`.

- Configurations : celles de `.ideuh/run.toml` et celles détectées. Le choix est enregistré dans
  `ideuh.run:<racine>`, les points d'arrêt dans `ideuh.breakpoints:<racine>` : les clés de la version
  Tauri, reprises par `local_store`.
- `breakpoints` distingue les lignes affichées de celles transmises. Une frappe déplace les
  premières ; la session et le disque ne les reçoivent qu'à l'enregistrement du fichier, car le
  débogueur lit le fichier du disque. Fermer sans enregistrer les ramène à leur place. Sur un
  tampon modifié, un point d'arrêt ajouté attend aussi l'enregistrement ; un point retiré est transmis
  tout de suite si aucun n'a bougé (`toggle_sent`). Renommer un fichier modifié transmet, sous le
  nouveau nom, les lignes du disque.
- Fermer un onglet, ou l'application, arrête sa session avant de tuer les adaptateurs : `disconnect`
  avec `terminateDebuggee`, attendu quatre secondes au plus. C'est un crochet du cœur
  (`ProjectState::before_close`), que `project::closed` fait tourner avant de tuer les processus de
  l'onglet, et la fermeture de l'application avant de retirer la fenêtre (`run_before_close`).
- Marges : couches `Breakpoints` et `Debug` de l'éditeur.
- Sans projet lu, F5 le dit (notification) au lieu de ne rien faire, et un point d'arrêt posé
  (clic dans la marge, F9) attend la lecture du projet, puis s'ajoute à ceux qui sont lus.
- Raccourcis : F5 lancer ou
  continuer, F6 pause, Maj+F5 arrêter, Ctrl+Maj+F5 redémarrer, F9 point d'arrêt, F10, F11 et
  Maj+F11 pas à pas principal, entrant et sortant. Un terminal actif garde ces touches.

Le test `a_rust_program_is_debugged_with_codelldb` mène une vraie session ; il s'ignore, en le
disant, si CodeLLDB n'est pas installé.

### Un graphe

`ui::graph::tabs::open_graph` (ou l'événement `OpenGraph` sur le `Workspace`) ouvre un graphe dans un
onglet du centre, à côté de l'éditeur (`CenterTabs`) ; `graph:open` du cœur fait de même. Ctrl+W ferme
d'abord le graphe ou la page affichés. Une page (diff, conflits) s'ouvre en émettant
`ui::graph::pages::OpenPage` sur le `Workspace`. `CenterTabs::active()` donne le `GraphView` affiché, et
`GraphView::board()` son état : `selected()` pour les nœuds choisis.

- **État** (`state.rs`, `Board`) : caméra, sélection, gestes et édition, sans affichage. Les règles
  (ce qui se modifie, cycles, disposition) sont celles de `ideuh_core::graph_model`.
- **Dessin** (`scene.rs`, `paint.rs`) : `Scene::items` décrit cartes, liens et textes en coordonnées
  du monde ; `paint.rs` les peint sur le canevas, limités à ce qui est visible. Pendant un déplacement, seules les
  cartes tenues changent de place ; tous les liens sont reconstruits à chaque mouvement, ce qui reste
  peu coûteux. La disposition entière n'est refaite qu'au relâchement.
- **Export en PNG** (`export.rs`) : la même liste d'éléments, pour tout le graphe et sans sélection ni
  poignées, dessinée par resvg sur le processeur. Trois pixels par unité au moins, moins pour un
  graphe immense (16 000 px de côté, 90 Mpx au plus). Le fichier vient du dialogue du système.
- **Présentation** (`look.rs`) : sens, liens courbes ou à angles droits, espacement, ajustement des
  cartes à leur titre, copie du numéro. Changer de sens oublie les positions des nœuds, enregistrées
  dans le graphe : refusé quand une autre instance pilote le projet. Une carte se déplie par son
  chevron et se redimensionne par son coin bas droit.
- **Liens de fichiers** (`links.rs`) : entre deux nœuds que leurs verrous empêchent de tourner
  ensemble, par la règle du planificateur (`scheduler::overlap`), sauf s'ils dépendent directement
  l'un de l'autre. La légende les explique et les masque.
- **Vue gardée** (`view.rs`) : caméra, présentation, tailles et dépliage des cartes, un fichier par
  graphe dans `graph-views/`, à côté de la configuration de l'application. Elle ne vaut que pour le
  graphe créé à la même date : un numéro réutilisé ne la reprend pas.
- **Enregistrement** (`sync.rs`) : regroupé, une écriture à la fois. Un changement venu du cœur
  pendant un geste ou une écriture est relu juste après, sans écraser la modification en cours.

- **Édition à chaud** : sur un graphe en cours, les nœuds et les liens
  modifiés ne sont pas enregistrés aussitôt (un nœud ajouté partirait avant sa consigne). Un bandeau
  propose « Appliquer » (un seul `graph_save`, refusé par le cœur pour ce qui a déjà démarré) ou
  « Abandonner ». Une relecture garde ces modifications (`edit::with_local_edits`), et fermer
  l'onglet aussi ; elles sont perdues en quittant. Positions, réglages, titre et objectif restent
  enregistrés aussitôt. L'enregistrement automatique ne se fie pas au statut affiché : si le graphe a
  été repris entre-temps, le cœur ne l'écrit pas (`save_unless_running`) et le bandeau apparaît.
  Graphe en pause, le bandeau le dit ; terminé ou annulé entre-temps, il annonce que les
  modifications ne peuvent plus être appliquées et ne propose que « Abandonner ».
- **Formulaire** (`ui/node/form.rs`) : en édition, il remplace le panneau
  d'un nœud que le cœur laisse modifier (`edit::node_editable` : ni démarré, ni lancé). Titre, type,
  dépôt (s'il y en a plusieurs), consigne, commande ou vérifications, critères, chemins, dossiers en
  lecture seule, verrous, exécuteur, modèle, effort ou palier, risque, dépendances. Chaque saisie
  passe par `Board::update_node`, donc par le même enregistrement que le reste de l'édition ; les
  problèmes affichés sont ceux de la validation du cœur (`orchestrator::validate`). Les dossiers en
  lecture seule du graphe sont dans l'en-tête, modifiables en brouillon.
- **Nœud pas encore enregistré** : les actions qui le demandent au cœur (point de pause, ignorer)
  sont désactivées, et il ne compte pas dans « x/y intégrées ».

Un seul nœud sélectionné ouvre son panneau (`ui/node/`), à droite du canevas. Ses boutons le font
flotter à côté du nœud (redimensionnable par son coin) ou l'ouvrent dans sa propre fenêtre
(`ui/node/window.rs`), qui suit la sélection ou reste sur son nœud. `ui/graph/panel.rs` gère ces
places ; le choix et la taille du panneau flottant sont gardés pour tous les graphes. La fenêtre à part
se ferme avec l'onglet du graphe et avec la fenêtre du projet. Le panneau montre :

- **Détail** : décision attendue (points de relecture numérotés à corriger, écarter avec une raison
  ou laisser, consigne libre, actions), consigne, critères, résultat et verrous ;
- **Conversation** : le journal de l'agent, relu à chaque action ;
- **Vérifications** : la sortie des gates, relue chaque seconde tant que le nœud est en cours ;
- **Fichiers** : le diff du worktree de la tâche depuis sa base (`reviewer::task_diff`) ;
- **Médias** : ceux de l'agent, marqués vus à l'ouverture de l'onglet. Un clic ouvre la visionneuse
  plein écran (`ui/media/lightbox.rs`) : flèches pour naviguer, Suppr pour supprimer après
  confirmation, Échap pour fermer.

Le pied porte la session (ouvrir, prendre la main, rendre la main, arrêter) et le point de pause en
fin de nœud, montré aussi par une icône sur la carte. Prendre la main arrête le tour de l'agent et
ouvre sa session ; « Rendre la main » ferme le terminal, et le nœud reprend quand la session annonce
sa fin (`SessionEnd`). Sinon, « Revérifier » le relance.

### Une question du cœur

`ProjectEvent::McpAsk` est pris par `AppState` avant le routage (onglet ouvert ou non) et affiché
par `ui/ask/`, par-dessus la fenêtre. Le cœur décide du bypass et du délai : la boîte se referme sur
`mcp:expired`, et `mcp:auto` (accepté sans demander) n'est qu'une notification.

### Un terminal

Les processus sont ceux du cœur (`ideuh_core::pty`), au nom du `Workspace` : ils s'arrêtent avec son
onglet. Pour ouvrir un terminal depuis une autre vue, émettre `app::terminals::TerminalRequest` sur le
`Workspace` : `Run` lance une commande dans un nouvel onglet, `Show` montre une session déjà ouverte.
La session d'une tâche s'affiche par `TerminalsPanel::open_task`.

- **Persistance** : seul le nombre de shells est gardé (`terminals` de
  `ideuh.session:<racine>`, voir `crates/ideuh-core/tests/contracts/README.md`). Les noms donnés à la
  main, les commandes et les tâches ne reviennent pas au redémarrage.
- **Recherche** dans l'historique : `terminal.search` (Ctrl+Alt+F).
- **Liens** : une URL, ou un fichier existant du projet (`chemin:ligne:colonne`), avec Ctrl+clic
  (Cmd sur macOS).
- **Historique** : le réglage du terminal, plafonné à 32 Mio de cellules par terminal.

### Ouvrir une conversation

Le panneau (`ui/conversations/`) demande la commande au cœur (`conversations::launch`), puis émet
`app::terminals::TerminalRequest` sur le `Workspace` ; le volet terminal ouvre l'onglet avec
l'environnement donné, qui rattache le terminal à la session. `handoff::open_sessions` dit ensuite
quelles sessions sont ouvertes, et `claude:hook` ce qu'elles font. Une session ouverte ne se relance
que sur demande (`TerminalCommand::replace`) : `TerminalRequest::Show` montre son onglet. En retour, le
volet terminal émet `SessionShown` : la session affichée devient l'active du projet.

- **Relance** (`relaunch.rs`) : chaque session garde le bypass et les options de Claude de son
  lancement. S'ils ne sont plus ceux des réglages, un bandeau propose de la relancer dans son onglet.
  Le bypass d'une session se voit sur sa ligne et sur son onglet.
- **Fichiers modifiés** (`files.rs`) : dépliés sous la conversation (`review::conversation_files`),
  relus quand elle avance. Un clic ouvre le diff depuis son début (`Rev::Conversation`).
- **Aperçu** (`preview.rs`) : au survol, les derniers messages (`conversations::tail`).
- **Envoyer à Claude** (`mention.rs`) : une vue émet `Mention` sur le `Workspace`. Le texte
  (`@src/a.rs#L3-7 `) est tapé sans être validé dans la session active, sinon dans une autre session
  ouverte, sinon dans une nouvelle conversation, une fois l'assistant prêt. Dans
  l'éditeur : Ctrl+Alt+K (`editor.sendToClaude`).

La suppression (`conversations::delete`) met les fichiers de la session à la corbeille du système,
sans repli sur une suppression définitive, et refuse une session ouverte.

La **passation** vise la dernière conversation ouverte depuis le panneau (ou la seule ouverte) : le
cœur envoie `/ideuh:handoff`, annonce son état (`handoff:changed`), puis `handoff:resume` fait ouvrir
par le panneau la nouvelle conversation qui reçoit `/ideuh:reprise`. Les **commandes slash** viennent
de `ideuh_core::slash` (`slash_commands.json`) et de
`claude_cli::project_commands` ; la commande choisie est tapée dans la session sans être validée.

### Les alertes de bureau

Le cœur les décide (`ideuh_core::alerts`, réglages `[notifications]`) et le `Host` les affiche :
agent qui attend, tour ou graphe terminé, vérification en échec. `app/alerts/` ajoute le quota proche
(85 %, une fois par limite) et le son (`notifications.sound`, désactivé par défaut).

### Une traduction

Les textes sont ceux de `locales/<langue>/<domaine>.json`, à la racine du dépôt : réutiliser une clé
existante quand le texte est le même ; un texte propre à l'interface va dans `native.json`. La même clé dans `fr` et `en`, puis `t("domaine.cle")`,
`t_with("domaine.cle", &[("nom", valeur)])` pour un texte contenant `{nom}`, ou `t_count` pour un
pluriel (`<clé>_one` / `<clé>_other`). Le test `crates/ideuh-core/tests/i18n.rs` vérifie les deux langues et les clés utilisées. Aucun texte
affiché en dur dans une vue.

Le chargement, le repli (français, puis anglais, puis la clé), l'interpolation et les pluriels sont
dans `ideuh_core::i18n`. Le module est dans le cœur plutôt qu'ici pour
être testé sans interface et servir aussi aux textes du cœur.

### Un réglage

Une ligne dans `FIELDS` (`ui/settings/fields.rs`) : section, clés du libellé et de l'aide, lecture et
écriture. La vue suit. Ce qui n'est pas une simple valeur a son fichier dans `ui/settings/` : raccourcis
(`keys.rs`), paliers (`ladder.rs`), serveurs de langage (`languages.rs`), extension Claude et MCP
(`claude_plugin.rs`). Pendant la saisie d'un raccourci, `ui::commands` donne chaque combinaison aux
réglages au lieu de la commande. Le réglage lui-même se déclare dans `settings.rs` du cœur, avec sa ligne dans
`render`. Hors de ce panneau, `AppState::update_settings` enregistre un changement ; les vues
apprennent le résultat par `CoreEvent::SettingsChanged`.

Rien n'est perdu à l'écriture : le cœur reprend de l'ancien fichier les clés qu'il ne connaît pas, et
copie un fichier illisible à côté (`settings.toml.invalide`) avant de le remplacer.

### Une couleur

`theme/mod.rs` reprend les variables de `theme/web_theme.css` (un test les compare) et les pose
sur le thème de gpui-component : `cx.theme()` suffit le plus souvent, `theme::palette(cx)` donne le
reste (états Git, Claude…). Ne pas écrire de couleur dans une vue.

### Une icône

Uniquement des SVG de [Lucide](https://lucide.dev), jamais d'emoji (les icônes de fichiers par type
sont à part : celles de JetBrains, `assets/icons/files/`). Ajouter son nom à `icon_assets!` dans
`src/ui/icons.rs` (`folder-open.svg` devient `FolderOpen`), l'ajouter au test du même fichier, puis
`IconName::FolderOpen`.

## Données et instances

- **Données** : les dossiers d'`AppPaths::system` (identifiant `fr.jibaymcs.ideuh`) et les réglages
  `ideuh`, les mêmes que les versions Tauri 0.4.x : une installation mise à jour retrouve son travail.
- **Instance unique** : `native-instance.lock` et `.sock` dans le dossier de configuration. Un second
  `ideuh-native dossier` ouvre le dossier dans la fenêtre existante.
- **Bail par projet** : `.ideuh/lease.lock`. Si une autre instance pilote le projet, il s'ouvre avec
  un bandeau et un orchestrateur en lecture seule ; le bail est repris dès qu'il se libère.

Isoler une instance d'essai : `XDG_CONFIG_HOME`, `XDG_CACHE_HOME` et `XDG_RUNTIME_DIR` temporaires.

## AppImage (Linux)

`packaging/linux/build-appimage.sh` construit `IDEuh-{version}-x86_64.AppImage` :

```sh
native/packaging/linux/build-appimage.sh                      # construit en release puis emballe
native/packaging/linux/build-appimage.sh --binary chemin/ideuh-native --version 1.0.0 --output dist
```

- **Sortie** : `native/target/appimage/` par défaut. La version vient de `native/Cargo.toml` (un test la
  vérifie égale à celle d'`ideuh-core`).
- **À installer** : la toolchain et les paquets du job `native` de la CI (`.github/workflows/ci.yml`),
  plus `curl` et `file`. Ni FUSE, ni appimagetool.
- **Outils** (appimagetool, runtime, patchelf) : versions et empreintes sha256 en tête du script,
  téléchargés dans `~/.cache/ideuh-appimage` (ou `IDEUH_APPIMAGE_CACHE`), jamais dans le dépôt, et
  revérifiés à chaque usage.
- **Compatibilité** : l'AppImage demande au moins la glibc de la machine qui a construit le binaire
  (le script l'affiche). Une version publiée se construit sur Ubuntu 22.04.
- **Signature** : aucune ici. La signature `.sig` de la mise à jour se fait après, sur le fichier
  produit, par `scripts/sign-release.sh` (voir [Publication](#publication)). La clé du serveur de mises à jour (`IDEUH_UPDATE_KEY`) est lue à la compilation.
- **Bibliothèques** : seulement libxkbcommon, libxkbcommon-x11 et libxcb-xkb. glibc, pilotes
  graphiques, libvulkan, X11, Wayland et fontconfig sont ceux du système ; ni WebKit ni GStreamer.
  Une dépendance nouvelle arrête la construction : la classer dans `from_system` ou `to_bundle`.
  `ldd` ne voit pas les bibliothèques ouvertes à l'exécution (libvulkan, Wayland).
- **Environnement** : `AppRun` est un lien vers le binaire, qui trouve ses bibliothèques par RPATH ;
  l'AppImage ne pose aucun `LD_LIBRARY_PATH`. Le runtime pose `APPIMAGE` (le fichier à remplacer lors
  d'une mise à jour), `APPDIR`, `ARGV0` et `OWD`, que `process::child_env` du cœur retire des
  terminaux, de git et des agents. Tout nouveau lancement de processus doit passer par lui.
- **Entrée de menu** : `fr.jibaymcs.ideuh.desktop` et les icônes de `packaging/icons` (reprises de la
  version Tauri). `StartupWMClass` est l'`app_id` de la fenêtre (`fr.jibaymcs.ideuh.native`) : les
  changer ensemble.

## Installateur Windows

`packaging/windows/build-installer.sh` construit `IDEuh-{version}-x64-setup.exe` avec `makensis`
(3.09) : sous Git Bash sur Windows, il compile aussi l'application (runtime C++
lié dans l'exécutable) ; ailleurs, `--binary` lui donne un exécutable déjà construit. Il ne signe
rien.

`installer.nsi` reprend l'installation des versions Tauri 0.4.x : même dossier
(`%LOCALAPPDATA%\IDEuh`, ou celui choisi), mêmes clés HKCU, mêmes raccourcis, et l'exécutable est
installé sous le nom `ideuh.exe` (sources citées en tête du script). Il prend `/P`, `/R`, `/S`,
`/UPDATE`, `/ARGS`, `/NS` et `/D=`. Il ne tue jamais IDEuh : il attend sa sortie, puis lui demande
de se fermer (la [fermeture protégée](#fermeture-protégée) s'applique) ; en `/S`, il échoue. Les
données (`fr.jibaymcs.ideuh` sous `%APPDATA%` et `%LOCALAPPDATA%`) ne partent qu'avec la case du
désinstallateur.

Essayé sous wine avec un faux exécutable : installation silencieuse, mise à jour silencieuse et
passive, relance avec `/ARGS`, refus et acceptation de la fermeture, désinstallation avec et sans la
case. **À essayer sous un vrai Windows** :

- construire `ideuh-native.exe` : lien de la ressource (`build.rs`) avec le manifeste de gpui,
  icône (fichier, fenêtres, barre des tâches), onglet « Détails » des propriétés, et démarrage sur
  une machine sans redistribuable Visual C++ ;
- mettre à jour une vraie version 0.4.x par son bouton : une seule entrée dans « Applications
  installées », même dossier, raccourcis du menu Démarrer, du bureau et épinglés à la barre des
  tâches toujours valides, icône groupée avec la fenêtre, onglets rouverts, notifications ;
- la demande de fermeture avec un travail en cours (confirmation d'IDEuh au premier plan ou non),
  plusieurs fenêtres, et un terminal ou un agent qui survit à l'application ;
- l'assistant interactif (dossier, case « bureau », case « lancer »), en anglais et en français, à
  150 % et 200 % d'échelle (placement de la case du désinstallateur) ;
- la désinstallation depuis les Paramètres, SmartScreen et l'antivirus.

## Publication

`scripts/release.sh X.Y.Z` (ou `X.Y.Z-beta.N`) puis `git push --follow-tags` : la CI
(`.github/workflows/release.yml`) lance les deux scripts ci-dessus, signe leurs fichiers et publie la
release une fois complète (voir le README de la racine).

`scripts/sign-release.sh --version X.Y.Z FICHIER...` écrit `FICHIER.sig` (Linux x86_64), avec
`TAURI_SIGNING_PRIVATE_KEY` et `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` dans l'environnement. Pour un
essai, **une clé jetable**, jamais celle des releases, créée par
[minisign](https://github.com/jedisct1/minisign) :

```sh
minisign -G -W -p /tmp/essai/cle.pub -s /tmp/essai/cle.key
TAURI_SIGNING_PRIVATE_KEY="$(base64 -w0 /tmp/essai/cle.key)" \
IDEUH_UPDATE_PUBKEY="$(base64 -w0 /tmp/essai/cle.pub)" \
  scripts/sign-release.sh --version 1.0.0 /tmp/essai/fichier
```

## Pas encore là

- Éditeur : au-delà de 20 000 lignes ou 2 Mo, ni coloration ni plis (voir « Gros fichiers »). Le
  prototype lit et écrit par le cœur, en UTF-8 avec remplacement (un fichier non UTF-8 n'est plus
  refusé).
  Minimap (gpui-component n'en a pas ; son réglage n'est pas montré), complétions des fichiers
  `.env`, « Sélectionner dans l'arborescence » depuis un onglet. Avec un graphe ou une page ouverts,
  les onglets de fichiers restent sous les leurs au lieu de partager leur barre.
- Git : commits à glisser dans le rebase interactif (deux flèches les déplacent), diff d'un texte pas
  encore enregistré (la marge, elle, le suit). Panneau Modifications : lien vers les réglages de
  rédaction. Historique : historique et annotations d'un fichier depuis son onglet ou l'explorateur.
  Menu des branches : suivre la tâche d'une branche.
- Débogage : points d'arrêt conditionnels (la session les gère, rien ne les enregistre), choix du
  fil d'exécution.
- Explorateur : les dossiers ignorés par Git ne sont pas surveillés :
  replier puis déplier les relit.
- Événement du cœur reçu mais ignoré : `web:changed` (pas de pages web ici).
- Symboles : ceux des serveurs de langage ne complètent pas l'index, et le plan du fichier vient
  toujours de tree-sitter.
- Serveurs de langage : CodeLens, références, occurrences surlignées et choix entre plusieurs
  définitions (F12 ouvre la première). L'import d'un symbole n'est ajouté que pour les 12 premières
  propositions de la complétion.
- Médias : pas de lecture vidéo, audio ou PDF dans la fenêtre (l'application du système les ouvre).
- Panneau de nœud : suivi en direct de l'agent, anciens messages de la conversation,
  et « Suivre la tâche » (l'onglet Fichiers en montre le diff, pas l'historique).
- Fermeture : une sortie imposée par le système (arrêt de session, signal, « Quitter » du Dock) ne
  passe pas par la fenêtre et n'est pas protégée.
- Dialogue d'enregistrement : gpui ne permet ni titre ni filtre par type de fichier.
- X11 : gpui demande l'activation de la fenêtre sans horodatage ; GNOME peut la signaler au lieu de la
  mettre au premier plan.

Seuls `index:status` (symboles), `tabs:changed`, `settings:changed`, `settings:error`, `gates:orphan`, `fs:changed`
(explorateur, éditeur, Git), `lease:changed`, `lease:warning`, `mcp:ask`, `mcp:expired`, `mcp:auto`,
`conversations:changed`, `handoff:changed`, `handoff:resume`, `handoff:failed` et `claude:hook`
(conversations), `graph:changed`, `graph:media`, `graph:activity`, `graph:pauseAfter` (par la
relecture du graphe), `graph:open`, `graph:takenBack`, `tasks:queue`, `tasks:gate`, `tasks:step` et
`run:merge` (graphes et tâches) sont traités.

## Vérifications

La gate « natif » (`.ideuh/gates.toml`) lance, depuis `native/` : formatage, clippy pour Linux et
pour Windows (cible GNU), tests. La CI (job `native`) refait formatage, clippy et tests sous Linux et
sous Windows MSVC, puis construit les deux binaires.
