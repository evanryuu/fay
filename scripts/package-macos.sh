#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
[ "$(uname -s)" = Darwin ] || { echo 'macOS is required' >&2; exit 1; }
# 桌面界面是 desktop/ 里的 Electron 应用，包里带着不含界面的 fay 命令行和后台服务
[ -d desktop/node_modules ] || (cd desktop && npm ci)
sh scripts/setup-local-signing.sh
node desktop/scripts/package.mjs
app=outputs/fay.app
rm -rf "$app"
# electron-builder 在 Apple 芯片上输出到 dist/mac-arm64，Intel 上是 dist/mac
ditto "$(ls -d desktop/dist/mac*/fay.app | head -1)" "$app"
ditto -c -k --sequesterRsrc --keepParent "$app" "outputs/fay-macOS-$(uname -m).zip"
