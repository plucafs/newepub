# newepub

A simple EPUB reader for Linux, for readers who want to open a book, see its correct formatting, and return to the same scroll position later.

## Features

- Open an EPUB from the command line or the welcome screen with recent books
- One continuous scrolling page with the book's original XHTML, CSS, fonts, images, and SVG
- Scroll position saved per book and restored when you reopen it
- Back and Forward buttons and `Alt+Left` / `Alt+Right` for reading history
- Whole-book find with `Ctrl+F`, match case, whole word, and search history
- Table of contents, cross-chapter links, footnotes, endnotes, and citations
- Text selection with copy and search
- Zoom, dark mode, and line length settings saved globally

## Download

[Latest release](https://github.com/plucafs/newepub/releases)

Install the AppImage and register Newepub as the default EPUB reader:

```sh
./scripts/install.sh
```

## Development

```sh
cargo run --release -- samples/lantern.epub
```

```sh
cargo fmt --check
cargo test
cargo clippy --all-targets
```

## Credits

- [Blitz](https://github.com/DioxusLabs/blitz)
- [Vello](https://github.com/linebender/vello)
- [winit](https://github.com/rust-windowing/winit)

## License

MIT
