# Prototype natif J1

## But

Décider, avant d'engager la migration, si une application entièrement en Rust avec
[gpui](https://crates.io/crates/gpui) et [gpui-component](https://crates.io/crates/gpui-component)
peut remplacer la version Tauri d'IDEuh. Le prototype est **éliminatoire** : une fenêtre à trois
volets (éditeur, terminal avec Claude Code, graphe de 200 nœuds), puis des mesures comparées aux
seuils ci-dessous. Ce n'est pas le début de l'application finale.

Depuis J4, `native/` contient l'application (`ideuh-native`, voir `README.md`). Le prototype reste
disponible, avec toutes ses options et ses bancs, sous son nom d'origine : le binaire
`ideuh-native-proto`. Il n'utilise pas le cœur d'IDEuh.

Aucun code des crates GPL de Zed (`editor`, `terminal_view`, etc.) n'est repris : IDEuh est MIT.

## Lancer

```sh
cd native
cargo run --release --bin ideuh-native-proto
# Mesure de démarrage : imprime first_frame_ms=... puis quitte.
cargo run --release --bin ideuh-native-proto -- --exit-after-first-frame
```

La version de Rust est fixée par `rust-toolchain.toml` (1.101.0) : rustup l'installe au besoin.

Paquets nécessaires sous Ubuntu 24.04 :

```sh
sudo apt-get install build-essential pkg-config libxcb1-dev libx11-xcb-dev libxkbcommon-dev \
  libxkbcommon-x11-dev libwayland-dev libfontconfig-dev libfreetype-dev
```

La CI (job `native`) publie les exécutables Linux et Windows, avec ceux de l'application, dans les
artefacts `ideuh-native-Linux` et `ideuh-native-Windows`. Sous Linux, après téléchargement :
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

| Fichier                         | Rôle                                               |
| ------------------------------- | -------------------------------------------------- |
| `src/bin/ideuh-native-proto.rs` | options de ligne de commande, application, fenêtre |
| `src/shell.rs`                  | onglets et volet affiché                           |
| `src/editor.rs`                 | volet Éditeur                                      |
| `src/terminal.rs`               | volet Terminal                                     |
| `src/graph.rs`                  | volet Graphe                                       |

Chaque volet expose `build(window, cx) -> shell::Pane` (sa vue et le `FocusHandle` à activer). Un
volet se remplit dans son fichier, avec des sous-modules au besoin, sans toucher à
`ideuh-native-proto.rs` ni à `shell.rs`. Les dépendances prévues sont déjà dans `Cargo.toml`.

## Versions

`gpui` et `gpui_platform` 0.3.0, `gpui-component` et `gpui-kit-assets` 1.2.0, toutes publiées sur
crates.io et épinglées. Les montées de version se font ensemble.

## Licences

Le détail par paquet est dans `THIRD_PARTY.md` (879 dépendances depuis l'ajout du cœur, 783 à
la fin de J1 ; généré depuis `Cargo.lock`).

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
| Natif, les trois volets chargés (10 000 lignes, graphe de 200 nœuds, terminal)¹ | 407 (466) | 410 (468) | non comparable²     |
| Seuil : la moitié de Tauri                                                      | 206       | 198       | 50 %                |

¹ Chaque volet est affiché une fois, puis retour à l'éditeur. De 386 à 410 Mio selon les passes.

² Tauri n'a été mesurée qu'avec un seul terminal, sans fichier ni graphe : le rapport brut (410 contre
396 Mio) oppose deux contenus différents et ne vaut ni comme gain ni comme perte.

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

| Critère                    | Verdict                                                                                      | Raison                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| -------------------------- | -------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Mémoire au repos           | **NON TRANCHÉ : comparaison à contenu équivalent non faite**. Atteint seulement sans contenu | 161 Mio (160,5 en médiane) contre un plafond de 198, sans projet, fichier, Git, SQLite ni LSP. Avec les trois volets chargés, 409,5 Mio, sans mesure de Tauri à mettre en face : ses 396,3 Mio sont relevés avec un seul terminal, sans fichier ni graphe                                                                                                                                                                                                                |
| Démarrage (500 ms au plus) | **Atteint**                                                                                  | 253 ms ; premier lancement à cache vide non compté par le protocole                                                                                                                                                                                                                                                                                                                                                                                                      |
| Frappe (sous 16 ms)        | **Mesure partielle, borne inférieure**                                                       | p95 7,2 ms, maximum 9,6 ms, à 240 Hz. Le trajet clavier vers l'application et la présentation à l'écran ne sont pas comptés : la latence réelle est au moins égale à ces valeurs. Le seuil n'est pas tranché ; à refaire à l'écran et à 60 Hz                                                                                                                                                                                                                            |
| Graphe à 60 images/s       | **Atteint sur ce poste, sous réserve**                                                       | Grandeur qui fait foi : le temps de peinture du canevas (médiane 1,2 ms, p95 2,7 ms, maximum 9,4 ms), seule grandeur non plafonnée par l'écran. L'intervalle entre images (p95 8,3 ms, maximum 12,4 ms en zoom, pire cas) est plafonné par l'écran : à 60 Hz il ne descend pas sous 16,7 ms et ne prouve donc rien contre le seuil. Images factices en aplats, GPU non compté, mémoire du banc non relevée selon le protocole (pic de 450 à 480 Mio, `results/graph.md`) |
| Accents et IME             | **Non mesurable ici**                                                                        | Demande un clavier réel et un moteur IME. Sous Xvfb, touches mortes et AltGr passent (`results/editor.md`) ; Compose et préédition jamais essayés                                                                                                                                                                                                                                                                                                                        |
| Claude Code utilisable     | **Non mesurable ici** (essais partiels)                                                      | Sous Xvfb : couleurs, saisie accentuée, collage encadré et redimensionnement corrects (`results/terminal.md`). Souris et vraie conversation à faire                                                                                                                                                                                                                                                                                                                      |

La fluidité « défilement et zoom » est mesurée avec une caméra pilotée par le banc, pas à la main.

### Critères éliminatoires

| Critère                                     | Constat                                                                                                                                                                                                                                                   |
| ------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Accents ou IME inutilisables                | Rien de tel constaté, **non tranché**                                                                                                                                                                                                                     |
| Claude Code mal rendu                       | Rien de tel constaté, à confirmer à la main                                                                                                                                                                                                               |
| Une plateforme cible ne fonctionne pas      | **Non tranché** : Linux X11 fonctionne ; Wayland jamais lancé ; Windows jamais exécuté (seul `cargo check` GNU a réussi, et le job `native` de la CI n'a pas encore tourné)                                                                               |
| Aucun gain en mémoire, démarrage ou latence | Écarté : gain en démarrage (premier contenu environ 2,9 fois plus tôt) et gain en mémoire au repos sans contenu (-236 Mio, -59 %). Avec les trois volets chargés, gain en mémoire non tranché (Tauri mesurée avec un seul terminal). Latence non comparée |

### Recommandation

**Continuer avec gpui vers J2, sans engager la migration avant les essais humains ci-dessous, et
sous condition sur la mémoire.** Aucun point éliminatoire n'est constaté. Sur les seuils chiffrés :
le démarrage est atteint, le graphe l'est sur ce poste, la frappe n'a qu'une mesure partielle (borne
inférieure), et la mémoire à contenu chargé est **NON TRANCHÉ : comparaison à contenu équivalent non
faite** (409,5 Mio avec les trois volets, alors que Tauri n'a été mesurée qu'avec un seul terminal).
Le gain du prototype en mémoire n'est donc établi que sans contenu. La recommandation tient parce
que le démarrage est nettement meilleur et qu'aucun critère éliminatoire n'est franchi ; elle ne
tient pas comme « les seuils sont atteints ». Premier chantier de J2 : un budget mémoire chiffré, à
contenu équivalent, avant toute décision de migration.

Trois réserves pèsent sur cette recommandation :

1. **La mémoire est le point faible. À contenu chargé, NON TRANCHÉ : comparaison à contenu
   équivalent non faite.** Le prototype n'a ni Git, ni SQLite, ni client LSP, ni surveillance des
   fichiers, et il n'affiche qu'un volet à la fois. Le seul scénario où les trois volets sont
   chargés (`results/measures.json`, `trois_volets`) donne 409,5 Mio. Les 396,3 Mio de Tauri sont
   relevés avec un seul terminal, sans fichier ni graphe : ils ne disent rien de ce scénario. Une
   fois les trois volets visités, environ 250 Mio s'ajoutent à la mémoire au repos (161 Mio), dont
   60 Mio de mémoire graphique, et ne sont pas rendus. Ce qui pèse, d'après les chiffres du banc et
   des calculs (rien n'est isolé par une mesure) :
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
| `--exit-after-first-frame`           | `ideuh-native-proto.rs`                | Mesure de démarrage : imprime `first_frame_ms=` puis quitte                  |
| `--load-all-panes`                   | `shell.rs`, `ideuh-native-proto.rs`    | Mesure des trois volets : affiche chaque volet une fois                      |
| `--open <chemin>`, `--open=<chemin>` | `editor/options.rs`                    | Ouvre un fichier dans le volet Éditeur (usage courant)                       |
| `--bench-editor`                     | `editor/options.rs`, `editor/bench.rs` | Banc de frappe et de défilement sur un fichier de 10 000 lignes              |
| `--term-cmd <commande>`              | `terminal.rs`                          | Lance une commande dans le terminal, par exemple Claude Code (usage courant) |
| `--bench-terminal`                   | `terminal.rs`, `terminal/bench.rs`     | Banc du terminal (débit, images)                                             |
| `--bench-terminal-emit`              | `terminal.rs`, `terminal/bench.rs`     | Interne : programme émetteur lancé par `--bench-terminal`, puis arrêt        |
| `--bench-graph`                      | `graph.rs`, `graph/bench.rs`           | Banc du graphe (six phases, environ 16 s), puis arrêt                        |

Aucune de ces options n'est protégée par un attribut `cfg` : il n'existe pas de build sans elles.

## Budget mémoire J2

Première réserve du verdict de J1 : environ 250 Mio s'ajoutaient une fois les trois volets visités.
Les seuils de J1 ci-dessus restent tels quels. Pour le critère J1 (au plus la moitié de la mémoire
de la version Tauri) à contenu chargé, le verdict est le même en J1 et en J2 : **NON TRANCHÉ :
comparaison à contenu équivalent non faite.** En J1, Tauri a été mesurée avec un seul terminal, sans
fichier ni graphe ; en J2, les contenus des deux côtés diffèrent encore. Le budget J2 ci-dessous est
**a posteriori et indicatif** : il ne donne lieu à aucun verdict.

### Attribution

Un volet à la fois, avec `scripts/attribution.py` : PSS de l'arbre, médiane de 5 passes après une
passe non comptée, relevé à 10 s, pic relevé en continu et mémoire ventilée d'après
`/proc/<pid>/smaps`. Entre parenthèses, l'écart avec le repos de la même campagne.

| Volet chargé seul                     | Avant, pic | Avant, stable | Après, pic | Après, stable |
| ------------------------------------- | ---------- | ------------- | ---------- | ------------- |
| Repos (éditeur sans fichier)          | 173        | 173           | 150        | 150           |
| Éditeur, 10 000 lignes                | 189        | 186 (+12)     | 164        | 164 (+14)     |
| Terminal, shell seul                  | 173        | 173 (0)       | 149        | 145 (-5)      |
| Terminal, historique rempli           | 212        | 188 (+15)     | 174        | 174 (+23)     |
| Graphe, 200 nœuds et 270 vignettes    | 400        | 395 (+221)    | 194        | 181 (+30)     |
| Les trois volets (historique compris) | 427        | 426 (+253)    | 235        | 234 (+84)     |

Le repos baisse de 23 Mio d'une campagne à l'autre sans que le code y soit pour quelque chose : la
part des bibliothèques NVIDIA (78 à 101 Mio) est un PSS partagé, qui dépend des autres programmes
ouverts sur la machine. **Seuls les écarts et les relevés d'une même campagne se comparent.** Le
tas et la mémoire anonyme, propres au processus, sont stables : 29 Mio au repos. Sur cette seule
part (le tableau donne l'écart du PSS total), l'écart du graphe est de +230 Mio avant (+221 en PSS
total) et +35 après (+30) ; celui des trois volets de +252 avant (+253) et +83 après (+84).

Suspects de J1, isolés avec des réglages de diagnostic temporaires (retirés du code ensuite) :

| Suspect                      | Verdict                  | Mesure                                                                                                                                                                                                                                                                 |
| ---------------------------- | ------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Décodage des PNG sur 32 fils | **Confirmé, principal**  | Graphe sans vignettes : 172 Mio, soit le repos. Vignettes décodées mais jamais envoyées au GPU : 372. Sur ces 200 Mio, les pixels gardés n'en font que 28,5 : le reste est retenu par les arènes de glibc. Avec `glibc.malloc.arena_max=2`, sans toucher au code : 326 |
| Vignettes en double          | **Confirmé, secondaire** | Copie en mémoire vive : 270 x 110 592 octets, 28,5 Mio. Envoi au GPU : +23 Mio de PSS (395 contre 372) et +80 Mio de mémoire graphique (`nvidia-smi`, 116 contre 36)                                                                                                   |
| Taille de l'atlas            | Établie par calcul       | Textures BGRA de 1024x1024, 35 vignettes chacune : 8 textures, 32 Mio. gpui ne l'expose pas ; la mesure indirecte est l'écart ci-dessus                                                                                                                                |
| Historique du terminal       | **Confirmé, modeste**    | +37 à +41 Mio de tas avec 10 000 lignes pleine largeur (24 octets par cellule, lignes vides comprises)                                                                                                                                                                 |
| Polices système              | **Écarté**               | 1,2 à 1,5 Mio de fichiers de polices dans tous les scénarios                                                                                                                                                                                                           |
| Fichier de 10 000 lignes     | Faible                   | +12 à +14 Mio : non réduit                                                                                                                                                                                                                                             |

### Réductions

- **Décodage** (`src/graph/thumbs.rs`) : 4 fils au lieu d'un par cœur, un tampon source réutilisé
  par fil, plus de copie intermédiaire en RGBA.
- **Rendre la mémoire** : `malloc_trim` une fois toutes les vignettes chargées (Linux avec glibc ;
  sans effet ailleurs, non mesuré sous Windows).
- **Historique du terminal** (`src/terminal/session.rs`) : 10 000 lignes, comme la version Tauri,
  et au plus 32 Mio de cellules. Au-delà de 139 colonnes, le nombre de lignes baisse (3 495 à 400
  colonnes, au lieu de 96 Mio de cellules). À la largeur de la mesure, le gain est dans le bruit.

Part de chaque réduction, graphe seul (campagne « après ») :

| Décodage                                 | Stable | Pic | Chargement des 270 vignettes |
| ---------------------------------------- | ------ | --- | ---------------------------- |
| 32 fils, tampons réutilisés, sans `trim` | 279    | 279 | non relevé                   |
| 32 fils, avec `trim`                     | 195    | 260 | 75 ms (67 à 90)              |
| 8 fils, avec `trim`                      | 187    | 208 | 150 ms (141 à 189)           |
| **4 fils, avec `trim` (retenu)**         | 181    | 194 | 270 ms (235 à 274)           |
| 4 fils, sans `trim`                      | 196    | 196 | non relevé                   |
| 1 fil, avec `trim`                       | 180    | 183 | 900 ms (870 à 1 600)         |

Le prix : les vignettes apparaissent en 270 ms au lieu de 75 ms, hors du fil d'interface, au premier
affichage du graphe.

Non réduit : la copie des vignettes en mémoire vive. `Window::paint_image` de gpui 0.3 exige
l'image avec ses pixels et les relit si l'atlas l'a évincée ; aucune API publique ne permet de
peindre une texture déjà envoyée sans eux. Les libérer demanderait de modifier gpui.

### Scénario chargé (contenus proches, non équivalents)

`scripts/budget.py`, fenêtres de 1280x800, des deux côtés dans le même dossier temporaire :

- **Projet** : dépôt Git temporaire de `measure.py` (fichier Rust de 10 000 lignes, 8 modules,
  README), plus une copie, faite en lecture seule, de la base `.ideuh` du projet IDEuh.
- **Fichier** : `grand.rs` ouvert, à l'écran à la fin.
- **Terminal** : un shell après `seq 1 20000`, donc un historique de 10 000 lignes rempli. Le même
  script est lancé des deux côtés (réglage `terminal.shell` pour Tauri, `--term-cmd` en natif).
- **Graphe** : affiché une fois puis retour au fichier. Natif : 200 nœuds, 270 vignettes sur les
  cartes. Tauri : les graphes réels du projet réunis en un seul (151 nœuds, 32 médias au repérage,
  33 à la campagne), sans tâche ni chemin de worktree. Sa carte n'affiche pas de vignettes,
  seulement le nombre de médias : **la version native porte plus de contenu graphique**, l'écart
  joue contre elle.
- **Déroulé** : natif, `--load-all-panes` (graphe, terminal, éditeur, une seconde chacun). Tauri,
  session préremplie avec les onglets du fichier et du graphe, le graphe affiché, puis un clic sur
  l'onglet du fichier à 8 s.
- **Relevé** : PSS de tout l'arbre à 60 s et pic depuis le lancement, médiane de 5 passes après une
  passe non comptée.

Ce qui n'est pas équivalent, et joue en faveur du natif : la version Tauri a en plus
l'explorateur, le panneau Git, SQLite, la surveillance des fichiers, le serveur MCP et le panneau
Claude. Le budget a posteriori leur réserve une part.

### Budget a posteriori (indicatif)

**Critère « budget écrit avant la mesure » : non rempli ; une vraie validation demande une nouvelle
campagne avec budget figé avant mesure.**

Ce budget est indicatif, et n'est pas préenregistré. Il a été posé après les relevés d'attribution à
10 s ci-dessus et après un relevé de repérage de la version Tauri (842 Mio à 12 s), qui étaient donc
connus. Les lignes par volet reprennent les écarts mesurés à ces relevés. Il ne sert pas de seuil et
ne donne lieu à aucun verdict. Les valeurs sont en Mio de PSS de l'arbre, hors processus `claude` et
serveurs de langage.

| Poste                                                                       | Budget a posteriori |
| --------------------------------------------------------------------------- | ------------------- |
| Socle : fenêtre, pilote graphique, binaire, éditeur vide                    | 175                 |
| Éditeur avec un fichier de 10 000 lignes                                    | +20                 |
| Terminal avec historique rempli                                             | +40                 |
| Graphe de 200 nœuds avec 270 vignettes                                      | +45                 |
| **Scénario chargé du prototype, à 60 s (somme des lignes ci-dessus)**       | **280**             |
| Pic du même scénario                                                        | 300                 |
| Réserve pour le cœur à brancher en J2 (Git, SQLite, LSP, surveillance, MCP) | +60                 |
| **Application complète, même contenu (280 + 60)**                           | **340**             |

Le repère de 280 Mio porte sur ce que le prototype contient. Celui de 340 Mio, tout aussi indicatif,
n'est comparé à rien : ni à une mesure du natif, impossible tant que le cœur n'est pas branché, ni à
la version Tauri. L'écart entre 340 et 765 Mio (Tauri, ci-dessous) n'est donc pas un gain, et la
réserve est une hypothèse, pas une mesure. La mémoire graphique, absente du PSS, est suivie à part :
repère de 120 Mio d'après `nvidia-smi`.

### Mesure et verdict

Campagne du 28/12/2026, machine de J1. Données : `results/budget-j2.json`, attribution dans
`results/attribution-avant.json` et `results/attribution-apres.json`.

```sh
python3 -B native/scripts/budget.py --native <binaire natif> --tauri <binaire Tauri de mesure> \
    --db .ideuh/ideuh.db --out native/results/budget-j2.json
```

**Un défaut de la campagne** : la session s'est verrouillée et le moniteur éteint pendant la série
Tauri. Les passes 4 et 5 de Tauri (599 et 603 Mio) sont écartées : la capture de la dernière est
grise, et une reprise écran verrouillé a confirmé qu'aucune fenêtre n'est alors dessinée et que le
clic échoue. Il reste **3 passes Tauri valides au lieu de 5** (763 à 772 Mio). Les passes natives,
faites avant, sont les 5 prévues. La campagne n'a pas été refaite ; `budget.py` s'arrête désormais
si la fenêtre n'affiche rien. Le clic des passes valides n'a pas de capture : il est attesté par le
lancement de `rust-analyzer`, qui n'a lieu qu'à l'ouverture du fichier Rust.

| Scénario (PSS de l'arbre, Mio, médiane) | Pic | Stable à 60 s | Étendue   | Mémoire graphique |
| --------------------------------------- | --- | ------------- | --------- | ----------------- |
| Natif, repos                            | 160 | 160           | 160 à 160 | 36                |
| Natif, scénario chargé (5 passes)       | 247 | 247           | 246 à 249 | 80                |
| Tauri, scénario chargé (3 passes)       | (a) | 765           | 763 à 772 | (a)               |

(a) Le JSON ne garde le pic, la mémoire graphique et la ventilation par processus que sur
l'ensemble des 5 passes, dont 2 invalides (clé `sur_5_passes_dont_2_invalides`) : ces valeurs ne
sont pas reprises ici.

| Poste                        | Budget a posteriori | Mesuré                                                       |
| ---------------------------- | ------------------- | ------------------------------------------------------------ |
| Socle                        | 175                 | 160                                                          |
| Éditeur                      | +20                 | +14 (attribution, 10 s)                                      |
| Terminal avec historique     | +40                 | +23 (attribution, 10 s)                                      |
| Graphe                       | +45                 | +30 (attribution, 10 s)                                      |
| Scénario chargé à 60 s       | 280                 | 247                                                          |
| Pic                          | 300                 | 247                                                          |
| Mémoire graphique            | 120                 | 80                                                           |
| Application complète         | 340                 | non mesurable, comparé à rien                                |
| Face à Tauri, contenu chargé | aucun               | **NON TRANCHÉ : comparaison à contenu équivalent non faite** |

**Aucun verdict sur ce budget : il est indicatif, posé après les relevés.** Critère J1 (moitié de la
version Tauri) à contenu chargé : **NON TRANCHÉ : comparaison à contenu équivalent non faite**. La
première réserve de J1 est levée pour sa cause principale : les trois volets passent de 426 à 234
Mio dans la campagne d'attribution, à nombre de vignettes égal. Elle ne l'est pas en entier :

- L'écart au repère de 280 Mio n'est que de 33 Mio, et le repos varie à lui seul de 150 à 173 Mio
  selon les autres programmes ouverts (bibliothèques NVIDIA partagées). Une campagne sur une
  machine où IDEuh est seul à les charger pourrait dépasser 280.
- 247 Mio dépassent les 198 Mio de J1, mais ce plafond est la moitié de la version Tauri avec un seul
  terminal, sans fichier ni graphe : il ne s'applique pas à un contenu chargé et ne tranche rien.
- La version Tauri (765 Mio) n'est pas comparable à la native (247 Mio) : contenus non équivalents
  (200 nœuds et 270 vignettes côté natif, 151 nœuds et 32 médias sans vignettes côté Tauri, qui
  porte en plus l'explorateur, Git, SQLite, LSP et MCP) et seulement 3 passes Tauri valides sur 5.
  Elle passe aussi de 396 Mio (J1, sans graphe ni fichier) à 765 avec ce graphe.
- Rien n'est mesuré sous Windows, sous Wayland ni sur un GPU intégré. `malloc_trim` n'agit que sous
  Linux avec glibc.
- Les bancs de latence, d'images et de débit de J1 n'ont pas été relancés après les réductions. La
  peinture n'a pas changé ; l'historique du terminal est plafonné au-delà de 139 colonnes.

**Recommandation** : continuer J2 avec 340 Mio comme repère indicatif pour l'application complète. Ce
repère n'est ni un seuil ni un gain : il n'est comparé à rien, en particulier pas à la version Tauri.
Relancer `budget.py` à chaque service branché (Git, SQLite, LSP,
surveillance, MCP), la réserve de 60 Mio n'étant qu'une hypothèse.

Option ajoutée au binaire pour ces mesures : `--pane=editeur|terminal|graphe` ouvre directement un
volet.
