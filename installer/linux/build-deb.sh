#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
if [[ $(dpkg --print-architecture) != amd64 || $(uname -m) != x86_64 ]]; then
    echo "This package requires an amd64 Linux build host." >&2
    exit 1
fi
umask 022
cargo build --workspace --release --locked
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml)
: "${version:?Missing workspace version}"
bin="${CARGO_TARGET_DIR:-target}/release"
mkdir -p dist
root=$(mktemp -d dist/package.XXXXXXXX)
trap 'rm -rf "$root"' EXIT
chmod 755 "$root"
install -d "$root/DEBIAN" "$root/usr/bin" "$root/usr/share/doc/trackcut"
install -m755 "$bin/trackcut" "$bin/trackcut-cli" "$root/usr/bin/"
install -Dm644 installer/linux/trackcut.desktop "$root/usr/share/applications/trackcut.desktop"
install -Dm644 installer/linux/trackcut.xml "$root/usr/share/mime/packages/trackcut.xml"
install -Dm644 crates/gui/assets/icon.png "$root/usr/share/icons/hicolor/512x512/apps/trackcut.png"
install -m644 LICENSE-MIT "$root/usr/share/doc/trackcut/copyright"
install -m644 LICENSE-APACHE installer/linux/README.md "$root/usr/share/doc/trackcut/"
glibc=$(objdump -T "$root"/usr/bin/* | grep -oE 'GLIBC_[0-9.]+' | cut -d_ -f2 | sort -Vu | tail -1)
cat > "$root/DEBIAN/control" <<CONTROL
Package: trackcut
Version: $version-1
Architecture: amd64
Maintainer: TrackCut <JetcocosRun@users.noreply.github.com>
Section: video
Priority: optional
Homepage: https://github.com/JetcocosRun/trackcut
Depends: libc6 (>= $glibc), libgcc-s1, libasound2t64 | libasound2, libgl1, libegl1, libx11-6, libxcursor1, libxi6, libxrandr2, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, ffmpeg, mkvtoolnix, xdg-utils, xdg-desktop-portal, fonts-dejavu-core, shared-mime-info
Recommends: xdg-desktop-portal-gtk | xdg-desktop-portal-backend, desktop-file-utils
Suggests: fonts-noto-cjk, vainfo
Description: Edit video container tracks without re-encoding
 TrackCut provides a graphical editor and command line tools for
 inspecting, extracting, synchronizing and remuxing media tracks.
CONTROL
dpkg-deb --root-owner-group --build "$root" "dist/trackcut_${version}-1_amd64.deb"
