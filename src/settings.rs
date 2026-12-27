//! Global reader preferences persisted under the user's config directory.

use std::env;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

const MAX_RECENT_SEARCHES: usize = 10;

fn default_zoom() -> f32 {
    1.0
}

#[derive(Serialize, Deserialize)]
struct SettingsFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    dark_mode: bool,
    #[serde(default)]
    recent_searches: Vec<String>,
    #[serde(default = "default_zoom")]
    zoom: f32,
}

impl Default for SettingsFile {
    fn default() -> Self {
        Self {
            version: 0,
            dark_mode: false,
            recent_searches: Vec::new(),
            zoom: default_zoom(),
        }
    }
}

pub struct SettingsStore {
    path: PathBuf,
    dark_mode: bool,
    recent_searches: Vec<String>,
    zoom: f32,
}

impl SettingsStore {
    pub fn load() -> Self {
        Self::load_from(settings_path())
    }

    fn load_from(path: PathBuf) -> Self {
        let file = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<SettingsFile>(&bytes).ok())
            .unwrap_or_default();
        let zoom = if file.zoom.is_finite() && file.zoom > 0.0 {
            file.zoom
        } else {
            default_zoom()
        };
        Self {
            path,
            dark_mode: file.dark_mode,
            recent_searches: file
                .recent_searches
                .into_iter()
                .filter(|query| !query.trim().is_empty())
                .take(MAX_RECENT_SEARCHES)
                .collect(),
            zoom,
        }
    }

    pub fn dark_mode(&self) -> bool {
        self.dark_mode
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    pub fn set_zoom(&mut self, zoom: f32) -> Result<()> {
        if !zoom.is_finite() || zoom <= 0.0 || (self.zoom - zoom).abs() < f32::EPSILON {
            return Ok(());
        }
        self.zoom = zoom;
        self.save()
    }

    pub fn set_dark_mode(&mut self, dark_mode: bool) -> Result<()> {
        if self.dark_mode == dark_mode {
            return Ok(());
        }
        self.dark_mode = dark_mode;
        self.save()
    }

    pub fn recent_searches(&self) -> &[String] {
        &self.recent_searches
    }

    pub fn add_recent_search(&mut self, query: &str) -> Result<()> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(());
        }
        if self
            .recent_searches
            .first()
            .is_some_and(|first| first == query)
        {
            return Ok(());
        }
        self.recent_searches.retain(|existing| existing != query);
        self.recent_searches.insert(0, query.to_string());
        self.recent_searches.truncate(MAX_RECENT_SEARCHES);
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
            recent_searches: self.recent_searches.clone(),
            zoom: self.zoom,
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

    #[test]
    fn persists_recent_search_history_in_most_recent_order() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config").join("settings.json");
        let mut store = SettingsStore::load_from(path.clone());
        store.add_recent_search("lantern").unwrap();
        store.add_recent_search("keeper").unwrap();
        store.add_recent_search("lantern").unwrap();

        let reloaded = SettingsStore::load_from(path);
        assert_eq!(
            reloaded.recent_searches(),
            &["lantern".to_string(), "keeper".to_string()]
        );
    }

    #[test]
    fn persists_zoom_level() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config").join("settings.json");
        let mut store = SettingsStore::load_from(path.clone());
        assert!((store.zoom() - 1.0).abs() < 1e-6);

        store.set_zoom(1.4).unwrap();
        let reloaded = SettingsStore::load_from(path);
        assert!((reloaded.zoom() - 1.4).abs() < 1e-6);
    }
}
