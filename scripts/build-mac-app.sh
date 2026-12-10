#!/bin/sh
# Build Pagurus.app: the chat in a window, for people who'd rather not use a terminal.
# It needs the uge build of pagurus installed (it runs `pagurus app`).
#   scripts/build-mac-app.sh            → dist/Pagurus.app
#   scripts/build-mac-app.sh --install  → also copies it to ~/Applications
set -eu
cd "$(dirname "$0")/.."
[ "$(uname)" = Darwin ] || { echo "macOS only" >&2; exit 1; }
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
OUT=dist/Pagurus.app
rm -rf "$OUT"
mkdir -p "$OUT/Contents/MacOS" "$OUT/Contents/Resources"

swiftc -O -target "$(uname -m)-apple-macos12" macos/main.swift macos/Browser.swift -o "$OUT/Contents/MacOS/Pagurus"

# the startup screen and the art it draws
cp macos/splash.html "$OUT/Contents/Resources/"
cp docs/assets/pagurus-black.png "$OUT/Contents/Resources/mark-black.png"
cp docs/assets/pagurus-white.png "$OUT/Contents/Resources/mark-white.png"

# icon: every size macOS asks for, from the 1024 px tile
ICONSET=$(mktemp -d)/AppIcon.iconset
mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
  sips -z $s $s macos/AppIcon.png --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) macos/AppIcon.png --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$OUT/Contents/Resources/AppIcon.icns"

cat > "$OUT/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>pagurus</string>
  <key>CFBundleDisplayName</key><string>pagurus</string>
  <key>CFBundleIdentifier</key><string>io.github.0xjivinci.pagurus</string>
  <key>CFBundleExecutable</key><string>Pagurus</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>NSAppTransportSecurity</key><dict><key>NSAllowsLocalNetworking</key><true/></dict>
</dict></plist>
PLIST

# ad-hoc signature, so macOS runs it on this machine without complaint
codesign --force --sign - "$OUT" >/dev/null 2>&1 || true
echo "built $OUT ($VERSION)"

if [ "${1:-}" = "--install" ]; then
  mkdir -p "$HOME/Applications"
  rm -rf "$HOME/Applications/Pagurus.app"
  cp -R "$OUT" "$HOME/Applications/"
  echo "installed ~/Applications/Pagurus.app"
fi
