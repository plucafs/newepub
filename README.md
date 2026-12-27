# Newepub

Newepub is a Linux EPUB reader built on [Blitz](https://github.com/DioxusLabs/blitz), Vello, and winit. It renders a book as one continuous scrolling page, with the reader controls implemented in Rust around Blitz's static document.

```sh
cargo run -- samples/lantern.epub
```

The first build compiles Blitz and Stylo and takes a few minutes. A release build runs faster:

```sh
cargo run --release -- samples/lantern.epub
```

Without a file argument, Newepub opens a welcome screen with recent books and an Open button.

## Install and desktop integration

Install the AppImage and register Newepub as the default EPUB reader:

```sh
./scripts/install.sh
```

This builds the AppImage, places it at `~/.local/bin/newepub.AppImage`, installs the desktop entry and icon, refreshes the desktop database, and registers `application/epub+zip` through `xdg-mime`. Newepub then appears in file managers' Open With menus and handles `.epub` files by default.

The build needs `cargo-appimage` and `appimagetool`. To install the Rust helper:

```sh
cargo install cargo-appimage
```

To build the AppImage without installing it:

```sh
./scripts/build-appimage.sh
```

This runs `cargo appimage`, then repackages the AppDir with an `AppRun` that preserves `XDG_DATA_DIRS` and the bundled library path.

`./scripts/install.sh --appimage path/to/newepub.AppImage` installs an existing build. Use `--prefix DIR` for another install prefix or `--uninstall` to remove the integration.

## Features

- Opens an EPUB from the command line, or shows the welcome screen with recent books. Opening a file shows a loading window while the book is prepared in the background. Recent books open in the same window, and recent lists stay in sync across open windows.
- Merges the linear spine into one scrolling page and keeps the book's XHTML, CSS, fonts, images, and SVG. The first cover image gets a fixed width and keeps its aspect ratio.
- Whole-book find with `Ctrl+F`: search as you type, match counts, previous and next controls, match case, whole word, cancel, recent searches, and search history.
- Menus for File, Edit, and View. File has Open and Recent. Edit has Find. View has Fullscreen, Line size, Dark mode, and zoom controls.
- Zoom from the menu, `Ctrl++`, `Ctrl+-`, `Ctrl+0`, `Ctrl` plus the mouse wheel, or pinch gestures. The zoom level is saved globally.
- Dark mode from the View menu or `Ctrl+Shift+D`, saved globally.
- Reading history with Back and Forward buttons and `Alt+Left` / `Alt+Right`. Each book's scroll position is saved and restored.
- Line-length setting under View, saved globally and set to 66 characters by default.
- In-book links, table-of-contents jumps, footnotes, endnotes, and citation links. Fragment targets are scrolled below the menu bar. HTTP and HTTPS links open in the default browser.
- Text selection with the left button: drag, double-click for a word, triple-click for a paragraph, quadruple-click for a chapter, `Shift+click`, `Ctrl+A`, and `Ctrl+C`. The context menu can copy text or search for it.
- Middle-button autoscroll, touch tap navigation, fullscreen, and distraction-free mode.

## Limitations

- DRM-encrypted books are not supported.
- Only spine items with `linear="yes"` are part of the reading order.
- Merging chapters into one page means global `body` rules apply to the whole book. A chapter's `body` class, style, dir, and lang attributes are copied onto its section, so class rules such as `.dark` work. Selectors written specifically as `body.dark h1` will not match that section.
- IME composition is not fully wired up.
- Blitz does not execute page JavaScript. Reader interactions are handled by the Rust host, and EPUB scripts are removed.
- The vendored `blitz-paint` crate patches selection highlight colors for dark mode.

## Safety model

EPUB files are treated as untrusted input. On opening a book, Newepub:

1. Extracts the archive into a unique temporary directory and rejects paths that would escape it.
2. Removes `<script>`, `<iframe>`, frames, applets, meta-refresh, inline event handlers, and `javascript:` or `vbscript:` attribute values from every chapter.
3. Rewrites resource URLs to absolute paths while merging chapters, so stylesheets, fonts, images, and other assets still resolve after the move.
4. Adds a Content-Security-Policy that allows local and `data:` resources only.
5. Serves page resources through a local-only `NetProvider` that accepts `file:` and `data:` URLs. Network requests, forms, and other schemes are rejected.

No EPUB script runs in the page. The temporary directory is removed when the app exits.

## Layout

```text
src/
  main.rs              CLI entry point and loading/launch flow
  app/                 Application entry wrapper
  reader/              EPUB sessions, welcome page, generated reading page
  epub/                ZIP extraction, package/spine parsing, single-page merging
  positions.rs         Per-book scroll position storage
  settings.rs          Global preferences, recent books, recent searches
  renderer/
    mod.rs             Blitz host, window/event integration, loading, zoom, history
    menu.rs            Menu bar state and actions
    search.rs          Whole-book find and highlight management
    notes.rs           Footnote and endnote popovers
    selection.rs       Selection context menu (copy/find)
    text_selection.rs  Drag and multi-click text selection
    recent.rs          Shared recent-book row UI
    welcome.rs         Welcome-screen recent list
    line_size.rs       Reading line-length dialog
    loading.rs         Loading and error pages
vendor/
  blitz-paint/         Local patch for themed selection highlight colors
scripts/
  install.sh           AppImage build/install/uninstall and desktop integration
  build-appimage.sh    `cargo appimage` build with a custom AppRun
data/
  newepub.desktop      Desktop entry with EPUB MIME association
  newepub.png          AppImage and desktop icon
  newepub.svg          Scalable desktop icon
samples/
  lantern.epub         Small three-chapter sample book
```

## How the single page works

The Rust host extracts the EPUB and generates one `reader.html`:

- All chapter `<link>` stylesheets and `<style>` blocks are merged into the page head. Shared stylesheet links are deduplicated.
- Each chapter body becomes a `<section data-newepub-chapter="N">` in reading order. The original body's class, style, dir, and lang attributes are copied onto the section.
- Relative resource URLs become absolute `file://` URLs.
- The book title, cover chapter markers, and host UI markup are embedded in the page. No scripts are included.

Blitz lays out and paints that page in one native window. The Rust host handles menus, find, selection, footnotes, history, zoom, settings, and external links.

## Development

```sh
cargo fmt --check
cargo test
cargo clippy --all-targets
```

The tests cover EPUB parsing and merging, cover handling, settings persistence, search, menus, notes, recent books, welcome state, text selection, and zoom restore. They do not need screenshots or desktop automation.
