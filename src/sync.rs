//! Matching of the target addons with the source addons, and update,
//! installation or removal of a single addon.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::addon::{Addon, Ignored, Scan, compare_versions, parse_version, scan_dir};
use crate::fsutil;

/// State of a target addon compared with its source counterpart.
///
/// Variants are declared in display order, which the derived `Ord` follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    /// The source holds a newer version.
    UpdateAvailable,
    /// The target holds a newer version than the source.
    SourceOlder,
    /// The versions differ but cannot be compared, or one of them is missing.
    Unknown,
    /// The addon does not exist in the source.
    MissingInSource,
    /// Both folders hold the same version.
    UpToDate,
}

impl Status {
    /// Returns the label shown to the user.
    pub fn label(self) -> &'static str {
        match self {
            Status::UpdateAvailable => "update available",
            Status::SourceOlder => "source is older",
            Status::Unknown => "unknown version",
            Status::MissingInSource => "not in source",
            Status::UpToDate => "up to date",
        }
    }
}

/// A target addon and, if it exists, the source addon with the same GUID.
#[derive(Debug)]
pub struct Pair {
    pub target: Addon,
    pub source: Option<Addon>,
    pub status: Status,
}

/// The result of [`compare`].
#[derive(Debug)]
pub struct Comparison {
    /// One entry per target addon, sorted by status, then by name.
    pub pairs: Vec<Pair>,
    /// Source addons that are not installed in the target, sorted by name.
    pub only_in_source: Vec<Addon>,
    /// Source addons that the target holds as local projects, sorted by name.
    /// Installing them would create a second folder with the same GUID.
    pub held_as_projects: Vec<Addon>,
    /// Local projects of the target. They are never changed, but they may need
    /// some of the addons.
    pub projects_in_target: Vec<Addon>,
    /// Folders of the target that are not addons, local projects included.
    pub ignored_in_target: Vec<Ignored>,
}

impl Comparison {
    /// Returns the number of target addons with the given status.
    pub fn count(&self, status: Status) -> usize {
        self.pairs
            .iter()
            .filter(|pair| pair.status == status)
            .count()
    }

    /// Returns the number of addons found in the source folder.
    pub fn source_count(&self) -> usize {
        let installed_count = self
            .pairs
            .iter()
            .filter(|pair| pair.source.is_some())
            .count();
        installed_count + self.only_in_source.len() + self.held_as_projects.len()
    }

    /// Returns a one-line summary of the comparison, such as
    /// `43 updates available, 55 up to date, 39 not installed`.
    pub fn summary(&self) -> String {
        let counts = [
            (
                self.count(Status::UpdateAvailable),
                "update available",
                "updates available",
            ),
            (self.count(Status::UpToDate), "up to date", "up to date"),
            (
                self.count(Status::SourceOlder),
                "newer than the source",
                "newer than the source",
            ),
            (
                self.count(Status::Unknown),
                "unknown version",
                "unknown versions",
            ),
            (
                self.count(Status::MissingInSource),
                "not in source",
                "not in source",
            ),
            (self.only_in_source.len(), "not installed", "not installed"),
            (
                self.held_as_projects.len(),
                "local project",
                "local projects",
            ),
        ];
        let parts: Vec<String> = counts
            .into_iter()
            .filter(|(amount, _, _)| *amount > 0)
            .map(|(amount, singular, plural)| {
                let label = if amount == 1 { singular } else { plural };
                format!("{amount} {label}")
            })
            .collect();
        parts.join(", ")
    }
}

/// Scans `source_dir` and `target_dir`, then pairs their addons with
/// [`compare`].
///
/// # Errors
///
/// Returns an error if both paths lead to the same folder, or if one of them
/// cannot be listed.
pub fn compare_dirs(source_dir: &Path, target_dir: &Path) -> Result<Comparison> {
    if is_same_dir(source_dir, target_dir) {
        bail!("the source and the target are the same folder");
    }
    let source = scan_dir(source_dir)?;
    let target = scan_dir(target_dir)?;
    Ok(compare(source, target))
}

/// Returns `true` if both paths lead to the same existing folder.
fn is_same_dir(first: &Path, second: &Path) -> bool {
    match (first.canonicalize(), second.canonicalize()) {
        (Ok(first), Ok(second)) => first == second,
        _ => false,
    }
}

/// Pairs each target addon with the source addon that has the same GUID.
///
/// Both scans are consumed: their addons are moved into the result.
pub fn compare(source: Scan, target: Scan) -> Comparison {
    let mut sources_by_guid: HashMap<String, Addon> = source
        .addons
        .into_iter()
        .map(|addon| (addon.guid.clone(), addon))
        .collect();

    let mut pairs: Vec<Pair> = target
        .addons
        .into_iter()
        .map(|target| {
            // Removing each match leaves only the source-only addons in the map.
            let source = sources_by_guid.remove(&target.guid);
            let status = status_of(&target, source.as_ref());
            Pair {
                target,
                source,
                status,
            }
        })
        .collect();
    pairs.sort_by_key(|pair| (pair.status, pair.target.name.to_lowercase()));

    let mut held_as_projects: Vec<Addon> = target
        .projects
        .iter()
        .filter_map(|project| sources_by_guid.remove(&project.guid))
        .collect();
    held_as_projects.sort_by_key(|addon| addon.name.to_lowercase());

    let mut only_in_source: Vec<Addon> = sources_by_guid.into_values().collect();
    only_in_source.sort_by_key(|addon| addon.name.to_lowercase());

    Comparison {
        pairs,
        only_in_source,
        held_as_projects,
        projects_in_target: target.projects,
        ignored_in_target: target.ignored,
    }
}

/// Returns the status of `target` given its source counterpart, if any.
fn status_of(target: &Addon, source: Option<&Addon>) -> Status {
    let Some(source) = source else {
        return Status::MissingInSource;
    };
    match (&source.version, &target.version) {
        (Some(new_version), Some(old_version)) => {
            match compare_versions(new_version, old_version) {
                Some(Ordering::Greater) => Status::UpdateAvailable,
                Some(Ordering::Less) => Status::SourceOlder,
                Some(Ordering::Equal) => Status::UpToDate,
                // Versions that cannot be compared may still be identical.
                None if new_version == old_version => Status::UpToDate,
                None => Status::Unknown,
            }
        }
        _ => Status::Unknown,
    }
}

/// Where previous versions are stored, and how many of them are kept.
#[derive(Debug, Clone)]
pub struct Backup {
    /// Root folder; each version goes to `<root>/<addon folder name>/<version>`.
    pub root: PathBuf,
    /// Number of versions kept per addon; `0` keeps all of them.
    pub keep: usize,
}

impl Backup {
    /// Moves `old_version_dir`, the previous version of `addon`, to
    /// `<root>/<addon folder name>/<version>` and returns that path.
    ///
    /// # Errors
    ///
    /// Returns an error if the folder cannot be moved, or if older backups
    /// cannot be deleted.
    fn store(&self, old_version_dir: &Path, addon: &Addon) -> Result<PathBuf> {
        let addon_backup_dir = self.root.join(&addon.dir_name);
        let version = match &addon.version {
            Some(version) => sanitize(version),
            None => "unknown".to_string(),
        };
        let destination = addon_backup_dir.join(&version);

        if destination.exists() {
            // This version was backed up before; the new copy replaces it.
            fs::remove_dir_all(&destination)
                .with_context(|| format!("deleting {}", destination.display()))?;
        }
        fs::create_dir_all(&addon_backup_dir)
            .with_context(|| format!("creating {}", addon_backup_dir.display()))?;
        fsutil::move_dir(old_version_dir, &destination)
            .with_context(|| format!("moving to {}", destination.display()))?;

        self.prune(&addon_backup_dir, &version)?;
        Ok(destination)
    }

    /// Deletes the oldest backups found in `addon_backup_dir` so that at most
    /// `keep` remain. The version `just_saved` is always kept.
    ///
    /// # Errors
    ///
    /// Returns an error if the folder cannot be listed or a backup cannot be
    /// deleted.
    fn prune(&self, addon_backup_dir: &Path, just_saved: &str) -> Result<()> {
        if self.keep == 0 {
            return Ok(());
        }
        let mut other_versions = Vec::new();
        for entry in fs::read_dir(addon_backup_dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type()?.is_dir() && name != just_saved {
                other_versions.push(name);
            }
        }
        // Oldest first. A key made of the parsed version and the raw name
        // gives the total order that sorting requires, even when some names
        // are not numeric versions (those sort first).
        other_versions.sort_by_key(|name| (parse_version(name), name.clone()));

        // `just_saved` already takes one of the `keep` slots.
        let remove_count = other_versions.len().saturating_sub(self.keep - 1);
        for name in &other_versions[..remove_count] {
            let path = addon_backup_dir.join(name);
            fs::remove_dir_all(&path).with_context(|| format!("deleting {}", path.display()))?;
        }
        Ok(())
    }
}

/// Replaces with `_` the characters of `version` that are unsafe in a folder
/// name.
fn sanitize(version: &str) -> String {
    version
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect()
}

/// What to do with an addon.
#[derive(Debug)]
pub enum Action {
    /// Replace the installed version with the one of the source.
    Update { target: Addon, source: Addon },
    /// Copy an addon that only the source has.
    Install { source: Addon },
    /// Remove an addon from the target.
    Remove { target: Addon },
}

impl Action {
    /// Returns the name of the addon, as shown to the user.
    pub fn addon_name(&self) -> &str {
        match self {
            Action::Update { target, .. } | Action::Remove { target } => &target.name,
            Action::Install { source } => &source.name,
        }
    }

    /// Returns the word that describes the action once it is done.
    pub fn done_label(&self) -> &'static str {
        match self {
            Action::Update { .. } => "updated",
            Action::Install { .. } => "installed",
            Action::Remove { .. } => "removed",
        }
    }

    /// Performs the action on the addons of `target_root`. Returns a warning
    /// if it is done, but the old version could not be backed up or deleted.
    ///
    /// # Errors
    ///
    /// Returns an error if the action failed. The target is then left as it
    /// was.
    pub fn run(&self, target_root: &Path, backup: Option<&Backup>) -> Result<Option<String>> {
        match self {
            Action::Update { target, source } => update_addon(target, source, target_root, backup),
            Action::Install { source } => install_addon(source, target_root).map(|()| None),
            Action::Remove { target } => remove_addon(target, target_root, backup),
        }
    }
}

/// Replaces the addon `target`, located in `target_root`, with a copy of
/// `source`.
///
/// The steps never leave a half-copied addon behind:
///
/// 1. The new version is copied to a temporary `.<name>.new` folder.
/// 2. The old version is renamed to `.<name>.old`. A rename is instant and,
///    if it fails (a file open in the Workbench, for example), nothing has
///    changed yet.
/// 3. `.<name>.new` is renamed to the final name.
/// 4. `.<name>.old` is moved to the backup folder, or deleted if `backup` is
///    `None`.
///
/// The final folder therefore contains only the files of the new version.
///
/// Returns a warning if step 4 failed: the update is done, but the old version
/// was left in `.<name>.old`.
///
/// # Errors
///
/// Returns an error if one of steps 1 to 3 fails. The target is then left as
/// it was.
pub fn update_addon(
    target: &Addon,
    source: &Addon,
    target_root: &Path,
    backup: Option<&Backup>,
) -> Result<Option<String>> {
    let final_dir = target_root.join(&source.dir_name);
    if final_dir != target.path && final_dir.exists() {
        // The addon folder was renamed upstream and its new name is taken.
        bail!("{} already exists", final_dir.display());
    }
    let old_version_dir = free_old_version_dir(target, target_root)?;

    // Step 1: copy the new version next to the old one.
    let staging_dir = copy_to_staging(source, target_root)?;

    // Step 2: move the old version aside.
    if let Err(err) = fs::rename(&target.path, &old_version_dir) {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err).context("cannot move the old version (is a file open in the Workbench?)");
    }

    // Step 3: put the new version in place.
    if let Err(err) = fs::rename(&staging_dir, &final_dir) {
        // Restore the old version before giving up.
        let _ = fs::rename(&old_version_dir, &target.path);
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err).context("putting the new version in place");
    }

    // Step 4: back up or delete the old version.
    Ok(discard_old_version(&old_version_dir, target, backup))
}

/// Installs in `target_root` a copy of `source`, an addon that the target does
/// not have yet.
///
/// Like [`update_addon`], it copies to a temporary `.<name>.new` folder first,
/// so an interrupted copy never looks like an installed addon.
///
/// # Errors
///
/// Returns an error if a folder with the same name already exists, or if the
/// copy fails. The target is then left as it was.
pub fn install_addon(source: &Addon, target_root: &Path) -> Result<()> {
    let final_dir = target_root.join(&source.dir_name);
    if final_dir.exists() {
        // An addon with this GUID would have been paired with `source`, so
        // this folder is something else and must not be replaced.
        bail!("{} already exists", final_dir.display());
    }

    let staging_dir = copy_to_staging(source, target_root)?;
    if let Err(err) = fs::rename(&staging_dir, &final_dir) {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err).context("putting the addon in place");
    }
    Ok(())
}

/// Removes the addon `target` from `target_root`.
///
/// The addon is first renamed to `.<name>.old`: if a file is open, the rename
/// fails and nothing is deleted. It is then moved to the backup folder, or
/// deleted if `backup` is `None`.
///
/// Returns a warning if that last step failed: the addon is no longer
/// installed, but its files were left in `.<name>.old`.
///
/// # Errors
///
/// Returns an error if the addon cannot be renamed. The target is then left as
/// it was.
pub fn remove_addon(
    target: &Addon,
    target_root: &Path,
    backup: Option<&Backup>,
) -> Result<Option<String>> {
    let old_version_dir = free_old_version_dir(target, target_root)?;
    fs::rename(&target.path, &old_version_dir)
        .context("cannot move the addon (is a file open in the Workbench?)")?;
    Ok(discard_old_version(&old_version_dir, target, backup))
}

/// Returns the path `.<name>.old`, where the installed version of `target` is
/// set aside before being backed up or deleted.
///
/// # Errors
///
/// Returns an error if that folder already exists.
fn free_old_version_dir(target: &Addon, target_root: &Path) -> Result<PathBuf> {
    let old_version_dir = target_root.join(format!(".{}.old", target.dir_name));
    if old_version_dir.exists() {
        // Left by a previous run whose backup failed: it may hold the only
        // copy of an old version, so it is never deleted automatically.
        bail!(
            "the folder {} is still there: check its content, then delete it",
            old_version_dir.display()
        );
    }
    Ok(old_version_dir)
}

/// Copies `source` to the temporary folder `.<name>.new` of `target_root` and
/// returns its path.
///
/// # Errors
///
/// Returns an error if the copy fails. The temporary folder is then deleted.
fn copy_to_staging(source: &Addon, target_root: &Path) -> Result<PathBuf> {
    let staging_dir = target_root.join(format!(".{}.new", source.dir_name));
    if staging_dir.exists() {
        // Left by an interrupted copy, so it holds nothing worth keeping.
        fs::remove_dir_all(&staging_dir)
            .with_context(|| format!("deleting {}", staging_dir.display()))?;
    }
    if let Err(err) = fsutil::copy_dir(&source.path, &staging_dir) {
        // Best-effort cleanup: the copy error is the one worth reporting.
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err).context("copying the new version");
    }
    Ok(staging_dir)
}

/// Moves `old_version_dir`, which holds the files of `addon`, to the backup
/// folder, or deletes it if `backup` is `None`.
///
/// Returns a warning if this failed and files were left in place.
fn discard_old_version(
    old_version_dir: &Path,
    addon: &Addon,
    backup: Option<&Backup>,
) -> Option<String> {
    match backup {
        Some(backup) => match backup.store(old_version_dir, addon) {
            Ok(_) => None,
            Err(err) => Some(format!(
                "backup failed ({err:#}); the old version was left in {}",
                old_version_dir.display()
            )),
        },
        None => match fs::remove_dir_all(old_version_dir) {
            Ok(()) => None,
            Err(err) => Some(format!(
                "cannot delete {}: {err}",
                old_version_dir.display()
            )),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Creates a fake addon `<root>/<dir_name>` at `version`, with a
    /// `<marker>.txt` file that tells which copy of the addon is on disk.
    fn create_addon(root: &Path, dir_name: &str, guid: &str, version: &str, marker: &str) {
        let addon_dir = root.join(dir_name);
        fs::create_dir_all(&addon_dir).unwrap();
        let json = format!(
            r#"{{"id":"{guid}","name":"{dir_name}","revision":{{"version":"{version}"}}}}"#
        );
        fs::write(addon_dir.join("ServerData.json"), json).unwrap();
        fs::write(addon_dir.join(format!("{marker}.txt")), marker).unwrap();
    }

    /// Runs [`update_addon`] on the first pair of `comparison`.
    fn update_first(
        comparison: &Comparison,
        target_root: &Path,
        backup: Option<&Backup>,
    ) -> Option<String> {
        let pair = &comparison.pairs[0];
        let source = pair.source.as_ref().unwrap();
        update_addon(&pair.target, source, target_root, backup).unwrap()
    }

    /// Returns the names of the entries of `dir`, sorted.
    fn entry_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn compare_matches_by_guid() {
        let temp_dir = tempfile::tempdir().unwrap();
        let source_root = temp_dir.path().join("source");
        let target_root = temp_dir.path().join("target");
        create_addon(&target_root, "A_01", "01", "1.0.9", "content");
        create_addon(&source_root, "A_01", "01", "1.0.10", "content");
        create_addon(&target_root, "B_02", "02", "2.0", "content");
        create_addon(&source_root, "B_02", "02", "2.0", "content");
        create_addon(&target_root, "C_03", "03", "1.0", "content");
        // Same name but another GUID: this is a different addon.
        create_addon(&source_root, "C_04", "04", "9.0", "content");

        let comparison = compare_dirs(&source_root, &target_root).unwrap();

        let statuses: Vec<(&str, Status)> = comparison
            .pairs
            .iter()
            .map(|pair| (pair.target.guid.as_str(), pair.status))
            .collect();
        assert_eq!(
            statuses,
            [
                ("01", Status::UpdateAvailable),
                ("03", Status::MissingInSource),
                ("02", Status::UpToDate),
            ]
        );
        assert_eq!(comparison.only_in_source.len(), 1);
        assert_eq!(comparison.only_in_source[0].guid, "04");
        assert_eq!(comparison.source_count(), 3);
        assert_eq!(
            comparison.summary(),
            "1 update available, 1 up to date, 1 not in source, 1 not installed"
        );
    }

    #[test]
    fn source_addons_held_as_local_projects_are_not_installable() {
        let temp_dir = tempfile::tempdir().unwrap();
        let source_root = temp_dir.path().join("source");
        let target_root = temp_dir.path().join("target");
        create_addon(&source_root, "MyMod_01", "01", "1.0", "content");
        create_addon(&source_root, "Other_02", "02", "1.0", "content");
        // The mod being developed: same GUID, but no ServerData.json.
        let project_dir = target_root.join("MyModProject");
        fs::create_dir_all(&project_dir).unwrap();
        fs::write(
            project_dir.join("addon.gproj"),
            "GameProject {\n GUID \"01\"\n}\n",
        )
        .unwrap();

        let comparison = compare_dirs(&source_root, &target_root).unwrap();

        assert_eq!(comparison.held_as_projects.len(), 1);
        assert_eq!(comparison.held_as_projects[0].guid, "01");
        assert_eq!(comparison.only_in_source.len(), 1);
        assert_eq!(comparison.only_in_source[0].guid, "02");
        assert_eq!(comparison.source_count(), 2);
        assert_eq!(comparison.summary(), "1 not installed, 1 local project");
    }

    #[test]
    fn compare_dirs_rejects_same_folder() {
        let temp_dir = tempfile::tempdir().unwrap();
        assert!(compare_dirs(temp_dir.path(), temp_dir.path()).is_err());
    }

    #[test]
    fn update_replaces_folder_and_keeps_backups() {
        let temp_dir = tempfile::tempdir().unwrap();
        let source_root = temp_dir.path().join("source");
        let target_root = temp_dir.path().join("target");
        let backup = Backup {
            root: temp_dir.path().join("backup"),
            keep: 1,
        };
        create_addon(&target_root, "Foo_AA", "AA", "1.0", "old");
        create_addon(&source_root, "Foo_AA", "AA", "1.1", "new");

        let comparison = compare_dirs(&source_root, &target_root).unwrap();
        let warning = update_first(&comparison, &target_root, Some(&backup));

        assert_eq!(warning, None);
        let addon_dir = target_root.join("Foo_AA");
        assert!(addon_dir.join("new.txt").exists());
        assert!(!addon_dir.join("old.txt").exists());
        let backup_dir = backup.root.join("Foo_AA");
        assert!(backup_dir.join("1.0").join("old.txt").exists());
        // No temporary folder is left behind.
        assert_eq!(entry_names(&target_root), ["Foo_AA"]);

        // A second update with `keep: 1` replaces the 1.0 backup with 1.1.
        fs::remove_dir_all(&source_root).unwrap();
        create_addon(&source_root, "Foo_AA", "AA", "1.2", "newer");
        let comparison = compare_dirs(&source_root, &target_root).unwrap();
        update_first(&comparison, &target_root, Some(&backup));

        assert_eq!(entry_names(&backup_dir), ["1.1"]);
    }

    #[test]
    fn update_without_backup_deletes_old_version() {
        let temp_dir = tempfile::tempdir().unwrap();
        let source_root = temp_dir.path().join("source");
        let target_root = temp_dir.path().join("target");
        create_addon(&target_root, "Foo_AA", "AA", "1.0", "old");
        create_addon(&source_root, "Foo_AA", "AA", "1.1", "new");

        let comparison = compare_dirs(&source_root, &target_root).unwrap();
        update_first(&comparison, &target_root, None);

        assert!(target_root.join("Foo_AA").join("new.txt").exists());
        assert_eq!(entry_names(&target_root), ["Foo_AA"]);
    }

    #[test]
    fn install_copies_addon_missing_from_target() {
        let temp_dir = tempfile::tempdir().unwrap();
        let source_root = temp_dir.path().join("source");
        let target_root = temp_dir.path().join("target");
        fs::create_dir_all(&target_root).unwrap();
        create_addon(&source_root, "Foo_AA", "AA", "1.0", "content");

        let comparison = compare_dirs(&source_root, &target_root).unwrap();
        install_addon(&comparison.only_in_source[0], &target_root).unwrap();

        assert_eq!(entry_names(&target_root), ["Foo_AA"]);
        assert!(target_root.join("Foo_AA").join("content.txt").exists());
        let comparison = compare_dirs(&source_root, &target_root).unwrap();
        assert_eq!(comparison.pairs[0].status, Status::UpToDate);
        assert!(comparison.only_in_source.is_empty());
    }

    #[test]
    fn install_never_replaces_an_existing_folder() {
        let temp_dir = tempfile::tempdir().unwrap();
        let source_root = temp_dir.path().join("source");
        let target_root = temp_dir.path().join("target");
        create_addon(&source_root, "Foo_AA", "AA", "1.0", "content");
        // A folder with the same name, but without ServerData.json.
        fs::create_dir_all(target_root.join("Foo_AA")).unwrap();
        fs::write(target_root.join("Foo_AA").join("mine.txt"), "mine").unwrap();

        let comparison = compare_dirs(&source_root, &target_root).unwrap();
        let result = install_addon(&comparison.only_in_source[0], &target_root);

        assert!(result.is_err());
        assert_eq!(entry_names(&target_root), ["Foo_AA"]);
        assert_eq!(entry_names(&target_root.join("Foo_AA")), ["mine.txt"]);
    }

    #[test]
    fn remove_moves_addon_to_backup() {
        let temp_dir = tempfile::tempdir().unwrap();
        let source_root = temp_dir.path().join("source");
        let target_root = temp_dir.path().join("target");
        let backup = Backup {
            root: temp_dir.path().join("backup"),
            keep: 1,
        };
        create_addon(&source_root, "Foo_AA", "AA", "1.0", "content");
        create_addon(&target_root, "Foo_AA", "AA", "1.0", "content");
        create_addon(&target_root, "Bar_BB", "BB", "2.0", "content");

        let comparison = compare_dirs(&source_root, &target_root).unwrap();
        let removed = comparison
            .pairs
            .iter()
            .find(|pair| pair.target.guid == "AA")
            .unwrap();
        let warning = remove_addon(&removed.target, &target_root, Some(&backup)).unwrap();

        assert_eq!(warning, None);
        assert_eq!(entry_names(&target_root), ["Bar_BB"]);
        let saved_dir = backup.root.join("Foo_AA").join("1.0");
        assert!(saved_dir.join("content.txt").exists());
        // The source is never touched, so the addon can be installed again.
        assert_eq!(entry_names(&source_root), ["Foo_AA"]);
    }

    #[test]
    fn remove_without_backup_deletes_addon() {
        let temp_dir = tempfile::tempdir().unwrap();
        let source_root = temp_dir.path().join("source");
        let target_root = temp_dir.path().join("target");
        fs::create_dir_all(&source_root).unwrap();
        create_addon(&target_root, "Foo_AA", "AA", "1.0", "content");

        let comparison = compare_dirs(&source_root, &target_root).unwrap();
        let warning = remove_addon(&comparison.pairs[0].target, &target_root, None).unwrap();

        assert_eq!(warning, None);
        assert!(entry_names(&target_root).is_empty());
    }

    #[test]
    fn prune_keeps_most_recent_versions() {
        let temp_dir = tempfile::tempdir().unwrap();
        for version in ["1.0.9", "1.0.10", "1.0.2", "1.0.11"] {
            fs::create_dir_all(temp_dir.path().join(version)).unwrap();
        }
        let backup = Backup {
            root: temp_dir.path().to_path_buf(),
            keep: 2,
        };

        // 1.0.2 was just saved, so it stays along with the newest other one.
        backup.prune(temp_dir.path(), "1.0.2").unwrap();

        assert_eq!(entry_names(temp_dir.path()), ["1.0.11", "1.0.2"]);
    }
}
