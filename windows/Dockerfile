# Windows cross-build environment for the feeder (runs on Linux, produces x86_64 Windows binaries).
# Built and run by the Makefile: make windows, make windows-test, make map.
# Debian trixie: provides the UCRT-targeting MinGW-w64 toolchain (matches MSYS2 UCRT64) + wine for smoke tests
FROM debian:trixie

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates curl git make cmake pkg-config autoconf automake libtool \
        gcc-mingw-w64-ucrt64 g++-mingw-w64-ucrt64 mingw-w64-tools \
        nsis msitools osslsigncode p7zip-full file python3 wine64 xz-utils \
    && rm -rf /var/lib/apt/lists/*

# HOST = autoconf triplet; TP = actual tool prefix (UCRT toolchain)
ENV HOST=x86_64-w64-mingw32 \
    TP=x86_64-w64-mingw32ucrt \
    PREFIX=/opt/win64 \
    CC=x86_64-w64-mingw32ucrt-gcc \
    CXX=x86_64-w64-mingw32ucrt-g++ \
    AR=x86_64-w64-mingw32ucrt-ar \
    RANLIB=x86_64-w64-mingw32ucrt-ranlib \
    STRIP=x86_64-w64-mingw32ucrt-strip \
    WINDRES=x86_64-w64-mingw32ucrt-windres \
    WINEDEBUG=-all
ENV PKG_CONFIG_LIBDIR=$PREFIX/lib/pkgconfig

# Pinned dependency versions
ARG ZLIB_REF=v1.4
ARG ZSTD_REF=v1.6.0
ARG LIBUSB_REF=v1.0.30
ARG RTLSDR_REF=67d4a4ed54e964be128a69c05bf95625a16c52d2
# Microsoft WDK 8 redistributable MSI (WinUSB/WDF coinstallers) — same source libwdi's own CI uses
ARG WDK_URL=https://go.microsoft.com/fwlink/p/?LinkID=253170

WORKDIR /deps

# zlib (static)
RUN git clone -q --depth 1 -b $ZLIB_REF https://github.com/madler/zlib.git && cd zlib \
 && make -f win32/Makefile.gcc PREFIX=$TP- CC=$CC libz.a \
 && install -D -m644 libz.a $PREFIX/lib/libz.a && install -D -m644 -t $PREFIX/include zlib.h zconf.h

# zstd (static)
RUN git clone -q --depth 1 -b $ZSTD_REF https://github.com/facebook/zstd.git && cd zstd/lib \
 && make -j"$(nproc)" libzstd.a CC=$CC AR=$AR \
 && install -D -m644 libzstd.a $PREFIX/lib/libzstd.a && install -D -m644 -t $PREFIX/include zstd.h zstd_errors.h zdict.h

# libusb (static)
RUN git clone -q --depth 1 -b $LIBUSB_REF https://github.com/libusb/libusb.git && cd libusb \
 && ./bootstrap.sh >/dev/null && RC=$WINDRES ./configure -q --host=$HOST --prefix=$PREFIX --enable-static --disable-shared \
 && make -j"$(nproc)" && make install

# librtlsdr — RTL-SDR Blog fork (adds V4 support), static
RUN git clone -q https://github.com/rtlsdrblog/rtl-sdr-blog.git rtlsdr && cd rtlsdr && git checkout -q $RTLSDR_REF \
 && printf 'set(CMAKE_SYSTEM_NAME Windows)\nset(CMAKE_C_COMPILER %s)\nset(CMAKE_CXX_COMPILER %s)\nset(CMAKE_RC_COMPILER %s)\nset(CMAKE_FIND_ROOT_PATH %s /usr/%s)\nset(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)\nset(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)\nset(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)\n' \
      "$CC" "$CXX" "$WINDRES" "$PREFIX" "$TP" > /deps/mingw.cmake \
 && cmake -S . -B build -DCMAKE_TOOLCHAIN_FILE=/deps/mingw.cmake -DCMAKE_INSTALL_PREFIX=$PREFIX \
      -DCMAKE_BUILD_TYPE=Release -DINSTALL_UDEV_RULES=OFF -DDETACH_KERNEL_DRIVER=OFF \
      -DLIBUSB_INCLUDE_DIRS=$PREFIX/include/libusb-1.0 -DLIBUSB_LIBRARIES=$PREFIX/lib/libusb-1.0.a \
 && cmake --build build -j"$(nproc)" --target rtlsdr_static \
 && install -D -m644 build/src/librtlsdr_static.a $PREFIX/lib/librtlsdr.a \
 && install -D -m644 -t $PREFIX/include include/rtl-sdr.h include/rtl-sdr_export.h

# WDK redist files for libwdi (extracted on Linux with msitools instead of msiexec /a)
RUN curl -fsSL "$WDK_URL" -o /tmp/wdk-redist.msi && mkdir -p /opt/wdk \
 && cd /opt/wdk && msiextract -C /opt/wdk /tmp/wdk-redist.msi >/dev/null && rm /tmp/wdk-redist.msi \
 && find /opt/wdk -iname 'winusbcoinstaller2.dll' -o -iname 'WdfCoInstaller01011.dll' | sort

# --- Installer tooling -------------------------------------------------------------------------
# Inno Setup 6's compiler, and the setup programs it produces, are 32-bit and need a display even
# when silent, so add 32-bit Wine and Xvfb. Kept at the end so the dependency layers above stay cached.
ARG INNO_TAG=is-6_7_4
ARG INNO_VERSION=6.7.4
ARG INNO_SHA256=a549929319f9120716677c685535ca4671e4b937b5fdc87e2585f32d8eb30e8c

RUN dpkg --add-architecture i386 && apt-get update && apt-get install -y --no-install-recommends \
        wine wine32:i386 xvfb xauth \
    && rm -rf /var/lib/apt/lists/*

# Inno Setup: install once into a throwaway Wine prefix, keep only the program directory.
RUN curl -fsSL "https://github.com/jrsoftware/issrc/releases/download/$INNO_TAG/innosetup-$INNO_VERSION.exe" -o /tmp/is.exe \
 && echo "$INNO_SHA256  /tmp/is.exe" | sha256sum -c - \
 && export WINEPREFIX=/tmp/isprefix \
 && xvfb-run -a wine wineboot -i \
 && xvfb-run -a wine /tmp/is.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /ALLUSERS '/DIR=C:\inno' \
 && cp -r /tmp/isprefix/drive_c/inno /opt/innosetup \
 && (wineserver -k 2>/dev/null || true) && rm -rf /tmp/isprefix /tmp/is.exe \
 && test -f /opt/innosetup/ISCC.exe

# tar1090 (GPL-2.0) is the local map's page, on Windows and on Linux. Its aircraft list is ours: windows/aircraft.
ARG TAR1090_REF=9e1b6a48dcb7c4104f3f967f808df45e8f53d44c
ARG TAR1090_SHA256=bc69ada6e5ddc603164f39620c9efec8abdea458f014bc37b262b2b47b02ab7a
RUN curl -fsSL "https://github.com/wiedehopf/tar1090/archive/$TAR1090_REF.tar.gz" -o /tmp/t.tgz \
 && echo "$TAR1090_SHA256  /tmp/t.tgz" | sha256sum -c - \
 && mkdir -p /opt/tar1090 && tar -xzf /tmp/t.tgz -C /opt/tar1090 --strip-components=1 \
 && rm /tmp/t.tgz \
 && test -f /opt/tar1090/html/index.html

WORKDIR /src
