#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Darwin ] || { echo 'macOS is required' >&2; exit 1; }
ALLOW_HEAVY=1 cargo build --release --locked
app=outputs/fay.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp packaging/macos/Info.plist "$app/Contents/Info.plist"
cp packaging/macos/fay.icns "$app/Contents/Resources/fay.icns"
# Keep any running older process mapped to its existing executable.
cp "${CARGO_TARGET_DIR:-target}/release/fay" "$app/Contents/MacOS/fay.next"
mv "$app/Contents/MacOS/fay.next" "$app/Contents/MacOS/fay"
codesign --force --deep --sign - "$app"
codesign --verify --deep --strict "$app"
ditto -c -k --sequesterRsrc --keepParent "$app" "outputs/fay-macOS-$(uname -m).zip"
