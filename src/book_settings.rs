//! Per-book reader preferences persisted under the user's state directory.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Serialize, Deserialize)]
struct BookSettings {
    #[serde(default)]
    force_dark_text: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct BookSettingsFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    books: BTreeMap<String, BookSettings>,
}

pub struct BookSettingsStore {
    path: PathBuf,
    books: BTreeMap<String, BookSettings>,
}

impl BookSettingsStore {
    pub fn load() -> Self {
        Self::load_from(book_settings_path())
    }

    fn load_from(path: PathBuf) -> Self {
        let books = Self::books_from_disk(&path).unwrap_or_default();
        Self { path, books }
    }

    fn books_from_disk(path: &Path) -> Option<BTreeMap<String, BookSettings>> {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<BookSettingsFile>(&bytes).ok())
            .map(|file| file.books)
    }

    pub fn force_dark_text(&self, key: &str) -> bool {
        self.books
            .get(key)
            .is_some_and(|settings| settings.force_dark_text)
    }

    pub fn set_force_dark_text(&mut self, key: &str, force_dark_text: bool) -> Result<()> {
        if key.is_empty() {
            return Ok(());
        }
        if let Some(books) = Self::books_from_disk(&self.path) {
            self.books = books;
        }
        let current = self.force_dark_text(key);
        if current == force_dark_text {
            return Ok(());
        }
        if force_dark_text {
            self.books.insert(
                key.to_string(),
                BookSettings {
                    force_dark_text: true,
                },
            );
        } else {
            self.books.remove(key);
        }
        self.save()
    }

    fn save(&self) -> Result<()> {
        let parent = self
            .path
            .parent()
            .context("resolving the book-settings directory")?;
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;

        let file = BookSettingsFile {
            version: 1,
            books: self.books.clone(),
        };
        let mut temp = tempfile::NamedTempFile::new_in(parent)
            .with_context(|| format!("creating temporary file in {}", parent.display()))?;
        serde_json::to_writer_pretty(&mut temp, &file).context("serializing book settings")?;
        temp.write_all(b"\n").context("writing book settings")?;
        temp.flush().context("flushing book settings")?;
        temp.persist(&self.path).map_err(|error| {
            anyhow::anyhow!("replacing {}: {}", self.path.display(), error.error)
        })?;
        Ok(())
    }
}

fn book_settings_path() -> PathBuf {
    if let Some(state_home) = env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(state_home)
            .join("newepub")
            .join("book-settings.json");
    }
    if let Some(home) = env::var_os("HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("newepub")
            .join("book-settings.json");
    }
    env::temp_dir().join("newepub-book-settings.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_force_dark_text_per_book() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("state").join("book-settings.json");
        let mut store = BookSettingsStore::load_from(path.clone());
        assert!(!store.force_dark_text("/books/a.epub"));

        store.set_force_dark_text("/books/a.epub", true).unwrap();
        let reloaded = BookSettingsStore::load_from(path.clone());
        assert!(reloaded.force_dark_text("/books/a.epub"));
        assert!(!reloaded.force_dark_text("/books/b.epub"));

        store.set_force_dark_text("/books/a.epub", false).unwrap();
        assert!(!BookSettingsStore::load_from(path).force_dark_text("/books/a.epub"));
    }

    #[test]
    fn separate_windows_do_not_clobber_each_others_books() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("state").join("book-settings.json");
        let mut first = BookSettingsStore::load_from(path.clone());
        let mut second = BookSettingsStore::load_from(path.clone());

        first.set_force_dark_text("/books/a.epub", true).unwrap();
        second.set_force_dark_text("/books/b.epub", true).unwrap();

        let reloaded = BookSettingsStore::load_from(path);
        assert!(reloaded.force_dark_text("/books/a.epub"));
        assert!(reloaded.force_dark_text("/books/b.epub"));
    }
}
