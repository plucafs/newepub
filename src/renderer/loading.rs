//! Static loading and error pages shown while an EPUB opens.

use std::path::Path;

pub fn loading_html(path: &Path, dark: bool) -> String {
    let name = escaped_file_name(path);
    let body = format!(
        r#"<div id="newepub-loading" role="status" aria-live="polite"><div class="newepub-loading-spinner" aria-hidden="true"></div><div id="newepub-loading-title">Opening…</div><div id="newepub-loading-file">{name}</div></div>"#
    );
    page_html(&format!("Opening {name} — Newepub"), &body, dark)
}

pub fn error_html(path: &Path, message: &str, dark: bool) -> String {
    let name = escaped_file_name(path);
    let message = escape_html(message);
    let body = format!(
        r#"<div id="newepub-open-error" role="alert"><div id="newepub-open-error-title">Could not open this book</div><div id="newepub-open-error-file">{name}</div><div id="newepub-open-error-message">{message}</div><div id="newepub-open-error-hint">Close this window and try another book.</div></div>"#
    );
    page_html(&format!("Could not open {name} — Newepub"), &body, dark)
}

fn page_html(title: &str, body: &str, dark: bool) -> String {
    let html_class = if dark { r#" class="newepub-dark""# } else { "" };
    format!(
        r#"<!doctype html>
<html{html_class}>
<head>
<meta charset="utf-8">
<title>{title}</title>
<style>
html, body {{
  width: 100%;
  height: 100%;
  margin: 0;
}}
body {{
  display: flex;
  align-items: center;
  justify-content: center;
  background: #f2f2f2;
  color: #1f1f1f;
  font-family: ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
}}
#newepub-loading,
#newepub-open-error {{
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 12px;
  max-width: 72vw;
  text-align: center;
}}
.newepub-loading-spinner {{
  box-sizing: border-box;
  width: 34px;
  height: 34px;
  border: 3px solid rgba(0, 0, 0, 0.16);
  border-top-color: #3b6ea5;
  border-radius: 50%;
  animation: newepub-loading-spin 0.9s linear infinite;
}}
@keyframes newepub-loading-spin {{
  from {{ transform: rotate(0deg); }}
  to {{ transform: rotate(360deg); }}
}}
#newepub-loading-title,
#newepub-open-error-title {{
  font-size: 20px;
  font-weight: 600;
}}
#newepub-loading-file,
#newepub-open-error-file {{
  color: #606060;
  font-size: 14px;
  overflow-wrap: anywhere;
}}
#newepub-open-error-message {{
  max-width: 60ch;
  color: #9b2c2c;
  font-size: 13px;
  line-height: 1.45;
  overflow-wrap: anywhere;
}}
#newepub-open-error-hint {{
  color: #777777;
  font-size: 12px;
}}
html.newepub-dark body {{
  background: #1c1c1c;
  color: #d8d8d8;
}}
html.newepub-dark .newepub-loading-spinner {{
  border-color: rgba(255, 255, 255, 0.18);
  border-top-color: #7aa7d6;
}}
html.newepub-dark #newepub-loading-file,
html.newepub-dark #newepub-open-error-hint {{
  color: #a8a8a8;
}}
html.newepub-dark #newepub-open-error-message {{ color: #ff9b9b; }}
</style>
</head>
<body>
{body}
</body>
</html>
"#
    )
}

fn escaped_file_name(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    escape_html(&name)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_escaped_loading_and_error_pages() {
        let path = Path::new("/books/A & B <sample>.epub");
        let loading = loading_html(path, false);
        assert!(loading.contains("A &amp; B &lt;sample&gt;.epub"));
        assert!(loading.contains("Opening…"));
        assert!(loading.contains("newepub-loading-spinner"));
        assert!(!loading.contains("<script"));

        let dark_error = error_html(path, "not a valid <EPUB>", true);
        assert!(dark_error.contains("class=\"newepub-dark\""));
        assert!(dark_error.contains("not a valid &lt;EPUB&gt;"));
        assert!(dark_error.contains("Could not open this book"));
    }
}
