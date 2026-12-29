# Volet Graphe : résultats

Essais du 28/12/2026 sous Linux (X11), build `release`. Rien n'a été essayé à l'exécution sous
Windows ni sous Wayland.

## Lancer

```sh
cd native
cargo run --release --bin ideuh-native-proto   # onglet Graphe
cargo run --release --bin ideuh-native-proto -- --bench-graph    # mesure (environ 16 s) puis quitte
```

| Action                       | Geste                     |
| ---------------------------- | ------------------------- |
| Défiler                      | glisser le fond           |
| Zoomer autour du pointeur    | molette (0,1 à 2)         |
| Sélectionner, désélectionner | clic, clic sur fond       |
| Déplacer une carte           | glisser la carte          |
| Cadrer tout le graphe        | F (volet au premier plan) |

## Contenu affiché

200 nœuds en couches, 273 dépendances, 112 nœuds à vignettes pour 270 vignettes. La graine est
fixe : le graphe est le même à chaque lancement. Les 270 PNG de 1024x768 sont tous différents,
écrits au premier affichage dans le cache de l'utilisateur, `$XDG_CACHE_HOME/ideuh-native/graph-images-v1`
(7 Mo). Avant ce correctif, ils allaient dans le dossier temporaire partagé ; les mesures du 28/12
étaient faites avec ce chemin.

## Comment c'est dessiné

- Un seul élément `canvas` peint à la main : pas d'élément par carte.
- Les cartes, liens et vignettes hors du volet ne sont pas envoyés à gpui.
- Chaque PNG est décodé et réduit en 192x144 **une seule fois**, sur 4 fils de fond ; la
  vignette reste en cache mémoire et dans l'atlas de textures de gpui. Rien n'est redimensionné
  pendant l'affichage, c'est le GPU qui met à l'échelle. L'image source n'est pas conservée.
- Les images ne sont chargées qu'à la première ouverture de l'onglet : rien au démarrage.
- Les liens sont des Bézier cubiques regroupées en un tracé par couleur.
- La taille du texte est arrondie au demi-pixel, et le texte sous 4 px n'est pas dessiné (vue
  d'ensemble).

## Mesures (`--bench-graph`)

Écran 2560x1600 à 240 Hz, GeForce RTX 4070 portable présente (la carte réellement utilisée par
gpui n'a pas été relevée), fenêtre de 1280x800. Trois passes, d'autres agents travaillant sur la
machine (charge moyenne à une minute entre 1,5 et 3,7). Six phases de 2,5 s : vue d'ensemble,
défilement à 100 %, zoom continu entre la vue d'ensemble et 200 %, d'abord avec puis sans les
vignettes.

En millisecondes, médiane / p95 / max ; les fourchettes couvrent les trois passes.

| Phase              | Cartes, vignettes visibles (moyenne) | Intervalle entre images       | Peinture du canevas             |
| ------------------ | ------------------------------------ | ----------------------------- | ------------------------------- |
| Vue d'ensemble     | 200, 270                             | 4,17 / 4,25 / 4,33 à 8,47     | 1,31 à 1,34 / 1,49 à 2,13 / 3,8 |
| Défilement à 100 % | 25, 34                               | 4,17 / 4,25 / 4,38            | 0,99 à 1,06 / 1,23 à 1,39 / 2,0 |
| Zoom continu       | 86, 117                              | 4,17 / 4,29 / 8,49            | 1,22 à 1,26 / 2,91 à 3,03 / 5,5 |
| Total avec images  | 104, 140                             | 4,17 / 4,26 / 8,49            | 1,19 à 1,23 / 1,82 à 2,23 / 5,5 |
| Total sans images  | 103, 0                               | 4,17 / 4,24 à 4,25 / 8,40 max | 1,08 à 1,21 / 1,54 à 1,61 / 5,2 |

- **Seuil de PROTO.md (images sous 16 ms) : tenu**, avec une marge large. Le p95 de l'intervalle
  suit la cadence de l'écran (4,17 ms) ; les maxima de 8,5 ms sont une image sautée à 240 Hz.
- **Les vignettes ne coûtent presque rien** : même intervalle avec ou sans, et une médiane de
  peinture dans la même fourchette. Seul le p95 monte d'environ une demi-milliseconde.
- « Intervalle » est le temps d'une image à la suivante, tout compris, plafonné par l'écran.
  « Peinture » est le seul temps processeur du canevas (culling, mise en forme, ordres de
  peinture), sans le tri de la scène ni le GPU.
- Chargement des 270 vignettes déjà écrites : environ 270 ms sur 4 fils, sans bloquer l'interface.
  La campagne de J1 donnait 110 ms sur 32 fils ; les fils sont bornés depuis pour la mémoire
  (PROTO.md, « Budget mémoire J2 »). Le premier lancement, qui écrit les PNG, est plus long.
- Peinture de la première image mesurée, avec l'envoi de textures restant : 11 à 19 ms. C'est la
  seule valeur relevée au-dessus de 16 ms, une fois, à l'ouverture.

## Vérifié

Sur un serveur Xvfb, avec clics simulés par `xdotool` et contrôle sur captures : affichage des
200 cartes, zoom à la molette centré sur le pointeur, défilement, sélection et désélection, carte
déplacée (ses liens suivent et elle passe au-dessus), cadrage par F.

## Limites

- La mémoire n'a pas été mesurée selon le protocole de PROTO.md. Le pic du processus pendant le
  banc est de 450 à 480 Mio (pilote graphique compris, chargement parallèle compris). Les
  vignettes pèsent environ 29 Mio en mémoire vive, et autant dans l'atlas.
- Les images sont de fausses captures d'écran en aplats : elles se décodent plus vite que des
  photos. Le coût d'affichage, lui, ne dépend que de la taille des vignettes.
- Les vignettes ne sont pas gardées sur disque : elles sont refaites à chaque lancement.
- Afficher une image en grand n'est pas traité.
- Pas de niveau de détail pour les images : minuscules en vue d'ensemble, elles sont tout de
  même dessinées.
- Par rapport au canevas actuel manquent : objectif et fusion, liens de fichiers partagés, tracé
  orthogonal, sélection multiple, création de liens, redimensionnement, panneau de nœud,
  animation du zoom, thème clair.
- Les titres sont sur une ligne, coupés au bord de la carte (ni retour à la ligne ni points de
  suspension).
- La comparaison avec la version Tauri sur le même graphe reste à faire.
- Non vérifié : Windows, Wayland, pavé tactile, souris et ressenti à l'usage réel.

## Hors du module

`main.rs` rejetant les options inconnues, il accepte désormais `--bench-graph` (lu par le volet).
`shell.rs` ouvre l'onglet Graphe dans ce cas. `Cargo.toml` et `PROTO.md` ne sont pas modifiés.
