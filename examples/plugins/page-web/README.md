# Extension « Page web »

Exemple livré avec IDEuh : mémorise des adresses web (nom, adresse, emplacement préféré)
et les ouvre dans un onglet de l'éditeur ou dans le panneau latéral.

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
  adresse (nom facultatif, adresse http ou https, onglet ou panneau latéral).
- « Ouvrir » ouvre l'adresse à son emplacement préféré ; « Retirer » la supprime.
- Commande de palette « Page web : afficher / masquer » : affiche ou masque la dernière
  page ouverte par l'extension (si elle a été fermée, elle est rouverte).
- Commande de palette « Page web : ouvrir… » : affiche le panneau pour choisir une adresse.

Les adresses sont conservées par IDEuh (`ideuh.storage`) et restent après redémarrage.

## Permissions

`browser` (plugin.json) : ouverture et affichage des pages web natives.
