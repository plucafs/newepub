//! Global reader preferences persisted under the user's config directory.

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

const SETTINGS_VERSION: u32 = 5;
const MAX_RECENT_SEARCHES: usize = 10;
pub(crate) const MAX_RECENT_BOOKS: usize = 30;

fn default_zoom() -> f32 {
    1.0
}

fn default_line_length() -> u32 {
    66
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
    #[serde(default = "default_line_length")]
    line_length: u32,
    #[serde(default)]
    recent_books: Vec<String>,
}

impl Default for SettingsFile {
    fn default() -> Self {
        Self {
            version: 0,
            dark_mode: false,
            recent_searches: Vec::new(),
            zoom: default_zoom(),
            line_length: default_line_length(),
            recent_books: Vec::new(),
        }
    }
}

pub struct SettingsStore {
    path: PathBuf,
    dark_mode: bool,
    recent_searches: Vec<String>,
    zoom: f32,
    line_length: u32,
    recent_books: Vec<String>,
}

impl SettingsStore {
    pub fn load() -> Self {
        Self::load_from(settings_path())
    }

    fn load_from(path: PathBuf) -> Self {
        let file = Self::read_file(&path).unwrap_or_default();
        let zoom = if file.zoom.is_finite() && file.zoom > 0.0 {
            file.zoom
        } else {
            default_zoom()
        };
        let mut line_length = if (20..=200).contains(&file.line_length) {
            file.line_length
        } else {
            default_line_length()
        };
        if file.version == 2 && line_length == 40 {
            line_length = default_line_length();
        }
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
            line_length,
            recent_books: sanitize_recent_books(file.recent_books),
        }
    }

    fn read_file(path: &Path) -> Option<SettingsFile> {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<SettingsFile>(&bytes).ok())
            .map(|mut file| {
                file.recent_books = sanitize_recent_books(file.recent_books);
                file
            })
    }

    fn recent_books_from_disk(&self) -> Option<Vec<String>> {
        Self::read_file(&self.path).map(|file| file.recent_books)
    }

    pub fn refresh_recent_books(&mut self) -> bool {
        let Some(recent_books) = self.recent_books_from_disk() else {
            return false;
        };
        if self.recent_books == recent_books {
            return false;
        }
        self.recent_books = recent_books;
        true
    }

    pub fn dark_mode(&self) -> bool {
        self.dark_mode
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    pub fn line_length(&self) -> u32 {
        self.line_length
    }

    pub fn set_line_length(&mut self, line_length: u32) -> Result<()> {
        if self.line_length == line_length {
            return Ok(());
        }
        self.line_length = line_length;
        self.save_preserving_disk_globals()
    }

    pub fn set_zoom(&mut self, zoom: f32) -> Result<()> {
        if !zoom.is_finite() || zoom <= 0.0 || (self.zoom - zoom).abs() < f32::EPSILON {
            return Ok(());
        }
        self.zoom = zoom;
        self.save_preserving_disk_recent()
    }

    pub fn set_dark_mode(&mut self, dark_mode: bool) -> Result<()> {
        if self.dark_mode == dark_mode {
            return Ok(());
        }
        self.dark_mode = dark_mode;
        self.save_preserving_disk_globals()
    }

    pub fn recent_searches(&self) -> &[String] {
        &self.recent_searches
    }

    pub fn recent_books(&self) -> &[String] {
        &self.recent_books
    }

    pub fn add_recent_book(&mut self, path: &Path) -> Result<()> {
        let mut recent_books = self
            .recent_books_from_disk()
            .unwrap_or_else(|| self.recent_books.clone());
        let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let key = canonical.to_string_lossy().into_owned();
        if key.is_empty() || recent_books.first().is_some_and(|first| first == &key) {
            self.recent_books = recent_books;
            return Ok(());
        }
        recent_books.retain(|existing| existing != &key);
        recent_books.insert(0, key);
        recent_books.truncate(MAX_RECENT_BOOKS);
        self.recent_books = recent_books;
        self.save_recent_preserving_disk_zoom()
    }

    pub fn remove_recent_book(&mut self, path: &Path) -> Result<()> {
        let mut recent_books = self
            .recent_books_from_disk()
            .unwrap_or_else(|| self.recent_books.clone());
        let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let key = canonical.to_string_lossy().into_owned();
        let raw = path.to_string_lossy();
        let previous_len = recent_books.len();
        recent_books.retain(|existing| existing != &key && existing != raw.as_ref());
        self.recent_books = recent_books;
        if self.recent_books.len() == previous_len {
            return Ok(());
        }
        self.save_recent_preserving_disk_zoom()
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
        self.save_preserving_disk_globals()
    }

    pub fn remove_recent_search(&mut self, query: &str) -> Result<()> {
        let previous_len = self.recent_searches.len();
        self.recent_searches.retain(|existing| existing != query);
        if self.recent_searches.len() == previous_len {
            return Ok(());
        }
        self.save_preserving_disk_globals()
    }

    fn disk_zoom(&self) -> Option<f32> {
        Self::read_file(&self.path)
            .map(|file| file.zoom)
            .filter(|zoom| zoom.is_finite() && *zoom > 0.0)
    }

    fn save_preserving_disk_recent(&self) -> Result<()> {
        let recent_books = self
            .recent_books_from_disk()
            .unwrap_or_else(|| self.recent_books.clone());
        self.save_with_recent_and_zoom(recent_books, self.zoom)
    }

    fn save_preserving_disk_globals(&self) -> Result<()> {
        let recent_books = self
            .recent_books_from_disk()
            .unwrap_or_else(|| self.recent_books.clone());
        let zoom = self.disk_zoom().unwrap_or(self.zoom);
        self.save_with_recent_and_zoom(recent_books, zoom)
    }

    fn save_recent_preserving_disk_zoom(&self) -> Result<()> {
        let zoom = self.disk_zoom().unwrap_or(self.zoom);
        self.save_with_recent_and_zoom(self.recent_books.clone(), zoom)
    }

    fn save_with_recent_and_zoom(&self, recent_books: Vec<String>, zoom: f32) -> Result<()> {
        let parent = self
            .path
            .parent()
            .context("resolving the settings directory")?;
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;

        let file = SettingsFile {
            version: SETTINGS_VERSION,
            dark_mode: self.dark_mode,
            recent_searches: self.recent_searches.clone(),
            zoom,
            line_length: self.line_length,
            recent_books,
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

fn sanitize_recent_books(books: Vec<String>) -> Vec<String> {
    books
        .into_iter()
        .filter(|path| !path.trim().is_empty())
        .take(MAX_RECENT_BOOKS)
        .collect()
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
    fn removes_a_recent_search() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config").join("settings.json");
        let mut store = SettingsStore::load_from(path.clone());
        store.add_recent_search("keeper").unwrap();
        store.add_recent_search("lantern").unwrap();
        store.remove_recent_search("keeper").unwrap();

        let reloaded = SettingsStore::load_from(path);
        assert_eq!(reloaded.recent_searches(), &["lantern".to_string()]);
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

    #[test]
    fn keeps_the_thirty_most_recent_books_in_order() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config").join("settings.json");
        let mut store = SettingsStore::load_from(path.clone());
        for index in 0..35 {
            let book = temp.path().join(format!("book-{index}.epub"));
            fs::write(&book, b"epub").unwrap();
            store.add_recent_book(&book).unwrap();
        }
        let reloaded = SettingsStore::load_from(path);
        assert_eq!(reloaded.recent_books().len(), 30);
        let names: Vec<String> = reloaded
            .recent_books()
            .iter()
            .map(|path| {
                Path::new(path)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names.first().map(String::as_str), Some("book-34.epub"));
        assert_eq!(names.last().map(String::as_str), Some("book-5.epub"));
    }

    #[test]
    fn reopening_a_recent_book_moves_it_to_the_top() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config").join("settings.json");
        let first = temp.path().join("first.epub");
        let second = temp.path().join("second.epub");
        fs::write(&first, b"epub").unwrap();
        fs::write(&second, b"epub").unwrap();
        let mut store = SettingsStore::load_from(path.clone());
        store.add_recent_book(&first).unwrap();
        store.add_recent_book(&second).unwrap();
        store.add_recent_book(&first).unwrap();
        let names: Vec<String> = SettingsStore::load_from(path)
            .recent_books()
            .iter()
            .map(|path| {
                Path::new(path)
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, ["first.epub", "second.epub"]);
    }

    #[test]
    fn removes_recent_books() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config").join("settings.json");
        let mut store = SettingsStore::load_from(path.clone());
        let first = temp.path().join("first.epub");
        let second = temp.path().join("second.epub");
        fs::write(&first, b"epub").unwrap();
        fs::write(&second, b"epub").unwrap();
        store.add_recent_book(&first).unwrap();
        store.add_recent_book(&second).unwrap();

        store.remove_recent_book(&first).unwrap();
        let reloaded = SettingsStore::load_from(path);
        assert_eq!(reloaded.recent_books().len(), 1);
        assert!(reloaded.recent_books()[0].ends_with("second.epub"));
    }

    #[test]
    fn line_length_defaults_to_66_and_recovers_from_version_2() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config").join("settings.json");
        let store = SettingsStore::load_from(path.clone());
        assert_eq!(store.line_length(), 66);

        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"version":2,"line_length":40}"#).unwrap();
        assert_eq!(SettingsStore::load_from(path.clone()).line_length(), 66);

        let mut explicit = SettingsStore::load_from(path.clone());
        explicit.set_line_length(40).unwrap();
        assert_eq!(SettingsStore::load_from(path).line_length(), 40);
    }

    #[test]
    fn syncs_and_merges_recent_books_across_windows() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config").join("settings.json");
        let first = temp.path().join("first.epub");
        let second = temp.path().join("second.epub");
        fs::write(&first, b"epub").unwrap();
        fs::write(&second, b"epub").unwrap();

        let mut window_a = SettingsStore::load_from(path.clone());
        let mut window_b = SettingsStore::load_from(path.clone());
        let mut stale = SettingsStore::load_from(path.clone());
        let mut synced = SettingsStore::load_from(path.clone());

        window_a.add_recent_book(&first).unwrap();
        window_a.set_zoom(1.4).unwrap();
        window_b.add_recent_book(&second).unwrap();
        assert_eq!(window_b.recent_books().len(), 2);
        assert!(window_b.recent_books()[1].ends_with("first.epub"));

        stale.set_dark_mode(true).unwrap();
        let reloaded = SettingsStore::load_from(path.clone());
        assert!(reloaded.dark_mode());
        assert!((reloaded.zoom() - 1.4).abs() < 1e-6);
        assert_eq!(reloaded.recent_books().len(), 2);

        assert!(synced.refresh_recent_books());
        assert_eq!(synced.recent_books(), reloaded.recent_books());
        assert!(!synced.refresh_recent_books());
    }
}
