#!/usr/bin/env bash
# Builds a static AIS-catcher for one target with zig (inside Dockerfile.readsb, after
# build-readsb.sh, whose libusb and librtlsdr it uses). Built with no web server, no TLS and no
# databases; RTL-SDR only. Usage: build-aiscatcher.sh <arch name> <zig target> [extra flags]
set -euo pipefail
arch=$1 target=$2
shift 2
deps=/work/deps-$arch
bin=/work/zigbin-$arch
mkdir -p "$bin" /out
printf '#!/bin/sh\nexec zig cc -target %s "$@"\n' "$target $*" >"$bin/cc"
printf '#!/bin/sh\nexec zig c++ -target %s "$@"\n' "$target $*" >"$bin/c++"
printf '#!/bin/sh\nexec zig ar "$@"\n' >"$bin/ar"
printf '#!/bin/sh\nexec zig ranlib "$@"\n' >"$bin/ranlib"
chmod 0755 "$bin"/*
cmake -S /work/ais-src -B "/work/ais-$arch" -DCMAKE_SYSTEM_NAME=Linux -DCMAKE_SYSTEM_PROCESSOR="${target%%-*}" \
  -DCMAKE_C_COMPILER="$bin/cc" -DCMAKE_CXX_COMPILER="$bin/c++" -DCMAKE_AR="$bin/ar" -DCMAKE_RANLIB="$bin/ranlib" \
  -DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY -DCMAKE_EXE_LINKER_FLAGS="-static -s" \
  -DWEBVIEWER=OFF -DAPI=OFF -DDELIVERY=OFF -DOPENSSL=OFF -DPSQL=OFF -DSQLITE=OFF -DZMQ=OFF -DNMEA2000=OFF \
  -DSOXR=OFF -DSAMPLERATE=OFF -DZLIB=OFF \
  -DRTLSDR=ON -DAIRSPY=OFF -DAIRSPYHF=OFF -DHACKRF=OFF -DHYDRASDR=OFF -DSDRPLAY=OFF -DSOAPYSDR=OFF \
  -DRTLSDR_INCLUDE_DIR="$deps/include" -DRTLSDR_INCLUDE_DIRS="$deps/include" -DRTLSDR_LIBRARY="$deps/lib/librtlsdr.a" \
  -DRTLSDR_LIBRARIES="$deps/lib/librtlsdr.a;$deps/lib/libusb-1.0.a" -DCMAKE_PREFIX_PATH="$deps" -DDL_LIBRARY=dl >"/work/ais-$arch.log" 2>&1 ||
  { cat "/work/ais-$arch.log"; exit 1; }
grep -E "RTLSDR|DL_LIB" "/work/ais-$arch.log" | head -5 # shows that cmake found librtlsdr
cmake --build "/work/ais-$arch" -j4 >"/work/ais-$arch.build" 2>&1 || { tail -40 "/work/ais-$arch.build"; exit 1; }
cp "/work/ais-$arch/AIS-catcher" "/out/ais-catcher-linux-$arch"
echo "built ais-catcher-linux-$arch ($(stat -c %s "/out/ais-catcher-linux-$arch") bytes)"
