//! Per-book reading positions persisted under the user's state directory.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Default, Serialize, Deserialize)]
struct PositionFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    books: BTreeMap<String, f64>,
}

pub struct PositionStore {
    path: PathBuf,
    books: BTreeMap<String, f64>,
}

impl PositionStore {
    pub fn load() -> Self {
        Self::load_from(positions_path())
    }

    fn load_from(path: PathBuf) -> Self {
        let books = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<PositionFile>(&bytes).ok())
            .map(|file| file.books)
            .unwrap_or_default();
        Self { path, books }
    }

    pub fn scroll_y(&self, key: &str) -> f64 {
        self.books
            .get(key)
            .copied()
            .filter(|y| y.is_finite() && *y >= 0.0)
            .unwrap_or(0.0)
    }

    pub fn record(&mut self, key: &str, scroll_y: f64) -> Result<()> {
        let scroll_y = if scroll_y.is_finite() {
            scroll_y.max(0.0)
        } else {
            0.0
        };
        let previous = self.books.get(key).copied();
        if previous.is_some_and(|value| (value - scroll_y).abs() < 0.05) {
            return Ok(());
        }
        self.books.insert(key.to_string(), scroll_y);
        self.save()
    }

    fn save(&self) -> Result<()> {
        let parent = self
            .path
            .parent()
            .context("resolving the reading-position directory")?;
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;

        let file = PositionFile {
            version: 1,
            books: self.books.clone(),
        };
        let mut temp = tempfile::NamedTempFile::new_in(parent)
            .with_context(|| format!("creating temporary file in {}", parent.display()))?;
        serde_json::to_writer_pretty(&mut temp, &file).context("serializing reading positions")?;
        temp.write_all(b"\n").context("writing reading positions")?;
        temp.flush().context("flushing reading positions")?;
        temp.persist(&self.path).map_err(|error| {
            anyhow::anyhow!("replacing {}: {}", self.path.display(), error.error)
        })?;
        Ok(())
    }
}

fn positions_path() -> PathBuf {
    if let Some(state_home) = env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(state_home)
            .join("newepub")
            .join("positions.json");
    }
    if let Some(home) = env::var_os("HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("newepub")
            .join("positions.json");
    }
    env::temp_dir().join("newepub-positions.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_and_reloads_a_books_scroll_offset() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("state").join("positions.json");
        let mut store = PositionStore::load_from(path.clone());
        assert_eq!(store.scroll_y("/books/a.epub"), 0.0);

        store.record("/books/a.epub", 240.5).unwrap();
        store.record("/books/b.epub", 12.0).unwrap();

        let reloaded = PositionStore::load_from(path);
        assert_eq!(reloaded.scroll_y("/books/a.epub"), 240.5);
        assert_eq!(reloaded.scroll_y("/books/b.epub"), 12.0);
        assert_eq!(reloaded.scroll_y("/books/missing.epub"), 0.0);
    }
}
