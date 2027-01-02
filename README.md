# newepub

A simple EPUB reader for Linux and Windows. For readers who want to open a epub, see its correct formatting, and return to the same scroll position later.

## Features

- Open an EPUB from the command line or the welcome screen with recent books
- One continuous scrolling page with the book's original XHTML, CSS, fonts, images, and SVG
- Scroll position saved per book and restored when you reopen it
- Back and Forward buttons and `Alt+Left` / `Alt+Right` for reading history
- Whole-book find with `Ctrl+F`, match case, whole word, and search history
- Table of contents, cross-chapter links, footnotes, endnotes, and citations
- Text selection with copy
- Zoom, dark mode, and line length settings saved globally

## Download

[Latest release](https://github.com/plucafs/newepub/releases)

### Windows

Run `Newepub-<version>-windows-x64-setup.exe` to install Newepub for the current user. The installer adds Start Menu and optional desktop shortcuts and registers Newepub for `.epub` files. A portable `newepub-<version>-windows-x64.zip` is also available.

### Linux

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

On Windows, build the release executable, portable ZIP, and installer (requires Inno Setup 6):

```powershell
./scripts/build-windows.ps1
```

## Credits

- [Blitz](https://github.com/DioxusLabs/blitz)
- [Vello](https://github.com/linebender/vello)
- [winit](https://github.com/rust-windowing/winit)

## License

MIT
