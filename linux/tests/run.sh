#!/usr/bin/env bash
# Runs the Linux install tests in throwaway systemd containers (make test):
#   debian13         Debian 13 amd64
#   ubuntu2404       Ubuntu 24.04 amd64 (links after the install, without a terminal)
#   scratch13        Debian 13 amd64 without a receiver: the script sets one up (scratch.sh)
#   scratch2404      the same on Ubuntu 24.04
#   debian13-arm64   Debian 13 arm64 under qemu-user (see arm64-boot.sh); only when asked for by name:
#                    ARM is tested on a real Pi, and four checks fail under the emulator by its own doing
# Usage: run.sh [system...]   (default: the four amd64 ones, side by side)
# Needs dist/linux/readsb (make readsb) and dist/linux/map-stage (make map); the test oceania-feeder,
# which trusts a test CA, is built here.
# /tmp in the containers is noexec (Docker's default for --tmpfs), as on hardened systems.
# Containers, images and folders are all named tl-*; containers have no network ("none") except
# while the arm64 root is first provisioned, and publish no ports.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
work=$repo/dist/linux-test
systems=("$@")
[ ${#systems[@]} -gt 0 ] || systems=(debian13 ubuntu2404 scratch13 scratch2404)
DEBIAN=debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
UBUNTU=ubuntu:24.04@sha256:b70dd3c4c01054b2d52f59986b17a9b070612a0a8eee1bc8a8dde885bd120e18
FEEDER_IMG=${FEEDER_IMG:-tl-feeder-build}

[ -f "$repo/dist/linux/readsb/readsb-linux-amd64" ] || { echo "dist/linux/readsb is missing: run make readsb" >&2; exit 1; }

# The test oceania-feeder (trusts the test CA) for amd64 and arm64.
mkdir -p "$work/feeder" "$work/cache"
docker build -q --target build -t "$FEEDER_IMG" "$repo/feeder/build" >/dev/null
docker run --rm -u "$(id -u):$(id -g)" -e HOME=/tmp -v "$repo:/src:ro" -v "$work/cache:/work" -v "$work/feeder:/out" \
  "$FEEDER_IMG" /src/linux/tests/build-test-feeder.sh /src/feeder /out >/dev/null

# Two bundles: v1 is installed, v2 is the upgrade. Same programs, different versions; v2 has one
# more licence file, so a rolled-back upgrade shows whether the licences came back too.
rm -rf "$work/v1" "$work/v2" "$work/readsb-v2"
"$repo/linux/bundle.sh" --feeder "$work/feeder" --readsb "$repo/dist/linux/readsb" --map "$repo/dist/linux/map-stage" --out "$work/v1" \
  --version 0.1.0-test1 --arches "amd64 arm64" >/dev/null
cp -r "$repo/dist/linux/readsb" "$work/readsb-v2"
echo "test licence, only in v2" >"$work/readsb-v2/licenses/tl-v2-only.txt"
"$repo/linux/bundle.sh" --feeder "$work/feeder" --readsb "$work/readsb-v2" --map "$repo/dist/linux/map-stage" --out "$work/v2" \
  --version 0.1.0-test2 --arches "amd64 arm64" >/dev/null
echo 0.1.0-test2 >"$work/v2/VERSION"

# The image build context: the test files and the made-up receiver and server (sim/).
ctx=$work/ctx
rm -rf "$ctx" && mkdir -p "$ctx"
cp "$here"/{Dockerfile,provision.sh,arm64-boot.sh} "$repo"/sim/{beast_sim,receiver_sim,server_sim}.py "$ctx/"
ctx_hash=$(cat "$ctx"/* | sha256sum | cut -c1-12)

new_run_dir() { # a folder mounted at /tl: the bundles, the template, the tests, the results
  local d=$work/run-$1
  rm -rf "$d" && mkdir -p "$d/out"
  cp -r "$work/v1" "$work/v2" "$d/"
  cp "$repo/linux/install.sh" "$d/template-install.sh"
  cp "$here/inside.sh" "$here/scratch.sh" "$here/lib.sh" "$repo/sim/aero_sim.py" "$d/"
  echo "$d"
}

run_amd64() { # run_amd64 <name> <base image> <link mode>
  local name=$1 base=$2 mode=$3 d c=tl-$1 rc=0
  docker build -q --target system --build-arg BASE="$base" -t "tl-sys-$name:$ctx_hash" "$ctx" >/dev/null
  d=$(new_run_dir "$name")
  docker rm -f "$c" >/dev/null 2>&1 || true
  docker run -d --name "$c" --privileged --cgroupns=private --network none \
    --tmpfs /run --tmpfs /run/lock --tmpfs /tmp -v "$d:/tl" "tl-sys-$name:$ctx_hash" >/dev/null
  docker exec "$c" sh -c 'echo "127.0.0.1 feed.test" >>/etc/hosts'
  if [ "$mode" = scratch ]; then
    docker exec "$c" bash /tl/scratch.sh "$name" || rc=$?
  else
    docker exec "$c" bash /tl/inside.sh "$name" "$mode" || rc=$?
  fi
  docker exec "$c" journalctl --no-pager -b >"$d/out/journal.txt" 2>&1 || true
  docker exec "$c" chown -R "$(id -u):$(id -g)" /tl
  docker rm -f "$c" >/dev/null
  return $rc
}

run_arm64() {
  local name=debian13-arm64 d c=tl-debian13-arm64 rc=0 img="tl-armrunner-ready:$ctx_hash" pid=""
  if ! docker image inspect "$img" >/dev/null 2>&1; then
    docker build -q --target armrunner -t "tl-armrunner:$ctx_hash" "$ctx" >/dev/null
    docker rm -f tl-arm-provision >/dev/null 2>&1 || true
    # Provisioning needs the network once (apt); the booted system never has it.
    docker run --name tl-arm-provision --privileged "tl-armrunner:$ctx_hash" bash /arm64-boot.sh provision
    docker commit tl-arm-provision "$img" >/dev/null
    docker rm tl-arm-provision >/dev/null
  fi
  d=$(new_run_dir "$name")
  docker rm -f "$c" >/dev/null 2>&1 || true
  docker run -d --name "$c" --privileged --cgroupns=private --network none -v "$d:/tl" "$img" \
    bash /arm64-boot.sh boot >/dev/null
  for _ in $(seq 1 120); do
    pid=$(docker exec "$c" sh -c 'for p in /proc/[0-9]*; do case "$(tr "\0" " " <$p/cmdline 2>/dev/null)" in "/usr/bin/qemu-aarch64 /lib/systemd/systemd"*) echo ${p#/proc/}; exit;; esac; done' || true)
    [ -z "$pid" ] || break
    sleep 1
  done
  [ -n "$pid" ] || { echo "the arm64 system didn't boot" >&2; docker logs "$c" | tail -20; docker rm -f "$c" >/dev/null; return 1; }
  # Under qemu-user, systemd can't build the services' mount namespaces (exit 226/NAMESPACE), so
  # this system relaxes exactly those settings for our three units with drop-ins made before the
  # first snapshot. The amd64 systems run the units as shipped.
  docker exec "$c" nsenter -t "$pid" -a bash -c '
    for u in oceania-feeder-helper oceania-feeder-readsb oceania-feeder-mlat; do
      mkdir -p /etc/systemd/system/$u.service.d
      printf "[Service]\nProtectSystem=no\nProtectHome=no\nPrivateTmp=no\nPrivateDevices=no\nProtectKernelTunables=no\nProtectKernelModules=no\nProtectKernelLogs=no\nProtectControlGroups=no\nProtectProc=default\nProcSubset=all\nInaccessiblePaths=\n" \
        >/etc/systemd/system/$u.service.d/tl-qemu.conf
    done
    mkdir -p /etc/systemd/system/systemd-journald.service.d
    printf "[Service]\nImportCredential=\nLoadCredential=\n" >/etc/systemd/system/systemd-journald.service.d/tl-qemu.conf
    systemctl daemon-reload; systemctl restart systemd-journald 2>/dev/null || true'
  docker exec "$c" nsenter -t "$pid" -a bash /tl/inside.sh "$name" during || rc=$?
  docker exec "$c" nsenter -t "$pid" -a journalctl --no-pager -b >"$d/out/journal.txt" 2>&1 || true
  docker exec "$c" chown -R "$(id -u):$(id -g)" /tl
  docker rm -f "$c" >/dev/null
  return $rc
}

# Each system runs in its own container, all at the same time; the output comes one after the other.
run_one() {
  case $1 in
    debian13) run_amd64 "$1" "$DEBIAN" during ;;
    ubuntu2404) run_amd64 "$1" "$UBUNTU" after ;;
    scratch13) run_amd64 "$1" "$DEBIAN" scratch ;;
    scratch2404) run_amd64 "$1" "$UBUNTU" scratch ;;
    debian13-arm64) run_arm64 ;;
    *) echo "unknown system $1" >&2; return 2 ;;
  esac
}
status=0
pids=()
for s in "${systems[@]}"; do
  rm -f "$work/run-$s/out/$s/result"
  run_one "$s" >"$work/$s.log" 2>&1 &
  pids+=("$!")
done
for i in "${!systems[@]}"; do
  wait "${pids[$i]}" || status=1
  cat "$work/${systems[$i]}.log"
done
echo "=== summary"
for s in "${systems[@]}"; do
  echo "$s: $(cat "$work/run-$s/out/$s/result" 2>/dev/null || echo 'no result') (passed failed)"
done
exit $status
