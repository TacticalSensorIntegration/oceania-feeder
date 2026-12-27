#!/usr/bin/env bash
# Runs inside the Windows build image (Dockerfile; the Makefile's windows, windows-test and map targets).
#   build.sh [all]       readsb.exe, ais-catcher.exe and wdi-simple.exe with their licences, then both installers
#   build.sh readsb | aiscatcher | libwdi      one of the three programs
#   build.sh installer   $OUT/FeederSetup.exe (the feeder) and $OUT/RtlSdrDriverSetup.exe (the USB driver, on its own)
#   build.sh linuxmap    the Linux bundle's map folder
#   build.sh test        the tests under tests/, on the installers in $OUT
set -euo pipefail
OUT=${OUT:-/out}
WORK=${WORK:-/tmp/work}
READSB_REPO=${READSB_REPO:-https://github.com/M1NGS/readsb.git}
READSB_REF=${READSB_REF:-933e075c053b0be997d4c89eac83580a140d9088}   # win-port branch
LIBWDI_REF=${LIBWDI_REF:-v1.5.1}
AISCATCHER_TAG=${AISCATCHER_TAG:-v0.71}
AISCATCHER_REF=${AISCATCHER_REF:-a3cb3bf8f30b462dff58c9b874dd9d932b45406a}
mkdir -p "$OUT" "$WORK" "$OUT/licenses"
JOBS=$(nproc)

build_readsb() {
  echo "=== readsb (Windows port) @ $READSB_REF"
  rm -rf "$WORK/readsb" && git clone -q "$READSB_REPO" "$WORK/readsb"
  cd "$WORK/readsb" && git checkout -q "$READSB_REF"
  # The port has no connect() shim: a non-blocking connect reports WSAEWOULDBLOCK, readsb looks for
  # EINPROGRESS, so every outbound connection (net-connector) fails with "Invalid argument".
  git apply /src/windows/readsb-win-connect.patch
  # UNAME override selects the MinGW block in Makefile.win; deps are static in $PREFIX.
  make -f Makefile.win -j"$JOBS" readsb \
    UNAME=MINGW64_NT-cross \
    CC="$CC -static -Drtlsdr_STATIC -I$PREFIX/include -L$PREFIX/lib" \
    RTLSDR=yes RTLSDR_PREFIX="$PREFIX" DISABLE_INTERACTIVE=yes \
    LIBS="-pthread -lm -lzstd -lz -lws2_32"
  $STRIP readsb.exe
  cp readsb.exe "$OUT/"
  cp LICENSE "$OUT/licenses/readsb-LICENSE.txt" 2>/dev/null || cp COPYING "$OUT/licenses/readsb-COPYING.txt"
}

# AIS-catcher: ships from an RTL-SDR of their own. Built with no web server, no TLS and no databases; RTL-SDR only.
build_aiscatcher() {
  echo "=== AIS-catcher @ $AISCATCHER_REF"
  rm -rf "$WORK/ais" && git clone -q --depth 1 -b "$AISCATCHER_TAG" https://github.com/jvde-github/AIS-catcher.git "$WORK/ais" 2>/dev/null
  test "$(git -C "$WORK/ais" rev-parse HEAD)" = "$AISCATCHER_REF"
  # Its sources name Windows' headers with capitals; here file names are case-sensitive.
  mkdir "$WORK/ais/caps"
  grep -rhoE '#include *<[A-Za-z0-9_]+\.h>' "$WORK/ais/Source" | grep -oE '[A-Za-z0-9_]+\.h' | grep '[A-Z]' | sort -u | while read -r h; do
    if [ -f "/usr/$TP/include/${h,,}" ] && [ ! -f "/usr/$TP/include/$h" ]; then echo "#include <${h,,}>" >"$WORK/ais/caps/$h"; fi
  done
  cmake -S "$WORK/ais" -B "$WORK/ais/out" -DCMAKE_TOOLCHAIN_FILE=/deps/mingw.cmake -DCMAKE_BUILD_TYPE=Release \
    -DWEBVIEWER=OFF -DAPI=OFF -DDELIVERY=OFF -DOPENSSL=OFF -DPSQL=OFF -DSQLITE=OFF -DZMQ=OFF -DNMEA2000=OFF -DSOXR=OFF -DSAMPLERATE=OFF -DZLIB=OFF \
    -DRTLSDR=ON -DAIRSPY=OFF -DAIRSPYHF=OFF -DHACKRF=OFF -DHYDRASDR=OFF -DSDRPLAY=OFF -DSOAPYSDR=OFF \
    -DRTLSDR_INCLUDE_DIR="$PREFIX/include" -DRTLSDR_LIBRARY="$PREFIX/lib/librtlsdr.a" \
    -DRTLSDR_LIBRARIES="$PREFIX/lib/librtlsdr.a;$PREFIX/lib/libusb-1.0.a" -DCMAKE_PREFIX_PATH="$PREFIX" \
    -DCMAKE_CXX_FLAGS_RELEASE="-O3 -DNDEBUG -Drtlsdr_STATIC -I$WORK/ais/caps" -DCMAKE_EXE_LINKER_FLAGS="-static" -DCMAKE_CXX_STANDARD_LIBRARIES="-lws2_32 -liphlpapi"
  cmake --build "$WORK/ais/out" -j"$JOBS"
  $STRIP "$WORK/ais/out/AIS-catcher.exe"
  cp "$WORK/ais/out/AIS-catcher.exe" "$OUT/ais-catcher.exe"
  cp "$WORK/ais/LICENSE" "$OUT/licenses/AIS-catcher-LICENSE.txt"
  # Only Windows' own DLLs, and nothing for TLS.
  if "$TP-objdump" -p "$OUT/ais-catcher.exe" | grep 'DLL Name' | grep -iE 'libusb|rtlsdr|ssl|crypto|stdc|gcc|pthread'; then
    echo "ais-catcher.exe needs a DLL that isn't shipped"; exit 1
  fi
}

build_libwdi() {
  echo "=== libwdi @ $LIBWDI_REF"
  # WDK path contains spaces; give libwdi's makefiles a clean path
  WDK8="$WORK/wdk8"; ln -sfn "/opt/wdk/Program Files/Windows Kits/8.0" "$WDK8"
  rm -rf "$WORK/libwdi" && git clone -q --depth 1 -b "$LIBWDI_REF" https://github.com/pbatard/libwdi.git "$WORK/libwdi"
  cd "$WORK/libwdi"
  ./bootstrap.sh >/dev/null 2>&1 || autoreconf -fi
  RC="$WINDRES" DLLTOOL="$TP-dlltool" ./configure -q --host="$HOST" --disable-32bit --enable-examples-build --disable-debug --disable-shared \
    --with-wdkdir="$WDK8" --with-wdfver=1011 --with-libusb0="" --with-libusbk=""
  # configure skips its WDK file probes when cross-compiling; supply what it would have detected
  # (WDK 8.0 layout: redist/wdf/x64/{WdfCoInstaller01011,winusbcoinstaller2}.dll)
  test -f "$WDK8/redist/wdf/x64/winusbcoinstaller2.dll"
  # Into the template too: make sometimes runs configure again (its files' times are those of the
  # clone), and config.h is then written afresh from config.h.in.
  printf '#define COINSTALLER_DIR "wdf"\n#define X64_DIR "x64"\n' | tee -a config.h >> config.h.in
  make -j"$JOBS"
  $STRIP examples/wdi-simple.exe
  cp examples/wdi-simple.exe "$OUT/"
  cp COPYING "$OUT/licenses/libwdi-COPYING.txt"
}

# Where the source of each program in FeederSetup.exe is, at the version used (the Dockerfile's ARGs).
write_sources() {
  local f=/src/windows/Dockerfile
  ref() { sed -n "s/^ARG $1=//p" "$f" | head -n1; }
  cat <<EOF
readsb        ${READSB_REPO%.git}/tree/$READSB_REF, with windows/readsb-win-connect.patch
AIS-catcher   https://github.com/jvde-github/AIS-catcher/tree/$AISCATCHER_REF
librtlsdr     https://github.com/rtlsdrblog/rtl-sdr-blog/tree/$(ref RTLSDR_REF)
libusb        https://github.com/libusb/libusb/tree/$(ref LIBUSB_REF)
zlib          https://github.com/madler/zlib/tree/$(ref ZLIB_REF)
zstd          https://github.com/facebook/zstd/tree/$(ref ZSTD_REF)
tar1090       https://github.com/wiedehopf/tar1090/tree/$(ref TAR1090_REF)
The build scripts, the patch and oceania-feeder's source are in the repository this installer was released from.
EOF
}

# The local map: tar1090's page, the banner that says when there is no receiver, the aircraft list
# (db2, as tar1090 expects), into a folder that doesn't exist yet. The Windows tray program serves it;
# on Linux, oceania-feeder does (with network/ inside it).
stage_map() {
  cp -r /opt/tar1090/html "$1"
  cat /src/web/map-config.js >> "$1/config.js"
  python3 /src/windows/aircraft/aircraft.py db "$1/db2"
}

# The Linux bundle's map folder ($OUT/map) and the licences of what is in it ($OUT/map-licenses).
# Made in the container's own temporary folder first, then copied over what is there.
build_linux_map() {
  echo "=== map for Linux"
  local t
  t=$(mktemp -d)
  stage_map "$t/map"
  cp -r /src/web/network "$t/map/network"
  mkdir -p "$t/map-licenses" "$OUT/map" "$OUT/map-licenses"
  cp /opt/tar1090/LICENSE "$t/map-licenses/tar1090-LICENSE.txt"
  cp /src/windows/aircraft/LICENSE-DATA.txt "$t/map-licenses/aircraft-data.txt"
  cp -rT "$t/map" "$OUT/map"
  cp -rT "$t/map-licenses" "$OUT/map-licenses"
}

run_tests() {
  rc=0
  # Setup programs made by Inno Setup need a display even when silent, hence Xvfb.
  for t in /src/windows/tests/test_*.sh; do echo "=== $(basename "$t")"; xvfb-run -a bash "$t" || rc=1; done
  exit $rc
}

# Packages the built binaries into FeederSetup.exe with Inno Setup (ISCC under Wine): the feeder, without anything
# for the USB driver (that is RtlSdrDriverSetup.exe, build_driver_installer below).
# FEED_HOST / FEED_PORT are written to a new feeder.ini; without FEED_HOST (the public installer) it names no host and
# the feeder sends nowhere until it is linked. INSTALLER_OUT overrides the output dir.
# FEED_SERVER is the server a linked feeder uses (helper.toml). FEEDER_EXE is oceania-feeder.exe and FEEDER_LICENSES
# the licences of its crates, both from `make feeder-windows`.
build_installer() {
  local iout=${INSTALLER_OUT:-$OUT} host=${FEED_HOST:-} port=${FEED_PORT:-30004} stage hostdef=()
  local server=${FEED_SERVER:-feed.oceania.watch} feeder=${FEEDER_EXE:-/src/dist/feeder/oceania-feeder.exe}
  if [ -n "$host" ]; then
    hostdef=("/DFeedHost=$host")
    echo "=== installer (PRIVATE BUILD: a new install feeds $host:$port until linked; linked feeders use $server)"
  else
    echo "=== installer (a new install feeds nowhere until linked; linked feeders use $server)"
  fi
  test -f "$OUT/readsb.exe" || { echo "missing $OUT/readsb.exe - build it first"; exit 1; }
  local feeder_lic=${FEEDER_LICENSES:-/src/dist/feeder/THIRD-PARTY-oceania-feeder-windows.txt}
  test -f "$feeder" || { echo "missing $feeder - run 'make feeder-windows' first"; exit 1; }
  local trayexe; trayexe=$(dirname "$feeder")/OceaniaFeederTray.exe
  test -f "$trayexe" || { echo "missing $trayexe - run 'make feeder-windows' first"; exit 1; }
  test -s "$feeder_lic" || { echo "missing $feeder_lic - run 'make feeder-windows' first"; exit 1; }
  stage=$(mktemp -d "$WORK/stage.XXXXXX")
  mkdir -p "$stage/licenses" "$iout"
  test -f "$OUT/ais-catcher.exe" || { echo "missing $OUT/ais-catcher.exe - run 'build.sh aiscatcher' first"; exit 1; }
  cp "$OUT/readsb.exe" "$OUT/ais-catcher.exe" "$stage/"
  cp "$feeder" "$stage/oceania-feeder.exe"
  cp "$trayexe" "$stage/OceaniaFeederTray.exe"
  cp "$feeder_lic" "$stage/licenses/oceania-feeder-THIRD-PARTY.txt"
  cp "$OUT"/licenses/* "$stage/licenses/"
  rm -f "$stage/licenses/libwdi-COPYING.txt"     # the driver tool's, which is in the other installer
  # The pages the tray program serves on localhost, tar1090's map among them (its aircraft list is in db2).
  mkdir -p "$stage/tray"
  cp -r /src/web/setup "$stage/tray/setup"
  cp -r /src/web/network "$stage/tray/network"
  stage_map "$stage/tray/map"
  cp /src/windows/aircraft/LICENSE-DATA.txt "$stage/licenses/aircraft-data.txt"
  cp /opt/tar1090/LICENSE "$stage/licenses/tar1090-LICENSE.txt"
  # The libraries built into readsb.exe, and where the sources of everything are.
  cp /deps/rtlsdr/COPYING "$stage/licenses/librtlsdr-COPYING.txt"
  cp /deps/libusb/COPYING "$stage/licenses/libusb-COPYING.txt"
  cp /deps/zlib/LICENSE "$stage/licenses/zlib-LICENSE.txt"
  cp /deps/zstd/LICENSE "$stage/licenses/zstd-LICENSE.txt"
  write_sources > "$stage/licenses/SOURCES.txt"
  export WINEPREFIX="$WORK/wineprefix-iscc" WINEDEBUG=-all
  wine /opt/innosetup/ISCC.exe /Q "${hostdef[@]}" "/DFeedPort=$port" "/DFeedServer=$server" \
    "/DStageDir=$(winepath -w "$stage")" "/DOutDir=$(winepath -w "$iout")" \
    "$(winepath -w /src/windows/installer/feeder.iss)"
  test -f "$iout/FeederSetup.exe"
  sign_installer "$iout/FeederSetup.exe"
  ls -la "$iout/FeederSetup.exe"
}

# Packages the driver tool into RtlSdrDriverSetup.exe: wdi-simple.exe, the script that runs it and libwdi's licence.
build_driver_installer() {
  local iout=${INSTALLER_OUT:-$OUT} stage
  echo "=== driver installer"
  test -f "$OUT/wdi-simple.exe" || { echo "missing $OUT/wdi-simple.exe - build it first (make windows-libwdi)"; exit 1; }
  test -f "$OUT/licenses/libwdi-COPYING.txt" || { echo "missing $OUT/licenses/libwdi-COPYING.txt - build libwdi first"; exit 1; }
  stage=$(mktemp -d "$WORK/driverstage.XXXXXX")
  mkdir -p "$stage/licenses" "$iout"
  cp "$OUT/wdi-simple.exe" /src/windows/driver/install-driver.cmd "$stage/"
  cp "$OUT/licenses/libwdi-COPYING.txt" "$stage/licenses/"
  export WINEPREFIX="$WORK/wineprefix-iscc" WINEDEBUG=-all
  wine /opt/innosetup/ISCC.exe /Q "/DStageDir=$(winepath -w "$stage")" "/DOutDir=$(winepath -w "$iout")" \
    "$(winepath -w /src/windows/driver/driver.iss)"
  test -f "$iout/RtlSdrDriverSetup.exe"
  sign_installer "$iout/RtlSdrDriverSetup.exe" "RTL-SDR USB driver for the oceania.watch feeder"
  ls -la "$iout/RtlSdrDriverSetup.exe"
}

# Signs an installer (Authenticode, SHA-256, timestamped) when SIGN_PFX names a PKCS#12 certificate; its password
# comes from SIGN_PFX_PASSWORD. SIGN_TS_URL picks the timestamp server ("" for none). Without SIGN_PFX nothing is
# signed, and this says so: Windows then shows "unknown publisher" and SmartScreen may warn.
sign_installer() {
  local exe=$1 title=${2:-Oceania Feeder} pass ts=() rc=0
  if [ -z "${SIGN_PFX:-}" ]; then
    echo "=== signing: no SIGN_PFX given, so $(basename "$exe") is NOT SIGNED"
    return 0
  fi
  test -f "$SIGN_PFX" || { echo "signing: SIGN_PFX=$SIGN_PFX not found"; exit 1; }
  echo "=== signing $(basename "$exe") with $SIGN_PFX"
  [ -n "${SIGN_TS_URL-http://timestamp.digicert.com}" ] && ts=(-ts "${SIGN_TS_URL-http://timestamp.digicert.com}")
  # The password goes through a file only this user can read, not the command line; the file is emptied afterwards.
  pass=$(mktemp "$WORK/sign.XXXXXX") && chmod 600 "$pass"
  printf '%s' "${SIGN_PFX_PASSWORD:-}" > "$pass"
  osslsigncode sign -pkcs12 "$SIGN_PFX" -readpass "$pass" -h sha256 -n "$title" -i https://oceania.watch \
    "${ts[@]}" -in "$exe" -out "$exe.signed" >"$WORK/sign.log" 2>&1 || rc=$?
  : > "$pass"
  if [ "$rc" != 0 ] || [ ! -s "$exe.signed" ]; then cat "$WORK/sign.log"; echo "signing FAILED"; exit 1; fi
  mv "$exe.signed" "$exe"
  echo "    signed$([ ${#ts[@]} -gt 0 ] && echo " and timestamped (${ts[1]})" || echo ", no timestamp")"
}

case "${1:-all}" in
  test) run_tests ;;
  installer) build_installer; build_driver_installer; exit 0 ;;
  linuxmap) build_linux_map; exit 0 ;;
  readsb) build_readsb ;;
  libwdi) build_libwdi ;;
  aiscatcher) build_aiscatcher ;;
  all) build_readsb; build_aiscatcher; build_libwdi; build_installer; build_driver_installer ;;
esac
echo "=== artifacts"; ls -la "$OUT"; file "$OUT"/*.exe
echo "=== smoke test (wine)"
export WINEPREFIX="$WORK/wineprefix" WINEDEBUG=-all
WINE=/usr/lib/wine/wine64
if [ -f "$OUT/readsb.exe" ]; then timeout 240 $WINE "$OUT/readsb.exe" --version 2>&1 | grep -m1 "readsb version" || echo "readsb smoke test FAILED"; fi
if [ -f "$OUT/ais-catcher.exe" ]; then timeout 120 $WINE "$OUT/ais-catcher.exe" -h 2>&1 | grep -m1 "AIS-catcher" || echo "AIS-catcher smoke test FAILED"; fi
if [ -f "$OUT/wdi-simple.exe" ]; then timeout 120 $WINE "$OUT/wdi-simple.exe" --help 2>/dev/null | grep -m1 -- "--vid" >/dev/null && echo "wdi-simple OK" || echo "wdi-simple smoke test FAILED"; fi
