# Extension « Page web »

Exemple livré avec IDEuh : mémorise des adresses web (nom, adresse, emplacement préféré)
et les ouvre en onglet global, dans un onglet de l'éditeur ou dans le panneau latéral.

## Installation

Copier le dossier dans le dossier des extensions d'IDEuh, `ideuh/plugins` à l'intérieur du
dossier de configuration de l'utilisateur :

- Linux : `~/.config/ideuh/plugins/`
- macOS : `~/Library/Application Support/ideuh/plugins/`
- Windows : `%APPDATA%\ideuh\plugins\`

Sous Linux et macOS :

```sh
cp -r examples/plugins/page-web ~/.config/ideuh/plugins/   # Linux
cp -r examples/plugins/page-web "$HOME/Library/Application Support/ideuh/plugins/"   # macOS
```

Sous Windows (PowerShell) :

```powershell
Copy-Item -Recurse examples\plugins\page-web "$env:APPDATA\ideuh\plugins\"
```

Puis recharger les extensions (Préférences > Extensions, ou le bouton de rechargement du
panneau Extensions).

## Utilisation

- Le panneau « Page web » liste les adresses enregistrées. Le formulaire ajoute une
  adresse (nom facultatif, adresse http ou https, emplacement préféré).
- Trois emplacements : onglet global (dans la barre des onglets de projet, en haut de la
  fenêtre, visible quel que soit le projet), onglet de l'éditeur du projet, ou panneau
  latéral « Page web ».
- « Ouvrir » ouvre l'adresse à son emplacement préféré (ou l'affiche si elle est déjà
  ouverte) ; « Retirer » la supprime et ferme sa
  page si elle est ouverte. Changer l'emplacement d'une adresse dont la page est
  ouverte y déplace la page, sans la recharger (`ideuh.browser.move`).
- Commande de palette « Page web : afficher / masquer » : affiche ou masque la dernière
  page ouverte par l'extension (si elle a été fermée, elle est rouverte).
- Commandes de palette « Page web : déplacer vers… » (onglet global, onglet de l'éditeur,
  panneau latéral) : déplacent la dernière page ouverte par l'extension.
- Commande de palette « Page web : ouvrir… » : affiche le panneau pour choisir une adresse.

## API utilisée

- `ideuh.browser.open(url, { placement, title })` : `placement` vaut `"window"`, `"tab"`
  (par défaut) ou `"panel"` ; rend l'identifiant de la page, stable.
- `ideuh.browser.move(id, placement)` : change la page d'emplacement (même vue, même session).
- `ideuh.browser.toggle(id)`, `ideuh.browser.close(id)`, `ideuh.browser.list()`.

Une extension n'agit que sur les pages qu'elle a ouvertes pendant la session ; le panneau
latéral ne garde qu'une page.

Les adresses sont conservées par IDEuh (`ideuh.storage`) et restent après redémarrage.

## Permissions

`browser` (plugin.json) : ouverture et affichage des pages web natives.
