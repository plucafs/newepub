//! Reader session setup: extract an EPUB and build its single merged page.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use tempfile::{Builder, TempDir};
use url::Url;

use crate::epub;
use crate::settings::MAX_RECENT_BOOKS;

/// A prepared reading session. Dropping it removes the temporary extraction and
/// generated reading page.
pub struct Session {
    _temp: TempDir,
    page_path: PathBuf,
    entry_url: Url,
    window_title: String,
    position_key: String,
    chapter_urls: Vec<String>,
    toc_chapter: Option<usize>,
}

const WELCOME_PAGE_START: &str = r#"<!doctype html>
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
  gap: 16px;
  width: min(560px, 86vw);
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
#newepub-welcome-recent {
  display: flex;
  flex-direction: column;
  width: 100%;
  margin-top: 4px;
  text-align: left;
}
#newepub-welcome-recent-title {
  margin-bottom: 6px;
  color: #666666;
  font-size: 12px;
  font-weight: 600;
  letter-spacing: 0.05em;
  text-transform: uppercase;
}
#newepub-welcome-recent-list {
  display: flex;
  flex-direction: column;
  max-height: 46vh;
  overflow-y: auto;
  border: 1px solid #d4d4d4;
  background: #fafafa;
}
.newepub-welcome-recent-row {
  display: flex;
  align-items: center;
  border-bottom: 1px solid #e4e4e4;
}
#newepub-welcome-recent-list button {
  height: 30px;
  border: 0;
  background: transparent;
  color: #1f1f1f;
  font: inherit;
  cursor: pointer;
  text-align: left;
}
#newepub-welcome-recent-list .newepub-welcome-recent-open {
  display: block;
  flex: 1 1 0;
  min-width: 0;
  padding: 0 12px;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
  font-size: 14px;
}
#newepub-welcome-recent-list .newepub-welcome-recent-open:hover {
  background: rgba(0, 0, 0, 0.06);
}
#newepub-welcome-recent-list .newepub-welcome-recent-delete {
  display: block;
  flex: 0 0 auto;
  width: auto;
  margin: 0 6px 0 0;
  padding: 0 8px;
  color: #9b2c2c;
  font-size: 11px;
}
#newepub-welcome-recent-list .newepub-welcome-recent-delete:hover {
  background: rgba(155, 44, 44, 0.12);
  color: #7a1f1f;
}
#newepub-welcome-recent-list .newepub-welcome-recent-delete.is-confirming {
  color: #b00020;
  font-weight: 600;
}
#newepub-welcome-recent-empty {
  display: none;
  padding: 14px;
  border: 1px dashed #cccccc;
  color: #777777;
  font-size: 13px;
  text-align: center;
}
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
html.newepub-dark #newepub-welcome-recent-title { color: #a8a8a8; }
html.newepub-dark #newepub-welcome-recent-list {
  border-color: #444444;
  background: #242424;
}
html.newepub-dark .newepub-welcome-recent-row { border-bottom-color: #393939; }
html.newepub-dark #newepub-welcome-recent-list button { color: #e6e6e6; }
html.newepub-dark #newepub-welcome-recent-list .newepub-welcome-recent-open:hover {
  background: rgba(255, 255, 255, 0.08);
}
html.newepub-dark #newepub-welcome-recent-list .newepub-welcome-recent-delete {
  color: #ff9b9b;
}
html.newepub-dark #newepub-welcome-recent-list .newepub-welcome-recent-delete:hover {
  background: rgba(255, 100, 100, 0.16);
  color: #ffc0c0;
}
html.newepub-dark #newepub-welcome-recent-list .newepub-welcome-recent-delete.is-confirming {
  color: #ffd0d0;
}
html.newepub-dark #newepub-welcome-recent-empty {
  border-color: #444444;
  color: #999999;
}
</style>
</head>
<body>
<div id="newepub-welcome">
  <p id="newepub-welcome-text">Open an EPUB</p>
  <button id="newepub-welcome-open" type="button">Open</button>
  <div id="newepub-welcome-recent">
    <div id="newepub-welcome-recent-title">Recent books</div>
    <div id="newepub-welcome-recent-list">"#;

const WELCOME_PAGE_END: &str = r#"</div>
    <div id="newepub-welcome-recent-empty">No recent books yet</div>
  </div>
</div>
</body>
</html>
"#;

fn welcome_html() -> String {
    let mut html = String::from(WELCOME_PAGE_START);
    for index in 0..MAX_RECENT_BOOKS {
        html.push_str(&format!(
            r#"<div id="newepub-welcome-recent-row-{index}" class="newepub-welcome-recent-row" style="display:none"><button id="newepub-welcome-recent-book-{index}" class="newepub-welcome-recent-open" type="button"></button><button id="newepub-welcome-recent-delete-{index}" class="newepub-welcome-recent-delete" type="button" title="Remove from recent">Delete</button></div>"#
        ));
    }
    html.push_str(WELCOME_PAGE_END);
    html
}

impl Session {
    pub fn welcome() -> Result<Self> {
        let temp = Builder::new()
            .prefix("newepub-")
            .tempdir()
            .context("creating temporary reading directory")?;
        let page_path = temp.path().join("welcome.html");
        fs::write(&page_path, welcome_html())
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
            toc_chapter: None,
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
        let toc_chapter = book.toc_chapter;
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
            toc_chapter,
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

    pub fn toc_chapter(&self) -> Option<usize> {
        self.toc_chapter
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
        assert!(page.contains("id=\"newepub-welcome-recent-list\""));
        assert!(page.contains("id=\"newepub-welcome-recent-empty\""));
        assert!(page.contains("id=\"newepub-welcome-recent-row-0\""));
        assert!(page.contains("id=\"newepub-welcome-recent-delete-29\""));
        assert!(!page.contains("id=\"newepub-welcome-recent-row-30\""));
        assert!(page.contains("html.newepub-dark"));
    }
}
