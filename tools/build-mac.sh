#!/bin/bash
# Baut am Mac dist/AirMic.app und das Image zum Verteilen. Es reichen die Command Line Tools, Xcode ist nicht nötig.
set -euo pipefail
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' linux/Cargo.toml | head -1)
APP=dist/AirMic.app; WORK=$(mktemp -d); trap 'rm -rf "$WORK"' EXIT
rm -rf "$APP"; mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
for ARCH in arm64 x86_64; do
  swiftc -O -swift-version 5 -target "$ARCH-apple-macos13.0" -module-name AirMic -o "$WORK/$ARCH" mac/*.swift
done
lipo -create "$WORK/arm64" "$WORK/x86_64" -output "$APP/Contents/MacOS/AirMic"
sed "s/@VERSION@/$VERSION/" mac/Info.plist > "$APP/Contents/Info.plist"
cp mac/AirMic.icns "$APP/Contents/Resources/"
# Ohne Entwicklerzertifikat nur ad hoc signiert: Nach jedem Update fragt macOS neu nach dem Mikrofon.
codesign --force --sign - "$APP"
mkdir "$WORK/image"; ditto "$APP" "$WORK/image/AirMic.app"; ln -s /Applications "$WORK/image/Programme"
hdiutil create -quiet -ov -volname AirMic -srcfolder "$WORK/image" -format UDZO "dist/AirMic-$VERSION.dmg"
ls -l "dist/AirMic-$VERSION.dmg"
