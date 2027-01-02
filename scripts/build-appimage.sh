#!/usr/bin/env bash
set -euo pipefail

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$ROOT"

command -v cargo >/dev/null 2>&1 || {
    printf 'build-appimage.sh: cargo is required\n' >&2
    exit 1
}
command -v appimagetool >/dev/null 2>&1 || {
    printf 'build-appimage.sh: appimagetool is required\n' >&2
    exit 1
}

APPIMAGE_EXTRACT_AND_RUN=1 cargo appimage

TARGET_DIR=$(cargo metadata --no-deps --format-version 1 \
    | grep -o '"target_directory":"[^"]*"' \
    | head -n 1 \
    | cut -d '"' -f 4)
[ -n "$TARGET_DIR" ] || {
    printf 'build-appimage.sh: could not determine Cargo target directory\n' >&2
    exit 1
}

APPDIR="$TARGET_DIR/newepub.AppDir"
APPIMAGE="$TARGET_DIR/appimage/newepub.AppImage"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
ARCH=$(uname -m)

[ -d "$APPDIR" ] || {
    printf 'build-appimage.sh: AppDir not found at %s\n' "$APPDIR" >&2
    exit 1
}

# cargo-appimage's default AppRun overwrites XDG_DATA_DIRS with a malformed
# value, hiding the system Vulkan/EGL data needed by the renderer. Keep any
# existing directories and always expose the normal system locations.
cat >"$APPDIR/AppRun" <<'EOF'
#!/bin/sh
set -eu
HERE=$(CDPATH= cd -- "$(dirname -- "$(readlink -f "$0")")" && pwd)
export LD_LIBRARY_PATH="$HERE/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
DATA_DIRS="${XDG_DATA_DIRS:-}"
DATA_DIRS="${DATA_DIRS#XDG_DATA_DIRS=}"
export XDG_DATA_DIRS="${DATA_DIRS:+$DATA_DIRS:}/usr/local/share:/usr/share"
exec "$HERE/usr/bin/newepub" "$@"
EOF
chmod 755 "$APPDIR/AppRun"

if [ "$(head -n 1 "$APPDIR/AppRun")" != "#!/bin/sh" ]; then
    printf 'build-appimage.sh: AppRun was not replaced with the bundled launcher\n' >&2
    exit 1
fi

APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$ARCH" VERSION="$VERSION" \
    appimagetool "$APPDIR" "$APPIMAGE"

printf 'Built AppImage: %s\n' "$APPIMAGE"
