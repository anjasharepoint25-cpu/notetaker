#!/bin/zsh
# Builds Notetaker.app and puts it in your Applications folder (~/Applications).
#   ./macapp/make_app.sh            build into ~/Applications
#   ./macapp/make_app.sh <folder>   build into another folder
set -e
cd "$(dirname "$0")/.."
PROJECT="$(pwd)"
DEST="${1:-$HOME/Applications}"
APP="$DEST/Notetaker.app"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# the recorder program the app uses
if [ ! -x bin/notetaker-recorder ] || [ recorder/NotetakerRecorder.swift -nt bin/notetaker-recorder ]; then
  mkdir -p bin
  swiftc -O -swift-version 5 -o bin/notetaker-recorder recorder/NotetakerRecorder.swift
fi

swiftc -O -swift-version 5 -o "$WORK/Notetaker" macapp/NotetakerApp.swift

swift macapp/make_icon.swift "$WORK/icon.png"
mkdir "$WORK/Notetaker.iconset"
for s in 16 32 128 256 512; do
  sips -z $s $s "$WORK/icon.png" --out "$WORK/Notetaker.iconset/icon_${s}x${s}.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) "$WORK/icon.png" --out "$WORK/Notetaker.iconset/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns -o "$WORK/Notetaker.icns" "$WORK/Notetaker.iconset"

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$WORK/Notetaker" "$APP/Contents/MacOS/Notetaker"
cp "$WORK/Notetaker.icns" "$APP/Contents/Resources/Notetaker.icns"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Notetaker</string>
  <key>CFBundleDisplayName</key><string>Notetaker</string>
  <key>CFBundleIdentifier</key><string>local.notetaker.app</string>
  <key>CFBundleExecutable</key><string>Notetaker</string>
  <key>CFBundleIconFile</key><string>Notetaker</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key>
  <string>Notetaker records the meeting so it can write the transcript and minutes.</string>
  <key>NotetakerProjectDir</key><string>$PROJECT</string>
</dict>
</plist>
PLIST
# a stable local signature, so macOS remembers the microphone/sound permissions
codesign --force --sign - "$APP"
touch "$APP"
echo "Built $APP"
