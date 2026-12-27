#!/bin/bash
# Packt die fertigen Programme als .deb. Läuft im Container: tools/package-deb.sh PROGRAMMORDNER ZIELORDNER
set -euo pipefail
BIN=$1; OUT=$2; HERE=$(dirname "$(realpath "$0")"); ROOT=$(mktemp -d); chmod 755 "$ROOT"
VERSION=$("$BIN/airmic" --version | cut -d' ' -f2); ARCH=$(dpkg --print-architecture)
"$HERE/install.sh" "$BIN" "$ROOT/usr"
install -Dm644 "$HERE/../LICENSE" "$ROOT/usr/share/doc/airmic/copyright"
install -d "$ROOT/DEBIAN"
cat > "$ROOT/DEBIAN/control" <<C
Package: airmic
Version: $VERSION
Architecture: $ARCH
Maintainer: TheBigSchabowski <259394235+TheBigSchabowski@users.noreply.github.com>
Homepage: https://github.com/TheBigSchabowski/AirMic
Depends: libc6 (>= 2.39), libpipewire-0.3-0t64 (>= 1.0) | libpipewire-0.3-0 (>= 1.0), libgtk-4-1 (>= 4.12), libadwaita-1-0 (>= 1.5), xdg-utils
Recommends: pipewire, wireplumber
Section: sound
Priority: optional
Description: Android-Handy als kabelloses Mikrofon
 Stellt das Mikrofon eines gekoppelten Handys als virtuellen PipeWire-Eingang bereit.
C
mkdir -p "$OUT"; dpkg-deb --root-owner-group -b "$ROOT" "$OUT/airmic_${VERSION}_$ARCH.deb"
