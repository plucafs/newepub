//! Reader session setup: extract an EPUB and build its single merged page.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use tempfile::{Builder, TempDir};
use url::Url;

use crate::epub;

/// A prepared reading session. Dropping it removes the temporary extraction and
/// generated reading page.
pub struct Session {
    _temp: TempDir,
    page_path: PathBuf,
    entry_url: Url,
    window_title: String,
    position_key: String,
    chapter_urls: Vec<String>,
}

impl Session {
    pub fn open(epub_path: &Path) -> Result<Self> {
        let temp = Builder::new()
            .prefix("newepub-")
            .tempdir()
            .context("creating temporary reading directory")?;
        let book_dir = temp.path().join("book");

        let book = epub::prepare(epub_path, &book_dir)?;
        let mut chapter_urls = Vec::with_capacity(book.chapters.len());
        for chapter in &book.chapters {
            let source_abs = book_dir.join(&chapter.source_path);
            let source_url = Url::from_file_path(&source_abs).map_err(|_| {
                anyhow::anyhow!(
                    "cannot turn chapter path {} into a file URL",
                    source_abs.display()
                )
            })?;
            chapter_urls.push(source_url.to_string());
        }
        let page_path = epub::write_single_page(&book_dir, &book)?;
        let entry_url = Url::from_file_path(&page_path)
            .map_err(|_| anyhow::anyhow!("cannot turn the reading page into a file URL"))?;
        let position_key = std::fs::canonicalize(epub_path)
            .unwrap_or_else(|_| epub_path.to_path_buf())
            .to_string_lossy()
            .into_owned();

        Ok(Self {
            _temp: temp,
            page_path,
            entry_url,
            window_title: format!("{} — Newepub", book.title),
            position_key,
            chapter_urls,
        })
    }

    pub fn page_path(&self) -> &Path {
        &self.page_path
    }

    pub fn entry_url(&self) -> &Url {
        &self.entry_url
    }

    pub fn window_title(&self) -> &str {
        &self.window_title
    }

    pub fn position_key(&self) -> &str {
        &self.position_key
    }

    pub fn chapter_urls(&self) -> &[String] {
        &self.chapter_urls
    }
}
