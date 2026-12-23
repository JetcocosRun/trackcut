#!/usr/bin/env bash
# Run from the repository with the runtime dependencies and Xvfb installed.
set -euo pipefail
cd "$(dirname "$0")/../.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
dpkg-deb -x "${1:?Pass the path to the deb file}" "$work"
desktop-file-validate "$work/usr/share/applications/trackcut.desktop"
export XDG_DATA_HOME="$work/usr/share" XDG_CONFIG_HOME="$work/config"
update-mime-database "$XDG_DATA_HOME/mime"
echo '{}' > "$work/project.trackcut"
gio info -a standard::content-type "$work/project.trackcut" | grep -q application/x-trackcut
cli="$work/usr/bin/trackcut-cli"
"$cli" --version
out="$work/Проверка Linux.mkv"
"$cli" mux demo/sample.mkv --drop 3,5 -o "$out"
test "$(ffprobe -v error -show_entries stream=codec_type -of csv=p=0 "$out")" = $'video\naudio\nsubtitle'
stream_hash() {
    ffmpeg -v error -i "$1" -map 0:v:0 -map 0:a:0 -map 0:s:0 -c copy -f streamhash -
}
before=$(stream_hash demo/sample.mkv)
after=$(stream_hash "$out")
test -n "$before" && test "$before" = "$after" || exit 1
xvfb-run -a -s '-screen 0 1440x960x24' bash -eu -c '
    "$1" "$2" &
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
' _ "$work/usr/bin/trackcut" "$out"
echo "TrackCut package checks passed"
