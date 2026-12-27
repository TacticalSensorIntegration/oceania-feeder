# Throwaway systemd test systems for the Linux install script (make test).
#   system:    BASE=debian:trixie-slim@... or ubuntu:24.04@... (amd64), booted with systemd
#   armrunner: an amd64 runner holding a provisioned Debian 13 arm64 root in /arm, booted under
#              qemu-user with a private binfmt_misc (see arm64-boot.sh); built in two steps by run.sh
ARG BASE=debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0

FROM ${BASE} AS system
COPY receiver_sim.py server_sim.py provision.sh beast_sim.py /tl-src/
RUN bash /tl-src/provision.sh /tl-src && rm -rf /tl-src
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]

FROM --platform=linux/arm64 debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS armroot

FROM --platform=linux/amd64 debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS armrunner
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends qemu-user util-linux \
    && rm -rf /var/lib/apt/lists/*
COPY --from=armroot / /arm/
COPY receiver_sim.py server_sim.py provision.sh beast_sim.py /arm/tl-src/
COPY arm64-boot.sh /arm64-boot.sh
