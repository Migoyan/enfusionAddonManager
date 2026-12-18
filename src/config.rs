//! Persistent settings, stored as a TOML file:
//!
//! ```toml
//! source = 'G:\reforgerMods\addons'
//! target = 'C:\Users\...\ArmaReforgerWorkbench\addons'
//! backup = 'C:\Users\...\ReforgerAddonsBackup'
//! keep_backups = 1
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};

use crate::sync::Backup;

/// Settings of the tool.
#[derive(Debug, Serialize, Deserialize)]
pub struct Config {
    /// Folder where the game downloads mods; updates are copied from it.
    pub source: Option<PathBuf>,
    /// The Workbench `addons` folder, which receives the updates.
    pub target: Option<PathBuf>,
    /// Folder where previous versions are moved. `None` deletes them instead.
    pub backup: Option<PathBuf>,
    /// Number of previous versions kept per addon; `0` keeps all of them.
    #[serde(default = "default_keep_backups")]
    pub keep_backups: usize,
}

fn default_keep_backups() -> usize {
    1
}

// Implemented by hand because the derived default would set `keep_backups` to 0.
impl Default for Config {
    fn default() -> Self {
        Config {
            source: None,
            target: None,
            backup: None,
            keep_backups: default_keep_backups(),
        }
    }
}

impl Config {
    /// Returns the default location of the configuration file,
    /// `%APPDATA%\enfusion-addon-manager\config.toml`.
    ///
    /// # Errors
    ///
    /// Returns an error if the `APPDATA` environment variable is not set.
    pub fn default_path() -> Result<PathBuf> {
        let appdata = std::env::var_os("APPDATA")
            .ok_or_else(|| anyhow!("variable APPDATA absente : précisez --config <fichier>"))?;
        Ok(PathBuf::from(appdata)
            .join("enfusion-addon-manager")
            .join("config.toml"))
    }

    /// Loads the configuration stored in `path`, or returns the default
    /// configuration if the file does not exist yet.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be read or is not valid TOML.
    pub fn load(path: &Path) -> Result<Config> {
        if !path.exists() {
            return Ok(Config::default());
        }
        let text =
            fs::read_to_string(path).with_context(|| format!("lecture de {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("{} est mal formé", path.display()))
    }

    /// Writes the configuration to `path`, creating its folder if needed.
    ///
    /// # Errors
    ///
    /// Returns an error if the folder or the file cannot be written.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)?;
        fs::write(path, text).with_context(|| format!("écriture de {}", path.display()))
    }

    /// Returns the source folder.
    ///
    /// # Errors
    ///
    /// Returns an error explaining how to set it if it is not configured.
    pub fn source(&self) -> Result<&Path> {
        self.source
            .as_deref()
            .ok_or_else(|| anyhow!("dossier source non configuré : ram config --source <dossier>"))
    }

    /// Returns the target folder.
    ///
    /// # Errors
    ///
    /// Returns an error explaining how to set it if it is not configured.
    pub fn target(&self) -> Result<&Path> {
        self.target
            .as_deref()
            .ok_or_else(|| anyhow!("dossier cible non configuré : ram config --target <dossier>"))
    }

    /// Returns the backup settings, or `None` if backups are disabled.
    pub fn backup_settings(&self) -> Option<Backup> {
        self.backup.as_ref().map(|root| Backup {
            root: root.clone(),
            keep: self.keep_backups,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_then_load_round_trip() {
        let temp_dir = tempfile::tempdir().unwrap();
        let path = temp_dir.path().join("sub").join("config.toml");
        let config = Config {
            source: Some(PathBuf::from(r"G:\reforgerMods\addons")),
            target: Some(PathBuf::from(r"C:\Workbench\addons")),
            backup: None,
            keep_backups: 3,
        };

        config.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();

        assert_eq!(loaded.source, config.source);
        assert_eq!(loaded.target, config.target);
        assert_eq!(loaded.backup, None);
        assert_eq!(loaded.keep_backups, 3);
    }

    #[test]
    fn missing_file_gives_defaults() {
        let temp_dir = tempfile::tempdir().unwrap();
        let config = Config::load(&temp_dir.path().join("absent.toml")).unwrap();
        assert!(config.source.is_none());
        assert_eq!(config.keep_backups, 1);
    }
}
