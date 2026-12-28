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

## Licences

Le détail par paquet est dans `THIRD_PARTY.md` (783 dépendances, généré depuis `Cargo.lock`).

- Aucune dépendance n'impose une licence GPL, LGPL ou AGPL. Deux expressions à double licence
  offrent une option GPL ou LGPL ; le projet retient l'option permissive (`self_cell` : Apache-2.0 ;
  `r-efi` : MIT).
- Non permissives, à signaler : `cbindgen`, `dwrote` et `option-ext` sont sous MPL-2.0 seul, une
  licence à copyleft de fichier. `dwrote` est propre à Windows ; `option-ext` vient de `dirs` ;
  `cbindgen` sert à la compilation de gpui sur macOS et n'entre pas dans le binaire Linux. Le
  projet ne modifie aucun fichier MPL.
- Apache-2.0 (gpui, gpui-component, gpui-kit-assets, alacritty_terminal, etc.) : aucun fichier
  NOTICE amont n'est à reproduire, donc aucun `NOTICE` n'est créé.
- Reste à faire avant toute diffusion du binaire hors de la CI : joindre à la distribution les
  textes des licences Apache-2.0, MIT, BSD et Unicode-3.0, par exemple avec `cargo about`. Non fait :
  `cargo-about` et `cargo-deny` ne sont pas installés.

## État par plateforme

- Linux : compile et ouvre la fenêtre (vérifié sous X11 avec Xvfb). Wayland reste à essayer.
- Windows GNU : `cargo check --target x86_64-pc-windows-gnu` réussit depuis Linux. L'édition de
  liens et l'exécution n'ont pas été essayées.
- Windows MSVC : la CI fait foi.

## Mesures et verdict

Campagne du 28/12/2026. Données brutes, passe par passe : `results/measures.json`.

```sh
native/scripts/measure.sh   # construit les deux versions, mesure, écrit le JSON (environ 35 min)
```

Le script demande Linux sous X11 et ouvre ses fenêtres sur le vrai écran : ne pas utiliser la
machine pendant la mesure.

### Machine

- Intel Core i9-13900HX (32 fils d'exécution), GeForce RTX 4070 portable (pilote 620.73.04),
  utilisée par les deux versions (relevé par `nvidia-smi`).
- Ubuntu 24.04.5, noyau 7.0.0-44, **X11**, écran 2560x1600 à 240 Hz, WebKitGTK 2.52.6.
- Charge moyenne à une minute entre 0,9 et 1,4 aux bornes de la campagne (2,3 sur quinze minutes au
  début).

### Méthode

- Deux versions construites en `release` depuis le même arbre. La version Tauri (0.4.37) est
  construite avec l'identifiant `fr.jibaymcs.ideuh.mesure`.
- Même projet Git temporaire (dont un fichier Rust de 10 000 lignes), environnement reconstruit,
  dossiers XDG de configuration, de cache et d'exécution temporaires, bus D-Bus privé,
  `DISABLE_AUTOUPDATER=1`. Claude Code n'est pas lancé. `XDG_DATA_HOME` n'est pas surchargé.
  Le cache des images de test du graphe (`$XDG_CACHE_HOME/ideuh-native`) est dans ce même dossier
  temporaire, supprimé en fin de campagne : chaque campagne repart d'un cache vide. Avant ce
  correctif, ce cache était dans `/tmp` et survivait aux campagnes. Son effet est faible : le
  chargement des vignettes dure environ 110 ms dans les deux cas (`results/graph.md`).
- Arbre mesuré : tous les processus portant la marque de la mesure, vue web et shell compris.
  Médiane de 5 lancements, après un lancement non compté. Aucun processus ne reste à la fin
  (sur une des passes Tauri, le processus web a survécu à la fermeture de la fenêtre et a été tué).
- La version Tauri s'ouvre agrandie puis est ramenée à 1280x800 avant la mesure de mémoire.
- « Contenu à l'écran » est relevé de l'extérieur, de la même façon pour les deux : pixels de la
  fenêtre, à partir de la création du processus. La version Tauri y dessine sa fenêtre agrandie
  (2560x1552) contre 1280x800 pour le prototype, ce qui la désavantage un peu.

### Mémoire et démarrage

PSS de tout l'arbre, en Mio, médiane (RSS entre parenthèses). Le protocole ci-dessus retient la
valeur à 60 s ; celle à 5 s est donnée en plus.

| Scénario                                                                        | à 5 s     | à 60 s    | Face à Tauri (60 s) |
| ------------------------------------------------------------------------------- | --------- | --------- | ------------------- |
| Tauri, projet ouvert, un terminal (ouvert d'office)                             | 412 (664) | 396 (648) | référence           |
| Natif, au repos (volet Éditeur, aucun fichier)                                  | 158 (214) | 161 (216) | 41 %                |
| Natif, volet Terminal avec un shell (contenu le plus proche)                    | 161 (219) | 161 (219) | 41 %                |
| Natif, les trois volets chargés (10 000 lignes, graphe de 200 nœuds, terminal)¹ | 407 (466) | 410 (468) | **103 %**           |
| Seuil : la moitié de Tauri                                                      | 206       | 198       | 50 %                |

¹ Chaque volet est affiché une fois, puis retour à l'éditeur. De 386 à 410 Mio selon les passes.

Détail Tauri à 60 s : vue web 246 Mio, processus `ideuh` 131 Mio, réseau WebKit 16 Mio, shell 3 Mio.

| Démarrage (ms, médiane et étendue)                 | Natif           | Tauri                 |
| -------------------------------------------------- | --------------- | --------------------- |
| Création du processus à la ligne `first_frame_ms=` | 253 (240 à 254) | pas d'option          |
| Valeur imprimée (depuis `main`)                    | 251 (237 à 252) | pas d'option          |
| Premier contenu à l'écran                          | 292 (274 à 323) | 842 (800 à 1 039)     |
| Contenu complet à l'écran                          | 292 (274 à 323) | 1 185 (1 167 à 1 406) |

Au tout premier lancement, cache de shaders vide, un relevé ponctuel a donné 550 ms avant le
premier contenu natif.

### Latence, images et débit (natif seul)

Cinq passes de chaque banc. Médiane des passes, pire p95 et pire maximum, en millisecondes. La
version Tauri n'a pas de banc équivalent : **latence, images et débit n'ont pas été comparés**.

| Mesure                                          | Médiane | p95 | Maximum |
| ----------------------------------------------- | ------- | --- | ------- |
| Latence d'une frappe, fichier de 10 000 lignes  | 4,3     | 7,2 | 9,6     |
| Latence du défilement de l'éditeur              | 1,8     | 3,7 | 24,7    |
| Graphe, intervalle entre images, avec vignettes | 4,2     | 4,3 | 12,4    |
| Graphe, zoom continu avec vignettes (pire cas)  | 4,2     | 8,3 | 12,4    |
| Graphe, peinture du canevas                     | 1,2     | 2,7 | 9,4     |

| Terminal                          | Débit     | Image, p95 | Image, max |
| --------------------------------- | --------- | ---------- | ---------- |
| `seq` (1,4 Mio de lignes courtes) | 18 Mio/s  | 11,4 ms    | 11,4 ms    |
| `couleurs` (8,9 Mio)              | 135 Mio/s | 7,6 ms     | 7,6 ms     |
| `redessin` (plein écran, cadencé) | cadencé   | 2,7 ms     | 3,4 ms     |

La première peinture du graphe a pris 16,7 ms (une fois, à l'ouverture du volet).

### Verdict par seuil

| Critère                    | Verdict                                                               | Raison                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| -------------------------- | --------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Mémoire au repos           | **Non atteint à contenu équivalent** : atteint seulement sans contenu | 161 Mio (160,5 en médiane) contre un plafond de 198, sans projet, fichier, Git, SQLite ni LSP. Avec les trois volets chargés, 409,5 Mio contre 396,3 pour Tauri (103 %)                                                                                                                                                                                                                                                                                                  |
| Démarrage (500 ms au plus) | **Atteint**                                                           | 253 ms ; premier lancement à cache vide non compté par le protocole                                                                                                                                                                                                                                                                                                                                                                                                      |
| Frappe (sous 16 ms)        | **Mesure partielle, borne inférieure**                                | p95 7,2 ms, maximum 9,6 ms, à 240 Hz. Le trajet clavier vers l'application et la présentation à l'écran ne sont pas comptés : la latence réelle est au moins égale à ces valeurs. Le seuil n'est pas tranché ; à refaire à l'écran et à 60 Hz                                                                                                                                                                                                                            |
| Graphe à 60 images/s       | **Atteint sur ce poste, sous réserve**                                | Grandeur qui fait foi : le temps de peinture du canevas (médiane 1,2 ms, p95 2,7 ms, maximum 9,4 ms), seule grandeur non plafonnée par l'écran. L'intervalle entre images (p95 8,3 ms, maximum 12,4 ms en zoom, pire cas) est plafonné par l'écran : à 60 Hz il ne descend pas sous 16,7 ms et ne prouve donc rien contre le seuil. Images factices en aplats, GPU non compté, mémoire du banc non relevée selon le protocole (pic de 450 à 480 Mio, `results/graph.md`) |
| Accents et IME             | **Non mesurable ici**                                                 | Demande un clavier réel et un moteur IME. Sous Xvfb, touches mortes et AltGr passent (`results/editor.md`) ; Compose et préédition jamais essayés                                                                                                                                                                                                                                                                                                                        |
| Claude Code utilisable     | **Non mesurable ici** (essais partiels)                               | Sous Xvfb : couleurs, saisie accentuée, collage encadré et redimensionnement corrects (`results/terminal.md`). Souris et vraie conversation à faire                                                                                                                                                                                                                                                                                                                      |

La fluidité « défilement et zoom » est mesurée avec une caméra pilotée par le banc, pas à la main.

### Critères éliminatoires

| Critère                                     | Constat                                                                                                                                                                                                                        |
| ------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Accents ou IME inutilisables                | Rien de tel constaté, **non tranché**                                                                                                                                                                                          |
| Claude Code mal rendu                       | Rien de tel constaté, à confirmer à la main                                                                                                                                                                                    |
| Une plateforme cible ne fonctionne pas      | **Non tranché** : Linux X11 fonctionne ; Wayland jamais lancé ; Windows jamais exécuté (seul `cargo check` GNU a réussi, et le job `native` de la CI n'a pas encore tourné)                                                    |
| Aucun gain en mémoire, démarrage ou latence | Écarté : gain en démarrage (premier contenu environ 2,9 fois plus tôt) et gain en mémoire au repos sans contenu (-236 Mio, -59 %). Avec les trois volets chargés, aucun gain en mémoire (103 % de Tauri). Latence non comparée |

### Recommandation

**Continuer avec gpui vers J2, sans engager la migration avant les essais humains ci-dessous, et
sous condition sur la mémoire.** Aucun point éliminatoire n'est constaté. Sur les seuils chiffrés :
le démarrage est atteint, le graphe l'est sur ce poste, la frappe n'a qu'une mesure partielle
(borne inférieure), et la mémoire n'est pas atteinte à contenu chargé (409,5 Mio contre 198 de
plafond, soit 103 % de Tauri). Le gain du prototype en mémoire ne vaut donc que sans contenu. La
recommandation tient parce que le démarrage est nettement meilleur et qu'aucun critère éliminatoire
n'est franchi ; elle ne tient pas comme « les seuils sont atteints ». Premier chantier de J2 : un
budget mémoire chiffré, à contenu équivalent, avant toute décision de migration.

Trois réserves pèsent sur cette recommandation :

1. **La mémoire est le point faible, et le seuil n'est pas atteint à contenu chargé.** Le prototype
   n'a ni Git, ni SQLite, ni client LSP, ni surveillance des fichiers, et il n'affiche qu'un volet à
   la fois. Le seul scénario où les trois volets sont chargés (`results/measures.json`,
   `trois_volets`) donne 409,5 Mio, soit 103 % de Tauri (396,3). Une fois les trois volets visités,
   environ 250 Mio s'ajoutent à la mémoire au repos (161 Mio), dont 60 Mio de mémoire graphique, et
   ne sont pas rendus. Ce qui pèse, d'après les chiffres du banc et des calculs (rien n'est isolé
   par une mesure) :
   - les vignettes : 270 vignettes de 192x144 en BGRA, soit 110 592 octets chacune, environ 29 Mio
     en mémoire vive, et autant dans l'atlas de textures de gpui ;
   - le décodage : chaque PNG source (1024x768, 3 Mio en RGBA) est décodé puis réduit ; avec jusqu'à
     32 fils en parallèle, une centaine de Mio peut rester tenue si l'allocateur ne la rend pas au
     système. Suspect non vérifié ;
   - les polices système, chargées par gpui à la première peinture de texte : non isolées ;
   - le terminal : historique de 10 000 lignes (`src/terminal/session.rs`). Un shell seul reste à
     161 Mio ; l'effet d'un historique rempli n'est pas mesuré ;
   - le fichier de 10 000 lignes n'y pèse presque rien d'après un relevé ponctuel ; la cause reste
     non établie.

   Pistes, sans toucher au code : relever le pic avec chaque volet chargé seul (graphe, éditeur,
   terminal) pour attribuer les 250 Mio ; mesurer le décodage à part (une image à la fois, ou un
   autre allocateur) ; relever la taille de l'atlas de textures. Côté Tauri, la version n'a pas de
   graphe de 200 nœuds : un contenu équivalent se définit donc avant la campagne, avec le seuil.
   À traiter au début de J2, avec un budget mémoire chiffré.

2. **Le matériel est haut de gamme.** Rien n'est mesuré sur un GPU intégré ni sur un écran à 60 Hz.
3. **La comparaison vaut pour ce poste.** WebKitGTK n'a pas de composition GPU sur ce couple X11 et
   NVIDIA, et Windows (WebView2) peut donner un tout autre écart.

### Essais pour la validation humaine

- [ ] **Windows réel** : lancement, ConPTY, Claude Code, AltGr, raccourcis, mémoire (somme des
      plages de travail privées) et démarrage face à la version Tauri. Vérifier d'abord que la CI
      compile en MSVC.
- [ ] **Wayland** : lancement, accents, IME, presse-papiers, les trois volets.
- [ ] **Accents sur clavier réel** (Linux et Windows) : touches mortes, AltGr, Compose, dans
      l'éditeur et le terminal.
- [ ] **IME à préédition** (ibus ou fcitx, puis Windows) : saisie et position de la fenêtre des
      candidats.
- [ ] **Claude Code** : une vraie conversation longue, souris, redimensionnement pendant une
      réponse.
- [ ] **Ressenti** : frappe, défilement, zoom et déplacement de cartes, à la souris et au pavé
      tactile, comparés à la version Tauri.
- [ ] **Écran à 60 Hz et machine modeste** (GPU intégré) : relancer `measure.sh`.

### Options de ligne de commande du binaire mesuré

Le binaire mesuré est celui que publie la CI. Il contient toutes les options ci-dessous ; aucune
n'est retirée pour la mesure, et certaines servent aussi à l'usage courant. Seule
`--load-all-panes` a été ajoutée pour la mesure : elle affiche chaque volet une fois.

| Option                               | Où                                     | Rôle                                                                         |
| ------------------------------------ | -------------------------------------- | ---------------------------------------------------------------------------- |
| `--exit-after-first-frame`           | `main.rs`                              | Mesure de démarrage : imprime `first_frame_ms=` puis quitte                  |
| `--load-all-panes`                   | `shell.rs`, `main.rs`                  | Mesure des trois volets : affiche chaque volet une fois                      |
| `--open <chemin>`, `--open=<chemin>` | `editor/options.rs`                    | Ouvre un fichier dans le volet Éditeur (usage courant)                       |
| `--bench-editor`                     | `editor/options.rs`, `editor/bench.rs` | Banc de frappe et de défilement sur un fichier de 10 000 lignes              |
| `--term-cmd <commande>`              | `terminal.rs`                          | Lance une commande dans le terminal, par exemple Claude Code (usage courant) |
| `--bench-terminal`                   | `terminal.rs`, `terminal/bench.rs`     | Banc du terminal (débit, images)                                             |
| `--bench-terminal-emit`              | `terminal.rs`, `terminal/bench.rs`     | Interne : programme émetteur lancé par `--bench-terminal`, puis arrêt        |
| `--bench-graph`                      | `graph.rs`, `graph/bench.rs`           | Banc du graphe (six phases, environ 16 s), puis arrêt                        |

Aucune de ces options n'est protégée par un attribut `cfg` : il n'existe pas de build sans elles.
