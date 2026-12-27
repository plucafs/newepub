//! Reader session setup: extract an EPUB and build its single merged page.

use std::fs;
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

const WELCOME_HTML: &str = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>Newepub</title>
<style>
html, body {
  width: 100%;
  height: 100%;
  margin: 0;
}
body {
  display: flex;
  align-items: center;
  justify-content: center;
  background: #f2f2f2;
  color: #1f1f1f;
  font-family: ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
}
#newepub-welcome {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 18px;
  text-align: center;
}
#newepub-welcome-text {
  margin: 0;
  font-size: 24px;
  font-weight: 600;
}
#newepub-welcome-open {
  min-width: 120px;
  height: 38px;
  padding: 0 20px;
  border: 1px solid #666666;
  background: #fafafa;
  color: #1f1f1f;
  font: inherit;
  font-size: 15px;
  cursor: pointer;
}
#newepub-welcome-open:hover { background: #e4e4e4; }
html.newepub-dark body {
  background: #1c1c1c;
  color: #d8d8d8;
}
html.newepub-dark #newepub-welcome-open {
  border-color: #888888;
  background: #2c2c2c;
  color: #e6e6e6;
}
html.newepub-dark #newepub-welcome-open:hover { background: #3a3a3a; }
</style>
</head>
<body>
<div id="newepub-welcome">
  <p id="newepub-welcome-text">Open an EPUB</p>
  <button id="newepub-welcome-open" type="button">Open</button>
</div>
</body>
</html>
"#;

impl Session {
    pub fn welcome() -> Result<Self> {
        let temp = Builder::new()
            .prefix("newepub-")
            .tempdir()
            .context("creating temporary reading directory")?;
        let page_path = temp.path().join("welcome.html");
        fs::write(&page_path, WELCOME_HTML)
            .with_context(|| format!("writing welcome page {}", page_path.display()))?;
        let entry_url = Url::from_file_path(&page_path)
            .map_err(|_| anyhow::anyhow!("cannot turn the welcome page into a file URL"))?;
        Ok(Self {
            _temp: temp,
            page_path,
            entry_url,
            window_title: "Newepub".to_string(),
            position_key: String::new(),
            chapter_urls: Vec::new(),
        })
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_a_welcome_page_without_a_book() {
        let session = Session::welcome().unwrap();
        assert_eq!(session.window_title(), "Newepub");
        assert!(session.chapter_urls().is_empty());
        let page = fs::read_to_string(session.page_path()).unwrap();
        assert!(page.contains("Open an EPUB"));
        assert!(page.contains("id=\"newepub-welcome-open\""));
        assert!(page.contains("html.newepub-dark"));
    }
}
