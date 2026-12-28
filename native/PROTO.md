# Prototype natif J1

## But

Décider, avant d'engager la migration, si une application entièrement en Rust avec
[gpui](https://crates.io/crates/gpui) et [gpui-component](https://crates.io/crates/gpui-component)
peut remplacer la version Tauri d'IDEuh. Le prototype est **éliminatoire** : une fenêtre à trois
volets (éditeur, terminal avec Claude Code, graphe de 200 nœuds), puis des mesures comparées aux
seuils ci-dessous. Ce n'est pas le début de l'application finale.

Aucun code des crates GPL de Zed (`editor`, `terminal_view`, etc.) n'est repris : IDEuh est MIT.

## Lancer

```sh
cd native
cargo run --release
# Mesure de démarrage : imprime first_frame_ms=... puis quitte.
cargo run --release -- --exit-after-first-frame
```

La version de Rust est fixée par `rust-toolchain.toml` (1.101.0) : rustup l'installe au besoin.

Paquets nécessaires sous Ubuntu 24.04 :

```sh
sudo apt-get install build-essential pkg-config libxcb1-dev libx11-xcb-dev libxkbcommon-dev \
  libxkbcommon-x11-dev libwayland-dev libfontconfig-dev libfreetype-dev
```

La CI (job `native`) publie les exécutables Linux et Windows en artefacts
`ideuh-native-proto-Linux` et `ideuh-native-proto-Windows`. Sous Linux, après téléchargement :
`chmod +x ideuh-native-proto`.

## Seuils de réussite

Fixés avant toute mesure. Ils ne se renégocient pas au vu des résultats.

| Critère                                         | Seuil de réussite                                                              |
| ----------------------------------------------- | ------------------------------------------------------------------------------ |
| Mémoire au repos, fenêtre ouverte               | somme des processus au plus **la moitié** de celle de la version Tauri         |
| Démarrage jusqu'à la première image             | au plus **500 ms**                                                             |
| Latence d'une frappe dans l'éditeur             | **sous 16 ms**                                                                 |
| Défilement et zoom du graphe de 200 nœuds       | **60 images par seconde** (images sous 16 ms)                                  |
| Accents (touches mortes, AltGr, compose) et IME | **fonctionnels**                                                               |
| Claude Code dans le terminal                    | **utilisable** : couleurs, souris, collage encadré, redimensionnement, accents |

### Conditions de mesure

- Builds `release` des deux côtés (mêmes profils Cargo), même machine, même écran, fenêtre de
  1280 x 800, même projet ouvert et contenu équivalent affiché.
- Mémoire : après 60 s sans interaction. Sous Linux, somme des PSS (`/proc/<pid>/smaps_rollup`) du
  processus et de tous ses descendants, vue web comprise pour Tauri. Sous Windows, somme des plages
  de travail privées. Les processus `claude` sont exclus des deux côtés.
- Démarrage : médiane de 5 lancements, après un premier lancement non compté. La valeur retenue va
  de la création du processus à la réception de la ligne `first_frame_ms=`. La valeur imprimée
  commence à l'entrée de `main` (elle ignore le chargement de l'exécutable) et s'arrête à l'image
  qui suit la première présentation (jusqu'à un rafraîchissement de plus).
- Latence et images : 95e centile sous 16 ms, le maximum étant aussi relevé, sur un écran à 60 Hz
  au moins. La latence va de la réception de la touche à la présentation de l'image.
- Un rendu logiciel (Xvfb, machine virtuelle sans GPU) ne compte pas comme mesure.
- Les essais d'accents, d'IME et de Claude Code se font à la main, sous Linux et sous Windows.

## Critères éliminatoires

D'après la section 6 du plan de migration : arrêter ou changer de framework après J1 si

- les accents ou l'IME sont inutilisables ;
- Claude Code est mal rendu ;
- une plateforme cible (Linux, Windows) ne fonctionne pas ;
- aucun gain n'est mesuré en mémoire, démarrage ou latence face à la version Tauri.

Le plan cite aussi un éditeur natif trop en retrait sur l'usage réel comme risque que J1 doit
trancher.

## Organisation du code

| Fichier           | Rôle                                               |
| ----------------- | -------------------------------------------------- |
| `src/main.rs`     | options de ligne de commande, application, fenêtre |
| `src/shell.rs`    | onglets et volet affiché                           |
| `src/editor.rs`   | volet Éditeur                                      |
| `src/terminal.rs` | volet Terminal                                     |
| `src/graph.rs`    | volet Graphe                                       |

Chaque volet expose `build(window, cx) -> shell::Pane` (sa vue et le `FocusHandle` à activer). Un
volet se remplit dans son fichier, avec des sous-modules au besoin, sans toucher à `main.rs` ni à
`shell.rs`. Les dépendances prévues sont déjà dans `Cargo.toml`.

## Versions

`gpui` et `gpui_platform` 0.3.0, `gpui-component` et `gpui-kit-assets` 1.2.0, toutes publiées sur
crates.io et épinglées. Les montées de version se font ensemble.

## État par plateforme

- Linux : compile et ouvre la fenêtre (vérifié sous X11 avec Xvfb). Wayland reste à essayer.
- Windows GNU : `cargo check --target x86_64-pc-windows-gnu` réussit depuis Linux. L'édition de
  liens et l'exécution n'ont pas été essayées.
- Windows MSVC : la CI fait foi.
