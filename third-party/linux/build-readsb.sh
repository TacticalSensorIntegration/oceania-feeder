#!/usr/bin/env bash
# Builds zlib, zstd, libusb, librtlsdr and a static readsb for one target with zig cc (inside
# Dockerfile.readsb). Usage: build-readsb.sh <arch name> <zig target> [extra cc flags]
set -euo pipefail
arch=$1 target=$2
shift 2
cc="zig cc -target $target $*"
ar="zig ar"
deps=/work/deps-$arch
mkdir -p "$deps/include" "$deps/lib" /out

rm -rf "/work/zlib-$arch" "/work/zstd-$arch" "/work/readsb-$arch"
mkdir -p "/work/zlib-$arch" "/work/zstd-$arch"
tar -xzf /work/zlib.tar.gz -C "/work/zlib-$arch" --strip-components=1
tar -xzf /work/zstd.tar.gz -C "/work/zstd-$arch" --strip-components=1
cp -a /work/readsb-src "/work/readsb-$arch"

(cd "/work/zlib-$arch" && CC="$cc" AR="$ar" CFLAGS="-O2" ./configure --static --prefix="$deps" >/dev/null \
  && make -j"$(nproc)" libz.a >/dev/null && cp libz.a "$deps/lib/" && cp zlib.h zconf.h "$deps/include/")

(cd "/work/zstd-$arch/lib" && make -j"$(nproc)" CC="$cc" AR="$ar" ZSTD_LEGACY_SUPPORT=0 ZSTD_MULTITHREAD_SUPPORT=0 \
  libzstd.a >/dev/null && cp libzstd.a "$deps/lib/" && cp zstd.h zstd_errors.h zdict.h "$deps/include/")

# libusb: no udev (a static musl program can't use the system's libudev; it lists devices from sysfs).
# configure must run in a folder of its own per target; --host only says "cross", zig does the rest.
rm -rf "/work/libusb-$arch"
mkdir -p "/work/libusb-$arch"
tar -xjf /work/libusb.tar.bz2 -C "/work/libusb-$arch" --strip-components=1
(cd "/work/libusb-$arch" && CC="$cc" AR="$ar" RANLIB="zig ranlib" CFLAGS="-O2" ./configure --host="${target/musleabihf/gnueabihf}" \
  --enable-static --disable-shared --disable-udev --disable-examples-build --disable-tests-build --prefix="$deps" >/dev/null \
  && make -j"$(nproc)" >/dev/null && make install >/dev/null)

# librtlsdr without its cmake: the library's own sources. DETACH_KERNEL_DRIVER takes a dongle from
# the kernel's TV driver by itself, so the system's module settings need no change.
# RTLSDR_SRC: the Android builds use a copy that takes the dongle from the app (rtlsdr-android.patch).
rtl=${RTLSDR_SRC:-/work/rtl-sdr-src}
objs=()
for f in librtlsdr tuner_e4k tuner_fc0012 tuner_fc0013 tuner_fc2580 tuner_r82xx; do
  $cc -O2 -DDETACH_KERNEL_DRIVER=1 -Drtlsdr_STATIC -I"$rtl/include" -I"$deps/include/libusb-1.0" \
    -c "$rtl/src/$f.c" -o "$deps/$f.o"
  objs+=("$deps/$f.o")
done
$ar rcs "$deps/lib/librtlsdr.a" "${objs[@]}"
cp /work/rtl-sdr-src/include/rtl-sdr.h /work/rtl-sdr-src/include/rtl-sdr_export.h "$deps/include/"

# The readsb Makefile adds $(OPTIMIZE) to both the compile and the link lines. Its -Werror is
# for gcc; zig is clang, which warns about other things (an unused variable in mode_s.h).
make -C "/work/readsb-$arch" -j"$(nproc)" readsb CC="$cc" DISABLE_INTERACTIVE=yes \
  RTLSDR=yes RTLSDR_PREFIX="$deps" HAVE_BIASTEE=yes \
  OPTIMIZE="-O2 -Wno-error -I$deps/include" LDFLAGS="-static -s -L$deps/lib" >/dev/null
cp "/work/readsb-$arch/readsb" "/out/readsb-linux-$arch"
echo "built readsb-linux-$arch ($(stat -c %s "/out/readsb-linux-$arch") bytes)"
