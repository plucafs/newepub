#!/usr/bin/env bash
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/install.sh [OPTIONS]

Build a Newepub AppImage and integrate it with the desktop.

Options:
  --appimage FILE  Install an existing AppImage instead of building one
  --prefix DIR     Install under DIR (default: ~/.local)
  --uninstall      Remove the installed AppImage, desktop entry, and icons
  -h, --help       Show this help

The script registers Newepub as the default handler for application/epub+zip
and adds it to file-manager "Open With" lists.
EOF
}

die() {
    printf 'install.sh: %s\n' "$*" >&2
    exit 1
}

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
PREFIX_SET=0
PREFIX="${PREFIX:-$HOME/.local}"
UNINSTALL=0
APPIMAGE=""

while [ "$#" -gt 0 ]; do
    case "$1" in
        --appimage)
            [ "$#" -ge 2 ] || die "--appimage requires a path"
            APPIMAGE=$2
            shift
            ;;
        --appimage=*)
            APPIMAGE=${1#--appimage=}
            ;;
        --prefix)
            [ "$#" -ge 2 ] || die "--prefix requires a directory"
            PREFIX=$2
            PREFIX_SET=1
            shift
            ;;
        --prefix=*)
            PREFIX=${1#--prefix=}
            PREFIX_SET=1
            ;;
        --uninstall)
            UNINSTALL=1
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "unknown option: $1 (try --help)"
            ;;
    esac
    shift
done

case "$PREFIX" in
    /*) ;;
    *) PREFIX="$(pwd)/$PREFIX" ;;
esac

if [ "$PREFIX_SET" -eq 1 ]; then
    BIN_DIR="$PREFIX/bin"
    DATA_DIR="$PREFIX/share"
else
    BIN_DIR="${XDG_BIN_HOME:-$PREFIX/bin}"
    DATA_DIR="${XDG_DATA_HOME:-$PREFIX/share}"
fi

APPS_DIR="$DATA_DIR/applications"
ICON_PNG_DIR="$DATA_DIR/icons/hicolor/256x256/apps"
ICON_SVG_DIR="$DATA_DIR/icons/hicolor/scalable/apps"
INSTALLED_APPIMAGE="$BIN_DIR/newepub.AppImage"
DESKTOP_FILE="$APPS_DIR/newepub.desktop"

update_caches() {
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1; then
        gtk-update-icon-cache -f -t "$DATA_DIR/icons/hicolor" >/dev/null 2>&1 || true
    fi
}

if [ "$UNINSTALL" -eq 1 ]; then
    rm -f "$INSTALLED_APPIMAGE" "$DESKTOP_FILE"
    rm -f "$ICON_PNG_DIR/newepub.png" "$ICON_SVG_DIR/newepub.svg"
    update_caches
    printf 'Removed Newepub from %s\n' "$PREFIX"
    if command -v xdg-mime >/dev/null 2>&1 \
        && [ "$(xdg-mime query default application/epub+zip 2>/dev/null || true)" = "newepub.desktop" ]; then
        printf 'The default EPUB handler still points to newepub.desktop; choose another handler with xdg-mime default.\n'
    fi
    exit 0
fi

if [ -z "$APPIMAGE" ]; then
    [ -f "$ROOT/Cargo.toml" ] || die "Cargo.toml not found under $ROOT"
    command -v cargo >/dev/null 2>&1 || die "cargo is required"
    command -v appimagetool >/dev/null 2>&1 || die "appimagetool is required to build the AppImage"

    printf 'Building Newepub AppImage...\n'
    (
        cd "$ROOT"
        cargo build --release --locked
        ./scripts/build-appimage.sh
    )

    TARGET_DIR=$(cd "$ROOT" && cargo metadata --no-deps --format-version 1 \
        | grep -o '"target_directory":"[^"]*"' \
        | head -n 1 \
        | cut -d '"' -f 4)
    [ -n "$TARGET_DIR" ] || die "could not determine Cargo target directory"
    APPIMAGE="$TARGET_DIR/appimage/newepub.AppImage"
fi

[ -f "$APPIMAGE" ] || die "AppImage not found: $APPIMAGE"
[ -x "$APPIMAGE" ] || die "AppImage is not executable: $APPIMAGE"

TMP_DIR=$(mktemp -d "${TMPDIR:-/tmp}/newepub-install.XXXXXX")
TMP_DESKTOP="$TMP_DIR/newepub.desktop"
trap 'rm -rf "$TMP_DIR"' EXIT

escape_desktop_path() {
    printf '%s' "$1" \
        | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/`/\\`/g' -e 's/\$/\\$/g' -e 's/%/%%/g'
}

ESCAPED_EXEC=$(escape_desktop_path "$INSTALLED_APPIMAGE")
cat >"$TMP_DESKTOP" <<EOF
[Desktop Entry]
Type=Application
Name=Newepub
GenericName=EPUB Reader
Comment=Read EPUB books
Exec="$ESCAPED_EXEC" %f
Icon=newepub
Terminal=false
Categories=Office;Viewer;
MimeType=application/epub+zip;
StartupNotify=true
EOF

if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "$TMP_DESKTOP" || die "generated desktop entry is invalid"
fi

install -d "$BIN_DIR" "$APPS_DIR" "$ICON_PNG_DIR" "$ICON_SVG_DIR"
install -m 755 "$APPIMAGE" "$INSTALLED_APPIMAGE"
install -m 644 "$TMP_DESKTOP" "$DESKTOP_FILE"
install -m 644 "$ROOT/data/newepub.png" "$ICON_PNG_DIR/newepub.png"
install -m 644 "$ROOT/data/newepub.svg" "$ICON_SVG_DIR/newepub.svg"
update_caches

if command -v xdg-mime >/dev/null 2>&1; then
    mkdir -p "${XDG_CONFIG_HOME:-$HOME/.config}"
    xdg-mime default newepub.desktop application/epub+zip
fi

printf 'Installed AppImage: %s\n' "$INSTALLED_APPIMAGE"
printf 'Installed desktop entry: %s\n' "$DESKTOP_FILE"
if command -v xdg-mime >/dev/null 2>&1; then
    printf 'Default handler for application/epub+zip: %s\n' \
        "$(xdg-mime query default application/epub+zip 2>/dev/null || printf 'unknown')"
fi
