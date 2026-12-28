#!/bin/sh
# Stands in for `zig` in the Android builds: the same recipes, with the compiler of Android's NDK (mounted at /ndk) and
# its C library. A static musl program is ended by Android's sandbox on x86_64, for calls that library makes the old way.
# Programs are linked the way Android starts them (dynamic, position-independent).
b=/ndk/toolchains/llvm/prebuilt/linux-x86_64/bin
tool=$1
also=
shift
case $tool in
  ar) exec "$b/llvm-ar" "$@" ;;
  ranlib) exec "$b/llvm-ranlib" "$@" ;;
  cc)
    tool=clang
    case $PWD in */readsb-*) also="-include /work/android-compat.h" ;; esac
    ;;
  c++) tool=clang++ ;;
  *) exit 2 ;;
esac
# "-target aarch64-linux-musl" comes first
target=${2%%-*}-linux-android29
shift 2
for a; do
  shift
  # (threads and timers are in Android's C library itself)
  case $a in -static | -lpthread | -lpthreads | -lrt | -pthread) ;; *) set -- "$@" "$a" ;; esac
done
# shellcheck disable=SC2086 # several words
exec "$b/$tool" $also --target="$target" -fPIC -pie -static-libstdc++ -Wl,-z,max-page-size=16384 -Qunused-arguments "$@"
