#!/usr/bin/env bash
# Runs the built binaries in the verify image: each Linux one under qemu-user (static, no
# loader needed), the exe under wine. Usage: verify.sh linux|windows
set -euo pipefail
cd /out
want="oceania-feeder $(sed -n 's/^version = "\(.*\)"/\1/p' /src/feeder/Cargo.toml | head -n1)"
check() {
  local name=$1; shift
  local got
  got=$("$@" --version 2>/dev/null | tr -d '\r')
  if [ "$got" != "$want" ]; then
    echo "FAIL $name: got '$got', want '$want'" >&2
    exit 1
  fi
  echo "ok   $name: $got ($(stat -c %s "$name") bytes)"
}
case "${1:-}" in
  linux)
    for a in amd64 arm64 armv7; do
      f=oceania-feeder-linux-$a
      file "$f" | grep -q 'statically linked' || { echo "FAIL $f is not static: $(file "$f")" >&2; exit 1; }
      echo "     $(file -b "$f" | cut -d, -f1-2)"
    done
    check oceania-feeder-linux-amd64 qemu-x86_64 ./oceania-feeder-linux-amd64
    check oceania-feeder-linux-arm64 qemu-aarch64 ./oceania-feeder-linux-arm64
    check oceania-feeder-linux-armv7 qemu-arm ./oceania-feeder-linux-armv7
    # Beyond --version: the arm builds parse a config and print a status error in plain words.
    qemu-aarch64 ./oceania-feeder-linux-arm64 status --config /tmp/none/feeder.toml 2>&1 | head -n1 || true
    ;;
  windows)
    # wine refuses a prefix or home it does not own (the container runs as the caller's uid).
    HOME=$(mktemp -d) WINEPREFIX=$(mktemp -d)/wine
    export HOME WINEPREFIX
    echo "     $(file -b oceania-feeder.exe)"
    check oceania-feeder.exe wine ./oceania-feeder.exe
    # `run` keeps the token-free link.ini in --state-dir, not in the settings file's folder
    # (which the installer closes to ordinary users).
    t=$(mktemp -d); mkdir "$t/cfg"; cd "$t"
    wine /out/oceania-feeder.exe run --config cfg/feeder.toml --state-dir state >run.log 2>&1 &
    pid=$!
    for _ in $(seq 60); do [ -f state/link.ini ] && break; sleep 0.5; done
    kill "$pid" 2>/dev/null || true
    if [ "$(tr -d '\r' < state/link.ini 2>/dev/null)" != "linked=0" ] || [ -e cfg/link.ini ]; then
      echo "FAIL link.ini: want it in --state-dir only" >&2; ls -la cfg state >&2 || true; tail -n 20 run.log >&2
      exit 1
    fi
    echo "ok   oceania-feeder.exe run: link.ini is in --state-dir, not beside the settings"
    ;;
  *) echo "usage: verify.sh linux|windows" >&2; exit 2 ;;
esac
