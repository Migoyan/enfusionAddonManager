# ram — Enfusion Addon Manager

Updates the Enfusion Workbench addons for Arma from the folder where the game
downloads Workshop mods. Two programs, same features:

- `ram-gui`: a window (table of addons, checkboxes, progress);
- `ram`: the command line.

Addons in the two folders are matched by their **GUID** (the `id` field of
`ServerData.json`), not by their name: two mods can have the same name (for
example two releases of "BUSHWAR Alouette III") without being the same mod.

Both programs display their interface and messages in French.

## Build and install

```powershell
cargo build --release          # target\release\ram-gui.exe and target\release\ram.exe
cargo run --bin ram-gui        # starts the window (development build)
cargo install --path .         # installs both into %USERPROFILE%\.cargo\bin
cargo test                     # runs the tests
```

## Usage

### Window (`ram-gui`)

1. At the top, choose the source folder, the target folder and, if needed, the
   backup folder. The settings are saved automatically.
2. The table lists the addons that differ (tick "Afficher les addons à jour",
   show up-to-date addons, to see them all). Available updates are ticked by
   default.
3. "Mettre à jour" (Update) shows a summary, then runs the copies in the
   background. The log at the bottom shows the result for each addon.

The window refuses to close while an update is running.

### Command line (`ram`)

```powershell
# Once and for all (same file as the window:
# %APPDATA%\reforger-addon-manager\config.toml)
ram config --source "G:\reforgerMods\addons" `
           --target "C:\Users\...\ArmaReforgerWorkbench\addons" `
           --backup "C:\Users\...\ReforgerAddonsBackup" --keep-backups 1

ram                    # = ram status: what has changed
ram status --all       # everything, including up-to-date and not-installed addons
ram update -n          # dry run: what would be copied, and how much
ram update             # updates every addon that has a newer version
ram update ace rhs     # only the addons whose name contains "ace" or "rhs"
ram update --help      # all the options (--yes, --force, --no-backup…)
```

### What an update does

For each addon:

1. the new version is copied alongside it, into `.<addon>.new`;
2. the old version is renamed `.<addon>.old`. If a file is open (Workbench
   running), the rename fails and **nothing is changed**;
3. `.<addon>.new` is given the final name;
4. the old version is moved to `<backup>\<addon>\<version>\`, or deleted if no
   backup folder is configured. Only the `keep_backups` most recent versions
   are kept (0 = all).

The final folder contains only the files of the new version.

## Code layout

The logic lives in a library shared by both programs.

| File                         | Role                                           |
|------------------------------|------------------------------------------------|
| `src/lib.rs`                 | declares the library modules                   |
| `src/addon.rs`               | reads `ServerData.json`, compares versions     |
| `src/sync.rs`                | GUID matching, updating, backup rotation       |
| `src/fsutil.rs`              | recursive copy, cross-drive moves, sizes       |
| `src/config.rs`              | TOML configuration file                        |
| `src/bin/ram.rs`             | command line (`clap`)                          |
| `src/bin/ram-gui/main.rs`    | window startup (`eframe`)                      |
| `src/bin/ram-gui/app.rs`     | window contents (`egui`, `egui_extras`, `rfd`) |
| `src/bin/ram-gui/worker.rs`  | updates on a thread, progress over a channel   |
