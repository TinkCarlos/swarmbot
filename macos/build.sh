#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $(uname -sm) == "Darwin arm64" ]] || { echo '仅支持 Apple Silicon macOS。' >&2; exit 1; }
out="${1:-$PWD/target/macos}"
[[ "$out" = /* ]] || { echo '请指定绝对路径。' >&2; exit 1; }
app="$out/SwarmBot.app"
[[ ! -e "$app" && ! -L "$app" ]] || { echo "目标已存在，拒绝覆盖：$app" >&2; exit 1; }
cargo build --offline --locked --release --bin swarmbot
cargo build --offline --locked --release --features ui --bin swarmbot-ui
mkdir -p "$out"
stage=$(mktemp -d "$out/.build.XXXXXX")
trap 'rm -rf "$stage"' EXIT
bundle="$stage/SwarmBot.app"
bin="$bundle/Contents/MacOS"
mkdir -p "$bin" "$bundle/Contents/Resources"
cp macos/Info.plist "$bundle/Contents/"
cp macos/SwarmBot.icns "$bundle/Contents/Resources/"
plutil -lint "$bundle/Contents/Info.plist"
for exe in swarmbot swarmbot-ui; do
  install -m 755 "${CARGO_TARGET_DIR:-target}/release/$exe" "$bin/$exe"
  lipo -verify_arch arm64 "$bin/$exe"
done
codesign -s - --force --timestamp=none "$bin/swarmbot"
codesign -s - --force --timestamp=none "$bundle"
codesign --verify --strict --deep --verbose=2 "$bundle"
# mkdir is the atomic claim; mv onto an existing directory would nest the bundle inside it.
mkdir "$app" || { echo "目标已存在，拒绝覆盖：$app" >&2; exit 1; }
mv "$bundle/Contents" "$app/Contents"
shasum -a 256 "$app"/Contents/MacOS/*
