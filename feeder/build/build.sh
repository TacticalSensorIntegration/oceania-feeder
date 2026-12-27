#!/usr/bin/env bash
# Builds oceania-feeder inside the build image. Usage: build.sh linux|windows
# /src is the repository, /out the output directory.
set -euo pipefail
cd /src/feeder
export CARGO_HOME=/src/feeder/target/docker-cargo
export CARGO_TARGET_DIR=/src/feeder/target/docker
case "${1:-}" in
  linux)
    for pair in x86_64-unknown-linux-musl:amd64 aarch64-unknown-linux-musl:arm64 armv7-unknown-linux-musleabihf:armv7; do
      t=${pair%%:*} a=${pair##*:}
      cargo zigbuild --release --locked --target "$t"
      cp "$CARGO_TARGET_DIR/$t/release/oceania-feeder" "/out/oceania-feeder-linux-$a"
    done
    ;;
  windows)
    cargo build --release --locked --target x86_64-pc-windows-gnu --features tray
    cp "$CARGO_TARGET_DIR/x86_64-pc-windows-gnu/release/oceania-feeder.exe" /out/oceania-feeder.exe
    cp "$CARGO_TARGET_DIR/x86_64-pc-windows-gnu/release/OceaniaFeederTray.exe" /out/OceaniaFeederTray.exe
    ;;
  *) echo "usage: build.sh linux|windows" >&2; exit 2 ;;
esac
cd /out && find . -maxdepth 1 \( -name 'oceania-feeder*' -o -name OceaniaFeederTray.exe \) -printf '%P\0' | sort -z | xargs -0 sha256sum > SHA256SUMS
