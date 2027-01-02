//! EPUB archive handling: extraction, package parsing, and preparation of a
//! single, continuous reading page.
//!
//! Nothing in this module knows about the renderer, windows, or the reader UI. It turns
//! an EPUB file into extracted book assets plus one generated HTML page that
//! contains every spine document in reading order.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::LazyLock;

use anyhow::{Context, Result, anyhow, bail};
use lol_html::{RewriteStrSettings, element, rewrite_str};
use percent_encoding::percent_decode_str;
use regex::{Captures, Regex};
use roxmltree::{Document, ParsingOptions};
use url::Url;

use crate::settings::MAX_RECENT_BOOKS;

/// One readable spine item.
#[derive(Debug, Clone)]
pub struct Chapter {
    /// Original archive path, relative to the extracted book directory.
    pub source_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TocEntry {
    label: String,
    chapter_index: usize,
    fragment: Option<String>,
    depth: usize,
}

/// Metadata and reading order extracted from an EPUB package document.
#[derive(Debug, Clone)]
pub struct Book {
    pub title: String,
    pub chapters: Vec<Chapter>,
    pub toc_chapter: Option<usize>,
    cover: CoverInfo,
}

#[derive(Debug, Clone, Default)]
struct CoverInfo {
    image: Option<PathBuf>,
    page: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct ManifestItem {
    href: String,
    media_type: String,
    properties: String,
}

#[derive(Debug)]
struct PreparedChapter {
    head: String,
    body_open: String,
    body: String,
}

struct CoverContext {
    image_url: Option<Url>,
    fallback_first_image: bool,
    marked: Rc<Cell<bool>>,
}

/// Extract `epub_path` into `book_dir` and parse its package document.
pub fn prepare(epub_path: &Path, book_dir: &Path) -> Result<Book> {
    fs::create_dir_all(book_dir).with_context(|| format!("creating {}", book_dir.display()))?;
    extract_archive(epub_path, book_dir)?;

    let package_rel = find_package_document(book_dir)?;
    parse_package(book_dir, &package_rel)
}

fn extract_archive(epub_path: &Path, book_dir: &Path) -> Result<()> {
    let file =
        File::open(epub_path).with_context(|| format!("opening EPUB {}", epub_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .with_context(|| format!("{} is not a readable EPUB/ZIP archive", epub_path.display()))?;

    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .with_context(|| format!("reading archive entry {index}"))?;
        let Some(relative) = entry.enclosed_name() else {
            // Absolute paths and `..` traversal entries are never extracted.
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        let target = book_dir.join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut output = File::create(&target)
            .with_context(|| format!("creating extracted file {}", relative.display()))?;
        io::copy(&mut entry, &mut output)
            .with_context(|| format!("extracting {}", relative.display()))?;
    }

    Ok(())
}

fn find_package_document(book_dir: &Path) -> Result<PathBuf> {
    let container_path = book_dir.join("META-INF/container.xml");
    let xml = fs::read_to_string(&container_path)
        .context("reading META-INF/container.xml (not a valid EPUB container)")?;
    let document = Document::parse(&xml).context("parsing META-INF/container.xml")?;

    for node in document.descendants().filter(|node| node.is_element()) {
        if node.tag_name().name() != "rootfile" {
            continue;
        }
        let full_path = node.attribute("full-path").unwrap_or("").trim();
        if !full_path.is_empty() {
            let relative = normalize_archive_path(Path::new(""), &decode_url_path(full_path));
            if relative.components().next().is_some() {
                return Ok(relative);
            }
        }
    }
    bail!("META-INF/container.xml does not name a package document")
}

fn parse_package(book_dir: &Path, package_rel: &Path) -> Result<Book> {
    let package_abs = book_dir.join(package_rel);
    let xml = fs::read_to_string(&package_abs)
        .with_context(|| format!("reading package document {}", package_rel.display()))?;
    let document = Document::parse(&xml).context("parsing EPUB package document")?;
    let root = document.root_element();

    let title = root
        .descendants()
        .find(|node| node.is_element() && node.tag_name().name() == "title")
        .and_then(|node| node.text())
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or("Untitled")
        .to_string();

    let mut manifest: HashMap<String, ManifestItem> = HashMap::new();
    for item in root
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "item")
    {
        let Some(id) = item.attribute("id") else {
            continue;
        };
        let Some(href) = item.attribute("href") else {
            continue;
        };
        manifest.insert(
            id.to_string(),
            ManifestItem {
                href: href.to_string(),
                media_type: item.attribute("media-type").unwrap_or("").to_string(),
                properties: item.attribute("properties").unwrap_or("").to_string(),
            },
        );
    }

    let mut cover_id = manifest
        .iter()
        .find(|(_, item)| {
            item.properties
                .split_whitespace()
                .any(|property| property.eq_ignore_ascii_case("cover-image"))
        })
        .map(|(id, _)| id.clone());
    if cover_id.is_none() {
        cover_id = root
            .descendants()
            .find(|node| {
                node.is_element()
                    && node.tag_name().name() == "meta"
                    && node
                        .attribute("name")
                        .is_some_and(|name| name.eq_ignore_ascii_case("cover"))
            })
            .and_then(|node| node.attribute("content"))
            .map(str::to_string)
            .filter(|id| manifest.contains_key(id));
    }
    let cover_image = cover_id
        .as_deref()
        .and_then(|id| manifest.get(id))
        .map(|item| {
            normalize_archive_path(
                package_rel.parent().unwrap_or(Path::new("")),
                &decode_url_path(&item.href),
            )
        });
    let cover_page = root
        .descendants()
        .find(|node| {
            node.is_element()
                && node.tag_name().name() == "reference"
                && node
                    .attribute("type")
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("cover"))
        })
        .and_then(|node| node.attribute("href"))
        .map(|href| {
            normalize_archive_path(
                package_rel.parent().unwrap_or(Path::new("")),
                &decode_url_path(href),
            )
        });
    let cover_page = cover_page.filter(|path| !is_image_path(path));
    let cover_image = cover_image.or_else(|| {
        root.descendants()
            .find(|node| {
                node.is_element()
                    && node.tag_name().name() == "reference"
                    && node
                        .attribute("type")
                        .is_some_and(|kind| kind.eq_ignore_ascii_case("cover"))
            })
            .and_then(|node| node.attribute("href"))
            .map(|href| {
                normalize_archive_path(
                    package_rel.parent().unwrap_or(Path::new("")),
                    &decode_url_path(href),
                )
            })
            .filter(|path| is_image_path(path))
    });

    let mut chapters = Vec::new();
    for itemref in root
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "itemref")
    {
        // Non-linear items are auxiliary content (pop-ups, answer keys, …), not
        // part of the primary reading order.
        if itemref.attribute("linear") == Some("no") {
            continue;
        }
        let Some(idref) = itemref.attribute("idref") else {
            continue;
        };
        let Some(item) = manifest.get(idref) else {
            continue;
        };
        let source_path = normalize_archive_path(
            package_rel.parent().unwrap_or(Path::new("")),
            &decode_url_path(&item.href),
        );
        if source_path.as_os_str().is_empty() {
            continue;
        }
        if !is_xhtml(&item.media_type, &source_path) {
            continue;
        }
        if !book_dir.join(&source_path).is_file() {
            continue;
        }
        chapters.push(Chapter { source_path });
    }

    if chapters.is_empty() {
        bail!("the EPUB reading order contains no readable XHTML chapters");
    }

    let ncx_id = root
        .descendants()
        .find(|node| node.is_element() && node.tag_name().name().eq_ignore_ascii_case("spine"))
        .and_then(|spine| spine.attribute("toc"));
    let package_dir = package_rel.parent().unwrap_or(Path::new(""));
    let guide_toc_href = root
        .descendants()
        .find(|node| {
            node.is_element()
                && node.tag_name().name().eq_ignore_ascii_case("reference")
                && (node
                    .attribute("type")
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("toc"))
                    || node
                        .attribute("title")
                        .is_some_and(|title| is_toc_label(title)))
        })
        .and_then(|node| node.attribute("href"));
    let toc_entries = extract_toc(book_dir, package_rel, &manifest, ncx_id, &chapters);
    let toc_chapter = guide_toc_href
        .and_then(|href| resolve_toc_href(package_dir, href, &chapters))
        .map(|(chapter_index, _)| chapter_index)
        .or_else(|| {
            manifest
                .values()
                .find(|item| {
                    item.properties
                        .split_whitespace()
                        .any(|property| property.eq_ignore_ascii_case("nav"))
                })
                .and_then(|item| {
                    let nav_rel = normalize_archive_path(package_dir, &decode_url_path(&item.href));
                    chapters
                        .iter()
                        .position(|chapter| chapter.source_path == nav_rel)
                })
        })
        .or_else(|| {
            toc_entries.as_ref().and_then(|entries| {
                entries
                    .iter()
                    .find(|entry| is_toc_label(&entry.label))
                    .map(|entry| entry.chapter_index)
            })
        })
        .or_else(|| guess_toc_chapter(book_dir, &chapters));

    Ok(Book {
        title,
        chapters,
        toc_chapter,
        cover: CoverInfo {
            image: cover_image,
            page: cover_page,
        },
    })
}

fn extract_toc(
    book_dir: &Path,
    package_rel: &Path,
    manifest: &HashMap<String, ManifestItem>,
    ncx_id: Option<&str>,
    chapters: &[Chapter],
) -> Option<Vec<TocEntry>> {
    let package_dir = package_rel.parent().unwrap_or(Path::new(""));
    if let Some(item) = manifest.values().find(|item| {
        item.properties
            .split_whitespace()
            .any(|property| property.eq_ignore_ascii_case("nav"))
    }) {
        let nav_rel = normalize_archive_path(package_dir, &decode_url_path(&item.href));
        if !nav_rel.as_os_str().is_empty()
            && let Some(entries) = parse_nav_toc(book_dir, &nav_rel, chapters)
        {
            return Some(entries);
        }
    }

    let ncx_item = ncx_id.and_then(|id| manifest.get(id)).or_else(|| {
        manifest.values().find(|item| {
            item.media_type
                .eq_ignore_ascii_case("application/x-dtbncx+xml")
        })
    })?;
    let ncx_rel = normalize_archive_path(package_dir, &decode_url_path(&ncx_item.href));
    parse_ncx_toc(book_dir, &ncx_rel, chapters)
}

fn parse_nav_toc(book_dir: &Path, nav_rel: &Path, chapters: &[Chapter]) -> Option<Vec<TocEntry>> {
    let xml = fs::read_to_string(book_dir.join(nav_rel)).ok()?;
    let options = ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let document = Document::parse_with_options(&xml, options).ok()?;
    let nav = document
        .descendants()
        .find(|node| {
            node.is_element()
                && node.tag_name().name().eq_ignore_ascii_case("nav")
                && node.attributes().any(|attribute| {
                    attribute.name().eq_ignore_ascii_case("type")
                        && attribute
                            .value()
                            .split_whitespace()
                            .any(|kind| kind.eq_ignore_ascii_case("toc"))
                })
        })
        .or_else(|| {
            document.descendants().find(|node| {
                node.is_element() && node.tag_name().name().eq_ignore_ascii_case("nav")
            })
        })?;
    let list = nav
        .children()
        .find(|node| node.is_element() && node.tag_name().name().eq_ignore_ascii_case("ol"))
        .or_else(|| {
            nav.descendants()
                .find(|node| node.is_element() && node.tag_name().name().eq_ignore_ascii_case("ol"))
        })?;

    let base_dir = nav_rel.parent().unwrap_or(Path::new(""));
    let mut entries = Vec::new();
    collect_nav_list(list, base_dir, chapters, 0, &mut entries);
    (!entries.is_empty()).then_some(entries)
}

fn collect_nav_list(
    list: roxmltree::Node<'_, '_>,
    base_dir: &Path,
    chapters: &[Chapter],
    depth: usize,
    entries: &mut Vec<TocEntry>,
) {
    for item in list
        .children()
        .filter(|node| node.is_element() && node.tag_name().name().eq_ignore_ascii_case("li"))
    {
        let link = item.children().find(|node| {
            node.is_element()
                && (node.tag_name().name().eq_ignore_ascii_case("a")
                    || node.tag_name().name().eq_ignore_ascii_case("span"))
        });
        if let Some(link) = link
            && let Some(href) = link.attribute("href")
            && let Some((chapter_index, fragment)) = resolve_toc_href(base_dir, href, chapters)
        {
            let label = element_text(link);
            entries.push(TocEntry {
                label: if label.is_empty() {
                    format!("Chapter {}", chapter_index + 1)
                } else {
                    label
                },
                chapter_index,
                fragment,
                depth,
            });
        }
        for nested in item
            .children()
            .filter(|node| node.is_element() && node.tag_name().name().eq_ignore_ascii_case("ol"))
        {
            collect_nav_list(nested, base_dir, chapters, depth + 1, entries);
        }
    }
}

fn parse_ncx_toc(book_dir: &Path, ncx_rel: &Path, chapters: &[Chapter]) -> Option<Vec<TocEntry>> {
    let xml = fs::read_to_string(book_dir.join(ncx_rel)).ok()?;
    let options = ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let document = Document::parse_with_options(&xml, options).ok()?;
    let nav_map = document
        .descendants()
        .find(|node| node.is_element() && node.tag_name().name().eq_ignore_ascii_case("navMap"))?;
    let base_dir = ncx_rel.parent().unwrap_or(Path::new(""));
    let mut entries = Vec::new();
    collect_ncx_points(nav_map, base_dir, chapters, 0, &mut entries);
    (!entries.is_empty()).then_some(entries)
}

fn collect_ncx_points(
    parent: roxmltree::Node<'_, '_>,
    base_dir: &Path,
    chapters: &[Chapter],
    depth: usize,
    entries: &mut Vec<TocEntry>,
) {
    for point in parent
        .children()
        .filter(|node| node.is_element() && node.tag_name().name().eq_ignore_ascii_case("navPoint"))
    {
        let label = point
            .children()
            .find(|node| {
                node.is_element() && node.tag_name().name().eq_ignore_ascii_case("navLabel")
            })
            .map(element_text)
            .unwrap_or_default();
        let src = point
            .children()
            .find(|node| {
                node.is_element() && node.tag_name().name().eq_ignore_ascii_case("content")
            })
            .and_then(|node| node.attribute("src"));
        if let Some(src) = src
            && let Some((chapter_index, fragment)) = resolve_toc_href(base_dir, src, chapters)
        {
            entries.push(TocEntry {
                label: if label.is_empty() {
                    format!("Chapter {}", chapter_index + 1)
                } else {
                    label
                },
                chapter_index,
                fragment,
                depth,
            });
        }
        collect_ncx_points(point, base_dir, chapters, depth + 1, entries);
    }
}

fn resolve_toc_href(
    base_dir: &Path,
    href: &str,
    chapters: &[Chapter],
) -> Option<(usize, Option<String>)> {
    let href = href.trim();
    if href.is_empty() {
        return None;
    }
    let (path_part, fragment) = match href.split_once('#') {
        Some((path, fragment)) => (path, (!fragment.is_empty()).then(|| fragment.to_string())),
        None => (href, None),
    };
    if path_part.is_empty() {
        return None;
    }
    let target = normalize_archive_path(base_dir, &decode_url_path(path_part));
    let chapter_index = chapters
        .iter()
        .position(|chapter| chapter.source_path == target)?;
    Some((chapter_index, fragment))
}

fn element_text(node: roxmltree::Node<'_, '_>) -> String {
    let mut text = String::new();
    for descendant in node.descendants() {
        if descendant.is_text()
            && let Some(value) = descendant.text()
        {
            text.push_str(value);
        }
    }
    collapse_whitespace(&text)
}

fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_toc_label(label: &str) -> bool {
    let label = collapse_whitespace(&label.to_ascii_lowercase());
    matches!(label.as_str(), "contents" | "table of contents" | "toc")
        || label.starts_with("table of contents")
}

fn guess_toc_chapter(book_dir: &Path, chapters: &[Chapter]) -> Option<usize> {
    chapters.iter().position(|chapter| {
        let stem_matches = chapter
            .source_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| is_toc_label(stem));
        stem_matches
            || chapter_title(book_dir, &chapter.source_path)
                .is_some_and(|title| is_toc_label(&title))
    })
}

fn chapter_title(book_dir: &Path, source_path: &Path) -> Option<String> {
    let bytes = fs::read(book_dir.join(source_path)).ok()?;
    let html = String::from_utf8_lossy(&bytes);
    for tag in ["title", "h1", "h2", "h3"] {
        let Some((_, content_start)) = find_open_tag(&html, tag) else {
            continue;
        };
        let Some(close_start) = find_ci_from(&html, &format!("</{tag}>"), content_start) else {
            continue;
        };
        let inner = &html[content_start..close_start];
        let text = decode_basic_entities(&strip_tags(inner));
        let text = collapse_whitespace(&text);
        if !text.is_empty() {
            return Some(text);
        }
    }
    None
}

fn strip_tags(value: &str) -> String {
    let mut result = String::new();
    let mut in_tag = false;
    for ch in value.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                result.push(' ');
            }
            _ if !in_tag => result.push(ch),
            _ => {}
        }
    }
    result
}

fn decode_basic_entities(value: &str) -> String {
    value
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn is_image_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("jpg" | "jpeg" | "png" | "gif" | "webp" | "svg" | "avif")
    )
}

fn is_xhtml(media_type: &str, path: &Path) -> bool {
    let media_type = media_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if matches!(media_type.as_str(), "application/xhtml+xml" | "text/html") {
        return true;
    }
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("xhtml" | "xht" | "html" | "htm")
    )
}

fn decode_url_path(value: &str) -> String {
    let path = value.split(['#', '?']).next().unwrap_or("");
    percent_decode_str(path).decode_utf8_lossy().into_owned()
}

/// Join a relative EPUB href onto a base directory, resolving `.` and `..`
/// without ever escaping the extraction root.
fn normalize_archive_path(base_dir: &Path, href: &str) -> PathBuf {
    let mut parts: Vec<String> = Vec::new();
    if !href.starts_with('/') {
        for component in base_dir.components() {
            if let Component::Normal(part) = component {
                parts.push(part.to_string_lossy().into_owned());
            }
        }
    }
    for segment in href.replace('\\', "/").split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other.to_string()),
        }
    }
    PathBuf::from(parts.join("/"))
}

// ---------------------------------------------------------------------------
// Single-page book construction
// ---------------------------------------------------------------------------

const CSP_META: &str = concat!(
    r#"<meta http-equiv="Content-Security-Policy" content=""#,
    "default-src 'none'; ",
    "img-src file: data:; ",
    "style-src file: 'unsafe-inline'; ",
    "font-src file: data:; ",
    "script-src 'unsafe-inline'; ",
    "media-src file: data:; ",
    "form-action 'none'",
    r#"">"#,
);

const READER_BASE_CSS: &str = r#"
html {
  padding-right: 12px !important;
}
body[data-newepub-book="true"] {
  box-sizing: content-box !important;
  cursor: text;
  margin-left: auto !important;
  margin-right: auto !important;
  padding-top: 46px !important;
  padding-left: 24px !important;
  padding-right: 24px !important;
}
section[data-newepub-chapter] {
  display: block;
  touch-action: pan-x pan-y;
}
html[data-newepub-distraction="true"] body[data-newepub-book="true"] {
  padding-top: 16px !important;
}
html[data-newepub-chrome-hidden="true"] #newepub-menubar {
  display: none;
}
#newepub-scrollbar {
  position: fixed;
  top: 0;
  right: 0;
  bottom: 0;
  z-index: 2147483647;
  width: 12px;
  background: #e9e9e9;
  border-left: 1px solid rgba(0, 0, 0, 0.14);
  pointer-events: none;
}
#newepub-scrollbar-thumb {
  position: absolute;
  top: 0;
  left: 2px;
  right: 2px;
  height: 32px;
  background: #999999;
}
#newepub-autoscroll-indicator {
  display: none;
  position: fixed;
  width: 28px;
  height: 28px;
  margin-left: -14px;
  margin-top: -14px;
  border: 2px solid rgba(0, 0, 0, 0.55);
  background: rgba(250, 250, 250, 0.88);
  box-shadow: 0 2px 8px rgba(0, 0, 0, 0.24);
  pointer-events: none;
  z-index: 2147483646;
}
#newepub-autoscroll-dot {
  position: absolute;
  top: 10px;
  left: 10px;
  width: 4px;
  height: 4px;
  background: #595959;
}
#newepub-find-bar {
  display: none;
  position: fixed;
  top: 40px;
  right: 24px;
  z-index: 2147483645;
  align-items: flex-start;
  box-sizing: border-box;
  height: 62px;
  padding: 6px 7px 6px 11px;
  border: 1px solid rgba(0, 0, 0, 0.18);
  background: #fcfcfc;
  box-shadow: 0 10px 30px rgba(0, 0, 0, 0.16), 0 1px 2px rgba(0, 0, 0, 0.08);
  color: #242424;
  font-family: ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
  font-size: 13px;
  line-height: 1;
}
#newepub-find-input {
  box-sizing: border-box;
  flex-grow: 0;
  flex-shrink: 0;
  flex-basis: 216px;
  width: 216px !important;
  min-width: 216px;
  height: 28px;
  margin: 0;
  padding: 0 4px;
  border: 0;
  outline: none;
  background: transparent;
  color: #242424;
  font: inherit;
  font-size: 13px;
}
#newepub-find-input::placeholder { color: #969696; }
#newepub-find-count {
  position: absolute;
  left: 11px;
  top: 37px;
  box-sizing: border-box;
  width: 234px;
  max-width: 234px;
  padding: 0 4px;
  color: #757575;
  font-size: 11px;
  font-variant-numeric: tabular-nums;
  text-align: left;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
#newepub-find-bar button {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  box-sizing: border-box;
  width: 28px;
  height: 28px;
  margin: 0 1px;
  padding: 0;
  border: 1px solid transparent;
  background: transparent;
  color: #333333;
  cursor: pointer;
  font: 600 13px/1 ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, sans-serif;
}
#newepub-find-bar button:hover { background: rgba(0, 0, 0, 0.07); }
#newepub-find-history svg {
  display: block;
  width: 15px;
  height: 15px;
}
#newepub-find-cancel {
  display: none;
  position: absolute;
  right: 7px;
  top: 34px;
  width: auto !important;
  height: 20px !important;
  padding: 0 7px !important;
  font-size: 11px !important;
  font-weight: 500 !important;
}
#newepub-find-history-popup {
  display: none;
  position: fixed;
  top: 106px;
  right: 24px;
  z-index: 2147483645;
  box-sizing: border-box;
  width: 280px;
  max-height: 260px;
  overflow-y: auto;
  padding: 4px 0;
  border: 1px solid rgba(0, 0, 0, 0.2);
  background: #fcfcfc;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.2);
  color: #242424;
  font-family: ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
  font-size: 13px;
}
#newepub-find-history-popup button {
  display: block;
  box-sizing: border-box;
  width: 100%;
  padding: 7px 12px;
  border: 0;
  background: transparent;
  color: #242424;
  text-align: left;
  font: inherit;
  font-size: 13px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  cursor: pointer;
}
#newepub-find-history-popup button:hover { background: rgba(0, 0, 0, 0.07); }
.newepub-find-history-row {
  display: flex;
  align-items: center;
  width: 100%;
}
#newepub-find-history-popup .newepub-find-history-item {
  flex: 1 1 auto;
  min-width: 0;
}
#newepub-find-history-popup .newepub-find-history-delete {
  display: block;
  flex: 0 0 auto;
  width: auto;
  margin: 0 4px 0 0;
  padding: 0 7px;
  color: #9b2c2c;
  font-size: 11px;
}
#newepub-find-history-popup .newepub-find-history-delete:hover {
  background: rgba(155, 44, 44, 0.12);
  color: #7a1f1f;
}
#newepub-find-history-popup .newepub-find-history-delete.is-confirming {
  color: #b00020;
  font-weight: 600;
}
#newepub-find-history-empty {
  padding: 8px 12px;
  color: #808080;
  font-size: 12px;
}
#newepub-selection-menu {
  display: none;
  position: fixed;
  z-index: 2147483645;
  min-width: 156px;
  padding: 4px 0;
  border: 1px solid rgba(0, 0, 0, 0.22);
  background: #fcfcfc;
  box-shadow: 0 6px 18px rgba(0, 0, 0, 0.22);
  color: #242424;
  font-family: ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
  font-size: 13px;
}
#newepub-selection-menu button {
  display: block;
  box-sizing: border-box;
  width: 100%;
  height: 28px;
  padding: 0 14px;
  border: 0;
  background: transparent;
  color: #242424;
  text-align: left;
  font: inherit;
  cursor: pointer;
}
#newepub-selection-menu button:hover { background: rgba(0, 0, 0, 0.08); }
#newepub-line-size-backdrop {
  display: none;
  position: fixed;
  top: 0;
  right: 0;
  bottom: 0;
  left: 0;
  z-index: 2147483646;
  background: rgba(0, 0, 0, 0.32);
}
#newepub-line-size-dialog {
  display: none;
  position: fixed;
  top: 100px;
  left: 50%;
  z-index: 2147483647;
  box-sizing: border-box;
  width: 320px;
  margin-left: -160px;
  padding: 16px 18px;
  border: 1px solid rgba(0, 0, 0, 0.28);
  background: #fcfcfc;
  box-shadow: 0 12px 36px rgba(0, 0, 0, 0.32);
  color: #242424;
  font-family: ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
  font-size: 13px;
}
#newepub-line-size-title {
  margin-bottom: 12px;
  font-size: 14px;
  font-weight: 600;
}
#newepub-line-size-label {
  display: block;
  margin-bottom: 6px;
  color: #555555;
  font-size: 12px;
}
#newepub-line-size-input {
  display: block;
  box-sizing: border-box;
  width: 100%;
  height: 32px;
  margin: 0;
  padding: 0 8px;
  border: 1px solid rgba(0, 0, 0, 0.3);
  outline: none;
  background: #ffffff;
  color: #242424;
  font: inherit;
  font-size: 14px;
}
#newepub-line-size-input:focus { border-color: #555555; }
#newepub-line-size-error {
  min-height: 16px;
  margin-top: 6px;
  color: #a03030;
  font-size: 11px;
}
#newepub-line-size-actions {
  display: flex;
  justify-content: flex-end;
  margin-top: 10px;
}
#newepub-line-size-dialog button {
  height: 28px;
  margin-left: 8px;
  padding: 0 12px;
  border: 1px solid rgba(0, 0, 0, 0.22);
  background: #efefef;
  color: #222222;
  font: inherit;
  font-size: 12px;
  cursor: pointer;
}
#newepub-line-size-dialog button:hover { background: #e0e0e0; }
#newepub-line-size-apply {
  border-color: #2f5f8f !important;
  background: #3b6ea5 !important;
  color: #ffffff !important;
}
#newepub-note-popover {
  display: none;
  position: fixed;
  right: 28px;
  bottom: 24px;
  z-index: 2147483644;
  box-sizing: border-box;
  width: 460px;
  max-width: calc(100% - 56px);
  max-height: 46vh;
  overflow-y: auto;
  padding: 10px 14px 14px;
  border: 1px solid rgba(0, 0, 0, 0.24);
  background: #fcfaf4;
  box-shadow: 0 10px 30px rgba(0, 0, 0, 0.26);
  color: #242424;
  font-family: ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
  font-size: 14px;
  line-height: 1.5;
}
#newepub-note-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 8px;
  padding-bottom: 6px;
  border-bottom: 1px solid rgba(0, 0, 0, 0.12);
  font-size: 12px;
  font-weight: 600;
  letter-spacing: 0.04em;
  text-transform: uppercase;
  color: #666666;
}
#newepub-note-actions { display: flex; align-items: center; gap: 6px; }
#newepub-note-popover button {
  height: 26px;
  padding: 0 8px;
  border: 1px solid rgba(0, 0, 0, 0.16);
  background: #f2f2f2;
  color: #222222;
  font: inherit;
  font-size: 12px;
  cursor: pointer;
}
#newepub-note-popover button:hover { background: #e4e4e4; }
#newepub-note-body { color: inherit; }
#newepub-find-case, #newepub-find-word { width: 30px !important; }
#newepub-find-case.is-active, #newepub-find-word.is-active {
  border-color: #a8a8a8;
  background: #e0e0e0;
  color: #111111;
}
.newepub-find-sep {
  display: inline-block;
  width: 1px;
  height: 18px;
  margin: 5px 4px 0;
  background: rgba(0, 0, 0, 0.12);
}
.newepub-word-mark {
  text-decoration: underline;
  text-decoration-thickness: 1.5px;
  text-underline-offset: 2px;
}
#newepub-menubar {
  position: fixed;
  top: 0;
  left: 0;
  right: 12px;
  z-index: 2147483646;
  display: flex;
  align-items: center;
  box-sizing: border-box;
  height: 30px;
  padding: 0 4px;
  border-bottom: 1px solid rgba(0, 0, 0, 0.18);
  background: #f2f2f2;
  color: #1f1f1f;
  font-family: ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
  font-size: 13px;
  line-height: 1;
  user-select: none;
}
#newepub-menubar button {
  display: inline-flex;
  align-items: center;
  box-sizing: border-box;
  height: 24px;
  margin: 0 1px;
  padding: 0 9px;
  border: 1px solid transparent;
  background: transparent;
  color: inherit;
  font: inherit;
  cursor: pointer;
}
#newepub-menubar button:hover,
#newepub-menubar button:focus-visible {
  border-color: rgba(0, 0, 0, 0.16);
  background: rgba(0, 0, 0, 0.07);
  outline: none;
}
#newepub-menu-file-popup,
#newepub-menu-recent-popup,
#newepub-menu-view-popup,
#newepub-menu-edit-popup {
  display: none;
  position: absolute;
  top: 27px;
  left: 4px;
  z-index: 2147483647;
  min-width: 236px;
  padding: 4px 0;
  border: 1px solid rgba(0, 0, 0, 0.34);
  background: #f7f7f7;
  box-shadow: 0 2px 4px rgba(0, 0, 0, 0.24);
}
#newepub-menu-file-popup { left: 84px; min-width: 190px; }
#newepub-menu-recent-popup {
  top: 64px;
  left: 268px;
  min-width: 380px;
  max-width: 560px;
  max-height: 80vh;
  overflow-y: auto;
}
#newepub-menu-edit-popup { left: 130px; min-width: 210px; }
#newepub-menu-view-popup { left: 172px; min-width: 236px; }
#newepub-menu-file-popup button,
#newepub-menu-view-popup button,
#newepub-menu-edit-popup button {
  display: flex;
  width: 100%;
  height: 25px;
  justify-content: space-between;
  margin: 0;
  padding: 0 20px 0 14px;
  border: 0;
  background: transparent;
  color: #1f1f1f;
  text-align: left;
}
.newepub-recent-row {
  display: flex;
  align-items: center;
  width: 100%;
}
#newepub-menu-recent-popup button {
  height: 32px;
  margin: 0;
  border: 0;
  background: transparent;
  color: #1f1f1f;
  font: inherit;
  cursor: pointer;
  text-align: left;
}
#newepub-menu-recent-popup .newepub-recent-open {
  display: block;
  flex: 1 1 0;
  min-width: 0;
  padding: 0 10px 0 14px;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}
#newepub-menu-recent-popup .newepub-recent-delete {
  display: block;
  flex: 0 0 auto;
  width: auto;
  margin: 0 4px 0 0;
  padding: 0 10px;
  color: #9b2c2c;
  font-size: 12px;
}
#newepub-menu-file-popup button:hover,
#newepub-menu-view-popup button:hover,
#newepub-menu-edit-popup button:hover { background: rgba(0, 0, 0, 0.09); }
#newepub-menu-recent-popup .newepub-recent-open:hover { background: rgba(0, 0, 0, 0.09); }
#newepub-menu-recent-popup .newepub-recent-delete:hover {
  background: rgba(155, 44, 44, 0.12);
  color: #7a1f1f;
}
#newepub-menu-recent-popup .newepub-recent-delete.is-confirming {
  color: #b00020;
  font-weight: 600;
}
#newepub-menu-recent-empty {
  display: none;
  height: 32px;
  padding: 0 16px;
  color: #777777;
  font-size: 13px;
  line-height: 32px;
  white-space: nowrap;
}
.newepub-menu-submenu-arrow {
  margin-left: 28px;
  color: #6f6f6f;
  font-size: 13px;
}
#newepub-menubar button:disabled {
  opacity: 0.35;
  cursor: default;
}
#newepub-menubar button:disabled:hover {
  border-color: transparent;
  background: transparent;
}
.newepub-menu-vsep {
  display: inline-block;
  width: 1px;
  height: 18px;
  margin: 0 5px;
  background: rgba(0, 0, 0, 0.16);
}
#newepub-menu-dark.is-active,
#newepub-menu-force-dark.is-active,
#newepub-menu-fullscreen.is-active { color: #111111; font-weight: 600; }
.newepub-menu-shortcut {
  margin-left: 28px;
  color: #6f6f6f;
  font-size: 12px;
}
.newepub-menu-sep {
  display: block;
  height: 1px;
  margin: 4px 8px;
  background: rgba(0, 0, 0, 0.16);
}
body[data-newepub-book="true"] section[data-newepub-cover-chapter="true"] {
  position: static !important;
  inset: auto !important;
  float: none !important;
  height: auto !important;
  min-height: 0 !important;
  max-height: none !important;
  transform: none !important;
  overflow: visible !important;
}
body[data-newepub-book="true"] section[data-newepub-cover-chapter="true"] div,
body[data-newepub-book="true"] section[data-newepub-cover-chapter="true"] p,
body[data-newepub-book="true"] section[data-newepub-cover-chapter="true"] figure,
body[data-newepub-book="true"] section[data-newepub-cover-chapter="true"] a {
  position: static !important;
  inset: auto !important;
  float: none !important;
  height: auto !important;
  min-height: 0 !important;
  max-height: none !important;
  transform: none !important;
}
body[data-newepub-book="true"] section[data-newepub-chapter]
  img[data-newepub-cover="true"] {
  display: block !important;
  position: static !important;
  top: auto !important;
  right: auto !important;
  bottom: auto !important;
  left: auto !important;
  inset: auto !important;
  float: none !important;
  transform: none !important;
  z-index: auto !important;
  box-sizing: border-box !important;
  width: 420px !important;
  max-width: 100% !important;
  height: auto !important;
  max-height: none !important;
  margin: 0 auto 24px !important;
}
html.newepub-dark,
html.newepub-dark body[data-newepub-book="true"] {
  background-color: #1c1c1c !important;
  color: #d8d8d8 !important;
}
html.newepub-dark section[data-newepub-chapter] {
  filter: invert(1) hue-rotate(180deg);
}
html.newepub-dark section[data-newepub-chapter] img,
html.newepub-dark section[data-newepub-chapter] svg {
  filter: invert(1) hue-rotate(180deg);
}
html.newepub-dark.newepub-force-dark-text body[data-newepub-book="true"] section[data-newepub-chapter] {
  background-color: transparent !important;
  color: #d8d8d8 !important;
  filter: none !important;
}
html.newepub-dark.newepub-force-dark-text body[data-newepub-book="true"] section[data-newepub-chapter] img,
html.newepub-dark.newepub-force-dark-text body[data-newepub-book="true"] section[data-newepub-chapter] svg {
  filter: none !important;
}
html.newepub-dark.newepub-force-dark-text body[data-newepub-book="true"] section[data-newepub-chapter] * {
  background-color: transparent !important;
  border-color: #666666 !important;
  color: #d8d8d8 !important;
}
html.newepub-dark.newepub-force-dark-text body[data-newepub-book="true"] section[data-newepub-chapter] a {
  color: #f0f0f0 !important;
}
html.newepub-dark.newepub-force-dark-text body[data-newepub-book="true"] section[data-newepub-chapter] pre,
html.newepub-dark.newepub-force-dark-text body[data-newepub-book="true"] section[data-newepub-chapter] code,
html.newepub-dark.newepub-force-dark-text body[data-newepub-book="true"] section[data-newepub-chapter] blockquote,
html.newepub-dark.newepub-force-dark-text body[data-newepub-book="true"] section[data-newepub-chapter] table,
html.newepub-dark.newepub-force-dark-text body[data-newepub-book="true"] section[data-newepub-chapter] th,
html.newepub-dark.newepub-force-dark-text body[data-newepub-book="true"] section[data-newepub-chapter] td {
  background-color: #262626 !important;
}
html.newepub-dark.newepub-force-dark-text body[data-newepub-book="true"] section[data-newepub-chapter] svg text {
  fill: #d8d8d8 !important;
}
html.newepub-dark #newepub-menubar {
  border-bottom-color: rgba(0, 0, 0, 0.8);
  background: #2d2d2d;
  color: #e6e6e6;
}
html.newepub-dark #newepub-menubar button:hover,
html.newepub-dark #newepub-menubar button:focus-visible {
  border-color: rgba(255, 255, 255, 0.18);
  background: rgba(255, 255, 255, 0.1);
}
html.newepub-dark #newepub-menu-file-popup,
html.newepub-dark #newepub-menu-recent-popup,
html.newepub-dark #newepub-menu-view-popup,
html.newepub-dark #newepub-menu-edit-popup {
  border-color: rgba(0, 0, 0, 0.8);
  background: #303030;
  box-shadow: 0 2px 4px rgba(0, 0, 0, 0.5);
}
html.newepub-dark #newepub-menu-file-popup button,
html.newepub-dark #newepub-menu-view-popup button,
html.newepub-dark #newepub-menu-edit-popup button { color: #e6e6e6; }
html.newepub-dark #newepub-menu-recent-popup button { color: #e6e6e6; }
html.newepub-dark #newepub-menu-file-popup button:hover,
html.newepub-dark #newepub-menu-view-popup button:hover,
html.newepub-dark #newepub-menu-edit-popup button:hover { background: rgba(255, 255, 255, 0.1); }
html.newepub-dark #newepub-menu-recent-popup .newepub-recent-open:hover {
  background: rgba(255, 255, 255, 0.1);
}
html.newepub-dark #newepub-menu-recent-popup .newepub-recent-delete { color: #ff9b9b; }
html.newepub-dark #newepub-menu-recent-popup .newepub-recent-delete:hover {
  background: rgba(255, 100, 100, 0.16);
  color: #ffc0c0;
}
html.newepub-dark #newepub-menu-recent-popup .newepub-recent-delete.is-confirming {
  color: #ffd0d0;
}
html.newepub-dark #newepub-menu-recent-empty { color: #a0a0a0; }
html.newepub-dark #newepub-menu-dark.is-active,
html.newepub-dark #newepub-menu-force-dark.is-active,
html.newepub-dark #newepub-menu-fullscreen.is-active { color: #ffffff; }
html.newepub-dark .newepub-menu-shortcut { color: #a0a0a0; }
html.newepub-dark .newepub-menu-submenu-arrow { color: #a0a0a0; }
html.newepub-dark .newepub-menu-sep { background: rgba(255, 255, 255, 0.16); }
html.newepub-dark .newepub-menu-vsep { background: rgba(255, 255, 255, 0.2); }
html.newepub-dark #newepub-menubar button:disabled:hover {
  border-color: transparent;
  background: transparent;
}
html.newepub-dark #newepub-find-bar {
  border-color: rgba(255, 255, 255, 0.16);
  background: #282828;
  color: #e6e6e6;
  box-shadow: 0 10px 30px rgba(0, 0, 0, 0.38);
}
html.newepub-dark #newepub-find-input { color: #e6e6e6; }
html.newepub-dark #newepub-find-count { color: #a8a8a8; }
html.newepub-dark #newepub-find-history-popup {
  border-color: rgba(255, 255, 255, 0.16);
  background: #282828;
  color: #e6e6e6;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.42);
}
html.newepub-dark #newepub-find-history-popup button { color: #e6e6e6; }
html.newepub-dark #newepub-find-history-popup button:hover { background: rgba(255, 255, 255, 0.1); }
html.newepub-dark #newepub-find-history-popup .newepub-find-history-delete { color: #ff9b9b; }
html.newepub-dark #newepub-find-history-popup .newepub-find-history-delete:hover {
  background: rgba(255, 100, 100, 0.16);
  color: #ffc0c0;
}
html.newepub-dark #newepub-find-history-popup .newepub-find-history-delete.is-confirming {
  color: #ffd0d0;
}
html.newepub-dark #newepub-find-history-empty { color: #9c9c9c; }
html.newepub-dark #newepub-selection-menu {
  border-color: rgba(255, 255, 255, 0.16);
  background: #282828;
  color: #e6e6e6;
  box-shadow: 0 6px 18px rgba(0, 0, 0, 0.42);
}
html.newepub-dark #newepub-selection-menu button { color: #e6e6e6; }
html.newepub-dark #newepub-selection-menu button:hover { background: rgba(255, 255, 255, 0.1); }
html.newepub-dark #newepub-line-size-dialog {
  border-color: rgba(255, 255, 255, 0.18);
  background: #2a2a2a;
  color: #e6e6e6;
  box-shadow: 0 12px 36px rgba(0, 0, 0, 0.55);
}
html.newepub-dark #newepub-line-size-label { color: #b8b8b8; }
html.newepub-dark #newepub-line-size-input {
  border-color: rgba(255, 255, 255, 0.24);
  background: #1e1e1e;
  color: #e6e6e6;
}
html.newepub-dark #newepub-line-size-dialog button {
  border-color: rgba(255, 255, 255, 0.2);
  background: #3a3a3a;
  color: #e6e6e6;
}
html.newepub-dark #newepub-line-size-dialog button:hover { background: #4a4a4a; }
html.newepub-dark #newepub-line-size-apply {
  border-color: #4a79a8 !important;
  background: #3b6ea5 !important;
  color: #ffffff !important;
}
html.newepub-dark #newepub-note-popover {
  border-color: rgba(255, 255, 255, 0.18);
  background: #2a2a2a;
  color: #e6e6e6;
  box-shadow: 0 10px 30px rgba(0, 0, 0, 0.5);
}
html.newepub-dark #newepub-note-header {
  border-bottom-color: rgba(255, 255, 255, 0.16);
  color: #b8b8b8;
}
html.newepub-dark #newepub-note-popover button {
  border-color: rgba(255, 255, 255, 0.18);
  background: #3a3a3a;
  color: #e6e6e6;
}
html.newepub-dark #newepub-note-popover button:hover { background: #4a4a4a; }
html.newepub-dark #newepub-find-bar button { color: #e6e6e6; }
html.newepub-dark #newepub-find-bar button:hover { background: rgba(255, 255, 255, 0.1); }
html.newepub-dark #newepub-find-case.is-active,
html.newepub-dark #newepub-find-word.is-active {
  border-color: #888888;
  background: #444444;
  color: #ffffff;
}
html.newepub-dark #newepub-scrollbar {
  border-left-color: rgba(255, 255, 255, 0.12);
  background: #242424;
}
html.newepub-dark #newepub-scrollbar-thumb { background: #707070; }
"#;

const SCROLLBAR_HTML: &str = concat!(
    r#"<div id="newepub-scrollbar" data-newepub-ui="scrollbar" aria-hidden="true">"#,
    r#"<div id="newepub-scrollbar-thumb"></div></div>"#,
    r#"<div id="newepub-autoscroll-indicator" data-newepub-ui="autoscroll" aria-hidden="true">"#,
    r#"<div id="newepub-autoscroll-dot"></div></div>"#,
    r#"<div id="newepub-find-bar" role="search" aria-label="Find in book">"#,
    r#"<input id="newepub-find-input" type="text" placeholder="Find in book" autocomplete="off" autocapitalize="off" spellcheck="false" aria-label="Find in book">"#,
    r#"<span id="newepub-find-count" aria-live="polite"></span>"#,
    r#"<button id="newepub-find-cancel" type="button" title="Cancel search" aria-label="Cancel search">Cancel</button>"#,
    r#"<button id="newepub-find-history" type="button" title="Recent searches" aria-label="Recent searches"><svg viewBox="0 0 16 16" width="15" height="15" aria-hidden="true"><path d="M3.6 8a4.4 4.4 0 1 1 1.3 3.1 M3.1 3.2v2.5h2.5 M8 5.1v3.1l2 1.2" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg></button>"#,
    r#"<button id="newepub-find-prev" type="button" title="Previous match (Shift+Enter)" aria-label="Previous match">&#8593;</button>"#,
    r#"<button id="newepub-find-next" type="button" title="Next match (Enter)" aria-label="Next match">&#8595;</button>"#,
    r#"<span class="newepub-find-sep" aria-hidden="true"></span>"#,
    r#"<button id="newepub-find-case" class="newepub-find-toggle" type="button" title="Match case" aria-label="Match case" aria-pressed="false">Aa</button>"#,
    r#"<button id="newepub-find-word" class="newepub-find-toggle" type="button" title="Whole words" aria-label="Whole words" aria-pressed="false"><span class="newepub-word-mark">Ab</span></button>"#,
    r#"<span class="newepub-find-sep" aria-hidden="true"></span>"#,
    r#"<button id="newepub-find-close" type="button" title="Close find bar (Esc)" aria-label="Close find bar">&#215;</button>"#,
    r#"</div>"#,
    r#"<div id="newepub-find-history-popup" role="menu" aria-label="Recent searches"></div>"#,
    r#"<div id="newepub-selection-menu" role="menu" aria-label="Text selection">"#,
    r#"<button id="newepub-selection-copy" type="button" role="menuitem">Copy</button>"#,
    r#"</div>"#,
    r#"<div id="newepub-note-popover" role="dialog" aria-label="Footnote">"#,
    r#"<div id="newepub-note-header"><span>Note</span><span id="newepub-note-actions">"#,
    r#"<button id="newepub-note-back" type="button">Back to reference</button>"#,
    r#"<button id="newepub-note-close" type="button" title="Close note" aria-label="Close note">&#215;</button>"#,
    r#"</span></div><div id="newepub-note-body"></div></div>"#,
    r#"<div id="newepub-line-size-backdrop" aria-hidden="true"></div>"#,
    r#"<div id="newepub-line-size-dialog" role="dialog" aria-modal="true" aria-label="Line size">"#,
    r#"<div id="newepub-line-size-title">Line size</div>"#,
    r#"<label id="newepub-line-size-label" for="newepub-line-size-input">Characters per line</label>"#,
    r#"<input id="newepub-line-size-input" type="text" inputmode="numeric" autocomplete="off" spellcheck="false" aria-label="Characters per line">"#,
    r#"<div id="newepub-line-size-error" aria-live="polite"></div>"#,
    r#"<div id="newepub-line-size-actions">"#,
    r#"<button id="newepub-line-size-cancel" type="button">Cancel</button>"#,
    r#"<button id="newepub-line-size-apply" type="button">Apply</button>"#,
    r#"</div></div>"#,
);

/// Build one HTML page containing every spine document, and return its path.
///
/// Chapter CSS is merged into the single page's head, resource URLs are made
/// absolute so they resolve from the merged page, and each chapter is wrapped
/// in its own section. No scripts are included: Blitz renders the book as
/// static HTML/CSS, and reader interactions are provided by the Rust host.
pub fn write_single_page(book_dir: &Path, book: &Book) -> Result<PathBuf> {
    let mut merged_head = String::new();
    let mut merged_body = String::new();
    let mut seen_stylesheets = HashSet::new();
    let cover_marked = Rc::new(Cell::new(false));
    let cover_image_url = book
        .cover
        .image
        .as_ref()
        .and_then(|path| Url::from_file_path(book_dir.join(path)).ok());
    let has_cover_metadata = book.cover.image.is_some() || book.cover.page.is_some();

    for (index, chapter) in book.chapters.iter().enumerate() {
        let source_abs = book_dir.join(&chapter.source_path);
        let bytes = fs::read(&source_abs)
            .with_context(|| format!("reading chapter {}", chapter.source_path.display()))?;
        let source = String::from_utf8_lossy(&bytes);
        let base_url = Url::from_file_path(&source_abs).map_err(|_| {
            anyhow!(
                "cannot turn chapter path {} into a file URL",
                source_abs.display()
            )
        })?;
        let is_cover_page = book.cover.page.as_deref() == Some(chapter.source_path.as_path());
        let was_marked = cover_marked.get();
        let cover = CoverContext {
            image_url: cover_image_url.clone(),
            fallback_first_image: !has_cover_metadata,
            marked: Rc::clone(&cover_marked),
        };
        let prepared = prepare_chapter_html(&source, &base_url, Some(cover))
            .with_context(|| format!("preparing chapter {}", chapter.source_path.display()))?;
        let is_cover_chapter =
            is_cover_page || (has_cover_metadata && !was_marked && cover_marked.get());

        merged_head.push_str(&filter_head(&prepared.head, &mut seen_stylesheets));
        merged_head.push('\n');

        merged_body.push_str(&chapter_section_open(
            index,
            &prepared.body_open,
            is_cover_chapter,
        ));
        merged_body.push_str(&prepared.body);
        merged_body.push_str("\n</section>\n");
    }

    let mut menu_html = String::from(concat!(
        r#"<div id="newepub-menubar" role="menubar">"#,
        r#"<button id="newepub-history-back" type="button" role="menuitem" title="Back (Alt+Left)" aria-label="Back" disabled>&#8592;</button>"#,
        r#"<button id="newepub-history-forward" type="button" role="menuitem" title="Forward (Alt+Right)" aria-label="Forward" disabled>&#8594;</button>"#,
        r#"<span class="newepub-menu-vsep" aria-hidden="true"></span>"#,
        r#"<button id="newepub-menu-file" type="button" role="menuitem" aria-haspopup="true" aria-expanded="false">File</button>"#,
        r#"<div id="newepub-menu-file-popup" role="menu">"#,
        r#"<button id="newepub-menu-open" type="button" role="menuitem"><span>Open…</span><span class="newepub-menu-shortcut">Ctrl+O</span></button>"#,
        r#"<span class="newepub-menu-sep" aria-hidden="true"></span>"#,
        r#"<button id="newepub-menu-recent" type="button" role="menuitem" aria-haspopup="true" aria-expanded="false"><span>Recent</span><span class="newepub-menu-submenu-arrow" aria-hidden="true">&#8250;</span></button>"#,
        r#"</div>"#,
        r#"<div id="newepub-menu-recent-popup" role="menu" aria-label="Recent books">"#,
    ));
    for index in 0..MAX_RECENT_BOOKS {
        menu_html.push_str(&format!(
            r#"<div id="newepub-recent-row-{index}" class="newepub-recent-row" style="display:none"><button id="newepub-recent-book-{index}" class="newepub-recent-open" type="button" role="menuitem"></button><button id="newepub-recent-delete-{index}" class="newepub-recent-delete" type="button" title="Remove from recent">Delete</button></div>"#
        ));
    }
    menu_html.push_str(concat!(
        r#"<div id="newepub-menu-recent-empty" role="menuitem" aria-disabled="true">No recent books</div>"#,
        r#"</div>"#,
        r#"<button id="newepub-menu-edit" type="button" role="menuitem" aria-haspopup="true" aria-expanded="false">Edit</button>"#,
        r#"<div id="newepub-menu-edit-popup" role="menu">"#,
        r#"<button id="newepub-menu-find" type="button" role="menuitem"><span>Find in Book…</span><span class="newepub-menu-shortcut">Ctrl+F</span></button>"#,
        r#"</div>"#,
        r#"<button id="newepub-menu-view" type="button" role="menuitem" aria-haspopup="true" aria-expanded="false">View</button>"#,
        r#"<div id="newepub-menu-view-popup" role="menu">"#,
        r#"<button id="newepub-menu-fullscreen" type="button" role="menuitemcheckbox" aria-checked="false"><span id="newepub-menu-fullscreen-label">Fullscreen</span><span class="newepub-menu-shortcut">F11</span></button>"#,
        r#"<button id="newepub-menu-line-size" type="button" role="menuitem"><span>Line size…</span></button>"#,
        r#"<span class="newepub-menu-sep" aria-hidden="true"></span>"#,
        r#"<button id="newepub-menu-dark" type="button" role="menuitemcheckbox" aria-checked="false"><span id="newepub-menu-dark-label">Dark mode</span><span class="newepub-menu-shortcut">Ctrl+Shift+D</span></button>"#,
        r#"<button id="newepub-menu-force-dark" type="button" role="menuitemcheckbox" aria-checked="false"><span id="newepub-menu-force-dark-label">Force dark text</span></button>"#,
        r#"<span class="newepub-menu-sep" aria-hidden="true"></span>"#,
        r#"<button id="newepub-menu-zoom-in" type="button" role="menuitem"><span>Zoom in</span><span class="newepub-menu-shortcut">Ctrl++</span></button>"#,
        r#"<button id="newepub-menu-zoom-out" type="button" role="menuitem"><span>Zoom out</span><span class="newepub-menu-shortcut">Ctrl+-</span></button>"#,
        r#"<button id="newepub-menu-zoom-reset" type="button" role="menuitem"><span>Actual size</span><span class="newepub-menu-shortcut">Ctrl+0</span></button>"#,
        r#"</div>"#,
        r#"<span class="newepub-menu-vsep" aria-hidden="true"></span>"#,
        r#"<button id="newepub-menu-toc" type="button" role="menuitem" title="Go to table of contents" aria-label="Table of contents""#
    ));
    if book.toc_chapter.is_none() {
        menu_html.push_str(" disabled");
    }
    menu_html.push_str(">Contents</button></div>");
    let page = format!(
        "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n{CSP_META}\n<title>{title}</title>\n{merged_head}\n<style data-newepub-reader-base=\"true\">{READER_BASE_CSS}</style>\n</head>\n<body data-newepub-book=\"true\">\n{merged_body}\n{menu_html}\n{SCROLLBAR_HTML}\n</body>\n</html>\n",
        title = escape_html(&book.title),
    );

    let page_path = book_dir.join("reader.html");
    fs::write(&page_path, page)
        .with_context(|| format!("writing reading page {}", page_path.display()))?;
    Ok(page_path)
}

fn escape_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

static BASE_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<base\b[^>]*>").expect("valid base-tag regex"));
static LINK_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<link\b[^>]*>").expect("valid link-tag regex"));

/// Drop `<base>` elements (all resource URLs are already absolute) and remove
/// duplicate stylesheet links that different chapters share.
fn filter_head(head: &str, seen_stylesheets: &mut HashSet<String>) -> String {
    let without_base = BASE_TAG_RE.replace_all(head, "");
    LINK_TAG_RE
        .replace_all(&without_base, |caps: &Captures<'_>| {
            let tag = caps.get(0).map(|m| m.as_str()).unwrap_or("");
            let rel = attr_value(tag, "rel")
                .unwrap_or_default()
                .to_ascii_lowercase();
            let is_stylesheet = rel.split_whitespace().any(|part| part == "stylesheet");
            if is_stylesheet {
                if let Some(href) = attr_value(tag, "href") {
                    if !seen_stylesheets.insert(href) {
                        return String::new();
                    }
                }
            }
            tag.to_string()
        })
        .into_owned()
}

fn attr_value(tag: &str, name: &str) -> Option<String> {
    let pattern = format!(
        r#"(?is)\b{}\s*=\s*(?:"([^"]*)"|'([^']*)')"#,
        regex::escape(name)
    );
    let regex = Regex::new(&pattern).ok()?;
    let captures = regex.captures(tag)?;
    captures
        .get(1)
        .or_else(|| captures.get(2))
        .map(|value| value.as_str().to_string())
}

fn chapter_section_open(index: usize, body_open: &str, is_cover_chapter: bool) -> String {
    let mut class = String::from("np-chapter");
    if let Some(extra) = attr_value(body_open, "class") {
        let extra = extra.trim();
        if !extra.is_empty() {
            class.push(' ');
            class.push_str(extra);
        }
    }
    let mut attributes = format!(
        r#" id="newepub-chapter-{index}" class="{}" data-newepub-chapter="{}""#,
        class, index
    );
    if is_cover_chapter {
        attributes.push_str(r#" data-newepub-cover-chapter="true""#);
    }
    // Carry over body-level presentation hooks. Class-based rules still apply
    // to the section; `body.class` selectors cannot be rewritten without a full
    // CSS scoper and are intentionally left to the book's global body rules.
    for name in ["id", "style", "dir", "lang"] {
        if let Some(value) = attr_value(body_open, name) {
            attributes.push_str(&format!(r#" {name}="{value}""#));
        }
    }
    format!("<section{attributes}>")
}

/// Remove active content, make resource URLs absolute, and split a chapter
/// into its head content and body content.
static EMPTY_TITLE_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)<title\b([^>]*?)\s*/>"#).expect("valid title-tag regex"));

/// XHTML allows `<title/>`, but an HTML parser treats it as an unclosed
/// `<title>` start tag and hides the rest of the document inside it.
fn normalize_empty_title_tags(source: &str) -> std::borrow::Cow<'_, str> {
    if !source.contains("/>") {
        return std::borrow::Cow::Borrowed(source);
    }
    EMPTY_TITLE_TAG_RE.replace_all(source, |caps: &Captures<'_>| {
        let attributes = caps.get(1).map(|value| value.as_str()).unwrap_or("");
        format!("<title{attributes}></title>")
    })
}

fn prepare_chapter_html(
    source: &str,
    base_url: &Url,
    mut cover: Option<CoverContext>,
) -> Result<PreparedChapter> {
    let base = base_url.clone();
    let source = normalize_empty_title_tags(source);
    let rewritten = rewrite_str(
        &source,
        RewriteStrSettings::new()
            .append_element_content_handler(element!(
                "script, iframe, frame, frameset, applet, meta[http-equiv=\"refresh\" i]",
                |el| {
                    el.remove();
                    Ok(())
                }
            ))
            .append_element_content_handler(element!("*", move |el| {
                if el.tag_name().eq_ignore_ascii_case("img")
                    && let Some(cover) = cover.as_mut()
                    && !cover.marked.get()
                {
                    let image_matches = cover.image_url.as_ref().is_some_and(|expected| {
                        el.get_attribute("src")
                            .and_then(|src| resolve_reference(&src, &base))
                            .and_then(|absolute| Url::parse(&absolute).ok())
                            .is_some_and(|url| &url == expected)
                    });
                    if image_matches || cover.fallback_first_image {
                        cover.marked.set(true);
                        let _ = el.set_attribute("data-newepub-cover", "true");
                    }
                }

                let attributes: Vec<(String, String)> = el
                    .attributes()
                    .iter()
                    .map(|attribute| (attribute.name().to_string(), attribute.value().to_string()))
                    .collect();

                for (name, value) in attributes {
                    let lower_name = name.to_ascii_lowercase();
                    let lowered_value = value.trim_start().to_ascii_lowercase();
                    if lower_name.starts_with("on")
                        || lowered_value.starts_with("javascript:")
                        || lowered_value.starts_with("vbscript:")
                    {
                        el.remove_attribute(&name);
                        continue;
                    }

                    if lower_name == "style" {
                        let rewritten = rewrite_css_urls(&value, &base);
                        if rewritten != value {
                            let _ = el.set_attribute(&name, &rewritten);
                        }
                    } else if lower_name == "srcset" {
                        let rewritten = rewrite_srcset(&value, &base);
                        if rewritten != value {
                            let _ = el.set_attribute(&name, &rewritten);
                        }
                    } else if lower_name == "href"
                        || lower_name == "src"
                        || lower_name == "poster"
                        || lower_name == "data"
                        || lower_name == "xlink:href"
                    {
                        if let Some(absolute) = resolve_reference(&value, &base) {
                            if absolute != value {
                                let _ = el.set_attribute(&name, &absolute);
                            }
                        }
                    }
                }
                Ok(())
            })),
    )
    .map_err(|error| anyhow!("sanitizing chapter HTML: {error}"))?;

    let with_styles = rewrite_style_blocks(&rewritten, base_url);
    Ok(split_document(&with_styles))
}

fn split_document(html: &str) -> PreparedChapter {
    let head = match (
        find_open_tag(html, "head"),
        find_ci_from(html, "</head>", 0),
    ) {
        (Some((_, head_start)), Some(head_close)) if head_close >= head_start => {
            html[head_start..head_close].to_string()
        }
        _ => String::new(),
    };

    if let Some((body_start, body_content_start)) = find_open_tag(html, "body") {
        let body_open = html[body_start..body_content_start].to_string();
        let body_close = find_last_ci(html, "</body>")
            .filter(|close| *close >= body_content_start)
            .unwrap_or(html.len());
        PreparedChapter {
            head,
            body_open,
            body: html[body_content_start..body_close].to_string(),
        }
    } else {
        // A fragment without an explicit body element: treat it all as content.
        PreparedChapter {
            head,
            body_open: String::new(),
            body: html.to_string(),
        }
    }
}

fn resolve_reference(raw: &str, base: &Url) -> Option<String> {
    let value = raw.trim();
    if value.is_empty() || value.starts_with('#') {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("data:")
        || lower.starts_with("blob:")
        || lower.starts_with("about:")
        || lower.starts_with("javascript:")
        || lower.starts_with("vbscript:")
        || lower.starts_with("mailto:")
        || lower.starts_with("tel:")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("//")
    {
        return None;
    }
    base.join(value).ok().map(|url| url.to_string())
}

fn rewrite_srcset(value: &str, base: &Url) -> String {
    if value.to_ascii_lowercase().contains("data:") {
        return value.to_string();
    }
    value
        .split(',')
        .map(|candidate| {
            let leading_len = candidate.len() - candidate.trim_start().len();
            let leading = &candidate[..leading_len];
            let trimmed = &candidate[leading_len..];
            if trimmed.is_empty() {
                return candidate.to_string();
            }
            let split_at = trimmed
                .find(|ch: char| ch.is_whitespace())
                .unwrap_or(trimmed.len());
            let (url_part, descriptor) = trimmed.split_at(split_at);
            match resolve_reference(url_part, base) {
                Some(absolute) => format!("{leading}{absolute}{descriptor}"),
                None => candidate.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn find_ci_from(haystack: &str, needle: &str, from: usize) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let needle_bytes = needle.as_bytes();
    if from > haystack.len() || needle_bytes.is_empty() || needle_bytes.len() > haystack.len() {
        return None;
    }
    bytes[from..]
        .windows(needle_bytes.len())
        .position(|window| window.eq_ignore_ascii_case(needle_bytes))
        .map(|position| from + position)
}

fn find_last_ci(haystack: &str, needle: &str) -> Option<usize> {
    let needle_bytes = needle.as_bytes();
    if needle_bytes.is_empty() || needle_bytes.len() > haystack.len() {
        return None;
    }
    haystack
        .as_bytes()
        .windows(needle_bytes.len())
        .rposition(|window| window.eq_ignore_ascii_case(needle_bytes))
}

/// Find an opening tag such as `<body class="…">`; returns the byte range of
/// `<body …>` and the index immediately after its closing `>`.
fn find_open_tag(html: &str, tag_name: &str) -> Option<(usize, usize)> {
    let lower = html.to_ascii_lowercase();
    let needle = format!("<{tag_name}");
    let mut search_from = 0;
    while let Some(relative) = lower[search_from..].find(&needle) {
        let start = search_from + relative;
        let after_name = start + needle.len();
        match lower.as_bytes().get(after_name).copied() {
            Some(b'>') => return Some((start, after_name + 1)),
            Some(byte) if byte.is_ascii_whitespace() || byte == b'/' => {
                return lower[after_name..]
                    .find('>')
                    .map(|end| (start, after_name + end + 1));
            }
            _ => search_from = after_name,
        }
    }
    None
}

fn rewrite_style_blocks(html: &str, base: &Url) -> String {
    let lower = html.to_ascii_lowercase();
    let mut output = String::with_capacity(html.len() + 32);
    let mut cursor = 0;

    while cursor < html.len() {
        let Some(relative) = lower[cursor..].find("<style") else {
            break;
        };
        let tag_start = cursor + relative;
        let after_name = tag_start + "<style".len();
        let boundary_ok = lower
            .as_bytes()
            .get(after_name)
            .is_some_and(|byte| byte.is_ascii_whitespace() || *byte == b'>' || *byte == b'/');
        if !boundary_ok {
            output.push_str(&html[cursor..after_name]);
            cursor = after_name;
            continue;
        }
        let Some(open_end_rel) = lower[after_name..].find('>') else {
            break;
        };
        let content_start = after_name + open_end_rel + 1;
        let Some(close_rel) = lower[content_start..].find("</style") else {
            break;
        };
        let content_end = content_start + close_rel;

        output.push_str(&html[cursor..content_start]);
        output.push_str(&rewrite_css_urls(&html[content_start..content_end], base));
        cursor = content_end;
    }

    output.push_str(&html[cursor..]);
    output
}

/// Resolve relative `url(...)` and `@import "…"` references in CSS against
/// the chapter that owns the CSS.
fn rewrite_css_urls(css: &str, base: &Url) -> String {
    let lower = css.to_ascii_lowercase();
    let bytes = css.as_bytes();
    let mut output = String::with_capacity(css.len() + 32);
    let mut index = 0;

    while index < css.len() {
        let previous_is_ident = index > 0 && {
            let previous = bytes[index - 1];
            previous.is_ascii_alphanumeric() || previous == b'_' || previous == b'-'
        };

        if !previous_is_ident && lower[index..].starts_with("url(") {
            if let Some((value_start, value_end, close_end)) = parse_css_url(css, index + 4) {
                let raw = &css[value_start..value_end];
                if let Some(absolute) = resolve_reference(raw, base) {
                    output.push_str(&css[index..value_start]);
                    output.push_str(&absolute);
                    output.push_str(&css[value_end..close_end]);
                } else {
                    output.push_str(&css[index..close_end]);
                }
                index = close_end;
                continue;
            }
        }

        if !previous_is_ident && lower[index..].starts_with("@import") {
            let after_keyword = index + "@import".len();
            let mut value_start = after_keyword;
            while value_start < css.len() && bytes[value_start].is_ascii_whitespace() {
                value_start += 1;
            }
            if value_start < css.len()
                && (bytes[value_start] == b'"' || bytes[value_start] == b'\'')
            {
                let quote = bytes[value_start];
                if let Some(close_rel) = bytes[value_start + 1..]
                    .iter()
                    .position(|byte| *byte == quote)
                {
                    let value_end = value_start + 1 + close_rel;
                    let raw = &css[value_start + 1..value_end];
                    if let Some(absolute) = resolve_reference(raw, base) {
                        output.push_str(&css[index..=value_start]);
                        output.push_str(&absolute);
                        output.push(quote as char);
                        index = value_end + 1;
                        continue;
                    }
                }
            }
        }

        let ch = css[index..].chars().next().expect("index is in bounds");
        output.push(ch);
        index += ch.len_utf8();
    }

    output
}

/// Parse the contents of a `url(...)` function starting just after `(`.
/// Returns ranges for the unquoted value and the end of the whole function.
fn parse_css_url(css: &str, mut index: usize) -> Option<(usize, usize, usize)> {
    let bytes = css.as_bytes();
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    if index >= bytes.len() {
        return None;
    }

    if bytes[index] == b'"' || bytes[index] == b'\'' {
        let quote = bytes[index];
        let value_start = index + 1;
        let close_quote_rel = bytes[value_start..]
            .iter()
            .position(|byte| *byte == quote)?;
        let value_end = value_start + close_quote_rel;
        let mut after = value_end + 1;
        while after < bytes.len() && bytes[after].is_ascii_whitespace() {
            after += 1;
        }
        if bytes.get(after) == Some(&b')') {
            return Some((value_start, value_end, after + 1));
        }
        return None;
    }

    let close_paren_rel = bytes[index..].iter().position(|byte| *byte == b')')?;
    let close_paren = index + close_paren_rel;
    let mut value_end = close_paren;
    while value_end > index && bytes[value_end - 1].is_ascii_whitespace() {
        value_end -= 1;
    }
    Some((index, value_end, close_paren + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn resolves_archive_paths_without_escaping_root() {
        assert_eq!(
            normalize_archive_path(Path::new("OEBPS/Text"), "../Styles/book.css"),
            PathBuf::from("OEBPS/Styles/book.css")
        );
        assert_eq!(
            normalize_archive_path(Path::new("OEBPS"), "../../../../etc/passwd"),
            PathBuf::from("etc/passwd")
        );
        assert_eq!(
            normalize_archive_path(Path::new(""), "/OEBPS/Text/chapter%201.xhtml"),
            PathBuf::from("OEBPS/Text/chapter%201.xhtml")
        );
        assert_eq!(
            normalize_archive_path(Path::new(""), &decode_url_path("chapter%201.xhtml#top")),
            PathBuf::from("chapter 1.xhtml")
        );
    }

    #[test]
    fn rewrites_relative_css_urls_and_imports() {
        let base = Url::parse("file:///tmp/book/OEBPS/Text/chapter.xhtml").unwrap();
        let css = r#"
            @import "extra.css";
            @import url('../styles/more.css');
            body { background: url("../images/bg.png") no-repeat; }
            @font-face { font-family: X; src: url(../fonts/x.woff2) format("woff2"); }
            .inline { background-image: url(data:image/png;base64,AAAA); }
        "#;
        let rewritten = rewrite_css_urls(css, &base);
        assert!(rewritten.contains("@import \"file:///tmp/book/OEBPS/Text/extra.css\";"));
        assert!(rewritten.contains("url('file:///tmp/book/OEBPS/styles/more.css')"));
        assert!(rewritten.contains("url(\"file:///tmp/book/OEBPS/images/bg.png\")"));
        assert!(rewritten.contains("url(file:///tmp/book/OEBPS/fonts/x.woff2)"));
        assert!(rewritten.contains("url(data:image/png;base64,AAAA)"));
    }

    #[test]
    fn preparation_strips_active_content_and_absolutizes_resources() {
        let base = Url::parse("file:///tmp/book/OEBPS/Text/one.xhtml").unwrap();
        let source = r##"<!doctype html>
<html><head><title>T</title>
<meta http-equiv="refresh" content="0;url=https://example.com/"/>
<link rel="stylesheet" href="../styles/book.css"/>
<style>@font-face { src: url(../fonts/f.woff2); } p { background: url('../images/bg.png'); }</style>
<script src="evil.js"></script></head>
<body class="dark" style="background-image:url(../images/body.png)">
<p onclick="steal()" style="color:red">Safe text</p>
<img src="../images/pic.png" alt=""/>
<img src="../images/back.png" alt=""/>
<a href="chapter-2.xhtml#ledger">next</a>
<a href="#note">local</a>
<script>steal()</script>
</body></html>"##;
        let prepared = prepare_chapter_html(source, &base, None).unwrap();

        assert!(!prepared.head.contains("evil.js"));
        assert!(!prepared.head.contains("example.com"));
        assert!(
            prepared
                .head
                .contains("href=\"file:///tmp/book/OEBPS/styles/book.css\"")
        );
        assert!(
            prepared
                .head
                .contains("url(file:///tmp/book/OEBPS/fonts/f.woff2)")
        );
        assert!(
            prepared
                .head
                .contains("url('file:///tmp/book/OEBPS/images/bg.png')")
        );
        assert!(!prepared.body.contains("steal()"));
        assert!(!prepared.body.contains("onclick"));
        assert!(prepared.body.contains("style=\"color:red\""));
        assert!(
            prepared
                .body
                .contains("src=\"file:///tmp/book/OEBPS/images/pic.png\"")
        );
        assert!(
            prepared
                .body
                .contains("href=\"file:///tmp/book/OEBPS/Text/chapter-2.xhtml#ledger\"")
        );
        assert!(prepared.body.contains("href=\"#note\""));
        assert!(prepared.body.contains("Safe text"));
        assert!(prepared.body_open.contains("class=\"dark\""));
        assert!(
            prepared
                .body_open
                .contains("url(file:///tmp/book/OEBPS/images/body.png)")
        );
    }

    fn write_test_epub(path: &Path, second_chapter_linear: bool) {
        let file = File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let stored = zip::write::SimpleFileOptions::default();
        let method = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);

        zip.start_file("mimetype", stored).unwrap();
        zip.write_all(b"application/epub+zip").unwrap();
        zip.start_file("META-INF/container.xml", method).unwrap();
        zip.write_all(
            br#"<?xml version="1.0"?>
<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#,
        )
        .unwrap();
        let linear = if second_chapter_linear { "yes" } else { "no" };
        zip.start_file("OEBPS/content.opf", method).unwrap();
        zip.write_all(
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Test &amp; Book</dc:title></metadata>
  <manifest>
    <item id="css" href="Styles/book.css" media-type="text/css"/>
    <item id="cover" href="images/second.png" media-type="image/png" properties="cover-image"/>
    <item id="one" href="Text/one.xhtml" media-type="application/xhtml+xml"/>
    <item id="two" href="Text/two.xhtml" media-type="application/xhtml+xml"/>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
  </manifest>
  <spine>
    <itemref idref="one"/>
    <itemref idref="two" linear="{linear}"/>
  </spine>
</package>"#
            )
            .as_bytes(),
        )
        .unwrap();
        zip.start_file("OEBPS/Styles/book.css", method).unwrap();
        zip.write_all(b"body { font-family: serif; }").unwrap();
        zip.start_file("OEBPS/Text/one.xhtml", method).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>One</title>
<link rel="stylesheet" href="../Styles/book.css"/>
<style>p { color: #222; }</style></head>
<body class="opening"><h1>One</h1><p>Hello <em>reader</em>.</p><script>bad()</script></body></html>"#,
        )
        .unwrap();
        zip.start_file("OEBPS/Text/two.xhtml", method).unwrap();
        zip.write_all(
            br#"<html xmlns="http://www.w3.org/1999/xhtml"><head>
<link rel="stylesheet" href="../Styles/book.css"/></head>
<body><h1>Two</h1><img src="../images/second.png" alt=""/><p>Second chapter.</p></body></html>"#,
        )
        .unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn prepares_spine_and_skips_non_linear_items() {
        let temp = tempdir().unwrap();
        let epub_path = temp.path().join("book.epub");
        write_test_epub(&epub_path, false);
        let book_dir = temp.path().join("book");
        let book = prepare(&epub_path, &book_dir).unwrap();

        assert_eq!(book.title, "Test & Book");
        assert_eq!(book.chapters.len(), 1, "nav and linear=no must be excluded");
        assert_eq!(
            book.chapters[0].source_path,
            PathBuf::from("OEBPS/Text/one.xhtml")
        );
        assert!(book_dir.join("OEBPS/Styles/book.css").is_file());
    }

    #[test]
    fn includes_linear_second_item_in_order() {
        let temp = tempdir().unwrap();
        let epub_path = temp.path().join("book.epub");
        write_test_epub(&epub_path, true);
        let book_dir = temp.path().join("book");
        let book = prepare(&epub_path, &book_dir).unwrap();
        let paths: Vec<_> = book
            .chapters
            .iter()
            .map(|chapter| chapter.source_path.to_string_lossy().into_owned())
            .collect();
        assert_eq!(paths, ["OEBPS/Text/one.xhtml", "OEBPS/Text/two.xhtml"]);

        let page_path = write_single_page(&book_dir, &book).unwrap();
        let page = fs::read_to_string(page_path).unwrap();

        assert_eq!(page.matches("data-newepub-chapter=").count(), 2);
        assert_eq!(page.matches("<head>").count(), 1);
        assert_eq!(page.matches("<body").count(), 1);
        assert!(page.contains("Content-Security-Policy"));
        assert!(page.contains("<title>Test &amp; Book</title>"));
        assert!(page.contains("data-newepub-book=\"true\""));
        assert!(page.contains("class=\"np-chapter opening\""));
        assert!(page.contains("<h1>One</h1>"));
        assert!(page.contains("<h1>Two</h1>"));
        assert!(page.contains("Second chapter."));
        assert!(!page.contains("bad()"));
        assert!(!page.contains("<script"));
        assert!(!page.contains("<script>bad"));
        assert!(page.contains("id=\"newepub-scrollbar\""));
        assert!(page.contains("id=\"newepub-scrollbar-thumb\""));
        assert!(page.contains("id=\"newepub-autoscroll-indicator\""));
        assert!(page.contains("id=\"newepub-find-bar\""));
        assert!(page.contains("id=\"newepub-find-input\""));
        assert!(page.contains("id=\"newepub-find-history-popup\""));
        assert!(
            page.contains("id=\"newepub-find-history\" type=\"button\" title=\"Recent searches\"")
        );
        assert!(page.contains("<svg viewBox=\"0 0 16 16\""));
        assert!(page.contains("id=\"newepub-selection-menu\""));
        assert!(page.contains("id=\"newepub-selection-copy\""));
        assert!(!page.contains("id=\"newepub-selection-find\""));
        assert!(page.contains("id=\"newepub-note-popover\""));
        assert!(page.contains("id=\"newepub-note-back\""));
        assert!(page.contains("id=\"newepub-menubar\""));
        assert!(page.contains("id=\"newepub-menu-file\""));
        assert!(page.contains("id=\"newepub-menu-file-popup\""));
        assert!(page.contains("id=\"newepub-menu-open\""));
        assert!(page.contains("id=\"newepub-menu-recent\""));
        assert!(page.contains("id=\"newepub-menu-recent-popup\""));
        assert!(page.contains("id=\"newepub-menu-recent-empty\""));
        for index in 0..MAX_RECENT_BOOKS {
            assert!(page.contains(&format!("id=\"newepub-recent-row-{index}\"")));
            assert!(page.contains(&format!("id=\"newepub-recent-book-{index}\"")));
            assert!(page.contains(&format!("id=\"newepub-recent-delete-{index}\"")));
        }
        assert!(!page.contains(&format!("id=\"newepub-recent-book-{MAX_RECENT_BOOKS}\"")));
        assert!(page.contains("id=\"newepub-menu-view\""));
        assert!(page.contains("id=\"newepub-menu-edit\""));
        assert!(page.contains("id=\"newepub-menu-edit-popup\""));
        assert!(page.contains("id=\"newepub-menu-fullscreen\""));
        assert!(page.contains("id=\"newepub-menu-fullscreen-label\""));
        assert!(page.contains("id=\"newepub-menu-line-size\""));
        assert!(page.contains("id=\"newepub-line-size-dialog\""));
        assert!(page.contains("id=\"newepub-line-size-input\""));
        assert!(page.contains("id=\"newepub-menu-dark\""));
        assert!(page.contains("id=\"newepub-menu-force-dark\""));
        assert!(page.contains("id=\"newepub-menu-force-dark-label\""));
        assert!(page.contains("newepub-force-dark-text"));
        assert!(page.contains("filter: invert(1) hue-rotate(180deg);"));
        assert!(page.contains("id=\"newepub-menu-zoom-in\""));
        assert!(page.contains("id=\"newepub-menu-zoom-out\""));
        assert!(page.contains("id=\"newepub-menu-zoom-reset\""));
        assert!(page.contains("id=\"newepub-menu-find\""));
        assert!(page.contains("id=\"newepub-history-back\""));
        assert!(page.contains("id=\"newepub-history-forward\""));
        assert!(page.contains("id=\"newepub-menu-toc\""));
        assert!(page.contains("Ctrl+Shift+D"));
        assert!(!page.contains("border-radius"));
        let body = page.split("<body").nth(1).unwrap();
        assert_eq!(body.matches("data-newepub-cover=\"true\"").count(), 1);
        assert_eq!(
            body.matches("data-newepub-cover-chapter=\"true\"").count(),
            1
        );
        assert!(page.contains("width: 420px !important"));
        assert!(page.contains("position: static !important"));
        assert!(page.contains("margin: 0 auto 24px !important"));
        assert!(page.contains("html.newepub-dark"));
        assert_eq!(
            page.matches("href=\"file://").count(),
            1,
            "the shared stylesheet link must be deduplicated"
        );
        assert!(page.contains("section[data-newepub-chapter]"));
        assert!(!page.contains("max-width: 66ch"));
    }

    #[test]
    fn forced_dark_text_overrides_explicit_black_book_text() {
        use blitz_dom::DocumentConfig;
        use blitz_html::HtmlDocument;

        let html = format!(
            r##"<!doctype html><html class="newepub-dark newepub-force-dark-text"><head><style>
                p.book-text {{ color: rgb(0, 0, 0); background-color: rgb(255, 255, 255); }}
            </style><style>{READER_BASE_CSS}</style></head>
            <body data-newepub-book="true"><section data-newepub-chapter="0">
                <p id="black" class="book-text">Black text</p>
                <a id="link" href="#">TOC link</a>
            </section></body></html>"##,
        );
        let mut doc = HtmlDocument::from_html(
            &html,
            DocumentConfig {
                ua_stylesheets: vec![blitz_dom::UserAgentStylesheet::default_sheet()],
                ..Default::default()
            },
        );
        doc.resolve_at_time_origin();
        let black = doc.get_element_by_id("black").unwrap();
        let color = doc.resolved_style_value(black, "color");
        let background = doc.resolved_style_value(black, "background-color");
        assert_ne!(color, "rgb(0, 0, 0)");
        assert_ne!(background, "rgb(255, 255, 255)");
        let link = doc.get_element_by_id("link").unwrap();
        assert_ne!(doc.resolved_style_value(link, "color"), "rgb(0, 0, 0)");
    }

    #[test]
    fn self_closing_title_does_not_swallow_the_chapter() {
        let base = Url::parse("file:///tmp/book/OEBPS/Text/chapter.xhtml").unwrap();
        let source = r#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title/>
<link rel="stylesheet" href="../Styles/style.css"/></head><body><p>Visible text</p></body></html>"#;
        let prepared = prepare_chapter_html(source, &base, None).unwrap();
        assert!(prepared.head.contains("<title></title>"));
        assert!(
            prepared
                .head
                .contains("href=\"file:///tmp/book/OEBPS/Styles/style.css\"")
        );
        assert!(prepared.body.contains("Visible text"));
    }
}
