# oceania-feeder in one container, made from the programs of the Linux release. Built on the computer that
# runs it, by `docker compose up -d` in this folder (the build context is the unpacked release). The system under
# them is the newest Debian 13 image, for its security updates; the programs are checked against SHA256SUMS.
FROM debian:trixie-slim AS unpack
COPY . /release
RUN set -e; cd /release; \
    case "$(dpkg --print-architecture)" in amd64) a=amd64 ;; arm64) a=arm64 ;; armhf) a=armv7 ;; \
      *) echo "oceania-feeder has no programs for this kind of computer" >&2; exit 1 ;; esac; \
    grep -E ' [ *]?(bin|licenses|map)/' SHA256SUMS | sha256sum --quiet --strict -c -; \
    mkdir -p /out/opt/oceania-feeder/bin /out/usr/local/bin /out/etc/oceania-feeder; \
    install -m 0755 "bin/oceania-feeder-linux-$a" /out/opt/oceania-feeder/bin/oceania-feeder; \
    install -m 0755 "bin/readsb-linux-$a" /out/opt/oceania-feeder/bin/readsb; \
    install -m 0755 "bin/ais-catcher-linux-$a" /out/opt/oceania-feeder/bin/ais-catcher; \
    install -m 0755 docker/entrypoint.sh /out/usr/local/bin/entrypoint.sh; \
    ln -s /opt/oceania-feeder/bin/oceania-feeder /out/usr/local/bin/oceania-feeder; \
    cp -r licenses map VERSION /out/opt/oceania-feeder/

FROM debian:trixie-slim
COPY --from=unpack /out/ /
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
