//! EPUB archive handling: extraction, package parsing, and preparation of a
//! single, continuous reading page.
//!
//! Nothing in this module knows about Servo, windows, or the reader UI. It turns
//! an EPUB file into extracted book assets plus one generated HTML page that
//! contains every spine document in reading order.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{Context, Result, anyhow, bail};
use lol_html::{RewriteStrSettings, element, rewrite_str};
use percent_encoding::percent_decode_str;
use regex::{Captures, Regex};
use roxmltree::Document;
use url::Url;

/// One readable spine item.
#[derive(Debug, Clone)]
pub struct Chapter {
    /// Original archive path, relative to the extracted book directory.
    pub source_path: PathBuf,
}

/// Metadata and reading order extracted from an EPUB package document.
#[derive(Debug, Clone)]
pub struct Book {
    pub title: String,
    pub chapters: Vec<Chapter>,
}

#[derive(Debug, Clone)]
struct ManifestItem {
    href: String,
    media_type: String,
}

#[derive(Debug)]
struct PreparedChapter {
    head: String,
    body_open: String,
    body: String,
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
            },
        );
    }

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

    Ok(Book { title, chapters })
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
  max-width: 66ch !important;
  margin-left: auto !important;
  margin-right: auto !important;
  padding-left: 24px !important;
  padding-right: 24px !important;
}
section[data-newepub-chapter] {
  display: block;
}
#newepub-scrollbar {
  position: fixed;
  top: 0;
  right: 0;
  bottom: 0;
  z-index: 2147483647;
  width: 12px;
  background: #eeeae2;
  border-left: 1px solid rgba(36, 33, 28, 0.14);
  pointer-events: none;
}
#newepub-scrollbar-thumb {
  position: absolute;
  top: 0;
  left: 2px;
  right: 2px;
  height: 32px;
  border-radius: 4px;
  background: #9a9387;
}
#newepub-autoscroll-indicator {
  display: none;
  position: fixed;
  width: 28px;
  height: 28px;
  margin-left: -14px;
  margin-top: -14px;
  border: 2px solid rgba(36, 33, 28, 0.55);
  border-radius: 14px;
  background: rgba(251, 250, 247, 0.88);
  box-shadow: 0 2px 8px rgba(20, 18, 14, 0.24);
  pointer-events: none;
  z-index: 2147483646;
}
#newepub-autoscroll-dot {
  position: absolute;
  top: 10px;
  left: 10px;
  width: 4px;
  height: 4px;
  border-radius: 2px;
  background: #5b544a;
}
"#;

const SCROLLBAR_HTML: &str = concat!(
    r#"<div id="newepub-scrollbar" data-newepub-ui="scrollbar" aria-hidden="true">"#,
    r#"<div id="newepub-scrollbar-thumb"></div></div>"#,
    r#"<div id="newepub-autoscroll-indicator" data-newepub-ui="autoscroll" aria-hidden="true">"#,
    r#"<div id="newepub-autoscroll-dot"></div></div>"#,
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
        let prepared = prepare_chapter_html(&source, &base_url)
            .with_context(|| format!("preparing chapter {}", chapter.source_path.display()))?;

        merged_head.push_str(&filter_head(&prepared.head, &mut seen_stylesheets));
        merged_head.push('\n');

        merged_body.push_str(&chapter_section_open(index, &prepared.body_open));
        merged_body.push_str(&prepared.body);
        merged_body.push_str("\n</section>\n");
    }

    let page = format!(
        "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n{CSP_META}\n<title>{title}</title>\n{merged_head}\n<style data-newepub-reader-base=\"true\">{READER_BASE_CSS}</style>\n</head>\n<body data-newepub-book=\"true\">\n{merged_body}\n{SCROLLBAR_HTML}\n</body>\n</html>\n",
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

fn chapter_section_open(index: usize, body_open: &str) -> String {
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
fn prepare_chapter_html(source: &str, base_url: &Url) -> Result<PreparedChapter> {
    let base = base_url.clone();
    let rewritten = rewrite_str(
        source,
        RewriteStrSettings::new()
            .append_element_content_handler(element!(
                "script, iframe, frame, frameset, applet, meta[http-equiv=\"refresh\" i]",
                |el| {
                    el.remove();
                    Ok(())
                }
            ))
            .append_element_content_handler(element!("*", move |el| {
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
<a href="chapter-2.xhtml#ledger">next</a>
<a href="#note">local</a>
<script>steal()</script>
</body></html>"##;
        let prepared = prepare_chapter_html(source, &base).unwrap();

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
<body><h1>Two</h1><p>Second chapter.</p></body></html>"#,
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
        assert_eq!(
            page.matches("href=\"file://").count(),
            1,
            "the shared stylesheet link must be deduplicated"
        );
        assert!(page.contains("section[data-newepub-chapter]"));
        assert!(page.contains("max-width: 66ch"));
    }
}
