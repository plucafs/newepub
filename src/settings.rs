//! Global reader preferences persisted under the user's config directory.

use std::env;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Default, Serialize, Deserialize)]
struct SettingsFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    dark_mode: bool,
}

pub struct SettingsStore {
    path: PathBuf,
    dark_mode: bool,
}

impl SettingsStore {
    pub fn load() -> Self {
        Self::load_from(settings_path())
    }

    fn load_from(path: PathBuf) -> Self {
        let dark_mode = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<SettingsFile>(&bytes).ok())
            .map(|file| file.dark_mode)
            .unwrap_or(false);
        Self { path, dark_mode }
    }

    pub fn dark_mode(&self) -> bool {
        self.dark_mode
    }

    pub fn set_dark_mode(&mut self, dark_mode: bool) -> Result<()> {
        if self.dark_mode == dark_mode {
            return Ok(());
        }
        self.dark_mode = dark_mode;
        self.save()
    }

    fn save(&self) -> Result<()> {
        let parent = self
            .path
            .parent()
            .context("resolving the settings directory")?;
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;

        let file = SettingsFile {
            version: 1,
            dark_mode: self.dark_mode,
        };
        let mut temp = tempfile::NamedTempFile::new_in(parent)
            .with_context(|| format!("creating temporary file in {}", parent.display()))?;
        serde_json::to_writer_pretty(&mut temp, &file).context("serializing settings")?;
        temp.write_all(b"\n").context("writing settings")?;
        temp.flush().context("flushing settings")?;
        temp.persist(&self.path).map_err(|error| {
            anyhow::anyhow!("replacing {}: {}", self.path.display(), error.error)
        })?;
        Ok(())
    }
}

fn settings_path() -> PathBuf {
    if let Some(config_home) = env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(config_home)
            .join("newepub")
            .join("settings.json");
    }
    if let Some(home) = env::var_os("HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(home)
            .join(".config")
            .join("newepub")
            .join("settings.json");
    }
    env::temp_dir().join("newepub-settings.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_and_reloads_dark_mode() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config").join("settings.json");
        let mut store = SettingsStore::load_from(path.clone());
        assert!(!store.dark_mode());

        store.set_dark_mode(true).unwrap();
        assert!(SettingsStore::load_from(path.clone()).dark_mode());

        store.set_dark_mode(false).unwrap();
        assert!(!SettingsStore::load_from(path).dark_mode());
    }
}
