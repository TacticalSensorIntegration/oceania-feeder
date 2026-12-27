#!/usr/bin/env bash
# Prepares a test system (run inside it as root, at image build time): systemd and the tools the
# tests use, the "existing receiver" (a hand-made readsb.service serving Beast on 127.0.0.1:30005,
# as people write them), and the stand-in feed server with its test CA.
# Usage: provision.sh <dir with receiver_sim.py, server_sim.py, beast_sim.py>
set -euo pipefail
src=$1
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends systemd systemd-sysv dbus python3 openssl iproute2 procps \
  util-linux passwd udev >/dev/null
apt-get clean
rm -rf /var/lib/apt/lists/*

# Units that would act on the host kernel from a privileged container (binfmt, sysctl, modules,
# udev, the clock) or that a container doesn't need.
for u in systemd-binfmt.service proc-sys-fs-binfmt_misc.automount proc-sys-fs-binfmt_misc.mount \
  systemd-sysctl.service systemd-modules-load.service systemd-udevd.service systemd-udevd-control.socket \
  systemd-udevd-kernel.socket systemd-udev-trigger.service systemd-udev-settle.service systemd-timesyncd.service \
  getty@tty1.service console-getty.service serial-getty@.service systemd-remount-fs.service \
  systemd-firstboot.service systemd-networkd-wait-online.service sys-kernel-config.mount \
  sys-kernel-debug.mount sys-kernel-tracing.mount sys-fs-fuse-connections.mount; do
  ln -sf /dev/null "/etc/systemd/system/$u"
done

install -d /usr/local/lib/tl /usr/local/share/oceania-feeder-test
install -m 0644 "$src/beast_sim.py" "$src/receiver_sim.py" "$src/server_sim.py" /usr/local/lib/tl/

# Test CA and the stand-in's certificate for feed.test (the containers map feed.test to 127.0.0.1).
d=/usr/local/lib/tl
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 -subj "/CN=oceania-feeder test CA" \
  -keyout "$d/ca.key" -out /usr/local/share/oceania-feeder-test/ca.pem 2>/dev/null
openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj "/CN=feed.test" \
  -keyout "$d/server.key" -out "$d/server.csr" 2>/dev/null
printf 'subjectAltName=DNS:feed.test\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n' >"$d/ext.cnf"
openssl x509 -req -in "$d/server.csr" -CA /usr/local/share/oceania-feeder-test/ca.pem -CAkey "$d/ca.key" \
  -CAcreateserial -days 3650 -extfile "$d/ext.cnf" -out "$d/server.pem" 2>/dev/null
rm -f "$d/server.csr" "$d/ca.key"

# The existing receiver: a hand-made unit, as people write them, with the antenna position in its
# command line (the install script must not pick it up).
cat >/etc/systemd/system/readsb.service <<'EOF'
[Unit]
Description=Existing receiver (test stand-in for readsb with Beast output on 127.0.0.1:30005)
[Service]
ExecStart=/usr/bin/python3 /usr/local/lib/tl/receiver_sim.py --listen 127.0.0.1:30005 --lat -33.8568 --lon 151.2153
Restart=always
[Install]
WantedBy=multi-user.target
EOF
cat >/etc/systemd/system/tl-standin.service <<'EOF'
[Unit]
Description=Stand-in feed server for the tests (wss://feed.test:8443)
[Service]
ExecStart=/usr/bin/python3 /usr/local/lib/tl/server_sim.py --cert /usr/local/lib/tl/server.pem --key /usr/local/lib/tl/server.key --listen 127.0.0.1:8443 --state /var/lib/tl-standin
Restart=always
[Install]
WantedBy=multi-user.target
EOF
systemctl enable readsb.service tl-standin.service >/dev/null 2>&1
# shellcheck disable=SC1091
echo "provisioned: $(. /etc/os-release && echo "$PRETTY_NAME") $(dpkg --print-architecture)"
