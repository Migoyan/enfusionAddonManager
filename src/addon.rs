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
//!
//! The folder also contains the project file of the addon, `addon.gproj` for
//! example, whose `Dependencies` block lists the GUIDs of the addons it needs:
//!
//! ```text
//! GameProject {
//!  TITLE "ACE Medical Core Dev"
//!  Dependencies {
//!   "58D0FB3206B6F859" "65AD7D0D9941A380"
//!  }
//! }
//! ```
//!
//! `ServerData.json` has such a list too, but it is empty for many addons that
//! do have dependencies.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

/// GUID of the base game, on which every addon depends. It is not a mod.
const BASE_GAME_GUID: &str = "58D0FB3206B6F859";

/// An addon that another one needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    /// Workshop identifier, in upper case.
    pub guid: String,
    /// Display name, when `ServerData.json` provides one.
    pub name: Option<String>,
}

impl Dependency {
    /// Returns the text that designates the dependency: its name and GUID, or
    /// only its GUID if the name is unknown.
    pub fn label(&self) -> String {
        match &self.name {
            Some(name) => format!("{name} [{}]", self.guid),
            None => self.guid.clone(),
        }
    }
}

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
    /// Direct dependencies listed in the project file, except the base game.
    pub dependencies: Vec<Dependency>,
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
    /// Local projects: folders with a project file but no `ServerData.json`.
    /// They are also in `ignored`, since this tool must not change them, but
    /// they may need some of the addons.
    pub projects: Vec<Addon>,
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
    dependencies: Option<Vec<ServerDependency>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerDependency {
    asset_id: Option<String>,
    asset_name: Option<String>,
}

/// The part of a project file (`.gproj`) this tool relies on.
#[derive(Debug, Default)]
struct Project {
    guid: Option<String>,
    title: Option<String>,
    /// GUIDs of the direct dependencies, in upper case, except the base game.
    dependencies: Vec<String>,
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
        fs::read_dir(root).with_context(|| format!("reading folder {}", root.display()))?;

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
            Ok(None) => {
                let reason = match read_local_project(&entry.path(), &dir_name) {
                    Ok(Some(project)) => {
                        scan.projects.push(project);
                        "local project, no ServerData.json".to_string()
                    }
                    Ok(None) => "no ServerData.json".to_string(),
                    Err(err) => format!("{err:#}"),
                };
                scan.ignored.push(Ignored { dir_name, reason });
            }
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
/// Returns an error if `ServerData.json` cannot be read or parsed, or if the
/// project file cannot be read.
fn read_addon(path: &Path, dir_name: &str) -> Result<Option<Addon>> {
    let file = path.join("ServerData.json");
    if !file.is_file() {
        return Ok(None);
    }

    let text = fs::read_to_string(&file).context("reading ServerData.json")?;
    // serde_json rejects the UTF-8 byte order mark that some editors add.
    let text = text.trim_start_matches('\u{feff}');
    let data: ServerData = serde_json::from_str(text).context("invalid ServerData.json")?;

    let name = data.name.unwrap_or_else(|| dir_name.to_string());
    let (version, server_dependencies) = match data.revision {
        Some(revision) => (revision.version, revision.dependencies.unwrap_or_default()),
        None => (None, Vec::new()),
    };

    // The project file gives the dependencies, ServerData.json only their names.
    let mut names: HashMap<String, String> = server_dependencies
        .into_iter()
        .filter_map(|dependency| {
            let guid = dependency.asset_id?.to_ascii_uppercase();
            Some((guid, dependency.asset_name?))
        })
        .collect();
    let project = read_project(path)?.unwrap_or_default();
    let dependencies = project
        .dependencies
        .into_iter()
        .map(|guid| Dependency {
            name: names.remove(&guid),
            guid,
        })
        .collect();

    Ok(Some(Addon {
        dir_name: dir_name.to_string(),
        path: path.to_path_buf(),
        guid: data.id.trim().to_ascii_uppercase(),
        name,
        version,
        dependencies,
    }))
}

/// Reads the local project stored in `path`, a folder without
/// `ServerData.json`. Returns `Ok(None)` if it has no project file either.
///
/// # Errors
///
/// Returns an error if the project file cannot be read.
fn read_local_project(path: &Path, dir_name: &str) -> Result<Option<Addon>> {
    let Some(project) = read_project(path)? else {
        return Ok(None);
    };
    Ok(Some(Addon {
        dir_name: dir_name.to_string(),
        path: path.to_path_buf(),
        guid: project.guid.unwrap_or_default(),
        name: project.title.unwrap_or_else(|| dir_name.to_string()),
        version: None,
        dependencies: project
            .dependencies
            .into_iter()
            .map(|guid| Dependency { guid, name: None })
            .collect(),
    }))
}

/// Reads the project file (`*.gproj`) found directly inside `dir`, if any.
///
/// # Errors
///
/// Returns an error if the folder or the file cannot be read.
fn read_project(dir: &Path) -> Result<Option<Project>> {
    for entry in fs::read_dir(dir).with_context(|| format!("reading folder {}", dir.display()))? {
        let path = entry?.path();
        let is_project = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("gproj"));
        if is_project && path.is_file() {
            let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            return Ok(Some(parse_project(&String::from_utf8_lossy(&bytes))));
        }
    }
    Ok(None)
}

/// Extracts the GUID, title and dependencies from the text of a project file.
fn parse_project(text: &str) -> Project {
    let value_of = |key: &str| {
        text.lines()
            .filter_map(|line| line.trim_start().strip_prefix(key))
            .find_map(|rest| rest.split('"').nth(1))
            .map(str::to_string)
    };

    // The block goes from the line that names it to the first closing brace.
    let mut dependencies: Vec<String> = Vec::new();
    let block_lines = text
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("Dependencies"));
    for line in block_lines {
        let (content, is_last) = match line.split_once('}') {
            Some((content, _)) => (content, true),
            None => (line, false),
        };
        // Quotes separate the text outside from the text inside them.
        for guid in content.split('"').skip(1).step_by(2) {
            let guid = guid.trim().to_ascii_uppercase();
            // Some project files contain an empty GUID.
            if !guid.is_empty() && guid != BASE_GAME_GUID && !dependencies.contains(&guid) {
                dependencies.push(guid);
            }
        }
        if is_last {
            break;
        }
    }

    Project {
        guid: value_of("GUID").map(|guid| guid.to_ascii_uppercase()),
        title: value_of("TITLE").filter(|title| !title.is_empty()),
        dependencies,
    }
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
    fn parse_project_reads_dependencies() {
        let project = parse_project(
            "GameProject {\r\n ID \"Camo\"\r\n GUID \"68692b1601dc70f5\"\r\n \
             TITLE \"Camo Dependencies\"\r\n Dependencies {\r\n  \
             \"6230F240AD0AB81D\" \"58D0FB3206B6F859\" \"65fb52daabb24b05\"\r\n  \"\"\r\n }\r\n \
             Configurations {\r\n  GameProjectConfig PC {\r\n   Name \"PC\"\r\n  }\r\n }\r\n}\r\n",
        );
        assert_eq!(project.guid.as_deref(), Some("68692B1601DC70F5"));
        assert_eq!(project.title.as_deref(), Some("Camo Dependencies"));
        // Neither the base game nor the empty GUID.
        assert_eq!(
            project.dependencies,
            ["6230F240AD0AB81D", "65FB52DAABB24B05"]
        );

        let one_line = parse_project("GameProject {\n Dependencies { \"AA\" }\n Other \"BB\"\n}");
        assert_eq!(one_line.dependencies, ["AA"]);
        assert!(parse_project("GameProject {\n}").dependencies.is_empty());
    }

    #[test]
    fn scan_reads_dependencies_of_addons_and_local_projects() {
        let root = tempfile::tempdir().unwrap();
        let gproj = "GameProject {\n GUID \"0B\"\n TITLE \"My project\"\n \
                     Dependencies {\n  \"58D0FB3206B6F859\" \"0C\" \"0D\"\n }\n}\n";

        let addon_dir = root.path().join("Medical_0A");
        fs::create_dir(&addon_dir).unwrap();
        // The list of ServerData.json only provides names.
        fs::write(
            addon_dir.join("ServerData.json"),
            r#"{"id":"0A","name":"Medical","revision":{"version":"1.0","dependencies":[
                {"assetId":"0C","assetName":"Core","version":"1.0"},
                {"assetId":"0E","assetName":"Not in the project","version":"1.0"}]}}"#,
        )
        .unwrap();
        fs::write(addon_dir.join("addon.gproj"), gproj).unwrap();
        let project_dir = root.path().join("MyProject");
        fs::create_dir(&project_dir).unwrap();
        fs::write(project_dir.join("addon.gproj"), gproj).unwrap();

        let scan = scan_dir(root.path()).unwrap();

        let labels: Vec<String> = scan.addons[0]
            .dependencies
            .iter()
            .map(Dependency::label)
            .collect();
        assert_eq!(labels, ["Core [0C]", "0D"]);
        assert_eq!(scan.projects.len(), 1);
        assert_eq!(scan.projects[0].name, "My project");
        assert_eq!(scan.projects[0].dependencies.len(), 2);
        // A project is not an addon: it must never be updated or removed.
        assert_eq!(scan.addons.len(), 1);
        assert_eq!(scan.ignored[0].dir_name, "MyProject");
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
