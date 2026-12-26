#!/bin/bash
# Packt das fertige Programm als .deb. Läuft im Container: tools/package-deb.sh BINARY ZIELORDNER
set -euo pipefail
BIN=$1; OUT=$2; ROOT=$(mktemp -d); chmod 755 "$ROOT"
VERSION=$("$BIN" --version | cut -d' ' -f2); ARCH=$(dpkg --print-architecture)
install -Dm755 "$BIN" "$ROOT/usr/bin/airmic"
install -d "$ROOT/usr/share/applications" "$ROOT/DEBIAN"
cat > "$ROOT/usr/share/applications/airmic.desktop" <<D
[Desktop Entry]
Type=Application
Name=AirMic
Comment=Handy als kabelloses Mikrofon
Exec=airmic run
Icon=audio-input-microphone
Categories=AudioVideo;Audio;
D
cat > "$ROOT/DEBIAN/control" <<C
Package: airmic
Version: $VERSION
Architecture: $ARCH
Maintainer: TheBigSchabowski <259394235+TheBigSchabowski@users.noreply.github.com>
Depends: libc6 (>= 2.39), libpipewire-0.3-0t64 (>= 1.0) | libpipewire-0.3-0 (>= 1.0), xdg-utils
Recommends: pipewire, wireplumber
Section: sound
Priority: optional
Description: Android-Handy als kabelloses Mikrofon
 Stellt das Mikrofon eines gekoppelten Handys als virtuellen PipeWire-Eingang bereit.
C
mkdir -p "$OUT"; dpkg-deb --root-owner-group -b "$ROOT" "$OUT/airmic_${VERSION}_$ARCH.deb"
