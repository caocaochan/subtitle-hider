#!/bin/sh
# Usage: .github/release.sh <folder with the build artifacts> <output folder>
# Packs the three programs for a release and writes the release notes.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$2/linux"
cp "$1/subtitle-hider-Windows/subtitle-hider.exe" "$2/subtitle-hider-windows-x64.exe"
cp "$1/subtitle-hider-macOS/SubtitleHider-macos.zip" "$2/subtitle-hider-macos-universal.zip"

# A tar keeps the program executable. Its built-in font requires the license to come along.
cp "$1/subtitle-hider-Linux/subtitle-hider" "$root/assets/DejaVu-LICENSE.txt" "$2/linux/"
chmod 755 "$2/linux/subtitle-hider"
tar -C "$2/linux" --owner=0 --group=0 -czf "$2/subtitle-hider-linux-x64.tar.gz" subtitle-hider DejaVu-LICENSE.txt
glibc=$(grep -aoE 'GLIBC_2\.[0-9]+' "$2/linux/subtitle-hider" | sort -uV | tail -1 | sed 's/GLIBC_//')
rm -r "$2/linux"

cat > "$2/notes.md" <<EOF
A blur bar that stays on top and hides hardcoded subtitles. Drag it to move, drag an edge to
resize, right-click for the menu, and click the faint X to quit.

| System | File |
|---|---|
| Windows 10 1903+ / 11, x64 | \`subtitle-hider-windows-x64.exe\` |
| macOS 11+, Intel and Apple silicon | \`subtitle-hider-macos-universal.zip\` |
| Linux x64, glibc $glibc or newer | \`subtitle-hider-linux-x64.tar.gz\` |

- **Windows:** the program is not signed, so SmartScreen may warn on the first start.
- **macOS:** the app is not notarized, so allow it under System Settings > Privacy & Security on
  the first start. It is tested automatically on macOS 26 with Apple silicon, but not by hand.
- **Linux:** whether it can blur, and whether it stays on top by itself, depends on the desktop. See
  the [README](https://github.com/caocaochan/subtitle-hider#platforms).
EOF
