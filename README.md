# Newepub

A native Linux EPUB reader built around [Servo](https://servo.org): fast opening, faithful HTML/CSS rendering, and Firefox-style find across a whole book in one continuous page.

```sh
cargo run -- samples/lantern.epub
```

The first build compiles Servo and takes several minutes. A release build is faster at runtime:

```sh
cargo run --release -- samples/lantern.epub
```

## Install and desktop integration

Newepub can be packaged as an AppImage with `cargo appimage` and registered as the default EPUB handler:

```sh
./scripts/install.sh
```

The script builds the AppImage, installs it under `~/.local/bin/newepub.AppImage`, installs the `.desktop` entry and icon, refreshes the desktop database, and registers `application/epub+zip` with `xdg-mime`. This also makes Newepub appear in file managers' **Open With** menus.

Prerequisites are `cargo-appimage` and `appimagetool`:

```sh
cargo install cargo-appimage
```

To build the AppImage without installing it:

```sh
./scripts/build-appimage.sh
```

This runs `cargo appimage`, then repackages the AppDir with an `AppRun` that preserves the host's `XDG_DATA_DIRS` and bundled library path.

Use `./scripts/install.sh --appimage path/to/newepub.AppImage` to install an existing build, `--prefix DIR` for another install prefix, or `--uninstall` to remove the integration.

## What it does

- Opens an EPUB passed on the command line, parses its container/package/spine, and merges every reading-order chapter into **one continuous reading page**.
- Renders the book with the original XHTML, CSS, fonts, images, and SVG through Servo. Chapter content is not paginated into separate pages or frames.
- Clicking **Ctrl+F** opens a Firefox-style find bar that searches the **entire book**:
  - search as you type, with `N of M` results across all chapters;
  - Enter moves to the next match; Shift+Enter moves to the previous match;
  - all matches are highlighted, with the current match distinct;
  - match-case and whole-word toggles;
  - wraps around at the end and scrolls to the active match;
  - Esc closes the bar and removes every highlight.
- Toolbar previous/next buttons jump between chapters inside the same page; the chapter indicator follows your scroll position.
- Cross-chapter links, footnote links, and fragment links move within the merged book. External links do not leave the reader.
- **File → Open** (`Ctrl+O`) opens the native file picker filtered to EPUB files and validates the `.epub` extension.
- Closes cleanly when the window is closed.

## Scope and current limitations

- Bookmarks, fullscreen, reading-position persistence, a file picker, and a library view are not implemented.
- DRM-encrypted books are not supported.
- IME composition is not wired up yet, so composed text entry (for example CJK input) is limited.
- Only `linear="yes"` spine items are part of the reading order.
- Merging chapters into one page means global `body` rules apply to the whole book. A chapter's `body` class/style/dir/lang are copied onto its chapter section, so class rules such as `.dark` work, but selectors written specifically as `body.dark h1` will not match that section. Rewriting all CSS selectors would risk changing the book's styling more than it preserves.
- Servo 0.9's `Range.getClientRects()` returns whole text-node boxes for partial text ranges, so highlights wrap matches in layout-neutral custom inline elements rather than using selection overlay rectangles. The wrappers are removed and text nodes normalized when the search changes or closes.

## Safety model

EPUB files are untrusted input. On opening a book, Newepub:

1. Extracts the archive into a unique temporary directory without allowing path traversal.
2. Removes `<script>`, `<iframe>`, frames, applets, meta-refresh, inline event handlers, and `javascript:`/`vbscript:` attribute values from every chapter.
3. Makes resource URLs absolute while merging the chapters, so stylesheets, fonts, images, and other assets still resolve after moving content into one page.
4. Adds a Content-Security-Policy that permits only local stylesheets/images/fonts and the reader's own inline script. Network fetches, frames, objects, and form submissions are blocked.

No script from the EPUB runs. The only script in the book page is Newepub's own reader script; it draws the toolbar and find bar in a shadow root, highlights search matches, and routes links. The temporary directory is removed when the app exits.

## Layout

```text
src/
  main.rs          CLI entry point and process exit
  app/             winit window, Servo event dispatch, keyboard/mouse translation
  renderer/        Servo embedding (one window, one WebView, no framework)
  reader/          Reading session, generated page, reader script inclusion
  epub/            ZIP extraction, package/spine parsing, single-page merging
ui/
  reader.js        Toolbar, chapter navigation, whole-book find, highlights, links
samples/
  lantern.epub     Small three-chapter sample book for manual testing
```

## How the single page works

The Rust host extracts the EPUB and generates one `reader.html`:

- all chapter `<link>` stylesheets and `<style>` blocks are merged into the page head (shared stylesheet links are deduplicated);
- each chapter body becomes a `<section data-newepub-chapter="N">` in reading order, carrying the original body's class/style/dir/lang hooks;
- relative resources become absolute `file://` URLs;
- the book title, chapter list, and the reader script are embedded at the end of the page.

The reader script then runs directly in that page. There is no iframe and no message bridge, so find operates on the same DOM the reader sees and covers the whole book. Highlights are wrapped matches with inline `!important` styles, and wrapping is constrained within each block container so it cannot disturb page layout across paragraphs.

## Development

```sh
cargo fmt --check
cargo test
cargo clippy --all-targets
```

A small in-window self-test exercises the real Servo page end to end: Ctrl+F, live input, Enter / Shift+Enter advancement, highlight wrappers, cross-chapter search and scrolling, zero results, and Escape cleanup. It prints a JSON report and exits:

```sh
NEWEPUB_SELFTEST=1 cargo run -- samples/lantern.epub
```

It requires a working window backend but needs no mouse or screenshot tooling.

Servo embedding uses `servo = 0.9.0` with `winit = 0.30`. On Linux the application needs the usual window-system/GL libraries used by winit and Servo; it does not use GTK, Qt, or WebKit.
