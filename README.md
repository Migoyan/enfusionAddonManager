# eam — Enfusion Addon Manager

Updates, adds and removes the Enfusion Workbench addons for Arma, from the
folder where the game downloads Workshop mods. Two programs, same features:

- `eam-gui`: a window (table of addons, checkboxes, progress);
- `eam`: the command line.

Addons in the two folders are matched by their **GUID** (the `id` field of
`ServerData.json`), not by their name: two mods can have the same name (for
example two releases of "BUSHWAR Alouette III") without being the same mod.

## Build and install

```powershell
cargo build --release          # target\release\eam-gui.exe and target\release\eam.exe
cargo run --bin eam-gui        # starts the window (development build)
cargo install --path .         # installs both into %USERPROFILE%\.cargo\bin
cargo test                     # runs the tests
```

## Usage

### Window (`eam-gui`)

1. At the top, choose the source folder, the target folder and, if needed, the
   backup folder. The settings are saved automatically.
2. The table lists the addons that differ, then those that are only in the
   source ("not installed"). Tick "Show up-to-date addons" to see them all.
   Available updates are ticked by default; tick the addons to install.
3. "Update" (or "Install") shows a summary, then runs the copies in the
   background. The log at the bottom shows the result for each addon.
4. "Remove…", at the end of a line, removes that addon from the target folder
   after confirmation. The dialog lists the addons that need it.

The window refuses to close while addons are being processed.

### Command line (`eam`)

```powershell
# Once and for all (same file as the window:
# %APPDATA%\enfusion-addon-manager\config.toml)
eam config --source "G:\reforgerMods\addons" `
           --target "C:\Users\...\ArmaReforgerWorkbench\addons" `
           --backup "C:\Users\...\ReforgerAddonsBackup" --keep-backups 1

eam                    # = eam status: what has changed
eam status --all       # everything, including up-to-date and not-installed addons
eam update -n          # dry run: what would be copied, and how much
eam update             # updates every addon that has a newer version
eam update ace rhs     # only the addons whose name contains "ace" or "rhs"
eam update --help      # all the options (--yes, --force, --no-backup…)

eam add rhs            # installs the addons of the source whose name contains "rhs"
eam remove rhs         # removes them from the target; the source is not changed
eam remove rhs --with-dependents   # also removes the addons that need them
eam remove rhs --with-unneeded     # also removes what only they needed
```

`update`, `add` and `remove` accept a GUID, a folder name or a part of the name.
They show what they are about to do and ask for confirmation; `-n` stops there.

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

Adding an addon does steps 1 and 3 only. It never replaces an existing folder.

Removing an addon does steps 2 and 4 only: with a backup folder configured, the
addon can be restored from there. Folders without a `ServerData.json` (local
projects, `saves`…) are never touched.

### Dependencies

The addons that an addon needs are read from its project file (`.gproj`).

- **Adding or updating** an addon also installs the addons it needs, directly or
  not, if they are missing from the target. Those that are not in the source
  either are reported: download them with the game first.
- **Removing** an addon that others need is possible, but these are listed, and
  can be removed too. The addons that nothing else needs any more are suggested,
  never removed by default: you may want them for themselves.
- **Local projects** in the target folder count too: the addons they need are
  never suggested for removal, and removing one of these shows a warning. If the
  source has an addon with the same GUID as a local project, it is shown as
  "local project" and cannot be installed next to it.

## Code layout

The logic lives in a library shared by both programs.

| File                         | Role                                           |
|------------------------------|------------------------------------------------|
| `src/lib.rs`                 | declares the library modules                   |
| `src/addon.rs`               | reads `ServerData.json` and `.gproj` files     |
| `src/deps.rs`                | what an addition needs, what a removal breaks  |
| `src/sync.rs`                | GUID matching, update, add, remove, backups    |
| `src/fsutil.rs`              | recursive copy, cross-drive moves, sizes       |
| `src/config.rs`              | TOML configuration file                        |
| `src/bin/eam.rs`             | command line (`clap`)                          |
| `src/bin/eam-gui/main.rs`    | window startup (`eframe`)                      |
| `src/bin/eam-gui/app.rs`     | window contents (`egui`, `egui_extras`, `rfd`) |
| `src/bin/eam-gui/worker.rs`  | copies on a thread, progress over a channel    |
