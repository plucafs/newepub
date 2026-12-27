//! Reader session setup: combine the prepared EPUB with the single-page reader
//! shell (toolbar, find bar, navigation, and highlight rendering).

use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;
use tempfile::{Builder, TempDir};
use url::Url;

use crate::epub;

const READER_JS: &str = include_str!("../../ui/reader.js");

#[derive(Serialize)]
struct ChapterConfig {
    #[serde(rename = "sourceUrl")]
    source_url: String,
}

#[derive(Serialize)]
struct ReaderConfig<'a> {
    #[serde(rename = "bookTitle")]
    book_title: &'a str,
    chapters: Vec<ChapterConfig>,
    #[serde(rename = "testMode")]
    test_mode: bool,
}

/// A prepared reading session. Dropping it removes the temporary extraction and
/// generated reading page.
pub struct Session {
    _temp: TempDir,
    entry_url: Url,
    window_title: String,
    test_mode: bool,
}

impl Session {
    pub fn open(epub_path: &Path) -> Result<Self> {
        let temp = Builder::new()
            .prefix("newepub-")
            .tempdir()
            .context("creating temporary reading directory")?;
        let book_dir = temp.path().join("book");

        let book = epub::prepare(epub_path, &book_dir)?;

        let mut chapters = Vec::with_capacity(book.chapters.len());
        for chapter in &book.chapters {
            let source_abs = book_dir.join(&chapter.source_path);
            let source_url = Url::from_file_path(&source_abs)
                .map_err(|_| {
                    anyhow::anyhow!("cannot turn {} into a file URL", source_abs.display())
                })?
                .to_string();
            chapters.push(ChapterConfig { source_url });
        }

        let test_mode = std::env::var_os("NEWEPUB_SELFTEST").is_some();
        let config = ReaderConfig {
            book_title: &book.title,
            chapters,
            test_mode,
        };
        // Escape `<` so a book title or URL can never close the inline config
        // script element. The replacement is valid JSON and valid JavaScript.
        let config_json = serde_json::to_string(&config)
            .context("serializing reader config")?
            .replace('<', "\\u003c");

        let page_path = epub::write_single_page(&book_dir, &book, &config_json, READER_JS)?;
        let entry_url = Url::from_file_path(&page_path)
            .map_err(|_| anyhow::anyhow!("cannot turn the reading page into a file URL"))?;

        Ok(Self {
            _temp: temp,
            entry_url,
            window_title: format!("{} — Newepub", book.title),
            test_mode,
        })
    }

    pub fn entry_url(&self) -> &Url {
        &self.entry_url
    }

    pub fn window_title(&self) -> &str {
        &self.window_title
    }

    /// True when `NEWEPUB_SELFTEST` was set at startup.
    pub fn test_mode(&self) -> bool {
        self.test_mode
    }
}
