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

| Critère                    | Verdict                                   | Raison                                                                                                                                              |
| -------------------------- | ----------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| Mémoire au repos           | **Atteint** à contenu équivalent, fragile | 161 Mio contre un plafond de 198. Avec les trois volets chargés (410 Mio), le prototype dépasse la version Tauri au repos (396 Mio)                 |
| Démarrage (500 ms au plus) | **Atteint**                               | 253 ms ; premier lancement à cache vide non compté par le protocole                                                                                 |
| Frappe (sous 16 ms)        | **Atteint**                               | p95 7,2 ms, maximum 9,6 ms. Trajet clavier et affichage non comptés ; écran à 240 Hz, à revoir à 60 Hz                                              |
| Graphe à 60 images/s       | **Atteint**                               | p95 8,3 ms et maximum 12,4 ms dans le pire cas                                                                                                      |
| Accents et IME             | **Non mesurable ici**                     | Demande un clavier réel et un moteur IME. Sous Xvfb, touches mortes et AltGr passent (`results/editor.md`) ; Compose et préédition jamais essayés   |
| Claude Code utilisable     | **Non mesurable ici** (essais partiels)   | Sous Xvfb : couleurs, saisie accentuée, collage encadré et redimensionnement corrects (`results/terminal.md`). Souris et vraie conversation à faire |

La fluidité « défilement et zoom » est mesurée avec une caméra pilotée par le banc, pas à la main.

### Critères éliminatoires

| Critère                                     | Constat                                                                                                                                                                     |
| ------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Accents ou IME inutilisables                | Rien de tel constaté, **non tranché**                                                                                                                                       |
| Claude Code mal rendu                       | Rien de tel constaté, à confirmer à la main                                                                                                                                 |
| Une plateforme cible ne fonctionne pas      | **Non tranché** : Linux X11 fonctionne ; Wayland jamais lancé ; Windows jamais exécuté (seul `cargo check` GNU a réussi, et le job `native` de la CI n'a pas encore tourné) |
| Aucun gain en mémoire, démarrage ou latence | Écarté : gain en mémoire (-236 Mio, -59 % à contenu équivalent) et en démarrage (premier contenu environ 2,9 fois plus tôt). Latence non comparée                           |

### Recommandation

**Continuer avec gpui, sans engager la migration avant les essais humains ci-dessous.** Aucun point
éliminatoire n'est constaté, et les quatre seuils chiffrés sont atteints sur cette machine, avec
une large marge pour le démarrage, la frappe et le graphe.

Trois réserves pèsent sur cette recommandation :

1. **La mémoire est le point faible.** La marge sous le seuil n'est que de 37 Mio, alors que le
   prototype n'a ni Git, ni SQLite, ni client LSP, ni surveillance des fichiers, et qu'il n'affiche
   qu'un volet à la fois. Une fois les trois volets visités, environ 250 Mio s'ajoutent (et 60 Mio
   de mémoire graphique) et ne sont pas rendus. Un relevé ponctuel montre que le fichier de
   10 000 lignes n'y est presque pour rien : cela vient du graphe et du terminal. La cause n'est pas
   établie (les 270 vignettes ne devraient peser qu'environ 29 Mio ; le décodage en parallèle est un
   suspect). À élucider au début de J2, avec un budget mémoire chiffré. La version Tauri, elle,
   n'a pas été mesurée avec un contenu équivalent aux trois volets.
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

### Écart avec le code des volets

Aucun volet n'est modifié. Seul ajout, pour la mesure : l'option `--load-all-panes` (`shell.rs`,
`main.rs`), qui affiche chaque volet une fois.
