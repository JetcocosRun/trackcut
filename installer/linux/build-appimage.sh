#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
umask 022
[[ $(uname -m) == x86_64 ]]
mkdir -p dist
work=$(mktemp -d dist/appimage.XXXXXXXX)
trap 'rm -rf "$work"' EXIT
root=$work/TrackCut.AppDir
tools=$root/usr/tools
doc=$root/usr/share/doc
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml)
output="dist/TrackCut-${version:?}-x86_64.AppImage"
runtime=$work/runtime
if [[ -n ${APPIMAGE_RUNTIME:-} ]]; then
    cp "$APPIMAGE_RUNTIME" "$runtime"
else
    curl -fLsS --retry 3 https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64 -o "$runtime"
fi
# Review the upstream runtime and refresh the digest when updating.
echo "617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46  $runtime" | sha256sum -c -
chmod 755 "$runtime"
[[ $("$runtime" --appimage-offset) == $(stat -c%s "$runtime") ]]
cargo build --workspace --release --locked
bin=${CARGO_TARGET_DIR:-target}/release
install -d "$root/usr/bin" "$tools/bin" "$tools/lib" "$doc/trackcut"
install -m755 "$bin/trackcut" "$bin/trackcut-cli" "$root/usr/bin/"
install -m755 installer/linux/AppRun "$root/"
install -m644 installer/linux/trackcut.desktop "$root/"
install -m644 crates/gui/assets/icon.png "$root/trackcut.png"
ln -s trackcut.png "$root/.DirIcon"
install -m644 LICENSE-MIT LICENSE-APACHE installer/linux/LICENSE-AppImage installer/linux/README.md "$doc/trackcut/"
cp -a /usr/share/common-licenses "$root/usr/share/"
for name in ffmpeg ffprobe mkvmerge mkvextract; do
    install -m755 "$(command -v "$name")" "$tools/bin/$name"
    install -m755 installer/linux/media-wrapper "$tools/$name"
done
ldd "$tools"/bin/* > "$work/deps"
if grep 'not found' "$work/deps"; then exit 1; fi
awk '$2 == "=>" && $3 ~ /^\// {print $1, $3}' "$work/deps" | sort -u > "$work/libs"
while read -r soname path; do
    case "$soname" in
        libc.so.*|libm.so.*|libpthread.so.*|libdl.so.*|librt.so.*|libresolv.so.*|libmvec.so.*) continue ;;
    esac
    install -m644 "$path" "$tools/lib/$soname"
done < "$work/libs"
# Include the distribution's copyright notices for bundled packages.
python3 installer/linux/notices.py "$root" "$work/libs"
mksquashfs "$root" "$work/image" -noappend -all-root -no-xattrs -no-progress -comp zstd -Xcompression-level 12 -b 1M
cat "$runtime" "$work/image" > "$work/result"
chmod 755 "$work/result"
mv "$work/result" "$output"
sha256sum "$output"
