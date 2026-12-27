//! EPUB archive handling: extraction, package parsing, and chapter preparation.
//!
//! Nothing in this module knows about Servo, windows, or the reader UI. It turns
//! an EPUB file into extracted, script-free chapter documents on disk.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use lol_html::{RewriteStrSettings, element, rewrite_str};
use percent_encoding::percent_decode_str;
use roxmltree::Document;

/// One readable spine item after preparation.
#[derive(Debug, Clone)]
pub struct Chapter {
    /// Original archive path, relative to the extracted book directory.
    pub source_path: PathBuf,
    /// Sanitized HTML path, relative to the extracted book directory.
    pub served_path: PathBuf,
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

/// Extract `epub_path` into `book_dir`, parse its package document, and write
/// sanitized copies of every spine document beside the originals.
pub fn prepare(epub_path: &Path, book_dir: &Path, bridge_js: &str) -> Result<Book> {
    fs::create_dir_all(book_dir).with_context(|| format!("creating {}", book_dir.display()))?;
    extract_archive(epub_path, book_dir)?;

    let package_rel = find_package_document(book_dir)?;
    let book = parse_package(book_dir, &package_rel)?;

    for chapter in &book.chapters {
        let source_abs = book_dir.join(&chapter.source_path);
        let bytes = fs::read(&source_abs)
            .with_context(|| format!("reading chapter {}", chapter.source_path.display()))?;
        let source = String::from_utf8_lossy(&bytes);
        let sanitized = sanitize_chapter(&source, bridge_js)
            .with_context(|| format!("preparing chapter {}", chapter.source_path.display()))?;
        let served_abs = book_dir.join(&chapter.served_path);
        if let Some(parent) = served_abs.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&served_abs, sanitized)
            .with_context(|| format!("writing chapter {}", chapter.served_path.display()))?;
    }

    Ok(book)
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
        let served_path = served_path_for(&source_path);
        chapters.push(Chapter {
            source_path,
            served_path,
        });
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

fn served_path_for(source: &Path) -> PathBuf {
    let mut served = source.as_os_str().to_os_string();
    served.push(".reader.html");
    PathBuf::from(served)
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

const CHAPTER_CSP: &str = concat!(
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

/// Remove active content from a chapter and inject the trusted reader bridge.
///
/// The book's markup and styling are otherwise left to the browser engine. The
/// rewriter output is HTML (not XML) because EPUB XHTML is HTML5-compatible and
/// HTML parsing is forgiving of the variations found in real books.
pub fn sanitize_chapter(source: &str, bridge_js: &str) -> Result<String> {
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
            .append_element_content_handler(element!("*", |el| {
                let mut remove = Vec::new();
                for attribute in el.attributes() {
                    let name = attribute.name();
                    let lower_name = name.to_ascii_lowercase();
                    let value = attribute.value().trim_start().to_ascii_lowercase();
                    if lower_name.starts_with("on")
                        || value.starts_with("javascript:")
                        || value.starts_with("vbscript:")
                    {
                        remove.push(name.to_string());
                    }
                }
                for name in remove {
                    el.remove_attribute(&name);
                }
                Ok(())
            })),
    )
    .map_err(|error| anyhow!("sanitizing chapter HTML: {error}"))?;

    let with_meta = inject_after_open_tag(&rewritten, "head", CHAPTER_CSP)
        .or_else(|| inject_after_open_tag(&rewritten, "html", CHAPTER_CSP))
        .unwrap_or_else(|| inject_after_doctype(&rewritten, CHAPTER_CSP));

    // The bridge is source code we control; `</script` would terminate the
    // inline element early, so refuse to embed it if that sequence ever appears.
    if bridge_js.to_ascii_lowercase().contains("</script") {
        bail!("reader bridge contains a closing script tag");
    }
    let bridge = format!(r#"<script data-newepub-bridge="true">{bridge_js}</script>"#);

    Ok(
        match find_last_ascii_case_insensitive(&with_meta, "</body>") {
            Some(index) => format!("{}{}{}", &with_meta[..index], bridge, &with_meta[index..]),
            None => format!("{with_meta}{bridge}"),
        },
    )
}

fn find_last_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let needle_bytes = needle.as_bytes();
    if needle_bytes.is_empty() {
        return Some(haystack.len());
    }
    haystack
        .as_bytes()
        .windows(needle_bytes.len())
        .rposition(|window| window.eq_ignore_ascii_case(needle_bytes))
}

/// Find the end of an opening tag such as `<head>` or `<html lang="…">`.
fn find_open_tag_end(html: &str, tag_name: &str) -> Option<usize> {
    let lower = html.to_ascii_lowercase();
    let needle = format!("<{tag_name}");
    let mut search_from = 0;
    while let Some(relative) = lower[search_from..].find(&needle) {
        let start = search_from + relative;
        let after_name = start + needle.len();
        match lower.as_bytes().get(after_name).copied() {
            Some(b'>') => return Some(after_name + 1),
            Some(byte) if byte.is_ascii_whitespace() || byte == b'/' => {
                return lower[after_name..]
                    .find('>')
                    .map(|end| after_name + end + 1);
            }
            _ => search_from = after_name,
        }
    }
    None
}

fn inject_after_open_tag(html: &str, tag_name: &str, snippet: &str) -> Option<String> {
    let end = find_open_tag_end(html, tag_name)?;
    Some(format!("{}{}{}", &html[..end], snippet, &html[end..]))
}

fn inject_after_doctype(html: &str, snippet: &str) -> String {
    if html.trim_start().starts_with("<!doctype") {
        if let Some(end) = html.find('>') {
            let insert_at = end + 1;
            return format!("{}{}{}", &html[..insert_at], snippet, &html[insert_at..]);
        }
    }
    format!("{snippet}{html}")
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
    fn sanitizer_strips_scripts_handlers_and_injects_bridge() {
        let source = r#"<!doctype html>
<html><head><title>T</title><meta http-equiv="refresh" content="0;url=https://example.com/"/><script src="evil.js"></script></head>
<body onload="steal()">
<p onclick="steal()" style="color:red">Safe text</p>
<a href="javascript:steal()">bad</a>
<script>steal()</script>
</body></html>"#;
        let output = sanitize_chapter(source, "window.bridge = true;").unwrap();
        assert!(!output.contains("evil.js"));
        assert!(!output.contains("example.com"));
        assert!(!output.contains("steal()"));
        assert!(!output.contains("javascript:"));
        assert!(output.contains("style=\"color:red\""));
        assert!(output.contains("Safe text"));
        assert!(output.contains("Content-Security-Policy"));
        assert!(output.contains("data-newepub-bridge"));
        assert!(!output.contains("onload="));
        assert!(!output.contains("onclick="));
    }

    #[test]
    fn sanitizer_keeps_doctype_before_meta_when_head_is_missing() {
        let output = sanitize_chapter("<!doctype html><p>Hello</p>", "bridge();").unwrap();
        let doctype = output.to_ascii_lowercase().find("<!doctype html>").unwrap();
        let meta = output
            .to_ascii_lowercase()
            .find("content-security-policy")
            .unwrap();
        assert!(doctype < meta);
        assert!(output.ends_with("<script data-newepub-bridge=\"true\">bridge();</script>"));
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
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Test Book</dc:title></metadata>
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
<link rel="stylesheet" href="../Styles/book.css"/></head>
<body><h1>One</h1><p>Hello <em>reader</em>.</p><script>bad()</script></body></html>"#,
        )
        .unwrap();
        zip.start_file("OEBPS/Text/two.xhtml", method).unwrap();
        zip.write_all(
            br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><h1>Two</h1></body></html>"#,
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
        let book = prepare(&epub_path, &book_dir, "bridge();").unwrap();

        assert_eq!(book.title, "Test Book");
        assert_eq!(book.chapters.len(), 1, "nav and linear=no must be excluded");
        assert_eq!(
            book.chapters[0].source_path,
            PathBuf::from("OEBPS/Text/one.xhtml")
        );
        assert_eq!(
            book.chapters[0].served_path,
            PathBuf::from("OEBPS/Text/one.xhtml.reader.html")
        );
        let served = fs::read_to_string(book_dir.join(&book.chapters[0].served_path)).unwrap();
        assert!(served.contains("Hello <em>reader</em>."));
        assert!(!served.contains("bad()"));
        assert!(served.contains("<link rel=\"stylesheet\""));
        assert!(book_dir.join("OEBPS/Styles/book.css").is_file());
    }

    #[test]
    fn includes_linear_second_item_in_order() {
        let temp = tempdir().unwrap();
        let epub_path = temp.path().join("book.epub");
        write_test_epub(&epub_path, true);
        let book = prepare(&epub_path, &temp.path().join("book"), "bridge();").unwrap();
        let paths: Vec<_> = book
            .chapters
            .iter()
            .map(|chapter| chapter.source_path.to_string_lossy().into_owned())
            .collect();
        assert_eq!(paths, ["OEBPS/Text/one.xhtml", "OEBPS/Text/two.xhtml"]);
    }
}
