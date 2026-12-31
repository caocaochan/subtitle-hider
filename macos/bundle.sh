#!/bin/sh
# Usage: macos/bundle.sh <binary> <output folder>. Makes an ad-hoc signed "Subtitle Hider.app".
set -eu
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$(dirname "$0")/../Cargo.toml" | head -1)
app="$2/Subtitle Hider.app"
mkdir -p "$app/Contents/MacOS"
cp "$1" "$app/Contents/MacOS/subtitle-hider"
cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>subtitle-hider</string>
    <key>CFBundleIdentifier</key><string>io.github.caocaochan.subtitle-hider</string>
    <key>CFBundleName</key><string>Subtitle Hider</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>LSUIElement</key><true/>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
codesign --force --sign - "$app"
