#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
image=$(realpath "${1:?Pass the path to the AppImage}")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
unset TRACKCUT_FFMPEG TRACKCUT_FFPROBE TRACKCUT_MKVMERGE
export XDG_CONFIG_HOME="$work/config"
cli() {
    env -u LD_LIBRARY_PATH PATH=/nonexistent "$image" --appimage-extract-and-run --cli "$@"
}
out="$work/Тест AppImage.mkv"
cli probe demo/sample.mkv
cli mux demo/sample.mkv --drop 3,5 -o "$out"
cli mux "$out" --container mp4 --drop 3 -o "$work/out.mp4"
test "$(ffprobe -v error -show_entries stream=codec_type -of csv=p=0 "$out")" = $'video\naudio\nsubtitle'
test "$(ffprobe -v error -show_entries stream=codec_type -of csv=p=0 "$work/out.mp4")" = $'video\naudio'
for file in demo/sample.mkv "$out"; do
    ffmpeg -v error -i "$file" -map 0:v:0 -map 0:a:0 -map 0:s:0 -c copy -f streamhash - > "$work/$(basename "$file").hash"
done
cmp "$work/sample.mkv.hash" "$work/Тест AppImage.mkv.hash"
# Start the extracted GUI in isolation without requiring FUSE on a CI runner.
(cd "$work" && "$image" --appimage-extract >/dev/null)
app="$work/squashfs-root"
desktop-file-validate "$app/trackcut.desktop"
env -u LD_LIBRARY_PATH "$app/usr/tools/mkvextract" --version
xvfb-run -a -s '-screen 0 1440x960x24' bash -eu -c '
    env -u LD_LIBRARY_PATH PATH=/nonexistent APPDIR="$1" "$1/AppRun" "$2" &
    pid=$!
    trap "kill $pid 2>/dev/null || true" EXIT
    for i in {1..60}; do
        kill -0 "$pid"
        if xwininfo -name TrackCut 2>/dev/null | grep -q IsViewable; then
            sleep 2
            kill -0 "$pid"
            exit 0
        fi
        sleep 0.5
    done
    exit 1
' _ "$app" "$out"
echo "AppImage checks passed"
