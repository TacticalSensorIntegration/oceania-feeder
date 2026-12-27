#!/usr/bin/env bash
# Makes the Linux feeder bundle and its install script:
#   <out>/oceania-feeder-<version>-linux.tar.gz   oceania-feeder, readsb and AIS-catcher per architecture, the units, the
#                                                 licences, the Docker files and install.sh (the copy kept on the
#                                                 computer for --status, --link and --uninstall)
#   <out>/install.sh                              install.sh with the version and the bundle's SHA-256
# Usage: bundle.sh --feeder DIR --readsb DIR --map DIR --out DIR [--version V] [--arches "amd64 arm64 armv7"]
#                  [--download-base URL] [--feeder-licenses FILE]
# --download-base is the https:// folder the tarball will be downloaded from (a GitHub release);
# without it install.sh needs the tarball next to it or --bundle.
# --feeder holds oceania-feeder-linux-<arch> (dist/feeder), --readsb holds readsb-linux-<arch> and
# ais-catcher-linux-<arch> plus licenses/ (dist/linux/readsb), --map holds map/ and map-licenses/
# (dist/linux/map-stage). --feeder-licenses is the crate list from third-party.py.
# The tarball is reproducible: sorted names, fixed times, owner root.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
feeder="" readsb="" map="" out="" version="" arches="amd64 arm64 armv7" feeder_licenses="" base=""
while [ $# -gt 0 ]; do
  case $1 in
    --feeder) feeder=$2; shift ;;
    --readsb) readsb=$2; shift ;;
    --map) map=$2; shift ;;
    --out) out=$2; shift ;;
    --version) version=$2; shift ;;
    --download-base) base=${2%/}; shift ;;
    --arches) arches=$2; shift ;;
    --feeder-licenses) feeder_licenses=$2; shift ;;
    *) echo "unknown option $1" >&2; exit 2 ;;
  esac
  shift
done
if [ -z "$feeder" ] || [ -z "$readsb" ] || [ -z "$map" ] || [ -z "$out" ]; then
  echo "usage: $0 --feeder DIR --readsb DIR --map DIR --out DIR" >&2
  exit 2
fi
[ -n "$version" ] || version=$(cat "$here/VERSION")
[[ $version =~ ^[0-9A-Za-z.+-]+$ ]] || { echo "bad version: $version" >&2; exit 2; }

url=""
if [ -n "$base" ]; then
  [[ $base =~ ^https://[A-Za-z0-9./_-]+$ ]] || { echo "bad --download-base: $base" >&2; exit 2; }
  url="$base/oceania-feeder-$version-linux.tar.gz"
fi

# stamp <sha256>: install.sh with the version, the bundle's address and that checksum filled in.
stamp() { sed -e "s/@BUNDLE_SHA256@/$1/" -e "s|@BUNDLE_URL@|$url|" -e "s/@VERSION@/$version/" "$here/install.sh"; }

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
root="$stage/oceania-feeder-$version"
mkdir -p "$root/bin" "$root/units" "$root/licenses" "$root/docker"
for a in $arches; do
  install -m 0755 "$feeder/oceania-feeder-linux-$a" "$root/bin/oceania-feeder-linux-$a"
  install -m 0755 "$readsb/readsb-linux-$a" "$root/bin/readsb-linux-$a"
  install -m 0755 "$readsb/ais-catcher-linux-$a" "$root/bin/ais-catcher-linux-$a"
done
install -m 0644 "$here"/units/*.service "$root/units/"
# The local map oceania-feeder serves (`make map`): tar1090, the aircraft list, the Network page.
if [ ! -f "$map/map/index.html" ] || [ ! -f "$map/map/network/index.html" ]; then
  echo "no map in --map $map" >&2; exit 2
fi
cp -r "$map/map" "$root/map"
chmod -R u=rwX,go=rX "$root/map"
# Docker: built from this same folder on the user's computer.
install -m 0644 "$here/../docker/Dockerfile" "$root/docker/Dockerfile"
install -m 0755 "$here/../docker/entrypoint.sh" "$root/docker/entrypoint.sh"
sed "s/@VERSION@/$version/" "$here/../docker/compose.yaml" >"$root/docker/compose.yaml"
chmod 0644 "$root/docker/compose.yaml"
if [ -d "$readsb/licenses" ]; then install -m 0644 "$readsb"/licenses/* "$root/licenses/"; fi
install -m 0644 "$map"/map-licenses/* "$root/licenses/"
if [ -n "$feeder_licenses" ]; then install -m 0644 "$feeder_licenses" "$root/licenses/THIRD-PARTY-oceania-feeder.txt"; fi
printf 'oceania-feeder %s\nfeeder in https://github.com/TacticalSensorIntegration/oceania-feeder at tag v%s\n' "$version" "$version" >>"$root/licenses/SOURCES.txt"
# The copy of install.sh that stays on the computer: it manages the install, it can't install.
stamp installed-copy >"$root/install.sh"
chmod 0755 "$root/install.sh"
printf '%s\n' "$version" >"$root/VERSION"
(cd "$root" && find . -type f | sed 's|^\./||' | sort | xargs sha256sum >"$stage/SHA256SUMS")
mv "$stage/SHA256SUMS" "$root/SHA256SUMS"

mkdir -p "$out"
tarball="$out/oceania-feeder-$version-linux.tar.gz"
tar -C "$stage" --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -cf - "oceania-feeder-$version" |
  gzip -n -9 >"$tarball.tmp"
mv -f "$tarball.tmp" "$tarball"
sum=$(sha256sum "$tarball" | cut -d' ' -f1)
stamp "$sum" >"$out/install.sh.tmp"
chmod 0755 "$out/install.sh.tmp"
mv -f "$out/install.sh.tmp" "$out/install.sh"
echo "$tarball ($(stat -c %s "$tarball") bytes, sha256 $sum)"
echo "$out/install.sh"
