#!/usr/bin/env bash
# Usage: build-deb.sh EXECUTABLE OUTPUT.deb
set -euo pipefail

executable=$(realpath "$1")
output=$(realpath -m "$2")
cd "$(dirname "$0")/../.."
version=$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml | head -n 1)
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
chmod 755 "$root"

install -Dm755 "$executable" "$root/usr/bin/n4tsulink"
install -Dm644 packaging/linux/n4tsulink.desktop "$root/usr/share/applications/n4tsulink.desktop"
for size in 16 24 32 48 256; do
    install -Dm644 "assets/icon/$size.png" "$root/usr/share/icons/hicolor/${size}x$size/apps/n4tsulink.png"
done
install -Dm644 LICENSE "$root/usr/share/doc/n4tsulink/copyright"
install -Dm644 assets/fonts/Montserrat-OFL.txt "$root/usr/share/doc/n4tsulink/Montserrat-OFL.txt"
install -d "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<CONTROL
Package: n4tsulink
Version: $version
Architecture: amd64
Maintainer: N4TSUKI <126979314+YAKITORIHOSHI@users.noreply.github.com>
Homepage: https://github.com/YAKITORIHOSHI/N4TSULINK
Section: net
Priority: optional
Depends: libc6 (>= 2.35), libegl1, libgl1, libx11-6, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0
Recommends: tailscale
Description: Give any MCP app a permanent, private URL to this computer
 AI assistants, code editors and scripts can run commands and work with
 files on this computer while N4TSULINK is online.
CONTROL
dpkg-deb --root-owner-group --build "$root" "$output"
