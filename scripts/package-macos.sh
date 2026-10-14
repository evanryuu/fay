#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Darwin ] || { echo 'macOS is required' >&2; exit 1; }
ALLOW_HEAVY=1 cargo build --locked
app=outputs/fay.app
mkdir -p "$app/Contents/MacOS"
cp packaging/macos/Info.plist "$app/Contents/Info.plist"
cp "${CARGO_TARGET_DIR:-target}/debug/fay" "$app/Contents/MacOS/fay"
codesign --force --deep --sign - "$app"
codesign --verify --deep --strict "$app"
ditto -c -k --sequesterRsrc --keepParent "$app" "outputs/fay-macOS-$(uname -m).zip"
