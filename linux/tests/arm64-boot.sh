#!/usr/bin/env bash
# Runs inside the privileged amd64 "armrunner" container. Boots the Debian 13 arm64 root in /arm
# with systemd, emulated by qemu-user. The emulator is registered in a binfmt_misc instance that
# belongs to a new user namespace (Linux 6.7+), so this PC's own binfmt_misc is never touched.
#   arm64-boot.sh provision   install packages into /arm (needs the network), then exit
#   arm64-boot.sh boot        boot systemd in /arm with only a loopback network; stays running
# run.sh enters the booted system with nsenter.
set -euo pipefail
mode=${1:-boot}
register() {
  mount -t binfmt_misc binfmt_misc "$1"
  printf '%s' ':qemu-aarch64:M::\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x02\x00\xb7\x00:\xff\xff\xff\xff\xff\xff\xff\x00\xff\xff\xff\xff\xff\xff\xff\xff\xfe\xff\xff\xff:/usr/bin/qemu-aarch64:FOC' \
    >"$1/register"
}
inner() {
  set -euo pipefail
  register /proc/sys/fs/binfmt_misc
  if [ "$1" = provision ]; then
    mount -t proc proc /arm/proc
    mount --rbind /dev /arm/dev
    cp /etc/resolv.conf /arm/etc/resolv.conf
    chroot /arm bash /tl-src/provision.sh /tl-src
    rm -rf /arm/tl-src
    umount -l /arm/dev /arm/proc
    return 0
  fi
  mount --make-rprivate /
  mount --rbind /arm /arm
  mount -t proc proc /arm/proc
  # A second mount of the same (namespace-owned) binfmt_misc keeps the registration alive after
  # the old root is gone.
  mount -t binfmt_misc binfmt_misc /arm/proc/sys/fs/binfmt_misc
  mount -t sysfs sysfs /arm/sys
  mount -t cgroup2 cgroup2 /arm/sys/fs/cgroup
  mount --rbind /dev /arm/dev
  mount -t tmpfs -o mode=0755 tmpfs /arm/run
  mount -t tmpfs -o mode=1777 tmpfs /arm/tmp
  mkdir -p /arm/tl
  mount --bind /tl /arm/tl
  printf '127.0.0.1 localhost feed.test\n::1 localhost\n' >/arm/etc/hosts
  cd /arm
  mkdir -p oldroot
  pivot_root . oldroot
  umount -l /oldroot
  rmdir /oldroot
  exec /lib/systemd/systemd --system
}
export -f register inner
if [ "$mode" = provision ]; then
  unshare --user --map-users=0:0:65536 --map-groups=0:0:65536 --mount --pid --fork bash -c 'inner provision'
else
  unshare --user --map-users=0:0:65536 --map-groups=0:0:65536 --mount --pid --net --uts --ipc --cgroup --fork \
    bash -c 'ip link set lo up 2>/dev/null || true; inner boot'
fi
