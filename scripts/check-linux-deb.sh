#!/bin/sh
# Check a locally built Tauri package without installing or running it.
set -eu
if [ "$#" -ne 1 ]; then
    echo "Usage: $0 path/to/Player.deb" >&2
    exit 2
fi
package=$1
root=$(CDPATH='' cd "$(dirname "$0")/.." && pwd)
release=${CARGO_TARGET_DIR:-"$root/target"}/release
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' INT TERM HUP

field() {
    dpkg-deb --field "$package" "$1"
}
require() {
    if [ "$1" != "$2" ]; then
        echo "Expected $2, got $1" >&2
        exit 1
    fi
}

require "$(field Package)" player
require "$(field Architecture)" "$(dpkg --print-architecture)"
require "$(field Version)" "$(node -p 'require(process.argv[1]).version' "$root/player-gui/tauri.conf.json")"
deps=$(field Depends)
for dep in libwebkit2gtk-4.1-0 libgtk-3-0 libasound2 libsecret-tools xdg-desktop-portal xdg-utils; do
    if ! printf '%s\n' "$deps" | grep -Eq "(^|[ ,|])$dep(t64)?([ ,|]|$)"; then
        echo "Missing dependency: $dep" >&2
        exit 1
    fi
done

dpkg-deb --extract "$package" "$tmp"
usr=$tmp/usr
desktop=$usr/share/applications/Player.desktop
desktop-file-validate "$desktop"
grep -Fx 'Exec=player-gui' "$desktop"
grep -Fx 'Icon=player-gui' "$desktop"
test -x "$usr/bin/player-gui"
# Tauri patches one fixed-width bundle tag in the packaged ELF only.
node - "$release/player-gui" "$usr/bin/player-gui" <<'JS'
const {readFileSync}=require("node:fs");
const assert=require("node:assert/strict");
const expected=readFileSync(process.argv[2]);
const tag="__TAURI_BUNDLE_TYPE_VAR_UNK";
const offset=expected.indexOf(tag);
assert.ok(offset>=0 && expected.lastIndexOf(tag)===offset,"Expected one Tauri bundle tag");
expected.write("DEB",offset+tag.length-3,"ascii");
assert.ok(expected.equals(readFileSync(process.argv[3])),"Packaged binary differs from release");
JS
cmp "$root/player-gui/icons/icon.png" "$usr/share/icons/hicolor/32x32/apps/player-gui.png"
for asset in index.html frame.js frame.css; do
    cmp "$root/player-gui/youtube-frame/$asset" "$usr/lib/Player/youtube-frame/$asset"
done
echo "Player DEB OK"
