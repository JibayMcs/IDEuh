# Résultats du volet Éditeur

## Utiliser

```sh
cd native
cargo run --release --bin ideuh-native-proto -- --open src/main.rs
cargo run --release --bin ideuh-native-proto -- --bench-editor                  # fichier de 10 000 lignes généré
cargo run --release --bin ideuh-native-proto -- --bench-editor --open autre.rs  # sur un fichier choisi
```

La liste de gauche montre les fichiers du dossier courant (sans les sous-dossiers, lue au
lancement). Ctrl+S enregistre, Ctrl+Z annule, Ctrl+Y ou Ctrl+Maj+Z rétablit.

## Ce qui est fait

| Fonction                                  | État                                                                                    |
| ----------------------------------------- | --------------------------------------------------------------------------------------- |
| Ouvrir (`--open` ou liste), éditer        | fonctionne                                                                              |
| Enregistrer (Ctrl+S)                      | fonctionne : écriture par fichier voisin puis renommage, BOM et fins de ligne conservés |
| Annuler, rétablir                         | fonctionne (fourni par gpui-component)                                                  |
| Sélection, copier-coller système          | fonctionne (Ctrl+A, Ctrl+C, Ctrl+V vérifiés ; copie relue par `xclip`)                  |
| Numéros de ligne, repli, recherche Ctrl+F | fournis par gpui-component (recherche non essayée)                                      |
| Coloration Rust, TS, TSX, JSON, Markdown  | fonctionne (vérifiée sur captures, blocs de code Markdown compris)                      |

JavaScript est coloré avec sa propre grammaire (version 0.23, celle de gpui-component). Les autres
extensions s'affichent sans couleurs, ou avec les grammaires de leur langage.

## Mesures sur 10 000 lignes

Fichier généré à partir de `src-tauri/src` : 10 000 lignes, 388 Ko de Rust.

`--bench-editor` mesure, pour chaque action :

- **image** : mise en page et peinture par `Window::draw` ;
- **latence** : de l'envoi de la frappe (ou du défilement) à l'image soumise à l'écran. Le trajet du
  clavier à l'application et le délai du compositeur et de l'écran n'y sont pas.

Machine : portable, RTX 4070, X11, écran 2560x1600 à **240 Hz**, fenêtre 1280x800, build release,
d'autres agents travaillant sur la machine. 200 frappes espacées de 200 ms au milieu du fichier,
puis 300 défilements d'environ trois lignes, un par image. Deux passages :

| Mesure (ms)          | Médiane   | p95       | Maximum    |
| -------------------- | --------- | --------- | ---------- |
| Latence d'une frappe | 1,9 à 2,1 | 3,5 à 3,8 | 7,9 à 8,2  |
| Image, frappe        | 0,9 à 1,0 | 1,4 à 1,5 | 2,1 à 2,4  |
| Latence, défilement  | 0,9       | 3,7 à 3,8 | 8,5 à 11,7 |
| Image, défilement    | 0,7       | 0,8 à 1,0 | 1,5 à 1,8  |
| Ouverture du fichier | 33 à 34   |           |            |

Deux passages antérieurs, avec des frappes espacées de 50 ms et une machine plus chargée, donnaient
une latence de frappe p95 de 6,9 ms et une image p95 d'environ 3 ms. **Tous les passages sont sous
le seuil de 16 ms**, maximum compris.

Réserves :

- à 60 Hz, l'attente de présentation peut être plus longue : à remesurer sur un tel écran ;
- sous Xvfb (rendu logiciel, hors mesure au sens de `PROTO.md`) la latence monte à 22 ms environ ;
- au-delà de 256 Ko, gpui-component analyse le fichier en arrière-plan, 150 ms après la dernière
  frappe : la saisie ne ralentit pas, mais les couleurs du texte tapé arrivent avec ce retard, et le
  fichier apparaît un instant sans couleurs à l'ouverture ;
- la mémoire n'a pas été mesurée ici.

## Saisie

Essais sous Xvfb, disposition `fr` (azerty), événements injectés par `xdotool`, puis contenu du
fichier enregistré relu. `LANG=fr_FR.UTF-8`, `LC_CTYPE` non défini.

| Cas                                      | Sans serveur XIM | Avec ibus en XIM (`XMODIFIERS=@im=ibus`) |
| ---------------------------------------- | ---------------- | ---------------------------------------- |
| Touches mortes : ê ë ô                   | marche           | marche (ê ë)                             |
| Accents directs : é è à ç ù              | marche           | marche (é è à ç)                         |
| AltGr (touche physique) : @ € {          | marche           | marche                                   |
| Touche morte puis lettre sans composé    | donne `^q`       | non essayé                               |
| ŷ, ŵ (hors Latin-1), avec ou sans locale | marche           | non essayé                               |

Non vérifié, faute de clavier réel ou d'outil :

- un vrai clavier sur la session de travail (les essais passent par XTEST sur un écran virtuel) ;
- la touche Compose ;
- **IME à préédition (chinois, japonais, coréen)** : aucun moteur installé. gpui a le code pour
  (XIM avec préédition sous X11, `text-input-v3` sous Wayland) et le composant d'édition gère le
  texte marqué, mais rien n'a été essayé, ni la position de la fenêtre des candidats ;
- Ctrl+Maj+U (saisie Unicode d'ibus) : essayé avec le panneau d'ibus désactivé, il a inséré `e9` au
  lieu de `é`. Sans valeur tant que ce n'est pas refait dans une vraie session ;
- **Wayland** : aucun essai (pas de compositeur disponible pour injecter des touches) ;
- **Windows** : aucun essai.

À refaire à la main avant de conclure sur le critère « accents et IME » de `PROTO.md`.

## Limites du prototype

- Fermer la fenêtre avec des modifications non enregistrées les perd sans avertissement. Changer de
  fichier dans la liste, lui, demande un second clic.
- Un fichier modifié sur le disque par un autre programme n'est ni détecté ni rechargé.
- Tabulation de deux espaces pour tous les langages.
- Fichiers non UTF-8, binaires ou de plus de 20 Mo refusés.

## Manques face à Monaco

« Fourni » : présent dans gpui-component 1.2.0 d'après la lecture de ses sources, **non essayé**.

| Besoin de l'éditeur actuel         | gpui-component                                                                                                                                                   | Reste à écrire                                                                                                                                     |
| ---------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| Diff                               | Fourni en lecture seule : composant `Diff` (côte à côte ou unifié), alimenté par un patch, avec annotations et marques de gouttière                              | Produire le patch. Diff **modifiable** comme Monaco : deux éditeurs alignés par `Spacer`, défilement lié, calcul des différences                   |
| Fusion à trois volets              | Partiel : `Diff` lit les marqueurs de conflit (base comprise) et propose courant, entrant ou les deux                                                            | La vue à trois volets avec résultat éditable (`MergeView.tsx`) : à écrire, avec `Editor`, `Spacer` et décorations                                  |
| CodeLens de conflits               | Absent de l'éditeur. La vue `Diff` a sa résolution de conflits intégrée                                                                                          | Des actions au-dessus d'un bloc dans l'éditeur : `Spacer` ne réserve que des lignes vides, il faudrait une surcouche ou modifier le composant      |
| Blame                              | Absent                                                                                                                                                           | Texte en fin de ligne ou colonne de gouttière : `gpui-base` permet de remplacer le rendu des numéros de ligne, à éprouver ; données Git à brancher |
| Marqueurs (diagnostics, gouttière) | Fourni : `DiagnosticSet` (soulignement et bulle), décorations de texte, de plage, de ligne, de gouttière et de la règle d'aperçu                                 | L'alimentation depuis le serveur de langage                                                                                                        |
| Complétion LSP                     | Fourni côté interface : traits `CompletionProvider`, survol, définition, renommage, actions de code, aide à la signature, indices en ligne, surbrillance, jetons | Le **client LSP en Rust** (aujourd'hui en TypeScript, environ 1 700 lignes) et les conversions de positions UTF-16                                 |
| Références, symboles, formatage    | Pas de fournisseur dédié repéré                                                                                                                                  | Les panneaux et les commandes correspondants                                                                                                       |
