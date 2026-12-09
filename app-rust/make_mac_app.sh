#!/bin/bash
# Builds the Rust version as "Notetaker Rust.app" in ~/Applications (Mac only).
#   ./app-rust/make_mac_app.sh [destination folder]
# APP_NAME=Notetaker gives "Notetaker.app" instead (the .dmg uses that).
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(dirname "$HERE")"
DEST="${1:-$HOME/Applications}"
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"

(cd "$HERE" && cargo build --release)
if [ ! -x "$ROOT/bin/notetaker-recorder" ]; then
  mkdir -p "$ROOT/bin"
  swiftc -O "$ROOT/recorder/NotetakerRecorder.swift" -o "$ROOT/bin/notetaker-recorder"
fi

VERSION="$(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' "$HERE/tauri.conf.json" | head -1)"
APP="$DEST/${APP_NAME:-Notetaker Rust}.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$HERE/target/release/notetaker" "$APP/Contents/MacOS/Notetaker"
cp "$ROOT/bin/notetaker-recorder" "$APP/Contents/MacOS/notetaker-recorder"
cp "$HERE/icons/icon.icns" "$APP/Contents/Resources/Notetaker.icns"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Notetaker</string>
  <key>CFBundleDisplayName</key><string>Notetaker</string>
  <key>CFBundleIdentifier</key><string>local.notetaker.rust</string>
  <key>CFBundleExecutable</key><string>Notetaker</string>
  <key>CFBundleIconFile</key><string>Notetaker</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key>
  <string>Notetaker records your meetings so it can write the transcript and minutes.</string>
</dict>
</plist>
PLIST
codesign --force --deep --sign - "$APP"
echo "Built: $APP"
