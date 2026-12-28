# shellcheck shell=bash
# How readsb, AIS-catcher and libwdi's wdi-simple are built for Windows, in the image made from the Dockerfile here.
# Read by build.sh, which sets OUT (where they go), WORK and JOBS, with this folder at /src/windows.
READSB_REPO=${READSB_REPO:-https://github.com/M1NGS/readsb.git}
READSB_REF=${READSB_REF:-933e075c053b0be997d4c89eac83580a140d9088}   # win-port branch
LIBWDI_REF=${LIBWDI_REF:-v1.5.1}
AISCATCHER_TAG=${AISCATCHER_TAG:-v0.71}
AISCATCHER_REF=${AISCATCHER_REF:-a3cb3bf8f30b462dff58c9b874dd9d932b45406a}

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
