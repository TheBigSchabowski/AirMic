#!/bin/bash
# Vom Mac aus: baut, testet und packt den Linux-Empfänger in Docker auf dem Server.
# Ergebnis liegt danach in dist/linux.
set -euo pipefail
cd "$(dirname "$0")/.."
HOST="${HOST:-hostinger}"; REMOTE=build/AirMic
rsync -az --delete --exclude .git --exclude target --exclude build --exclude .gradle --exclude .kotlin \
  --exclude local.properties --exclude dist ./ "$HOST:$REMOTE/"
ssh "$HOST" "cd $REMOTE && docker build -q -t airmic-build -f tools/Dockerfile.linux tools >/dev/null && \
  docker run --rm --cpus 3 -v \$PWD:/src -v airmic-cargo:/root/.cargo/registry -v airmic-target:/target \
  -e CARGO_TARGET_DIR=/target airmic-build bash -c 'set -e; cargo build --release --locked --workspace --manifest-path linux/Cargo.toml; \
  timeout 180 tools/test-pipewire.sh /target/release/airmic; tools/package-deb.sh /target/release dist'"
mkdir -p dist/linux
rsync -az "$HOST:$REMOTE/dist/" dist/linux/
ls -l dist/linux
