# ram — Enfusion Addon Manager

Met à jour les addons du Workbench Enfusion pour Arma à partir du
dossier où le jeu télécharge les mods du Workshop. Deux programmes, mêmes
fonctions :

- `ram-gui` : une fenêtre (tableau des addons, cases à cocher, progression) ;
- `ram` : la ligne de commande.

Les addons des deux dossiers sont associés par leur **GUID** (champ `id` de
`ServerData.json`), et non par leur nom : deux mods peuvent porter le même nom
(par exemple deux publications de « BUSHWAR Alouette III ») sans être le même.

## Compiler et installer

```powershell
cargo build --release          # target\release\ram-gui.exe et target\release\ram.exe
cargo run --bin ram-gui        # lance la fenêtre (version de développement)
cargo install --path .         # installe les deux dans %USERPROFILE%\.cargo\bin
cargo test                     # lance les tests
```

## Utilisation

### Fenêtre (`ram-gui`)

1. En haut, choisir le dossier source, le dossier cible et, si besoin, le
   dossier de sauvegarde. Les réglages sont enregistrés automatiquement.
2. Le tableau liste les addons qui diffèrent (« Afficher les addons à jour »
   pour tout voir). Les mises à jour disponibles sont cochées d'office.
3. « Mettre à jour » affiche un récapitulatif, puis lance les copies en
   arrière-plan. Le journal, en bas, indique le résultat de chaque addon.

La fenêtre refuse de se fermer pendant une mise à jour.

### Ligne de commande (`ram`)

```powershell
# Une fois pour toutes (même fichier que la fenêtre :
# %APPDATA%\reforger-addon-manager\config.toml)
ram config --source "G:\reforgerMods\addons" `
           --target "C:\Users\...\ArmaReforgerWorkbench\addons" `
           --backup "C:\Users\...\ReforgerAddonsBackup" --keep-backups 1

ram                    # = ram status : ce qui a changé
ram status --all       # tout, y compris les addons à jour et non installés
ram update -n          # simulation : ce qui serait copié, et combien
ram update             # met à jour tout ce qui a une version plus récente
ram update ace rhs     # seulement les addons dont le nom contient « ace » ou « rhs »
ram update --help      # toutes les options (--yes, --force, --no-backup…)
```

### Ce que fait une mise à jour

Pour chaque addon :

1. la nouvelle version est copiée à côté, dans `.<addon>.new` ;
2. l'ancienne est renommée `.<addon>.old`. Si un fichier est ouvert (Workbench
   lancé), le renommage échoue et **rien n'est modifié** ;
3. `.<addon>.new` prend le nom définitif ;
4. l'ancienne version part dans `<sauvegarde>\<addon>\<version>\`, ou est
   supprimée si aucune sauvegarde n'est configurée. Seules les `keep_backups`
   versions les plus récentes sont gardées (0 = toutes).

Le dossier final ne contient que les fichiers de la nouvelle version.

## Organisation du code

La logique est dans une bibliothèque, partagée par les deux programmes.

| Fichier                     | Rôle                                                        |
|-----------------------------|-------------------------------------------------------------|
| `src/lib.rs`                | déclare les modules de la bibliothèque                      |
| `src/addon.rs`              | lecture de `ServerData.json`, comparaison de versions       |
| `src/sync.rs`               | association par GUID, mise à jour, rotation des sauvegardes |
| `src/fsutil.rs`             | copie récursive, déplacement entre disques, tailles         |
| `src/config.rs`             | fichier de configuration TOML                               |
| `src/bin/ram.rs`            | ligne de commande (`clap`)                                  |
| `src/bin/ram-gui/main.rs`   | démarrage de la fenêtre (`eframe`)                          |
| `src/bin/ram-gui/app.rs`    | contenu de la fenêtre (`egui`, `egui_extras`, `rfd`)        |
| `src/bin/ram-gui/worker.rs` | mises à jour dans un thread, progression par canal          |

## Pour aller plus loin (exercices)

- Restaurer une version sauvegardée (bouton dans la fenêtre, `ram restore`).
- Installer un addon présent seulement dans la source.
- Refuser de lancer une mise à jour si le Workbench est ouvert (crate `sysinfo`).
- Une progression octet par octet pendant les grosses copies.
- Des couleurs dans le tableau de `ram status` (crate `owo-colors`).
