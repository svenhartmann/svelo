#!/bin/sh
# Installs the latest published Svelo release on macOS, Linux or Git Bash (Windows).
#
#   curl -fsSL https://raw.githubusercontent.com/svenhartmann/svelo/main/scripts/install/install.sh | sh
#
# Environment:
#   SVELO_VERSION       version to install, e.g. 0.1.3 (default: latest release)
#   SVELO_INSTALL_DIR   target directory (default: $HOME/.local/bin)
#   SVELO_DOWNLOAD_URL  base URL with the release assets (default: GitHub release of that version)
#   SVELO_DESKTOP       0 skips the desktop app (default: install it where a package exists)
#   SVELO_APP_DIR       macOS only: where Svelo.app goes (default: $HOME/Applications)
set -eu

REPO="svenhartmann/svelo"
INSTALL_DIR="${SVELO_INSTALL_DIR:-${ARCHGUARD_INSTALL_DIR:-$HOME/.local/bin}}"

fail() { echo "svelo install: $*" >&2; exit 1; }

if command -v curl >/dev/null 2>&1; then
    fetch() { curl -fsSL --retry 3 -o "$2" "$1"; }
    fetch_stdout() { curl -fsSL --retry 3 "$1"; }
elif command -v wget >/dev/null 2>&1; then
    fetch() { wget -q -O "$2" "$1"; }
    fetch_stdout() { wget -q -O - "$1"; }
else
    fail "curl or wget is required"
fi

detect_target() {
    case "$(uname -m)" in
        x86_64 | amd64) arch=x86_64 ;;
        arm64 | aarch64) arch=aarch64 ;;
        *) fail "unsupported CPU architecture: $(uname -m)" ;;
    esac
    case "$(uname -s)" in
        Darwin) echo "$arch-apple-darwin" ;;
        Linux) echo "$arch-unknown-linux-musl" ;;
        MINGW* | MSYS* | CYGWIN*) echo "x86_64-pc-windows-msvc" ;;
        *) fail "unsupported OS: $(uname -s); on Windows use install.ps1" ;;
    esac
}

latest_version() {
    # The API only lists published releases, never drafts or pre-releases.
    fetch_stdout "https://api.github.com/repos/$REPO/releases/latest" \
        | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"v\{0,1\}\([^"]*\)".*/\1/p' | head -n 1
}

# verify <file> <sums file>: the file's SHA-256 must match its line in the sums file.
verify() {
    name="$(basename "$1")"
    expected="$(awk -v name="$name" '$2 == name { print $1 }' "$2")"
    [ -n "$expected" ] || fail "no checksum for $name in $(basename "$2")"
    [ "$(sha256 "$1")" = "$expected" ] || fail "checksum mismatch for $name"
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d ' ' -f 1
    elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | cut -d ' ' -f 1
    else fail "sha256sum or shasum is required to verify the download"
    fi
}

target="$(detect_target)"
version="${SVELO_VERSION:-${ARCHGUARD_VERSION:-$(latest_version)}}"
version="${version#v}"
[ -n "$version" ] || fail "could not determine the latest release"
base="${SVELO_DOWNLOAD_URL:-${ARCHGUARD_DOWNLOAD_URL:-https://github.com/$REPO/releases/download/v$version}}"

case "$target" in
    *windows*) ext=zip; binary=svelo.exe ;;
    *) ext=tar.gz; binary=svelo ;;
esac
stem="svelo-$version-$target"
archive="$stem.$ext"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT INT TERM

echo "Downloading Svelo $version for $target ..."
fetch "$base/$archive" "$tmp/$archive" || fail "download failed: $base/$archive"
fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS" || fail "download failed: $base/SHA256SUMS"

verify "$tmp/$archive" "$tmp/SHA256SUMS"

mkdir "$tmp/x"
if [ "$ext" = zip ]; then
    command -v unzip >/dev/null 2>&1 || fail "unzip is required"
    unzip -q "$tmp/$archive" -d "$tmp/x"
else
    tar -xzf "$tmp/$archive" -C "$tmp/x"
fi
[ -f "$tmp/x/$stem/$binary" ] || fail "archive does not contain $stem/$binary"

mkdir -p "$INSTALL_DIR"
# Copy next to the target first, then rename, so a running binary is replaced atomically.
cp "$tmp/x/$stem/$binary" "$INSTALL_DIR/.$binary.new"
chmod 755 "$INSTALL_DIR/.$binary.new"
mv -f "$INSTALL_DIR/.$binary.new" "$INSTALL_DIR/$binary"

echo "Installed $INSTALL_DIR/$binary"

# Desktop app: packages from the same release, checked against SHA256SUMS-desktop.
install_desktop() {
    case "$target" in
        *apple-darwin) package="Svelo-$version-$target.dmg" ;;
        # The CLI is musl, the desktop AppImage is glibc-based.
        *-unknown-linux-musl) package="Svelo-$version-${target%-musl}-gnu.AppImage" ;;
        *windows*) package="Svelo-$version-$target-portable.zip" ;;
        *) echo "No desktop app for $target; skipped."; return 0 ;;
    esac
    if ! fetch "$base/$package" "$tmp/$package" 2>/dev/null || ! fetch "$base/SHA256SUMS-desktop" "$tmp/SHA256SUMS-desktop" 2>/dev/null; then
        echo "No desktop app in release $version; skipped."
        return 0
    fi
    verify "$tmp/$package" "$tmp/SHA256SUMS-desktop"
    case "$package" in
        *.dmg)
            app_dir="${SVELO_APP_DIR:-${ARCHGUARD_APP_DIR:-$HOME/Applications}}"
            mnt="$tmp/mnt"
            mkdir "$mnt"
            hdiutil attach -nobrowse -readonly -quiet -mountpoint "$mnt" "$tmp/$package" || fail "could not mount $package"
            [ -d "$mnt/Svelo.app" ] || { hdiutil detach -quiet "$mnt"; fail "$package does not contain Svelo.app"; }
            mkdir -p "$app_dir"
            rm -rf "$app_dir/.Svelo.app.new"
            ditto "$mnt/Svelo.app" "$app_dir/.Svelo.app.new"
            hdiutil detach -quiet "$mnt"
            rm -rf "$app_dir/Svelo.app"
            mv "$app_dir/.Svelo.app.new" "$app_dir/Svelo.app"
            echo "Installed $app_dir/Svelo.app"
            ;;
        *.AppImage)
            cp "$tmp/$package" "$INSTALL_DIR/.svelo-desktop.new"
            chmod 755 "$INSTALL_DIR/.svelo-desktop.new"
            mv -f "$INSTALL_DIR/.svelo-desktop.new" "$INSTALL_DIR/svelo-desktop"
            echo "Installed $INSTALL_DIR/svelo-desktop (AppImage, needs glibc and FUSE)"
            ;;
        *.zip)
            mkdir "$tmp/d"
            unzip -q "$tmp/$package" -d "$tmp/d"
            exe="$tmp/d/${package%.zip}/svelo-desktop.exe"
            [ -f "$exe" ] || fail "$package does not contain svelo-desktop.exe"
            cp "$exe" "$INSTALL_DIR/svelo-desktop.exe"
            echo "Installed $INSTALL_DIR/svelo-desktop.exe"
            ;;
    esac
}
[ "${SVELO_DESKTOP:-${ARCHGUARD_DESKTOP:-1}}" = 0 ] || install_desktop
if [ -x "$INSTALL_DIR/archguard" ] || [ -d "${SVELO_APP_DIR:-${ARCHGUARD_APP_DIR:-$HOME/Applications}}/ArchGuard.app" ]; then
    echo "Note: ArchGuard was renamed to Svelo. You can remove the old archguard binary/ArchGuard.app once migrated."
fi
case ":$PATH:" in
    *":$INSTALL_DIR:"*) ;;
    *) echo "Note: $INSTALL_DIR is not on your PATH. Add it, e.g.:"
       echo "  export PATH=\"$INSTALL_DIR:\$PATH\"" ;;
esac
echo "Update later with: svelo update"
