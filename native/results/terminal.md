# Volet Terminal : résultats

Essais du 28/12/2026 sous Linux (X11), build `release`. Rien n'a été essayé à l'exécution sous
Windows ni sous Wayland.

## Lancer

```sh
cd native
cargo run --release --bin ideuh-native-proto   # shell de l'utilisateur, onglet Terminal
cargo run --release --bin ideuh-native-proto -- --term-cmd claude             # ouvre directement le terminal
cargo run --release --bin ideuh-native-proto -- --bench-terminal              # mesure puis quitte
```

Le programme démarre dans le dossier courant. `--term-cmd` passe par le shell de l'utilisateur
(`$SHELL -ic` sous Unix, `cmd /C` sous Windows) et ajoute `DISABLE_AUTOUPDATER=1`.

| Action                               | Geste                                                     |
| ------------------------------------ | --------------------------------------------------------- |
| Copier, coller                       | Ctrl+Maj+C, Ctrl+Maj+V (aussi Ctrl+Inser, Maj+Inser)      |
| Copier ou coller à la souris         | clic droit ; sous Linux, clic milieu (sélection primaire) |
| Ouvrir un lien                       | Ctrl+clic                                                 |
| Parcourir l'historique (10 000 l.)   | molette, Maj+PagePréc, Maj+PageSuiv                       |
| Sélectionner malgré la souris captée | Maj+glisser                                               |
| Nouvelle ligne dans Claude Code      | Maj+Entrée ou Alt+Entrée                                  |
| Relancer un programme terminé        | Entrée                                                    |

Sous Windows s'ajoutent Ctrl+V (coller) et Ctrl+C quand du texte est sélectionné (copier).

## Vérifié

Essais sur un serveur Xvfb, avec frappes et clics simulés par `xdotool` et contrôle sur captures.

- Couleurs : 16, 256, vraies couleurs. Gras, italique, souligné, ondulé, barré, atténué, inversé.
- Accents, caractères larges, emoji, caractères de cadre, curseur.
- Disposition `fr` : `é è ç à`, touches mortes `ê ô ï`, AltGr (`€ @`), composition affichée.
- Flèches, Ctrl+flèche, F5, Alt+lettre, Échap, Tab, Maj+Tab, Entrée, Ctrl+C, Ctrl+D.
- Molette et barre de position, sélection à la souris, copie (presse-papiers et primaire).
- Collage encadré de deux lignes : rien n'est exécuté.
- Redimensionnement : `stty size` passe de 48x162 à 29x88 avec la fenêtre.
- Rapports de souris SGR (clic, molette), vus avec `cat -v`.
- Liens en clair et OSC 8 : Ctrl+clic transmet l'adresse à `xdg-open` (remplacé par un leurre).
  Seuls `http`, `https` et `mailto` sont ouverts.
- Fin du programme (code affiché) puis relance ; la session survit au changement d'onglet.
- Tests unitaires (`cargo test terminal::`) : touches, collage, souris, couleurs, liens.
- `cargo check --target x86_64-pc-windows-gnu` réussit.

### Claude Code réel (2.1.358)

Lancé par `--term-cmd claude`, sans message envoyé ni commande `/model`.

- Démarrage et affichage corrects : mascotte et couleurs, filets, pied de page.
- Saisie avec accents et touche morte, collage de deux lignes placé dans l'invite sans validation.
- L'interface se réorganise au redimensionnement.
- Sortie par Ctrl+C, code 0. La version installée n'a pas changé.

Si l'environnement de lancement contient `NO_COLOR`, Claude Code s'affiche en gris : ce n'est pas
un défaut du terminal.

## Mesures (`--bench-terminal`)

Écran 2560x1600 (mode à 240 Hz), pilote NVIDIA présent (RTX 4070 portable), grille 162x48 dans
une fenêtre de 1280x800. Trois passes, d'autres agents travaillant sur la machine (charge moyenne
à une minute proche de 1). La carte réellement utilisée par gpui n'a pas été relevée.

| Phase                                | Volume  | Débit           | Image, moyenne | Image, p95   | Image, max |
| ------------------------------------ | ------- | --------------- | -------------- | ------------ | ---------- |
| `seq` : nombres de 1 à 200 000       | 1,4 Mio | 15 à 17 Mio/s   | 3,8 ms         | 10 à 14 ms   | 14 ms      |
| `couleurs` : 60 000 lignes colorées  | 8,8 Mio | 133 à 148 Mio/s | 1,1 ms         | 7,0 à 7,2 ms | 7,2 ms     |
| `redessin` : plein écran, 180 images | 2,7 Mio | cadencé         | 1,9 à 2,0 ms   | 2,2 à 2,4 ms | 3,1 ms     |

- « Image » est le temps de calcul côté processeur (copie de la grille, mise en forme, ordres de
  peinture). La présentation par le GPU n'y est pas comprise.
- Intervalle entre images pendant `redessin` : 16,0 ms en moyenne, 16,8 ms au p95, ce qui suit la
  cadence du programme émetteur (une image toutes les 16 ms au plus).
- Les phases `seq` et `couleurs` durent moins de 0,1 s, soit 13 à 17 images chacune : leurs
  centiles sont peu significatifs. Le p95 de ces phases égale leur maximum.
- Le débit de `seq`, fait de lignes très courtes, compte surtout le défilement. Les débits
  incluent le pseudo-terminal et l'analyse.
- Le flux est émis par le prototype relancé avec une option interne, sans `seq` ni fichier : la
  mesure est donc la même sous Windows.

## Ce qui manque

- Recherche dans l'historique, clignotement du curseur, protocole clavier « kitty ».
- Collage d'un fichier copié depuis le gestionnaire de fichiers (seul le texte est collé).
- Réglages : thème sombre seul, police et taille du thème, historique fixe.
- La sélection ne défile pas tant que la souris reste immobile hors du volet.
- Les caractères de cadre et de bloc viennent de la police : leur jointure dépend d'elle.

## Non vérifié sans intervention humaine

- **Windows** : compilation MSVC, ConPTY, raccourcis, AltGr, IME. C'est le point le plus important
  avant de conclure sur J1.
- IME réelle (ibus, fcitx) et Wayland ; `bounds_for_range` place sa fenêtre mais n'a pas été vu.
- Clavier physique : les essais passent par `xdotool`.
- Ouverture effective dans le navigateur du système.
- Double et triple clic, clic milieu, clic droit, Maj+Entrée, signalement du focus, copie demandée
  par le programme (OSC 52).
- Souris dans Claude Code, et une vraie conversation (longues réponses, indicateur d'activité).
- Fluidité et confort ressentis à l'usage.

## Hors du module

`main.rs` rejetant les options inconnues, il a fallu y brancher `terminal::take_options` (quelques
lignes). `shell.rs` ouvre l'onglet Terminal quand `--term-cmd` ou `--bench-terminal` est donné.
`Cargo.toml` et `PROTO.md` ne sont pas modifiés.
