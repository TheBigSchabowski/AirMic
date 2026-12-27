#!/bin/bash
# Legt alle Dateien ab, gemeinsam für .deb, Arch-Paket und Handinstallation:
#   tools/install.sh ORDNER_MIT_PROGRAMMEN PRAEFIX      z. B. linux/target/release ~/.local
set -euo pipefail
BIN=$1; PREFIX=$2; DATA=$(dirname "$(realpath "$0")")/../linux/data; ID=io.github.thebigschabowski.AirMic
install -Dm755 "$BIN/airmic" "$PREFIX/bin/airmic"
install -Dm755 "$BIN/airmic-window" "$PREFIX/bin/airmic-window"
install -Dm644 "$DATA/$ID.desktop" "$PREFIX/share/applications/$ID.desktop"
install -Dm644 "$DATA/$ID.svg" "$PREFIX/share/icons/hicolor/scalable/apps/$ID.svg"
