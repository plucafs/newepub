//! Reader session setup: combine the prepared EPUB with the local reader shell.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;
use tempfile::{Builder, TempDir};
use url::Url;

use crate::epub;

const INDEX_HTML: &str = include_str!("../../ui/index.html");
const READER_CSS: &str = include_str!("../../ui/reader.css");
const READER_JS: &str = include_str!("../../ui/reader.js");
const BRIDGE_JS: &str = include_str!("../../ui/bridge.js");

#[derive(Serialize)]
struct ChapterConfig {
    url: String,
    #[serde(rename = "sourceUrl")]
    source_url: String,
}

#[derive(Serialize)]
struct ReaderConfig<'a> {
    #[serde(rename = "bookTitle")]
    book_title: &'a str,
    chapters: Vec<ChapterConfig>,
    #[serde(rename = "initialIndex")]
    initial_index: usize,
}

/// A prepared reading session. Dropping it removes the temporary extraction,
/// sanitized chapters, and generated reader shell.
pub struct Session {
    _temp: TempDir,
    entry_url: Url,
    window_title: String,
}

impl Session {
    pub fn open(epub_path: &Path) -> Result<Self> {
        let temp = Builder::new()
            .prefix("newepub-")
            .tempdir()
            .context("creating temporary reading directory")?;
        let book_dir = temp.path().join("book");
        let ui_dir = temp.path().join("ui");

        let book = epub::prepare(epub_path, &book_dir, BRIDGE_JS)?;

        fs::create_dir_all(&ui_dir).context("creating reader UI directory")?;
        write_ui_file(&ui_dir, "index.html", INDEX_HTML)?;
        write_ui_file(&ui_dir, "reader.css", READER_CSS)?;
        write_ui_file(&ui_dir, "reader.js", READER_JS)?;

        let mut chapters = Vec::with_capacity(book.chapters.len());
        for chapter in &book.chapters {
            let source_url = file_url(&book_dir.join(&chapter.source_path))?;
            let url = file_url(&book_dir.join(&chapter.served_path))?;
            chapters.push(ChapterConfig { url, source_url });
        }

        let config = ReaderConfig {
            book_title: &book.title,
            chapters,
            initial_index: 0,
        };
        let config_json = serde_json::to_string(&config).context("serializing reader config")?;
        write_ui_file(
            &ui_dir,
            "config.js",
            &format!("window.READER_CONFIG = {config_json};\n"),
        )?;

        let entry_url = Url::from_file_path(ui_dir.join("index.html"))
            .map_err(|_| anyhow::anyhow!("cannot turn the reader UI path into a file URL"))?;

        Ok(Self {
            _temp: temp,
            entry_url,
            window_title: format!("{} — Newepub", book.title),
        })
    }

    pub fn entry_url(&self) -> &Url {
        &self.entry_url
    }

    pub fn window_title(&self) -> &str {
        &self.window_title
    }
}

fn write_ui_file(directory: &Path, name: &str, contents: &str) -> Result<()> {
    fs::write(directory.join(name), contents)
        .with_context(|| format!("writing reader UI file {name}"))?;
    Ok(())
}

fn file_url(path: &Path) -> Result<String> {
    Url::from_file_path(path)
        .map(|url| url.to_string())
        .map_err(|_| anyhow::anyhow!("cannot turn {} into a file URL", path.display()))
}
