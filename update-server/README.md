# Serveur de mises à jour d'IDEuh

`ideuh.jibaymcs.fr` : le dépôt GitHub étant privé, ce petit serveur Node (sans dépendance) lit
ses releases avec un jeton en lecture seule et les sert au plugin de mise à jour de Tauri. Le
jeton ne quitte jamais le serveur : les téléchargements sont redirigés vers les liens
temporaires de GitHub.

| Route                                   | Rôle                                                                                                          |
| --------------------------------------- | ------------------------------------------------------------------------------------------------------------- |
| `GET /health`                           | état (sans clé d'accès)                                                                                       |
| `GET /update/{target}/{arch}/{version}` | format « serveur dynamique » de Tauri : `204` si à jour, sinon `{ version, notes, pub_date, url, signature }` |
| `GET /latest.json`                      | format « fichier statique » de Tauri (`platforms`)                                                            |
| `GET /releases`                         | versions publiées, notes et fichiers                                                                          |
| `GET /download/{tag}/{fichier}`         | `302` vers le fichier de la release                                                                           |

Plateformes servies : `linux-x86_64` (`IDEuh-*-x86_64.AppImage` et sa signature
`IDEuh-*-x86_64.AppImage.sig`). Une release sans signature n'est pas proposée
(`REQUIRE_SIGNATURE=true`) : le plugin de Tauri refuserait de l'installer.

## Lancer

```sh
cp .env.example .env   # puis remplir GITHUB_TOKEN
node --env-file=.env server.mjs
npm test               # tests (faux GitHub, aucun réseau)
```

## Dokploy

Application de type Dockerfile, dépôt `JibayMcs/IDEuh`, contexte de build `update-server`,
port `3000`, domaine `ideuh.jibaymcs.fr` (HTTPS), variables d'environnement de `.env.example`.

## Côté IDEuh (auto-updater, à venir)

Plugin `tauri-plugin-updater`, point d'accès
`https://ideuh.jibaymcs.fr/update/{{target}}/{{arch}}/{{current_version}}`, clé publique de
signature dans `tauri.conf.json`, et la CI de release qui signe l'AppImage
(`TAURI_SIGNING_PRIVATE_KEY`, `bundle.createUpdaterArtifacts`) pour publier le `.sig`.
