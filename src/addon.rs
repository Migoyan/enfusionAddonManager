//! Discovery of the addons stored in an `addons` folder.
//!
//! An addon downloaded from the Workshop is a folder named `Name_GUID` that
//! contains a `ServerData.json` file such as:
//!
//! ```json
//! { "id": "65AD7D0D9941A380", "name": "ACE Core Dev",
//!   "revision": { "version": "1.5.45" } }
//! ```
//!
//! The `id` field is the unique identifier of the addon: two addons may share
//! a display name, but never a GUID. `revision.version` is its version.

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

/// An addon found on disk.
#[derive(Debug, Clone)]
pub struct Addon {
    /// Folder name, for example `ACECoreDev_65AD7D0D9941A380`.
    pub dir_name: String,
    /// Full path of the folder.
    pub path: PathBuf,
    /// Workshop identifier, in upper case.
    pub guid: String,
    /// Display name, for example `ACE Core Dev`.
    pub name: String,
    /// Version, when `ServerData.json` provides one.
    pub version: Option<String>,
}

/// A folder that was not recognized as an addon.
#[derive(Debug)]
pub struct Ignored {
    pub dir_name: String,
    /// Explanation shown to the user.
    pub reason: String,
}

/// The result of scanning an `addons` folder.
#[derive(Debug, Default)]
pub struct Scan {
    /// Addons, sorted by display name.
    pub addons: Vec<Addon>,
    pub ignored: Vec<Ignored>,
}

/// The part of `ServerData.json` this tool relies on; other fields are ignored.
#[derive(Deserialize)]
struct ServerData {
    id: String,
    name: Option<String>,
    revision: Option<Revision>,
}

#[derive(Deserialize)]
struct Revision {
    version: Option<String>,
}

/// Returns the addons found directly inside `root`.
///
/// Subfolders without a readable `ServerData.json` (`saves`, local projects…)
/// are listed in [`Scan::ignored`]. Subfolders whose name starts with a dot
/// are skipped: they are the temporary folders of
/// [`update_addon`](crate::sync::update_addon).
///
/// # Errors
///
/// Returns an error if `root` cannot be listed.
pub fn scan_dir(root: &Path) -> Result<Scan> {
    let entries =
        fs::read_dir(root).with_context(|| format!("lecture du dossier {}", root.display()))?;

    let mut scan = Scan::default();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        // Windows file names are not guaranteed to be valid UTF-8.
        let dir_name = entry.file_name().to_string_lossy().into_owned();
        if dir_name.starts_with('.') {
            continue;
        }

        match read_addon(&entry.path(), &dir_name) {
            Ok(Some(addon)) => scan.addons.push(addon),
            Ok(None) => scan.ignored.push(Ignored {
                dir_name,
                reason: "pas de ServerData.json".to_string(),
            }),
            // One broken addon must not prevent the others from being listed.
            Err(err) => scan.ignored.push(Ignored {
                dir_name,
                reason: format!("{err:#}"),
            }),
        }
    }

    scan.addons.sort_by_key(|addon| addon.name.to_lowercase());
    Ok(scan)
}

/// Reads the addon stored in `path`.
///
/// Returns `Ok(None)` if the folder has no `ServerData.json`.
///
/// # Errors
///
/// Returns an error if `ServerData.json` cannot be read or parsed.
fn read_addon(path: &Path, dir_name: &str) -> Result<Option<Addon>> {
    let file = path.join("ServerData.json");
    if !file.is_file() {
        return Ok(None);
    }

    let text = fs::read_to_string(&file).context("lecture de ServerData.json")?;
    // serde_json rejects the UTF-8 byte order mark that some editors add.
    let text = text.trim_start_matches('\u{feff}');
    let data: ServerData = serde_json::from_str(text).context("ServerData.json illisible")?;

    let version = data.revision.and_then(|revision| revision.version);
    let name = data.name.unwrap_or_else(|| dir_name.to_string());

    Ok(Some(Addon {
        dir_name: dir_name.to_string(),
        path: path.to_path_buf(),
        guid: data.id.trim().to_ascii_uppercase(),
        name,
        version,
    }))
}

/// Compares two versions such as `1.5.45`, number by number.
///
/// Missing trailing numbers count as zero, so `1.2` equals `1.2.0`.
/// Returns `None` if either version is not made of dot-separated numbers only.
pub fn compare_versions(left: &str, right: &str) -> Option<Ordering> {
    let left = parse_version(left)?;
    let right = parse_version(right)?;

    let part_count = left.len().max(right.len());
    for index in 0..part_count {
        let left_part = left.get(index).copied().unwrap_or(0);
        let right_part = right.get(index).copied().unwrap_or(0);
        if left_part != right_part {
            return Some(left_part.cmp(&right_part));
        }
    }
    Some(Ordering::Equal)
}

/// Splits a version such as `1.5.45` into `[1, 5, 45]`.
///
/// Returns `None` if any part is not a number.
pub fn parse_version(version: &str) -> Option<Vec<u64>> {
    version
        .trim()
        .split('.')
        .map(|part| part.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_versions_numerically() {
        assert_eq!(
            compare_versions("1.5.45", "1.5.42"),
            Some(Ordering::Greater)
        );
        // Parts are compared as numbers, not as text.
        assert_eq!(compare_versions("1.0.10", "1.0.9"), Some(Ordering::Greater));
        assert_eq!(compare_versions("1.2", "1.2.0"), Some(Ordering::Equal));
        assert_eq!(compare_versions("0.9", "1.0"), Some(Ordering::Less));
        assert_eq!(compare_versions("1.0-beta", "1.0"), None);
    }

    #[test]
    fn scan_reads_server_data_and_ignores_others() {
        let root = tempfile::tempdir().unwrap();

        let addon_dir = root.path().join("ACECoreDev_65AD7D0D9941A380");
        fs::create_dir(&addon_dir).unwrap();
        // A byte order mark, a lower-case GUID and an unknown field must all
        // be accepted.
        fs::write(
            addon_dir.join("ServerData.json"),
            "\u{feff}{\"id\":\"65ad7d0d9941a380\",\"name\":\"ACE Core Dev\",\
             \"revision\":{\"version\":\"1.5.45\",\"env\":7}}",
        )
        .unwrap();
        fs::create_dir(root.path().join("saves")).unwrap();
        fs::create_dir(root.path().join(".ACECoreDev.old")).unwrap();

        let scan = scan_dir(root.path()).unwrap();

        assert_eq!(scan.addons.len(), 1);
        let found = &scan.addons[0];
        assert_eq!(found.guid, "65AD7D0D9941A380");
        assert_eq!(found.name, "ACE Core Dev");
        assert_eq!(found.version.as_deref(), Some("1.5.45"));

        assert_eq!(scan.ignored.len(), 1);
        assert_eq!(scan.ignored[0].dir_name, "saves");
    }
}
