# Newepub

A native Linux EPUB reader built around [Servo](https://servo.org): fast opening, faithful HTML/CSS rendering, and Firefox-style find.

```sh
cargo run -- samples/lantern.epub
```

The first build compiles Servo and takes a while. A release build is much faster at runtime:

```sh
cargo run --release -- samples/lantern.epub
```

## What it does

- Opens an EPUB passed on the command line, parses its container/package/spine, and shows the first reading-order chapter.
- Renders every chapter with the original XHTML, CSS, fonts, images, and SVG through Servo.
- Keeps each chapter in its own document inside one reader window, so book CSS cannot leak into other chapters or into the reader controls.
- Navigates chapters with the toolbar, PageUp/PageDown, Home/End, or links inside the book.
- Provides Firefox-style find with **Ctrl+F**:
  - search as you type, with `N of M` results;
  - Enter / Shift+Enter (or the arrow buttons) for next / previous;
  - all matches highlighted, with the active match distinct;
  - match-case and whole-word toggles;
  - wrap-around and automatic scrolling to the active match;
  - Esc closes the bar and clears highlights.
- Closes cleanly when the window is closed.

## Scope

- Find currently searches the **current chapter**. Searching across all chapters is not implemented yet.
- Bookmarks, fullscreen, reading-position persistence, a file picker, and a library view are not implemented.
- DRM-encrypted books are not supported.
- IME composition is not wired up yet, so composed text entry (for example CJK input) is limited.
- Only `linear="yes"` spine items are part of the reading order.

## Safety model

EPUB files are untrusted input. On opening a book, Newepub:

1. Extracts the archive into a unique temporary directory without allowing path traversal.
2. Removes `<script>`, `<iframe>`, frames, applets, inline event handlers, and `javascript:`/`vbscript:` attribute values from every chapter.
3. Serves sanitized copies of chapters mixed with the book's original stylesheets, images, fonts, and other assets.
4. Adds a Content-Security-Policy that permits only local stylesheets/images/fonts and the reader's own injected bridge script. Network fetches, frames, objects, and form submissions are blocked.

The bridge is the only script that runs inside a chapter. It draws find highlights in an overlay instead of changing the book's DOM or layout, and it forwards cross-chapter link clicks to the reader shell. The temporary directory is removed when the app exits.

## Layout

```text
src/
  main.rs          CLI entry point and process exit
  app/             winit window, Servo event dispatch, keyboard/mouse translation
  renderer/        Servo embedding (one window, one WebView)
  reader/          Reader session, local shell assets, per-book configuration
  epub/            ZIP extraction, package/spine parsing, chapter sanitizing
ui/
  index.html       Reader toolbar / content frame / find bar
  reader.css       Reader chrome styling
  reader.js        Chapter navigation, find state, chapter bridge handling
  bridge.js        Injected chapter script: DOM text search and link bridge
samples/
  lantern.epub     Small three-chapter sample book for manual testing
```

## How rendering works

The reader UI is a local HTML page loaded into Servo. A single `<iframe>` fills the reading area and loads the current chapter's sanitized HTML from disk. Original relative resource URLs still resolve because the sanitized copy sits beside the original XHTML file.

The UI page and chapter document communicate with `postMessage`:

- chapter → UI: `ready`, cross-document `link`, `find-result`, `open-find`;
- UI → chapter: `find`, `find-step`, `find-clear`, `focus`.

Find text comes from the rendered chapter DOM, skips non-visible content, collapses HTML whitespace, and matches across inline elements. Highlight rectangles are measured from DOM `Range`s and painted in an overlay, so searching does not invalidate layouts or interfere with the book's own styling.

## Development

```sh
cargo fmt --check
cargo test
cargo clippy --all-targets
```

Servo embedding uses `servo = 0.9.0` and `winit = 0.30`. On Linux the application needs the usual window-system/GL libraries used by winit and Servo; it does not use GTK, Qt, or WebKit.
