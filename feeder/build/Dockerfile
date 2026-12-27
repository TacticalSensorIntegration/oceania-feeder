# oceania-feeder cross builds, run by `make feeder` and `make feeder-windows`.
#   build:  static musl for Linux amd64, arm64 and armv7 (cargo-zigbuild, zig as the C compiler
#           for ring), and x86_64-pc-windows-gnu (MinGW-w64).
#   verify: runs each Linux binary under qemu-user and the exe under wine.
FROM rust:1.99-slim-trixie@sha256:f6c4a35d21dbb3c89d7a8d056c193e94fc09037f2b58dd858b09c39a47dd02d7 AS build
ENV DEBIAN_FRONTEND=noninteractive
# Packages from the Debian snapshot this base image was built from, at exact versions, so the
# MinGW toolchain (and so the exe) is the same on every build.
ARG SNAPSHOT=20261104T212339Z
RUN printf '%s\n' \
        "Types: deb" \
        "URIs: http://snapshot.debian.org/archive/debian/${SNAPSHOT}" \
        "Suites: trixie trixie-updates" \
        "Components: main" \
        "Signed-By: /usr/share/keyrings/debian-archive-keyring.pgp" \
        "" \
        "Types: deb" \
        "URIs: http://snapshot.debian.org/archive/debian-security/${SNAPSHOT}" \
        "Suites: trixie-security" \
        "Components: main" \
        "Signed-By: /usr/share/keyrings/debian-archive-keyring.pgp" \
        > /etc/apt/sources.list.d/debian.sources \
    && apt-get -o Acquire::Check-Valid-Until=false update \
    && apt-get install -y --no-install-recommends \
        ca-certificates=20250419+deb13u1 \
        gcc-mingw-w64-x86-64=14.2.0-17+27 \
        gcc-mingw-w64-x86-64-posix=14.2.0-19+27+b1 \
        gcc-mingw-w64-x86-64-win32=14.2.0-19+27+b1 \
        gcc-mingw-w64-base=14.2.0-19+27+b1 \
        binutils-mingw-w64-x86-64=2.44-3+12+b1 \
        mingw-w64-x86-64-dev=12.0.0-5 \
        python3-pip=25.1.1+dfsg-1 \
    && rm -rf /var/lib/apt/lists/*
COPY zig-requirements.txt /tmp/zig-requirements.txt
RUN pip install --break-system-packages --no-cache-dir --require-hashes -r /tmp/zig-requirements.txt
RUN cargo install --locked cargo-zigbuild@0.25.0 && rm -rf /usr/local/cargo/registry /usr/local/cargo/git
RUN rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl \
        armv7-unknown-linux-musleabihf x86_64-pc-windows-gnu
# The image's toolchain, whatever rust-toolchain.toml names (it is the same 1.99).
ENV RUSTUP_TOOLCHAIN=1.99.1 \
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-C link-arg=-Wl,--no-insert-timestamp" \
    CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc \
    AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS verify
ENV DEBIAN_FRONTEND=noninteractive WINEDEBUG=-all
RUN apt-get update && apt-get install -y --no-install-recommends \
        file qemu-user wine wine64 \
    && rm -rf /var/lib/apt/lists/*
