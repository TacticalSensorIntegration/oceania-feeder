#!/usr/bin/env bash
# oceania-feeder: sends a Linux ADS-B receiver's data to feed.oceania.watch. On a computer with an
# RTL-SDR dongle and no receiver program it sets the receiver up too.
#
#   sudo ./install.sh                                                  install, or upgrade
#   sudo ./install.sh --status                                         what is running
#   sudo ./install.sh --link                                           link it to an account (again)
#   sudo ./install.sh --uninstall                                      remove all of it
#
# It adds a small network-only readsb that reads your receiver's Beast output (127.0.0.1:30005),
# and oceania-feeder, which takes part in MLAT and carries the data over a secure connection. They run
# as systemd services under their own user without privileges. Ships and drones are fed by more
# such services, where their receivers are set up.
# The antenna position MLAT needs is set on the website, not here. It never changes a receiver
# that is here already, its services or its settings, and it installs no packages. Only where
# there is none does it add one: readsb with the dongle, for this computer only
# (127.0.0.1:30005). Run with --help for every option.
#
# This file is a template until `make bundle` fills in the version and the bundle's SHA-256
# (dist/install.sh). The bundle carries a copy marked "installed-copy": installed as
# /opt/oceania-feeder/install.sh, it does --status, --link and --uninstall, but doesn't install.
set -Eeuo pipefail # -E: the undo-on-failure trap also covers failures inside functions
umask 022
export LC_ALL=C

VERSION="@VERSION@"
BUNDLE_SHA256="@BUNDLE_SHA256@"
# Where the bundle is downloaded from, unless it is given with --bundle or sits next to this
# script. Empty when the release was built without an address.
BUNDLE_URL="@BUNDLE_URL@"

SVC_USER=oceania-feeder
USER_COMMENT="oceania-feeder service (added by its install script)"
OPT=/opt/oceania-feeder
BIN=$OPT/bin
ETC=/etc/oceania-feeder
CONFIG=$ETC/feeder.toml
READSB_ENV=$ETC/readsb.env
STATE=/var/lib/oceania-feeder
UNIT_DIR=/etc/systemd/system
HELPER_UNIT=oceania-feeder-helper.service
READSB_UNIT=oceania-feeder-readsb.service
# MLAT: `oceania-feeder mlat` reads the same source and connects to oceania-feeder's MLAT port. Its
# service is enabled and started once the receiver is linked (mlat.env exists then).
MLAT_UNIT=oceania-feeder-mlat.service
MLAT_DIR=$OPT/mlat # the Python program that did MLAT in old installs: an upgrade removes it
MLAT_ENV=$ETC/mlat.env
MLAT_STATS=/run/oceania-feeder-mlat/stats.json
# The receiver, only where this script set one up: readsb with an RTL-SDR dongle. The udev rule
# lets the service's group use such dongles.
RECEIVER_UNIT=oceania-feeder-receiver.service
RECEIVER_ENV=$ETC/receiver.env
RECEIVER_PORT=30005
UDEV_RULE=/etc/udev/rules.d/90-oceania-feeder-rtlsdr.rules
SYS_USB=/sys/bus/usb/devices
# Ships, drones and serial receivers: these services run only while their settings file exists.
AIS_UNIT=oceania-feeder-ais.service
AIS_ENV=$ETC/ais.env
# Ships from an RTL-SDR dongle of their own (AIS-catcher), and aircraft from a serial receiver.
RADIO_UNIT=oceania-feeder-ais-radio.service
RADIO_ENV=$ETC/ais-radio.env
RADIO_PORT=30662
AERO_UNIT=oceania-feeder-aircraft-serial.service
AERO_ENV=$ETC/aircraft-serial.env
AERO_LISTEN=30606
SERIAL_BY_ID=/dev/serial/by-id
SYS_TTY=/sys/class/tty
DRONES_UNIT=oceania-feeder-drones.service
DRONES_ENV=$ETC/drones.env
# Remote ID from this computer's own Bluetooth (listen-only): on by default where there is
# Bluetooth; rid.env says on or off, so a re-run keeps the choice.
RID_UNIT=oceania-feeder-rid.service
RID_ENV=$ETC/rid.env
OFF_FILE=$ETC/turned-off # receivers the owner turned off: not set up again by themselves
UNITS=("$RECEIVER_UNIT" "$HELPER_UNIT" "$READSB_UNIT" "$MLAT_UNIT" "$AERO_UNIT" "$AIS_UNIT" "$RADIO_UNIT" "$DRONES_UNIT" "$RID_UNIT")
ENV_FILES=("$READSB_ENV" "$RECEIVER_ENV" "$MLAT_ENV" "$AERO_ENV" "$AIS_ENV" "$RADIO_ENV" "$DRONES_ENV" "$RID_ENV")
DEFAULT_SOURCE=127.0.0.1:30005
HELPER_PORT=30604
MLAT_PORT=30647
CHECK_SECONDS=20
SELF_COPY=$OPT/install.sh
POSITION_LINE='The antenna position is set on the website now: my.oceania.watch → your feeder → Set location.'

# ------------------------------------------------------------------------------ output
say() { printf '%s\n' "$*"; }
warn() { printf 'Warning: %s\n' "$*" >&2; }
# stop <what happened> [<what to do>...]: prints both and exits with 1.
stop() {
  local what=$1 line
  shift
  printf '\nStopped: %s\n' "$what" >&2
  if [ $# -gt 0 ]; then
    printf 'What to do:\n' >&2
    for line in "$@"; do printf '  %s\n' "$line" >&2; done
  fi
  exit 1
}

usage() {
  cat <<EOF
oceania-feeder install script ${VERSION}

Sends this computer's ADS-B data to feed.oceania.watch. A receiver that already runs here (readsb,
dump1090-fa or similar, with Beast output on 127.0.0.1:30005) is used as it is and not changed.
With no receiver program here but an RTL-SDR dongle or a serial receiver (Aerobits) plugged in, that is
set up as well. Receivers plugged in are found by themselves, for aircraft and for ships.

Usage: sudo $ME [options]

Install or upgrade:
  --bundle FILE          the oceania-feeder-${VERSION}-linux.tar.gz file; without it, the one next to
                         this script or the release download (always checked against the SHA-256
                         built into this script)
  --source HOST:PORT     where to read Beast data (default ${DEFAULT_SOURCE}); --beast is the same
  --device SERIAL        which RTL-SDR dongle to use for aircraft, if this script sets up the
                         receiver and there is more than one. A dongle whose serial has 1090 in
                         it is taken for aircraft, one with 162 or AIS in it for ships.
  --aircraft-serial DEVICE|off
                         aircraft from a receiver on a serial port, such as an Aerobits Aero
                         (/dev/serial/by-id/...). An Aerobits still on its factory settings is
                         set to send raw messages at 921600 baud, and keeps that. No MLAT from it.
  --yes                  don't ask before making the changes
  --server HOST[:PORT]   feed server (default feed.oceania.watch)
  --ais DEVICE|off       feed ships from an AIS receiver on a serial port, such as a dAISy
                         (/dev/serial/by-id/usb-...dAISy...; 38400 baud); off stops it. A dAISy
                         plugged in is offered by itself. A re-run keeps the earlier choice.
  --ais-radio SERIAL|off feed ships from an RTL-SDR dongle with this serial, used for nothing else
  --ais-catcher on|off   feed ships from the AIS-catcher installed on this computer. It is not
                         changed; you add one output to it (the install shows which).
  --antsdr IP[:PORT]|off feed drones (DJI DroneID) from an ANTSDR E200 at this address, which
                         sends to this computer on port 52002 or PORT; off stops it
  --rid on|off           listen for drones' Remote ID on this computer's Bluetooth and feed it
                         (on by default where there is Bluetooth; listen-only, Bluetooth keeps
                         working as before)

Linking: after installing, it shows a link and a code. Open the link on any phone or computer,
sign in (or create an account) and approve the code; the install finishes by itself then. No
password is asked here. Without a terminal (over ssh, or in a script) it shows them the same way
and waits until approved (up to a day); in provisioning scripts use --no-link and link later.
  --no-link              don't link now (do it later with --link)

MLAT: once linked, this receiver also takes part in MLAT. The antenna position it needs is set on
the website (my.oceania.watch, your feeder, Set location), not here; MLAT waits until it is set.

Other actions:
  --status               show what is running
  --link                 link to an account: again (the page offers to keep this feeder), or later
  --uninstall            remove everything this script added
  --help
EOF
}

# ------------------------------------------------------------------------------ options
ACTION=install
BUNDLE="" SOURCE="" SERVER="" DEVICE="" AIS_OPT="" RADIO_OPT="" CATCHER_OPT="" AERO_OPT="" ANTSDR_OPT="" RID_OPT=""
YES=0 NO_LINK=0
ORIG_ARGS=("$@")
# How to name this script in advice: its path, or ./install.sh when it came on standard input.
case $0 in */* | *.sh) ME=$0 ;; *) ME=./install.sh ;; esac
case $0 in /bin/* | /usr/bin/*) ME=./install.sh ;; esac # "sudo /bin/bash" reading it from a pipe

need_value() {
  if [ $# -lt 2 ] || [ -z "$2" ]; then stop "the option $1 needs a value." "Run $ME --help to see the options."; fi
}

while [ $# -gt 0 ]; do
  case $1 in
    --bundle) need_value "$@"; BUNDLE=$2; shift ;;
    --source | --beast) need_value "$@"; SOURCE=$2; shift ;;
    --device) need_value "$@"; DEVICE=$2; shift ;;
    --ais) need_value "$@"; AIS_OPT=$2; shift ;;
    --ais-radio) need_value "$@"; RADIO_OPT=$2; shift ;;
    --ais-catcher) need_value "$@"; CATCHER_OPT=$2; shift ;;
    --aircraft-serial) need_value "$@"; AERO_OPT=$2; shift ;;
    --antsdr) need_value "$@"; ANTSDR_OPT=$2; shift ;;
    --rid) need_value "$@"; RID_OPT=$2; shift ;;
    --lat | --lon | --alt | --no-position)
      printf '%s\n' "$POSITION_LINE" >&2
      exit 1 ;;
    --yes | -y) YES=1 ;;
    --server) need_value "$@"; SERVER=$2; shift ;;
    --no-link) NO_LINK=1 ;;
    # Signing in here is gone: linking shows a link and a code to approve on the website.
    --feeder-name)
      printf '\nStopped: --feeder-name is gone: you name the feeder on the website when you approve the code.\n' >&2
      exit 1 ;;
    --new-account | --sign-in | --username | --email | --password-stdin | --totp | --recovery-code)
      printf '\nStopped: %s is no longer used: this script shows a link and a code to approve on the website (no password; see --help).\n' "$1" >&2
      exit 1 ;;
    --status) ACTION="status" ;;
    --link) ACTION="link" ;;
    --uninstall) ACTION="uninstall" ;;
    --help | -h) usage; exit 0 ;;
    *) stop "unknown option: $1" "Run $ME --help to see the options." ;;
  esac
  shift
done

# ------------------------------------------------------------------------------ small helpers
TMP=""
LOCK=/run/oceania-feeder-install.lock
HAVE_LOCK=0
cleanup() {
  if [ -n "$TMP" ] && [ -d "$TMP" ]; then rm -rf "$TMP"; fi
  if [ "$HAVE_LOCK" = 1 ]; then rm -f "$LOCK"; fi
}
trap cleanup EXIT

# A terminal to ask questions on, even when the script itself arrives on standard input.
have_tty() { { : </dev/tty; } 2>/dev/null; }

# ask <question> <default>: prints the answer; the default without a terminal or with --yes.
ask() {
  local answer=""
  if [ "$YES" = 0 ] && have_tty; then
    printf '%s ' "$1" >/dev/tty
    IFS= read -r answer </dev/tty || answer=""
  fi
  printf '%s' "${answer:-$2}"
}

# A unit file of that name exists (drop-ins alone don't count).
unit_exists() {
  [ -e "$UNIT_DIR/$1" ] && return 0
  local state
  state=$(systemctl show -p LoadState --value "$1" 2>/dev/null || true)
  [ -n "$state" ] && [ "$state" != not-found ]
}
user_is_ours() { [ "$(getent passwd "$SVC_USER" | cut -d: -f5)" = "$USER_COMMENT" ]; }

# config_value <key>: a quoted string from feeder.toml (empty if absent).
config_value() {
  [ -r "$CONFIG" ] || return 0
  sed -n "s/^[[:space:]]*$1[[:space:]]*=[[:space:]]*\"\\([^\"]*\\)\".*/\\1/p" "$CONFIG" | head -n1
}
config_number() {
  [ -r "$CONFIG" ] || return 0
  sed -n "s/^[[:space:]]*$1[[:space:]]*=[[:space:]]*\\([0-9][0-9]*\\).*/\\1/p" "$CONFIG" | head -n1
}
is_linked() { [ -r "$CONFIG" ] && grep -Eq '^[[:space:]]*token[[:space:]]*=' "$CONFIG"; }
OLD_PROGRAM=$BIN/feed-helper # what the program was called in old installs: an upgrade replaces it
helper() {
  local program=$BIN/oceania-feeder
  [ -x "$program" ] || program=$OLD_PROGRAM
  "$program" --config "$CONFIG" --state-dir "$STATE" "$@"
}
# env_value <file> <name>: that setting of a service (empty if absent).
env_value() {
  [ -r "$1" ] || return 0
  sed -n "s/^$2=//p" "$1" | head -n1
}

# install_file <source> <destination> <mode>: root-owned, replaced in one step.
install_file() {
  cp "$1" "$2.new"
  chown root:root "$2.new"
  chmod "$3" "$2.new"
  mv -f "$2.new" "$2"
}

# private_file <file>: written from standard input in one step, for root and the services to read.
private_file() {
  cat >"$1.new"
  chown root:"$SVC_USER" "$1.new"
  chmod 0640 "$1.new"
  mv -f "$1.new" "$1"
}

need_root() {
  if [ "$(id -u)" != 0 ]; then
    stop "this needs to run as root." "Run it again with sudo: sudo $ME ${ORIG_ARGS[*]}"
  fi
}

# The commands this script uses, checked before it takes its lock or changes anything.
check_commands() {
  local c
  for c in systemctl useradd userdel groupdel getent sha256sum tar flock timeout od awk sed grep mktemp \
    install cp mv chown chmod readlink df dirname; do
    command -v "$c" >/dev/null 2>&1 || stop "the command $c is missing on this system. Nothing was changed." \
      "It is part of every standard Debian and Ubuntu system; put it back, then try again."
  done
}

take_lock() {
  exec 9>>"$LOCK"
  flock -n 9 || stop "another copy of this script is running." "Wait for it to finish, then try again."
  HAVE_LOCK=1
}

# The listening TCP and UDP sockets of one process, as "tcp 127.0.0.1:30604" lines, from /proc
# (so it needs no extra tools).
listening_sockets() {
  local pid=$1 inodes="" fd link f
  for fd in /proc/"$pid"/fd/*; do
    link=$(readlink "$fd" 2>/dev/null) || continue
    case $link in socket:\[*\]) inodes="$inodes ${link#socket:[}" ;; esac
  done
  inodes=${inodes//]/}
  [ -n "$inodes" ] || return 0
  for f in tcp tcp6 udp udp6; do
    [ -r "/proc/$pid/net/$f" ] || continue
    awk -v inodes="$inodes" -v kind="$f" '
      function hex(s,   i, v) { v = 0; s = tolower(s)
        for (i = 1; i <= length(s); i++) v = v * 16 + index("0123456789abcdef", substr(s, i, 1)) - 1
        return v }
      BEGIN { n = split(inodes, a, " "); for (i = 1; i <= n; i++) want[a[i]] = 1 }
      NR > 1 && ($4 == "0A" || (kind ~ /udp/ && $4 == "07")) && ($10 in want) {
        split($2, la, ":"); addr = la[1]
        if (length(addr) == 8)
          ip = hex(substr(addr, 7, 2)) "." hex(substr(addr, 5, 2)) "." hex(substr(addr, 3, 2)) "." hex(substr(addr, 1, 2))
        else if (addr == "00000000000000000000000000000000") ip = "::"
        else if (addr == "00000000000000000000000001000000") ip = "::1"
        else ip = "ipv6-" addr
        print kind " " ip ":" hex(la[2])
      }' "/proc/$pid/net/$f" 2>/dev/null || true
  done
}

# The processes listening on a local TCP port (any address), one pid per line.
port_listeners() {
  local port=$1 p
  for p in /proc/[0-9]*; do
    if listening_sockets "${p#/proc/}" 2>/dev/null | grep -Eq "^tcp6? .*:$port\$"; then
      printf '%s\n' "${p#/proc/}"
    fi
  done
}

# ------------------------------------------------------------------------------ checks
OS_NAME="" ARCH=""

# shellcheck disable=SC1091 # /etc/os-release is the system's own
check_os() {
  [ -r /etc/os-release ] || stop "this doesn't look like Debian, Ubuntu or Raspberry Pi OS (there is no /etc/os-release)." \
    "This script supports Debian 12 (bookworm) or newer, Raspberry Pi OS bookworm or newer, and Ubuntu 24.04 or newer."
  # Read in a subshell: os-release sets VERSION and other names this script uses.
  local id version_id
  id=$(. /etc/os-release && printf '%s' "${ID:-}")
  version_id=$(. /etc/os-release && printf '%s' "${VERSION_ID:-}")
  OS_NAME=$(. /etc/os-release && printf '%s' "${PRETTY_NAME:-$id}")
  local ok=0 major=${version_id%%.*}
  case $id in
    debian | raspbian)
      if [ -z "$version_id" ]; then ok=1 # testing or unstable: newer than any release
      elif [[ $major =~ ^[0-9]+$ ]] && [ "$major" -ge 12 ]; then ok=1; fi ;;
    ubuntu)
      if [[ $major =~ ^[0-9]+$ ]] && [ "$major" -ge 24 ]; then ok=1; fi ;;
  esac
  [ "$ok" = 1 ] || stop "this system is $OS_NAME, which this script doesn't support." \
    "Supported: Debian 12 (bookworm) or newer, Raspberry Pi OS bookworm or newer, Ubuntu 24.04 or newer."
  [ -d /run/systemd/system ] || stop "this system doesn't run systemd, which the feeder's services need." \
    "Use a Debian, Ubuntu or Raspberry Pi OS system that boots with systemd (the default on all of them)."
}

check_arch() {
  local deb machine
  deb=$(dpkg --print-architecture 2>/dev/null || true)
  machine=$(uname -m)
  case $deb in
    amd64) ARCH=amd64 ;;
    arm64) ARCH=arm64 ;;
    armhf)
      if [ "$machine" = armv6l ]; then
        stop "this is an ARMv6 Raspberry Pi (a Pi 1 or the first Pi Zero), which isn't supported." \
          "Use a Raspberry Pi 2 or newer (a Pi Zero 2 is fine)."
      fi
      ARCH=armv7 ;;
    *) stop "this computer's architecture (${deb:-$machine}) isn't supported." \
      "Supported: 64-bit PC (amd64), 64-bit ARM (arm64) and 32-bit ARMv7 (armhf, Raspberry Pi 2 or newer)." ;;
  esac
}

check_clock() {
  local synced
  if ! synced=$(timedatectl show -p NTPSynchronized --value 2>/dev/null); then
    warn "couldn't check whether this computer's clock is set by a time server (timedatectl didn't answer)."
  elif [ "$synced" != yes ]; then
    warn "this computer's clock is not synchronised with a time server. If it is far off, the secure
  connection to the server fails and your data is dated wrongly. Check it with: timedatectl
  (\"System clock synchronized: yes\" is what you want). A working network connection usually fixes it.
  The install continues."
  fi
}

check_power() {
  local out value d
  if ! command -v vcgencmd >/dev/null 2>&1; then
    # Without vcgencmd (e.g. Ubuntu on a Pi), the kernel's rpi_volt sensor says it.
    for d in /sys/class/hwmon/hwmon*; do
      [ "$(cat "$d/name" 2>/dev/null)" = rpi_volt ] || continue
      if [ "$(cat "$d/in0_lcrit_alarm" 2>/dev/null)" = 1 ]; then
        warn "this Raspberry Pi is getting, or has had, too little power (under-voltage). That can lose data and
  damage the SD card. Use the official power supply, or a short, thick USB cable. The install continues."
      fi
    done
    return 0
  fi
  out=$(vcgencmd get_throttled 2>/dev/null) || return 0
  value=${out#*=}
  [[ $value =~ ^0x[0-9a-fA-F]+$ ]] || return 0
  value=$((value))
  if ((value & 0x1)); then
    warn "this Raspberry Pi is getting too little power right now (under-voltage). That can lose data and
  damage the SD card. Use the official power supply, or a short, thick USB cable. The install continues."
  elif ((value & 0x10000)); then
    warn "this Raspberry Pi has had too little power since it started (under-voltage). That can lose data and
  damage the SD card. Use the official power supply, or a short, thick USB cable. The install continues."
  fi
}

# The --server value as oceania-feeder takes it: host[:port], or that after https:// or wss://, with an
# optional /. Sets SERVER to host[:port] in lower case.
check_server() {
  local s=$1 host port="" label ok=1
  s=${s#https://} s=${s#wss://} s=${s%/}
  host=$s
  if [[ $s == *:* ]]; then
    host=${s%:*} port=${s##*:}
    if ! [[ $port =~ ^[0-9]{1,5}$ ]] || [ "$((10#$port))" -lt 1 ] || [ "$((10#$port))" -gt 65535 ]; then ok=0; fi
  fi
  if [ -z "$host" ] || [ ${#host} -gt 253 ] || [[ $host == .* || $host == *. || $host == *..* ]]; then ok=0; fi
  local IFS=.
  for label in $host; do
    [[ $label =~ ^[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?$ ]] || ok=0
  done
  [ "$ok" = 1 ] || stop "--server must be a host name such as feed.oceania.watch, optionally with :port (got \"$1\"). Nothing was changed."
  SERVER=$(printf '%s' "$host" | tr '[:upper:]' '[:lower:]')${port:+:$((10#$port))}
}

SOURCE_HOST="" SOURCE_PORT=""
parse_source() {
  local s=$1
  if [[ $s =~ ^\[([0-9A-Fa-f:.]+)\]:([0-9]+)$ ]] || [[ $s =~ ^([A-Za-z0-9.-]+):([0-9]+)$ ]]; then
    SOURCE_HOST=${BASH_REMATCH[1]} SOURCE_PORT=${BASH_REMATCH[2]}
  else
    stop "--source must be HOST:PORT, such as 127.0.0.1:30005 (got \"$s\")." \
      "Give the address and port of your receiver's Beast output."
  fi
  if [ "$SOURCE_PORT" -lt 1 ] || [ "$SOURCE_PORT" -gt 65535 ]; then
    stop "the port in --source must be from 1 to 65535 (got $SOURCE_PORT)."
  fi
}

# What runs here, and how to turn its Beast output on. Printed when nothing answers.
explain_beast_output() {
  local exec_line
  if unit_exists readsb.service; then
    say "readsb is installed here, but it doesn't send Beast output on port $SOURCE_PORT."
    if [ -r /etc/default/readsb ] && grep -q '^NET_OPTIONS=' /etc/default/readsb; then
      say "Add these two options to NET_OPTIONS in /etc/default/readsb:  --net --net-bo-port $SOURCE_PORT"
      say "then restart it:  sudo systemctl restart readsb"
    else
      exec_line=$(systemctl cat readsb.service 2>/dev/null | sed -e ':a' -e '/\\$/N; s/\\\n[[:space:]]*/ /; ta' |
        sed -n 's/^ExecStart=\(..*\)$/\1/p' | tail -n1)
      say "Turn it on with two options, --net and --net-bo-port $SOURCE_PORT, in a drop-in file (readsb's own"
      say "service file stays as it is). Run:  sudo systemctl edit readsb"
      say "and type these three lines into the editor:"
      say "    [Service]"
      say "    ExecStart="
      if [ -n "$exec_line" ]; then
        say "    ExecStart=$exec_line --net --net-bo-port $SOURCE_PORT"
        say "(the last line is readsb's command now with the two options added; leave out --net if it is"
        say "there already). Save and close, then:  sudo systemctl restart readsb"
      else
        say "    ExecStart=<readsb's command line now> --net --net-bo-port $SOURCE_PORT"
        say "Save and close, then:  sudo systemctl restart readsb"
      fi
    fi
  elif unit_exists dump1090-fa.service; then
    say "dump1090-fa is installed here. It normally sends Beast output on port 30005: check that it is"
    say "running (sudo systemctl status dump1090-fa) and that its network output isn't turned off in"
    say "/etc/default/dump1090-fa."
  elif unit_exists dump1090-mutability.service || unit_exists dump1090.service; then
    say "dump1090 is installed here. Turn on its Beast output on port $SOURCE_PORT (the option --net-bo-port $SOURCE_PORT)"
    say "in its settings under /etc/default/, then restart it."
  elif unit_exists ultrafeeder.service; then
    say "ultrafeeder is installed here, but nothing answers on port $SOURCE_PORT. Make its Beast output available to"
    say "this computer: if it runs in Docker, add the port 127.0.0.1:$SOURCE_PORT:30005 to it and start it again."
  elif unit_exists fr24feed.service || unit_exists rbfeeder.service || unit_exists airnavradar.service; then
    case $(installed_receiver) in
      fr24feed) say "The Flightradar24 feeder (fr24feed) is installed here" ;;
      *) say "The AirNav RadarBox feeder ($(installed_receiver)) is installed here" ;;
    esac
    say "and uses the dongle itself, or will when it runs. Two programs can't share a dongle: install a"
    say "receiver program (readsb or dump1090-fa) to use it, and set that feeder to read from the receiver."
  else
    say "No receiver program (readsb or dump1090) was found on this computer. If the receiver runs on"
    say "another computer, point to it with --source ADDRESS:30005. To have this script set one up here,"
    say "plug in an RTL-SDR dongle and run it without --source."
  fi
}

# Counts the Mode S frames in a Beast capture: "<with a receiver timestamp> <MLAT results> <no
# timestamp> <heartbeats>". Heartbeats (Mode A/C frames of zeros) are all a receiver sends while it hears no
# aircraft. MLAT results (and readsb's UAT and no-forward frames) carry FF 00 4D 4C 41 xx.
beast_counts() {
  od -An -v -tx1 "$1" | awk '
    function start(t) {
      type = t; buf = ""; got = 0; state = 2
      if (t == "31" || t == "34") need = 9; else if (t == "32") need = 14; else if (t == "33") need = 21
      else state = 0
    }
    function frame(   ts) {
      if (type == "31" && buf ~ /^0+$/) idle++
      if (type != "32" && type != "33") return
      ts = substr(buf, 1, 12)
      if (ts ~ /^ff004d4c41/) mlat++; else if (ts == "000000000000") nots++; else real++
    }
    { for (i = 1; i <= NF; i++) {
        b = $i
        if (state == 0) { if (b == "1a") state = 1; continue }
        if (state == 1) { if (b == "1a") state = 0; else start(b); continue }
        if (state == 3) { if (b != "1a") { start(b); continue } state = 2 }
        else if (b == "1a") { state = 3; continue }
        buf = buf b; got++
        if (got == need) { frame(); state = 0 }
      } }
    END { printf "%d %d %d %d\n", real, mlat, nots, idle }'
}

# Listens to the source for up to CHECK_SECONDS, or until a few aircraft messages came.
HEARD=0 HEARD_MLAT=0 HEARD_NOTS=0 HEARD_IDLE=0 LISTENED=0
listen_to_source() {
  local capture=$TMP/beast.bin reader
  HEARD=0 HEARD_MLAT=0 HEARD_NOTS=0 HEARD_IDLE=0 LISTENED=0
  : >"$capture"
  # shellcheck disable=SC2016 # $1 and $2 are the inner shell's arguments
  timeout "$CHECK_SECONDS" bash -c 'exec 3<"/dev/tcp/$1/$2"; exec cat <&3' _ "$SOURCE_HOST" "$SOURCE_PORT" \
    >"$capture" 2>/dev/null &
  reader=$!
  while kill -0 "$reader" 2>/dev/null; do
    sleep 1
    LISTENED=$((LISTENED + 1))
    read -r HEARD HEARD_MLAT HEARD_NOTS HEARD_IDLE <<<"$(beast_counts "$capture")"
    if [ "$HEARD" -ge 5 ]; then
      kill "$reader" 2>/dev/null || true
      break
    fi
  done
  wait "$reader" 2>/dev/null || true
  read -r HEARD HEARD_MLAT HEARD_NOTS HEARD_IDLE <<<"$(beast_counts "$capture")"
}

check_source() {
  local where="$SOURCE_HOST:$SOURCE_PORT" capture=$TMP/beast.bin rc=0
  say "Checking for receiver data on $where (up to $CHECK_SECONDS seconds)..."
  # shellcheck disable=SC2016 # $1 and $2 are the inner shell's arguments
  timeout 5 bash -c 'exec 3<>"/dev/tcp/$1/$2"' _ "$SOURCE_HOST" "$SOURCE_PORT" 2>/dev/null || rc=$?
  if [ "$rc" != 0 ]; then
    if [ "$rc" = 124 ]; then
      say "Nothing answered on $where within 5 seconds."
    else
      say "Nothing is listening on $where (the connection was refused, or the address can't be found)."
    fi
    case $SOURCE_HOST in 127.* | localhost | ::1) explain_beast_output ;; esac
    stop "there is no Beast data to send. Nothing was changed." \
      "Turn on your receiver's Beast output and run this script again." \
      "If your receiver's Beast output is somewhere else, give it with --source HOST:PORT."
  fi
  listen_to_source
  if [ "$HEARD" -ge 1 ]; then
    say "Receiver data arrives from $where ($HEARD messages from aircraft in $LISTENED seconds)."
    return 0
  fi
  if [ "$HEARD_MLAT" -ge 1 ]; then
    stop "$where sends only MLAT results (positions worked out by a server), not your receiver's own data. Nothing was changed." \
      "Use your receiver's own Beast output instead, usually 127.0.0.1:30005, with --source HOST:PORT." \
      "(On PiAware, port 30105 carries MLAT results: don't use that one.)"
  fi
  if [ "$HEARD_NOTS" -ge 1 ]; then
    stop "$where sends aircraft messages without the receiver's timestamps, so it isn't a receiver's own output. Nothing was changed." \
      "Use your receiver's own Beast output, usually 127.0.0.1:30005, with --source HOST:PORT."
  fi
  # Quiet skies are no reason to refuse: a receiver's heartbeats on the usual port will do, and an upgrade
  # that keeps its source needs no new proof. Another port could be an MLAT one, so there aircraft must be heard.
  if { [ "$HEARD_IDLE" -ge 1 ] && [ "$where" = "$DEFAULT_SOURCE" ]; } ||
    { [ "$FRESH" = 0 ] && [ -z "$SOURCE_GIVEN" ] && { [ "$HEARD_IDLE" -ge 1 ] || [ ! -s "$capture" ]; }; }; then
    say "The receiver on $where answers, but hears no aircraft right now. That is fine at quiet times."
    return 0
  fi
  if [ -s "$capture" ] && [ "$HEARD_IDLE" = 0 ]; then
    stop "$where answers, but what it sends isn't Beast data from a receiver. Nothing was changed." \
      "Give the port of your receiver's Beast output (usually 30005) with --source HOST:PORT."
  fi
  stop "$where answers, but no aircraft data arrived in $CHECK_SECONDS seconds. Nothing was changed." \
    "Check that your receiver is working and hears aircraft (on its web map, for example), then run" \
    "this script again. If there are no aircraft in range just now, try again later."
}

# ------------------------------------------------------------------------------ the receiver
# "": a receiver that isn't ours is read; new: this run sets one up; ours: an earlier run did.
RECEIVER="" DONGLE_NODE="" DONGLE_NAME=""
receiver_here() { [ -e "$UNIT_DIR/$RECEIVER_UNIT" ]; }

# The RTL-SDR dongles plugged in, one per line: "<device node> <serial, or -> <name>".
dongles() {
  local d serial name
  for d in "$SYS_USB"/*; do
    [ "$(cat "$d/idVendor" 2>/dev/null)" = 0bda ] || continue
    case $(cat "$d/idProduct" 2>/dev/null) in 2832 | 2838) ;; *) continue ;; esac
    # A serial with other characters can't be asked for by name: it counts as none.
    serial=$(head -c 200 "$d/serial" 2>/dev/null | tr -d '\0') || serial=""
    [[ $serial =~ ^[A-Za-z0-9_.-]{1,64}$ ]] || serial=""
    name=$(tr -dc 'A-Za-z0-9 _.-' <"$d/product" 2>/dev/null | cut -c1-40) || name=""
    printf '/dev/bus/usb/%03d/%03d %s %s\n' "$((10#$(cat "$d/busnum")))" "$((10#$(cat "$d/devnum")))" "${serial:--}" "${name:-RTL-SDR}"
  done
}

# The program that has a device node open, as "name (process N)"; nothing if none has.
node_user() {
  local fd p
  for fd in /proc/[0-9]*/fd/*; do
    [ "$(readlink "$fd" 2>/dev/null)" = "$1" ] || continue
    p=${fd#/proc/}
    p=${p%%/*}
    printf '%s (process %s)' "$(cat "/proc/$p/comm" 2>/dev/null)" "$p"
    return 0
  done
}

# A receiver program installed here, running or not: it, not we, should use the dongle.
installed_receiver() {
  local u
  for u in readsb dump1090-fa dump1090-mutability dump1090 fr24feed rbfeeder airnavradar ultrafeeder; do
    if unit_exists "$u.service"; then printf '%s' "$u"; return 0; fi
  done
}

# What a dongle's serial says it is for: 1090 (aircraft), 162 or AIS (ships). Only as a number of its
# own: a serial that happens to have those digits inside a longer number says nothing.
for_aircraft() { [[ $1 =~ (^|[^0-9])0*1090([^0-9]|$) ]]; }
for_ships() { [[ $1 =~ (^|[^0-9])0*162([^0-9]|$) || ${1,,} == *ais* ]]; }

# other_user <device node>: the program using it, unless that is this feeder.
other_user() {
  local user p
  user=$(node_user "$1")
  [ -n "$user" ] || return 0
  p=${user##*process }
  case $(readlink "/proc/${p%)}/exe" 2>/dev/null) in "$BIN"/*) return 0 ;; esac
  printf '%s' "$user"
}

list_dongles() {
  local serial name
  say "RTL-SDR dongles plugged in:"
  while read -r _ serial name; do say "  serial $serial  ($name)"; done <<<"$(dongles)"
}
no_serial() {
  stop "the dongle for aircraft has no serial number that can be used, and there is another one for ships: they can't be told apart. Nothing was changed." \
    "Unplug the one for ships, give the other a serial, and plug both in again:" \
    "  rtl_eeprom -s 00001090     (from the package rtl-sdr; the serial says it is for aircraft)"
}
same_serials() {
  stop "more than one dongle has the serial $1. Nothing was changed." \
    "Unplug all but the one with the 1090 MHz antenna, give it a serial of its own, and plug it in again:" \
    "  rtl_eeprom -s 00001090     (from the package rtl-sdr; the serial says it is for aircraft)" \
    "The same for one for ships: rtl_eeprom -s 00000162"
}
count_serial() { dongles | awk -v s="$1" '$2 == s { n++ } END { print n + 0 }'; }

# The dongle the receiver we set up is told to use (empty: the only one there).
receiver_device() {
  [ -r "$RECEIVER_ENV" ] || return 0
  sed -n 's/^RECEIVER_ARGS=.*--device[ =]\([A-Za-z0-9_.-]*\).*/\1/p' "$RECEIVER_ENV" | head -n1
}

# An AIS-catcher installed here that isn't ours, running or not: its dongle and serial receiver are its
# own, and ships can come from it (ours is called ais-catcher and is in $BIN).
installed_catcher() {
  local p
  if unit_exists ais-catcher.service || unit_exists aiscatcher.service || [ -d /etc/AIS-catcher ] ||
    command -v AIS-catcher >/dev/null 2>&1; then return 0; fi
  for p in /proc/[0-9]*/comm; do # in a container, too
    [ "$(cat "$p" 2>/dev/null)" != AIS-catcher ] || return 0
  done
  return 1
}
# catcher_names <serial port>: its settings name that port.
catcher_names() { grep -rqsF -e "$1" -e "$(readlink -f "$1")" /etc/AIS-catcher/config.cmd /etc/AIS-catcher/config.json /etc/AIS-catcher/aiscatcher.json; }
# turned_off <aircraft-serial|ais|ais-radio>: the owner turned it off with that option.
turned_off() { grep -qsx -- "$1" "$OFF_FILE"; }
catcher_on() { [ -r "$AIS_ENV" ] && grep -qx 'AIS_CATCHER=on' "$AIS_ENV"; }
CATCHER_HERE=0 CATCHER_SET=""
choose_catcher() {
  if installed_catcher; then CATCHER_HERE=1; fi
  case $CATCHER_OPT in
    on) [ "$CATCHER_HERE" = 1 ] || stop "there is no AIS-catcher on this computer. Nothing was changed." \
      "To feed ships from an RTL-SDR dongle, use --ais-radio SERIAL: AIS-catcher comes with this script."
      CATCHER_SET=on ;;
    off) CATCHER_SET=off ;;
    "")
      [ "$CATCHER_HERE" = 1 ] || return 0
      if catcher_on; then return 0; fi
      say "AIS-catcher is installed on this computer. It and its receiver are left as they are."
      if [ "$YES" = 1 ] || ! have_tty; then
        say "To feed its ships too, run this again with --ais-catcher on."
      else
        case $(ask "Feed the ships it receives too? (You add one output to it.) [y/N]" n) in [Yy]*) CATCHER_SET=on ;; esac
      fi ;;
    *) stop "--ais-catcher needs on or off, not: $CATCHER_OPT" ;;
  esac
}
catcher_help() {
  say "To feed the ships your AIS-catcher receives, add a UDP output to it: address 127.0.0.1, port $RADIO_PORT."
  say "  On its web page: Outputs, UDP. Or, if it uses /etc/AIS-catcher/config.cmd, add this line there:"
  say "    -u 127.0.0.1 $RADIO_PORT"
  say "  then restart it: sudo systemctl restart ais-catcher"
}

# Which dongle feeds ships: RADIO_SET is its serial ("" leaves it as it is, "off" stops it), RADIO_NOW
# the one in use after this run. With --yes only a dongle labelled for ships is taken by itself.
RADIO_SET="" RADIO_NOW="" RADIO_NODE=""
choose_radio() {
  local node serial name aircraft="" taken=0 free=() user want n
  if [ "$RADIO_OPT" = off ]; then RADIO_SET=off; return 0; fi
  if [ -n "$RADIO_OPT" ]; then
    [ "$RADIO_OPT" != "${DEVICE:-$(receiver_device)}" ] || stop "one dongle can't do both: $RADIO_OPT is the one for aircraft. Nothing was changed."
    n=$(count_serial "$RADIO_OPT")
    if [ "$n" = 0 ]; then list_dongles >&2; stop "no RTL-SDR dongle has the serial $RADIO_OPT. Nothing was changed." "Use one from the list above with --ais-radio."; fi
    [ "$n" = 1 ] || same_serials "$RADIO_OPT"
    RADIO_SET=$RADIO_OPT
  elif [ -f "$RADIO_ENV" ]; then
    RADIO_NOW=$(env_value "$RADIO_ENV" AIS_DEVICE)
    [ "$RADIO_NOW" != "$DEVICE" ] || stop "the dongle $DEVICE feeds ships here. Nothing was changed." \
      "To use it for aircraft, add: --ais-radio off"
    return 0
  elif [ "$CATCHER_HERE" = 1 ]; then
    return 0 # a dongle for ships is that program's
  elif turned_off ais-radio; then
    return 0
  else
    aircraft=${DEVICE:-$(receiver_device)}
    # Aircraft have a receiver already when another program is it, or a dongle is named for them.
    if [ -n "$aircraft" ] || { ! receiver_here && [ -n "$SOURCE$(installed_receiver)$(port_listeners "$RECEIVER_PORT")" ]; }; then taken=1; fi
    while read -r node serial name; do
      [ -n "$node" ] || continue
      if [ "$serial" = - ] || [ "$serial" = "$aircraft" ]; then continue; fi
      if for_aircraft "$serial"; then taken=1; continue; fi
      if [ "$(count_serial "$serial")" != 1 ] || [ -n "$(other_user "$node")" ]; then continue; fi
      if for_ships "$serial"; then
        case $(ask "The RTL-SDR dongle $serial is labelled for ships. Feed ships from it? [Y/n]" y) in
          [Nn]*) ;;
          *) RADIO_SET=$serial; break ;;
        esac
      else
        free+=("$serial")
      fi
    done <<<"$(dongles)"
    # Unlabelled ones: only the owner knows which antenna is on which.
    if [ -z "$RADIO_SET" ] && [ "$YES" = 0 ] && have_tty; then
      if [ "$taken" = 0 ] && [ ${#free[@]} = 2 ] && [ "$(dongles | wc -l)" = 2 ]; then
        list_dongles
        want=$(ask "Which serial has the 1090 MHz antenna, for aircraft?" "")
        if [ "$want" = "${free[1]}" ]; then free=("${free[1]}" "${free[0]}"); fi
        if [ "$want" = "${free[0]}" ]; then DEVICE=$want taken=1 free=("${free[1]}"); fi
      fi
      if [ "$taken" = 1 ] && [ ${#free[@]} = 1 ]; then
        case $(ask "Does the other RTL-SDR dongle (serial ${free[0]}) have an antenna for ships (AIS, 162 MHz)? Feed ships from it? [y/N]" n) in
          [Yy]*) RADIO_SET=${free[0]} ;;
        esac
      fi
    fi
  fi
  [ -n "$RADIO_SET" ] || return 0
  RADIO_NOW=$RADIO_SET
  RADIO_NODE=$(dongles | awk -v s="$RADIO_SET" '$2 == s { print $1 }')
  user=$(other_user "$RADIO_NODE")
  [ -z "$user" ] || stop "the RTL-SDR dongle $RADIO_SET is in use by $user. Nothing was changed." \
    "Stop that program, or choose another dongle, then run this script again."
  # A receiver of ours that uses "the only dongle" must be told which one is its own from now on.
  if receiver_here && [ -z "$DEVICE" ] && [ -z "$(receiver_device)" ]; then
    n=$(dongles | awk -v s="$RADIO_SET" '$2 != s { print $2 }')
    if [ -n "$n" ] && [ "$(printf '%s\n' "$n" | wc -l)" = 1 ] && [ "$n" != - ]; then DEVICE=$n; else
      stop "it isn't clear which dongle is for aircraft. Nothing was changed." "Say so with --device SERIAL."
    fi
  fi
}

# Picks the dongle for aircraft (--device, the one labelled 1090, or the only one left) and checks
# that no program is using it.
pick_dongle() {
  local list n=0 node serial name user found=0
  list=$(dongles | awk -v s="$RADIO_NOW" 's == "" || $2 != s')
  [ -z "$list" ] || n=$(printf '%s\n' "$list" | wc -l)
  if [ "$n" = 0 ]; then
    [ -z "$RADIO_NOW" ] || stop "the only RTL-SDR dongle here ($RADIO_NOW) is for ships, and there is no receiver for aircraft. Nothing was changed." \
      "Plug in a dongle or a serial receiver for aircraft, or point to a receiver with --source ADDRESS:30005." \
      "To use this dongle for aircraft instead: --device $RADIO_NOW --ais-radio off"
    stop "there is no receiver on this computer: no receiver program (readsb, dump1090) was found, and no RTL-SDR dongle is plugged in. Nothing was changed." \
      "Plug in an RTL-SDR dongle with its antenna and run this script again: it sets up the rest." \
      "If the receiver runs on another computer, point to it with --source ADDRESS:30005."
  fi
  if [ -z "$DEVICE" ] && [ "$n" -gt 1 ]; then
    while read -r node serial name; do
      if for_aircraft "$serial"; then found=$((found + 1)) DEVICE=$serial; fi
    done <<<"$list"
    [ "$found" = 1 ] || DEVICE=""
    found=0
  fi
  while read -r node serial name; do
    if [ -n "$DEVICE" ] && [ "$serial" != "$DEVICE" ]; then continue; fi
    found=$((found + 1)) DONGLE_NODE=$node DONGLE_NAME="$name, serial $serial"
    # With a second dongle around, the receiver is told which one is its own.
    if [ -n "$RADIO_NOW" ]; then [ "$serial" != - ] || no_serial; DEVICE=$serial; fi
  done <<<"$list"
  if [ "$found" != 1 ]; then
    list_dongles >&2
    if [ -z "$DEVICE" ]; then
      stop "there is more than one RTL-SDR dongle. Nothing was changed." \
        "Say which one has the 1090 MHz antenna: --device SERIAL (from the list above)." \
        "For ships from the other one, add: --ais-radio SERIAL"
    elif [ "$found" = 0 ]; then
      stop "no RTL-SDR dongle has the serial $DEVICE. Nothing was changed." "Use one from the list above with --device."
    fi
    same_serials "$DEVICE"
  fi
  if [ "$CATCHER_HERE" = 1 ] && [ -z "$DEVICE" ] && ! receiver_here && ! for_aircraft "${DONGLE_NAME##*serial }"; then
    list_dongles >&2
    stop "AIS-catcher is installed here, so this dongle may be the one it uses for ships. Nothing was changed." \
      "If it is the one with the 1090 MHz antenna, say so with --device SERIAL (from the list above)."
  fi
  user=$(node_user "$DONGLE_NODE")
  if [ -n "$user" ] && ! receiver_here; then
    stop "the RTL-SDR dongle is in use by $user. Nothing was changed." \
      "If that is your receiver, turn on its Beast output (port 30005) and run this script again: it is used as it is." \
      "If not, stop that program and run this script again."
  fi
}

# ------------------------------------------------------------------------------ serial receivers
# The USB maker's number behind a serial port, such as 0403 (empty for other kinds of port).
port_maker() {
  local d
  d=$(readlink -f "$SYS_TTY/$(basename "$(readlink -f "$1")")/device" 2>/dev/null) || return 0
  while [ -n "$d" ] && [ "$d" != / ]; do
    if [ -r "$d/idVendor" ]; then cat "$d/idVendor"; return 0; fi
    d=$(dirname "$d")
  done
}

# Listens to the serial ports that could be a receiver and nobody uses, and says what they are. Only
# ports with the usual USB serial chips are opened, and nothing is sent to them. GPS receivers
# (u-blox) and boards with Espressif's own USB, such as our receiver box, stay closed. Opening a port
# restarts some boards (many ESP32 and Arduino ones), so on a re-run it is asked first.
FOUND_AERO="" FOUND_AERO_KIND="" FOUND_AIS="" FOUND_AIS_BAUD=""
find_serial() {
  local port kind baud
  [ -z "$AERO_OPT" ] || [ -z "$AIS_OPT" ] || return 0
  shopt -s nullglob
  local ports=("$SERIAL_BY_ID"/*)
  shopt -u nullglob
  for port in "${ports[@]}"; do
    [[ $port =~ ^/dev/[A-Za-z0-9/_.:+-]+$ ]] || continue
    case ${port,,} in *daisy*) continue ;; esac # known by its name (choose_extras)
    if grep -qsF -- "=$port" "$AERO_ENV" "$AIS_ENV"; then continue; fi
    case $(port_maker "$port") in 0403 | 10c4 | 1a86 | 067b | 0483 | 04d8) ;; *) continue ;; esac
    if [ -n "$(node_user "$(readlink -f "$port")")" ] || catcher_names "$port"; then
      say "$port is used by another program; it is left alone."
      continue
    fi
    if [ "$FRESH" = 0 ]; then
      if [ "$YES" = 1 ] || ! have_tty; then
        say "$port is a serial port nobody uses. If a receiver is on it: --aircraft-serial $port or --ais $port"
        continue
      fi
      case $(ask "Listen to $port to see if it is a receiver? (This restarts some other boards.) [y/N]" n) in [Yy]*) ;; *) continue ;; esac
    fi
    say "Listening to $port to see if it is a receiver (up to 15 seconds; nothing is sent to it)..."
    kind=$(timeout 40 "$BUNDLE_DIR/bin/oceania-feeder-linux-$ARCH" serial-check --serial "$port" 2>/dev/null </dev/null 9>&-) || kind=""
    baud=${kind#* } kind=${kind%% *}
    case $kind in
      aerobits | aircraft)
        if [ "$kind" = aerobits ]; then say "  It is a receiver for aircraft (aerobits)."; else say "  It is a receiver for aircraft."; fi
        [ -n "$FOUND_AERO" ] || FOUND_AERO=$port FOUND_AERO_KIND=$kind ;;
      ais) say "  It is a receiver for ships (AIS)."; [ -n "$FOUND_AIS" ] || FOUND_AIS=$port FOUND_AIS_BAUD=$baud ;;
      *) say "  Nothing a receiver would send." ;;
    esac
  done
}

# Aircraft from a serial receiver: AERO_SET is its port ("" leaves it, "off" stops it), AERO_NOW the
# one in use after this run.
AERO_SET="" AERO_NOW=""
choose_aero() {
  AERO_NOW=$(env_value "$AERO_ENV" AIRCRAFT_PORT)
  case $AERO_OPT in
    "")
      if [ -z "$AERO_NOW" ] && [ -n "$FOUND_AERO" ] && ! turned_off aircraft-serial; then
        local q="Feed aircraft from the receiver at $FOUND_AERO? [Y/n]"
        if [ "$FOUND_AERO_KIND" = aerobits ]; then
          q="Feed aircraft from the Aerobits receiver at $FOUND_AERO? It is set to send raw messages at 921600 baud, and keeps that. [Y/n]"
        fi
        case $(ask "$q" y) in [Nn]*) ;; *) AERO_SET=$FOUND_AERO ;; esac
      fi ;;
    off) AERO_SET=off AERO_NOW="" ;;
    *) check_port "$AERO_OPT"; AERO_SET=$AERO_OPT ;;
  esac
  if [ -n "$AERO_SET" ] && [ "$AERO_SET" != off ]; then AERO_NOW=$AERO_SET; fi
}
check_port() {
  [ -c "$1" ] || stop "$1 is not a serial port here. Nothing was changed." \
    "Plug the receiver in and look for it with: ls -l /dev/serial/by-id/"
  [[ $1 =~ ^/dev/[A-Za-z0-9/_.:+-]+$ ]] || stop "the serial port's name has characters this script doesn't accept: $1"
}
# The serial receiver is the only source of aircraft.
aero_only() { [ "$SOURCE_HOST,$SOURCE_PORT" = "127.0.0.1,$AERO_LISTEN" ]; }

# The serials of the dongles that could be for aircraft beside a serial receiver: not the ones for
# ships, in use, or possibly AIS-catcher's.
spare_dongles() {
  local node serial
  while read -r node serial _; do
    if [ -z "$node" ] || [ "$serial" = "$RADIO_NOW" ] || for_ships "$serial" || [ -n "$(other_user "$node")" ]; then continue; fi
    if [ "$CATCHER_HERE" = 1 ] && ! for_aircraft "$serial"; then continue; fi
    printf '%s\n' "$serial"
  done <<<"$(dongles)"
}

# Decides whether this script sets up (or has set up) the receiver. Leaves everything alone when
# a source was given, something serves Beast data here, or a receiver program is installed.
choose_receiver() {
  if receiver_here; then
    if [ -n "$SOURCE_GIVEN" ]; then
      stop "the receiver on this computer was set up by this script, so --source can't be changed. Nothing was changed." \
        "To read from another receiver instead, remove this feeder first (sudo $ME --uninstall) and install again with --source."
    fi
    RECEIVER=ours SOURCE=127.0.0.1:$RECEIVER_PORT
    [ -n "$(dongles)" ] || stop "the RTL-SDR dongle of this receiver isn't plugged in. Nothing was changed." \
      "Plug it in and run this script again."
    [ -z "$DEVICE" ] || pick_dongle
    return 0
  fi
  if { [ -z "$SOURCE" ] || { [ -z "$SOURCE_GIVEN" ] && [ "$SOURCE" = "127.0.0.1:$AERO_LISTEN" ]; }; } &&
    [ -z "$(port_listeners "$RECEIVER_PORT")" ] && [ -z "$(installed_receiver)" ]; then
    # A serial receiver is enough by itself; a dongle that is clearly free beside it is used too.
    local spare=() labelled=() d
    if [ -n "$AERO_NOW" ] && [ -z "$DEVICE" ]; then
      mapfile -t spare < <(spare_dongles)
      for d in "${spare[@]}"; do if for_aircraft "$d"; then labelled+=("$d"); fi; done
      if [ ${#labelled[@]} = 1 ]; then spare=("${labelled[@]}"); fi
      if [ ${#spare[@]} = 1 ] && [ "${spare[0]}" != - ]; then DEVICE=${spare[0]}; fi
    fi
    if [ -n "$AERO_NOW" ] && [ -z "$DEVICE" ] && { [ ${#spare[@]} != 1 ] || [ "$(dongles | wc -l)" != 1 ]; }; then
      SOURCE=127.0.0.1:$AERO_LISTEN
      if [ ${#spare[@]} -gt 0 ]; then say "To use an RTL-SDR dongle for aircraft too, say which one: --device SERIAL"; fi
      say "Aircraft come from the serial receiver at $AERO_NOW. (MLAT needs a receiver with exact times, such as an RTL-SDR dongle.)"
      return 0
    fi
    command -v udevadm >/dev/null 2>&1 || stop "the command udevadm is missing on this system. Nothing was changed." \
      "It is part of every standard Debian and Ubuntu system (package udev); put it back, then try again."
    pick_dongle
    RECEIVER=new SOURCE=127.0.0.1:$RECEIVER_PORT
    say "No receiver program is installed here, and an RTL-SDR dongle is plugged in ($DONGLE_NAME)."
    return 0
  fi
  if [ -z "$SOURCE_GIVEN" ] && [ "$SOURCE" = "127.0.0.1:$AERO_LISTEN" ]; then SOURCE=""; fi # a receiver program came since
  [ -z "$DEVICE" ] || stop "--device is only for a receiver this script sets up, and here it uses one that exists already. Nothing was changed." \
    "Run it again without --device."
}

write_receiver_env() {
  local args
  args=$(env_value "$RECEIVER_ENV" RECEIVER_ARGS) # options the owner added stay; only the dongle changes
  if [ -n "$DEVICE" ]; then
    args=$(printf '%s' "$args" | sed -E 's/--device[ =][^ ]+ ?//; s/ +$//')
    args="--device $DEVICE${args:+ $args}"
  fi
  private_file "$RECEIVER_ENV" <<EOF
# Written by the oceania-feeder install script. More options for the receiver's readsb, such as
# --device SERIAL or --gain 40; then: sudo systemctl restart ${RECEIVER_UNIT%.service}
RECEIVER_ARGS=$args
EOF
}

# Tells udev about the rule added or removed, for dongles plugged in now.
udev_again() {
  udevadm control --reload >/dev/null 2>&1 || true
  udevadm trigger --action=change --subsystem-match=usb --attr-match=idVendor=0bda >/dev/null 2>&1 || true
  udevadm settle --timeout=10 >/dev/null 2>&1 || true
}

# Gives back the dongles' device nodes that are the service's group's, as the kernel makes them.
release_dongles() {
  local node
  while read -r node _; do
    if [ -e "$node" ] && [ "$(stat -c %G "$node")" = "$SVC_USER" ]; then chown root:root "$node" && chmod 0664 "$node"; fi
  done <<<"$(dongles)"
}

# Lets the services use their dongles, by serial, so another program keeps its own. Only a receiver
# of ours that takes whichever dongle is there (one, without a serial of its own to go by) needs them all.
write_udev_rule() {
  local node serial only=() air="" s
  if [ -z "$RECEIVER$RADIO_NOW" ]; then remove_udev_rule; return 0; fi
  if [ -n "$RECEIVER" ]; then air=${DEVICE:-$(receiver_device)}; fi
  if [ -z "$RECEIVER" ] || [ -n "$air" ]; then # else any dongle
    for s in "$air" "$RADIO_NOW"; do [ -z "$s" ] || only+=("$s"); done
  fi
  # := : another package's rule for all RTL-SDR dongles can't change it back.
  {
    say "# Added by the oceania-feeder install script: its services may use these RTL-SDR dongles."
    for s in "${only[@]:-}"; do
      printf 'SUBSYSTEM=="usb", ENV{DEVTYPE}=="usb_device", ATTR{idVendor}=="0bda", ATTR{idProduct}=="2832|2838",%s GROUP:="%s", MODE:="0660"\n' \
        "${s:+ ATTR{serial\}==\"$s\",}" "$SVC_USER"
    done
  } >"$UDEV_RULE.new"
  chmod 0644 "$UDEV_RULE.new"
  mv -f "$UDEV_RULE.new" "$UDEV_RULE"
  release_dongles # one that was ours before goes back
  udev_again
  # The ones plugged in now, also where udev didn't act on the trigger.
  while read -r node serial _; do
    if [ -e "$node" ] && { [ ${#only[@]} = 0 ] || [[ " ${only[*]} " == *" $serial "* ]]; }; then chgrp "$SVC_USER" "$node" && chmod 0660 "$node"; fi
  done <<<"$(dongles)"
}

remove_udev_rule() {
  [ -e "$UDEV_RULE" ] || return 0
  rm -f "$UDEV_RULE" "$UDEV_RULE.new"
  release_dongles
  udev_again # other packages' rules apply again
}

# After the receiver was started: says whether it hears aircraft. Hearing none is no failure.
hear_aircraft() {
  say "Listening for aircraft (up to $CHECK_SECONDS seconds)..."
  listen_to_source
  if aero_only; then HEARD=$((HEARD + HEARD_NOTS)); fi # its messages carry no exact times
  if [ "$HEARD" -ge 1 ]; then
    say "The receiver works: $HEARD messages from aircraft in $LISTENED seconds."
  else
    say "The receiver runs, but heard no aircraft in $LISTENED seconds. If there should be some, check that the"
    say "antenna is plugged into the receiver, is a 1090 MHz one and has a clear view of the sky."
  fi
}

# ------------------------------------------------------------------------------ bundle
BUNDLE_DIR="" NEW_HELPER_VERSION="" NEW_READSB_VERSION=""

find_bundle() {
  if [ "$BUNDLE_SHA256" = installed-copy ]; then
    stop "this is the copy of the install script kept for --status, --link and --uninstall; it doesn't install." \
      "To install or upgrade, use the install.sh that comes with the new release, next to its bundle."
  fi
  if ! [[ $BUNDLE_SHA256 =~ ^[0-9a-f]{64}$ ]]; then # still the placeholder
    stop "this is the unbuilt template of the install script." \
      "Use dist/install.sh made by \`make bundle\`: it knows the bundle's checksum."
  fi
  if [ -z "$BUNDLE" ]; then
    local next_to_me
    next_to_me="$(dirname "$ME")/oceania-feeder-${VERSION}-linux.tar.gz"
    if [ -f "$next_to_me" ]; then
      BUNDLE=$next_to_me
    elif [[ $BUNDLE_URL == https://* ]]; then
      command -v curl >/dev/null 2>&1 || command -v wget >/dev/null 2>&1 ||
        stop "downloading the programs needs curl or wget. Nothing was changed." "Install one: sudo apt install curl"
      return 0 # verify_bundle downloads it
    else
      stop "the program files (the bundle) weren't given." \
        "Run it with --bundle oceania-feeder-${VERSION}-linux.tar.gz (the file that came with this script)."
    fi
  fi
  if [ ! -f "$BUNDLE" ] || [ ! -r "$BUNDLE" ]; then
    stop "can't read the bundle file $BUNDLE." "Check the file's name and folder."
  fi
}

# free_mb <path>: the free space, in MB, of the filesystem holding it (empty if df can't say).
free_mb() { df -Pk "$1" 2>/dev/null | awk 'NR == 2 { printf "%d", $4 / 1024 }'; }

# Enough room for the work, before anything changes: the bundle, its unpacked programs and (on an
# upgrade) a copy of the installed version go to the temporary folder.
check_space() {
  local where free
  where=$(dirname "$TMP")
  free=$(free_mb "$TMP")
  if [ -n "$free" ] && [ "$free" -lt 150 ]; then
    stop "there is too little free space in $where: $free MB, and the install needs about 150 MB there while it works. Nothing was changed." \
      "Free some space there, or use another folder for the work: sudo TMPDIR=/var/tmp $ME ${ORIG_ARGS[*]}"
  fi
  where=$OPT
  [ -e "$where" ] || where=/opt
  [ -e "$where" ] || where=/
  free=$(free_mb "$where")
  if [ -n "$free" ] && [ "$free" -lt 60 ]; then
    stop "there is too little free space under /opt: $free MB, and the feeder's programs need about 60 MB. Nothing was changed." \
      "Free some space on that disk (see: df -h /opt), then run the script again."
  fi
}

# Checks and unpacks a private copy of the bundle, so the file can't change between the check and use.
verify_bundle() {
  local got
  if [ -n "$BUNDLE" ]; then
    cp "$BUNDLE" "$TMP/bundle.tar.gz" || stop "can't copy the bundle file $BUNDLE to $TMP. Nothing was changed." \
      "Check that there is free space in $TMP."
  else
    BUNDLE=$BUNDLE_URL
    say "Downloading oceania-feeder $VERSION (about 30 MB)..."
    if command -v curl >/dev/null 2>&1; then
      curl -fsSL --proto '=https' --retry 3 --connect-timeout 20 --max-time 1800 -o "$TMP/bundle.tar.gz" "$BUNDLE_URL"
    else
      wget -q --https-only --tries=3 --timeout=60 -O "$TMP/bundle.tar.gz" "$BUNDLE_URL"
    fi || stop "the download failed (see above). Nothing was changed." \
      "Check this computer's internet connection and try again." "It is at $BUNDLE_URL"
  fi
  got=$(sha256sum "$TMP/bundle.tar.gz" | cut -d' ' -f1)
  if [ "$got" != "$BUNDLE_SHA256" ]; then
    stop "the bundle $BUNDLE is not the one this script was made for: its SHA-256 checksum doesn't match. Nothing was changed." \
      "Download the install script and the bundle again, from the same release, and use the two together." \
      "Expected: $BUNDLE_SHA256" "This file: $got"
  fi
  unpack_bundle "$TMP"
  if ! bundle_runs; then
    # /tmp may not allow programs to run (noexec): try once more on disk.
    local disk_tmp
    if disk_tmp=$(mktemp -d /var/tmp/oceania-feeder.XXXXXX 2>/dev/null); then
      mv "$TMP/bundle.tar.gz" "$disk_tmp/bundle.tar.gz"
      rm -rf "$TMP"
      TMP=$disk_tmp
      unpack_bundle "$TMP"
    fi
    bundle_runs || stop "the programs from the bundle don't run on this computer. Nothing was changed." \
      "This computer may not be supported; tell us what \`uname -a\` says."
  fi
}

# unpack_bundle <dir>: extracts and checks every file against the bundle's own SHA256SUMS.
unpack_bundle() {
  local f
  local top="oceania-feeder-$VERSION"
  mkdir "$1/bundle"
  # Only this computer's architecture: the programs of the other two stay in the tarball.
  tar -xzf "$1/bundle.tar.gz" -C "$1/bundle" --no-same-owner --no-same-permissions \
    "$top/SHA256SUMS" "$top/VERSION" "$top/install.sh" "$top/units" "$top/licenses" "$top/map" \
    "$top/bin/oceania-feeder-linux-$ARCH" "$top/bin/readsb-linux-$ARCH" "$top/bin/ais-catcher-linux-$ARCH" ||
    stop "couldn't unpack the bundle into $1 (tar's message is above). Nothing was changed." \
      "If that folder is full, free some space; or the bundle is damaged: download it again."
  BUNDLE_DIR="$1/bundle/$top"
  [ -f "$BUNDLE_DIR/SHA256SUMS" ] || stop "the bundle is damaged (it has no SHA256SUMS). Nothing was changed." "Download it again."
  # Every file unpacked is checked; the other architectures' files are listed but not here.
  (cd "$BUNDLE_DIR" && sha256sum --quiet --strict --ignore-missing -c SHA256SUMS) >/dev/null 2>&1 ||
    stop "the bundle is damaged (a file in it doesn't match its checksum). Nothing was changed." "Download it again."
  for f in "bin/oceania-feeder-linux-$ARCH" "bin/readsb-linux-$ARCH" "bin/ais-catcher-linux-$ARCH" \
    "${UNITS[@]/#/units/}" map/index.html map/network/index.html install.sh; do
    { [ -f "$BUNDLE_DIR/$f" ] && grep -Eq "^[0-9a-f]{64} [ *]$f\$" "$BUNDLE_DIR/SHA256SUMS"; } ||
      stop "the bundle's checksum list doesn't cover $f. Nothing was changed." "Download it again."
  done
  chmod 0755 "$BUNDLE_DIR/bin/oceania-feeder-linux-$ARCH" "$BUNDLE_DIR/bin/readsb-linux-$ARCH" "$BUNDLE_DIR/bin/ais-catcher-linux-$ARCH"
}

# Runs each program once: catches the wrong architecture, or a folder that can't run programs.
bundle_runs() {
  NEW_HELPER_VERSION=$("$BUNDLE_DIR/bin/oceania-feeder-linux-$ARCH" --version 2>/dev/null | head -n1) || NEW_HELPER_VERSION=""
  NEW_READSB_VERSION=$("$BUNDLE_DIR/bin/readsb-linux-$ARCH" --version 2>&1 | head -n1 | cut -d' ' -f1,3) || NEW_READSB_VERSION=""
  case "$NEW_HELPER_VERSION|$NEW_READSB_VERSION" in
    oceania-feeder\ *\|readsb\ *) return 0 ;;
    *) return 1 ;;
  esac
}

# ------------------------------------------------------------------------------ install state
# none: nothing of ours here; ours: a complete earlier install (upgrade); partial: some of it.
# The MLAT parts don't count: the oldest installs have none, and an upgrade adds them.
install_state() {
  local have=0 missing=0 p
  for p in "$BIN/oceania-feeder" "$BIN/readsb" "$CONFIG" "$READSB_ENV" "$UNIT_DIR/$HELPER_UNIT" "$UNIT_DIR/$READSB_UNIT"; do
    if [ -e "$p" ] || { [ "$p" = "$BIN/oceania-feeder" ] && [ -e "$OLD_PROGRAM" ]; }; then
      have=$((have + 1))
    else
      missing=$((missing + 1))
    fi
  done
  if [ "$have" = 0 ] && ! getent passwd "$SVC_USER" >/dev/null && ! getent group "$SVC_USER" >/dev/null &&
    [ ! -e "$OPT" ] && [ ! -e "$ETC" ] && [ ! -e "$STATE" ]; then
    echo none
  elif [ "$missing" = 0 ] && user_is_ours; then
    echo ours
  else
    echo partial
  fi
}

# ------------------------------------------------------------------------------ changes
FRESH=1 BACKUP="" APPLYING=0 MLAT_WAS_HERE=0 MLAT_WAS_ON=0 SOURCE_GIVEN=""

write_readsb_env() {
  local uuid port out also=""
  uuid=$(config_value uuid)
  port=$(config_number beast_port)
  if [ -f "$AERO_ENV" ] && ! aero_only; then also="--net-connector 127.0.0.1,$AERO_LISTEN,beast_in"; fi
  out="127.0.0.1,${port:-$HELPER_PORT},beast_reduce_plus_out"
  [ -z "$uuid" ] || out="$out,uuid=$uuid"
  private_file "$READSB_ENV" <<EOF
# Written by the oceania-feeder install script; run it again to change these.
# Where this readsb reads Beast data (your receiver's output):
READSB_SOURCE=$SOURCE_HOST,$SOURCE_PORT
# A second source, the receiver on a serial port, where there is one besides it:
READSB_ALSO=$also
# Where it sends: oceania-feeder on this computer, with this feeder's ID.
READSB_OUTPUT=$out
EOF
}

# MLAT's settings. They exist only once the receiver is linked (its feeder ID is known):
# the MLAT service doesn't start without them. It takes HOST:PORT only, so a source
# given as an IPv6 address can't be used for MLAT.
write_mlat_env() {
  local uuid port
  uuid=$(config_value uuid)
  port=$(config_number mlat_port)
  if [ -z "$uuid" ] || ! is_linked || [[ $SOURCE_HOST == *:* ]] || aero_only; then
    rm -f "$MLAT_ENV"
    return 0
  fi
  private_file "$MLAT_ENV" <<EOF
# Written by the oceania-feeder install script; run it again to change these.
# Where MLAT reads Beast data (your receiver's output), oceania-feeder's MLAT port on this
# computer, and this feeder's ID. The antenna position is not here: it is set on the website.
MLAT_SOURCE=$SOURCE_HOST:$SOURCE_PORT
MLAT_PORT=${port:-$MLAT_PORT}
MLAT_UUID=$uuid
EOF
}
# MLAT is set up to run: linked, with settings written.
mlat_on() { [ -f "$MLAT_ENV" ] && [ -e "$UNIT_DIR/$MLAT_UNIT" ]; }
# The services that should be running now: the MLAT one only once linked.
RUN_UNITS=()
running_units() {
  RUN_UNITS=("$HELPER_UNIT" "$READSB_UNIT")
  if receiver_here; then RUN_UNITS=("$RECEIVER_UNIT" "${RUN_UNITS[@]}"); fi
  if mlat_on; then RUN_UNITS+=("$MLAT_UNIT"); fi
  if aero_on; then RUN_UNITS=("$AERO_UNIT" "${RUN_UNITS[@]}"); fi
  if ais_on; then RUN_UNITS+=("$AIS_UNIT"); fi
  if radio_on && radio_plugged; then RUN_UNITS+=("$RADIO_UNIT"); fi # it stops at once without its dongle
  if drones_on; then RUN_UNITS+=("$DRONES_UNIT"); fi
  if rid_on; then RUN_UNITS+=("$RID_UNIT"); fi
}
# These services are set up to run: they have their settings.
ais_on() { [ -f "$AIS_ENV" ] && [ -e "$UNIT_DIR/$AIS_UNIT" ]; }
radio_on() { [ -f "$RADIO_ENV" ] && [ -e "$UNIT_DIR/$RADIO_UNIT" ]; }
radio_plugged() { [ "$(count_serial "$(env_value "$RADIO_ENV" AIS_DEVICE)")" -gt 0 ]; }
aero_on() { [ -f "$AERO_ENV" ] && [ -e "$UNIT_DIR/$AERO_UNIT" ]; }
# The serial port ships come from (empty with only a dongle, or none).
ais_port_now() { env_value "$AIS_ENV" AIS_PORT; }
drones_on() { [ -f "$DRONES_ENV" ] && [ -e "$UNIT_DIR/$DRONES_UNIT" ]; }
rid_on() { [ -f "$RID_ENV" ] && grep -qx 'RID=on' "$RID_ENV" && [ -e "$UNIT_DIR/$RID_UNIT" ]; }
have_bluetooth() { compgen -G '/sys/class/bluetooth/hci*' >/dev/null; }

# What --ais and --antsdr ask for, checked before anything changes: AIS_PORT and ANTSDR_IP are
# the new settings ("" leaves them as they are, "off" removes them).
AIS_PORT="" ANTSDR_IP="" ANTSDR_PORT=52002 RID_SET=""
choose_extras() {
  local found=()
  case $AIS_OPT in
    "") ;;
    off) AIS_PORT=off ;;
    *)
      check_port "$AIS_OPT"
      AIS_PORT=$AIS_OPT ;;
  esac
  # a dAISy plugged in and not set up yet: offered (taken as is with --yes)
  if [ -z "$AIS_OPT" ] && [ -z "$(ais_port_now)" ] && ! turned_off ais; then
    shopt -s nullglob
    found=("$SERIAL_BY_ID"/*[dD][aA][iI][sS][yY]*)
    shopt -u nullglob
    if [ ${#found[@]} -ge 1 ] && { catcher_names "${found[0]}" || [ -n "$(other_user "$(readlink -f "${found[0]}")")" ]; }; then
      say "The dAISy at ${found[0]} is another program's; it is left alone."
    elif [ ${#found[@]} -ge 1 ]; then
      if [ "$YES" = 1 ]; then
        AIS_PORT=${found[0]}
      elif have_tty; then
        case $(ask "A dAISy AIS receiver is plugged in (${found[0]}). Feed ships from it too? [Y/n]" y) in
          [Nn]*) ;;
          *) AIS_PORT=${found[0]} ;;
        esac
      fi
    elif [ -n "$FOUND_AIS" ]; then
      case $(ask "Feed ships from the AIS receiver at $FOUND_AIS? [Y/n]" y) in [Nn]*) ;; *) AIS_PORT=$FOUND_AIS ;; esac
    fi
  fi
  if [ -n "$AERO_NOW" ] && [ "$AERO_NOW" = "${AIS_PORT:-$(ais_port_now)}" ]; then
    stop "one serial port can't be both the aircraft and the ship receiver: $AERO_NOW. Nothing was changed."
  fi
  case $ANTSDR_OPT in
    "") ;;
    off) ANTSDR_IP=off ;;
    *)
      if [[ $ANTSDR_OPT =~ ^(([0-9]{1,3}\.){3}[0-9]{1,3}):([1-9][0-9]{3,4})$ ]]; then
        ANTSDR_IP=${BASH_REMATCH[1]} ANTSDR_PORT=${BASH_REMATCH[3]}
        if [ "$ANTSDR_PORT" -lt 1024 ] || [ "$ANTSDR_PORT" -gt 65535 ]; then
          stop "--antsdr: the port must be a number from 1024 to 65535, not: $ANTSDR_PORT"
        fi
      elif [[ $ANTSDR_OPT =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}$ || $ANTSDR_OPT =~ ^[0-9A-Fa-f:]+$ ]]; then
        ANTSDR_IP=$ANTSDR_OPT
      else
        stop "--antsdr needs the ANTSDR's IP address (or off), not: $ANTSDR_OPT"
      fi ;;
  esac
  case $RID_OPT in
    on | off) RID_SET=$RID_OPT ;;
    "") if [ ! -f "$RID_ENV" ] && have_bluetooth; then RID_SET=on; fi ;;
    *) stop "--rid needs on or off, not: $RID_OPT" ;;
  esac
}

# Writes or removes the settings of the extra receivers, as chosen.
write_extras_env() {
  local port args="" catcher=off baud radio_args off=()
  if [ "$AERO_SET" = off ] || { [ -z "$AERO_SET" ] && turned_off aircraft-serial; }; then off+=(aircraft-serial); fi
  if [ "$AIS_PORT" = off ] || { [ -z "$AIS_PORT" ] && turned_off ais; }; then off+=(ais); fi
  if [ "$RADIO_SET" = off ] || { [ -z "$RADIO_SET" ] && turned_off ais-radio; }; then off+=(ais-radio); fi
  if [ ${#off[@]} = 0 ]; then rm -f "$OFF_FILE"; else printf '%s\n' "${off[@]}" | private_file "$OFF_FILE"; fi
  if [ "$AERO_SET" = off ]; then
    rm -f "$AERO_ENV"
  elif [ -n "$AERO_SET" ]; then
    private_file "$AERO_ENV" <<<"AIRCRAFT_PORT=$AERO_SET"
  fi
  if [ "$RADIO_SET" = off ]; then
    rm -f "$RADIO_ENV"
  elif [ -n "$RADIO_SET" ]; then
    radio_args=$(env_value "$RADIO_ENV" AIS_RADIO_ARGS) # the owner's
    private_file "$RADIO_ENV" <<EOF
# The dongle's serial, and more options for AIS-catcher, such as -p 5 (its error in ppm)
AIS_DEVICE=$RADIO_SET
AIS_RADIO_ARGS=$radio_args
EOF
  fi
  port=${AIS_PORT:-$(ais_port_now)}
  if [ "$port" = off ]; then port=""; fi
  # The speed is the owner's to change in ais.env (in old installs as AIS_BAUD): it stays.
  baud=$(sed -n -e 's/^AIS_BAUD=\([0-9]\{4,7\}\)$/\1/p' -e 's/^AIS_ARGS=.*--baud \([0-9]\{4,7\}\).*/\1/p' "$AIS_ENV" 2>/dev/null | head -n1) || true
  if [ -n "$AIS_PORT" ] && [ "$AIS_PORT" = "$FOUND_AIS" ]; then baud=$FOUND_AIS_BAUD; fi
  [ -z "$port" ] || args="--serial $port --baud ${baud:-38400}"
  if [ -n "$CATCHER_SET" ]; then catcher=$CATCHER_SET; elif catcher_on; then catcher=on; fi
  if [ -f "$RADIO_ENV" ] || [ "$catcher" = on ]; then args="${args:+$args }--udp $RADIO_PORT"; fi
  if [ -z "$args" ]; then
    rm -f "$AIS_ENV"
  else
    private_file "$AIS_ENV" <<EOF
AIS_PORT=$port
AIS_CATCHER=$catcher
AIS_ARGS=$args
EOF
  fi
  if [ "$ANTSDR_IP" = off ]; then
    rm -f "$DRONES_ENV"
  elif [ -n "$ANTSDR_IP" ]; then
    private_file "$DRONES_ENV" <<<"ANTSDR=$ANTSDR_IP"$'\n'"ANTSDR_PORT=$ANTSDR_PORT"
  fi
  [ -z "$RID_SET" ] || private_file "$RID_ENV" <<<"RID=$RID_SET"
}

# A dAISy being set up is tested: it sends its test message once and goes back to receiving
# (nothing goes to the server). A failed test is reported; ships stay set up.
test_ais() {
  local out
  case $AIS_PORT in "" | off) return 0 ;; *[dD][aA][iI][sS][yY]*) ;; *) return 0 ;; esac
  systemctl stop "$AIS_UNIT" >/dev/null 2>&1 || true
  say "Testing the dAISy at $AIS_PORT (about 10 seconds; nothing is sent to the server)..."
  if out=$("$BIN/oceania-feeder" ais-test --serial "$AIS_PORT" 2>&1 9>&-); then
    say "  $out"
  else
    say "  $out"
    say "  Ships stay set up. Test it again later with:"
    say "  sudo systemctl stop $AIS_UNIT; sudo $BIN/oceania-feeder ais-test --serial $AIS_PORT; sudo systemctl start $AIS_UNIT"
  fi
}

# Starts at boot exactly the extra services that have settings.
enable_extras() {
  local check
  for check in "aero_on $AERO_UNIT" "ais_on $AIS_UNIT" "radio_on $RADIO_UNIT" "drones_on $DRONES_UNIT" "rid_on $RID_UNIT"; do
    if "${check% *}"; then
      systemctl enable "${check#* }" 2>/dev/null
    else
      systemctl disable --now "${check#* }" >/dev/null 2>&1 || true
    fi
  done
}

# keep_shadow_backups <command...>: runs useradd, userdel or groupdel without letting it rewrite
# the backups shadow's tools keep (/etc/passwd- and the like), so those never hold this script's
# user and an uninstall leaves them as they were.
keep_shadow_backups() {
  local d f rc=0
  d=$(mktemp -d) || return 1
  for f in /etc/passwd- /etc/group- /etc/shadow- /etc/gshadow-; do
    if [ -e "$f" ]; then cp -p "$f" "$d/${f#/etc/}"; fi
  done
  "$@" || rc=$?
  for f in /etc/passwd- /etc/group- /etc/shadow- /etc/gshadow-; do
    if [ -e "$d/${f#/etc/}" ]; then cp -p "$d/${f#/etc/}" "$f"; else rm -f "$f"; fi
  done
  rm -rf "$d"
  return "$rc"
}

# Removes everything this script adds. Lists what it couldn't remove, and returns 1 then.
remove_all() {
  local left=() u
  for u in "${UNITS[@]}"; do systemctl disable --now "$u" >/dev/null 2>&1 || true; done
  for u in "${UNITS[@]}"; do rm -f "$UNIT_DIR/$u" "$UNIT_DIR/$u.new" || true; done
  systemctl daemon-reload >/dev/null 2>&1 || true
  for u in "${UNITS[@]}"; do systemctl reset-failed "$u" >/dev/null 2>&1 || true; done
  remove_udev_rule || true
  rm -rf "$STATE" "$ETC" "$OPT" || true
  if getent passwd "$SVC_USER" >/dev/null; then
    if user_is_ours; then
      keep_shadow_backups userdel "$SVC_USER" >/dev/null 2>&1 || left+=("the user $SVC_USER (remove it with: sudo userdel $SVC_USER)")
    else
      left+=("the user $SVC_USER, which this script didn't make, so it was left alone")
    fi
  fi
  if getent group "$SVC_USER" >/dev/null && ! getent passwd "$SVC_USER" >/dev/null; then
    keep_shadow_backups groupdel "$SVC_USER" >/dev/null 2>&1 || left+=("the group $SVC_USER (remove it with: sudo groupdel $SVC_USER)")
  fi
  for u in "${UNITS[@]}"; do [ ! -e "$UNIT_DIR/$u" ] || left+=("$UNIT_DIR/$u"); done
  for u in "$OPT" "$ETC" "$STATE" "$UDEV_RULE"; do [ ! -e "$u" ] || left+=("$u"); done
  if [ ${#left[@]} -gt 0 ]; then
    printf 'These could not be removed:\n' >&2
    printf '  %s\n' "${left[@]}" >&2
    return 1
  fi
}

# A change failed or was interrupted: put things back as they were.
apply_failed() {
  [ "$BASH_SUBSHELL" = 0 ] || exit 1 # a failure inside $(...): the main script handles it
  [ "$APPLYING" = 1 ] || exit 1
  APPLYING=0
  trap - ERR
  trap '' INT TERM HUP PIPE # undoing must not be interrupted half-way, nor by a terminal that has gone
  set +e
  if [ "$FRESH" = 1 ]; then
    printf '\nThe install failed part-way. Undoing it...\n' >&2
    if remove_all; then
      stop "the install failed, and what it had done is undone: this computer is as it was before." \
        "The messages above say what went wrong. Fix that, then run the script again."
    fi
    stop "the install failed, and some of what it had done couldn't be undone (listed above)." \
      "Remove the rest with: sudo $ME --uninstall   then fix the cause and try again."
  fi
  printf '\nThe upgrade failed part-way. Putting the earlier version back...\n' >&2
  local f ok=1
  if [ -f "$BACKUP/udev.rules" ]; then cp -p "$BACKUP/udev.rules" "$UDEV_RULE" || ok=0; udev_again; else remove_udev_rule; fi
  for f in oceania-feeder "${OLD_PROGRAM##*/}" readsb ais-catcher; do
    if [ -f "$BACKUP/$f" ]; then
      { cp -p "$BACKUP/$f" "$BIN/$f.new" && mv -f "$BIN/$f.new" "$BIN/$f"; } || ok=0
    else
      rm -f "$BIN/$f"
    fi
  done
  # Each unit and settings file as it was, or gone again if the earlier version had none.
  for f in "${UNITS[@]}"; do
    if [ -f "$BACKUP/$f" ]; then cp -p "$BACKUP/$f" "$UNIT_DIR/$f" || ok=0; else
      systemctl disable --now "$f" >/dev/null 2>&1
      rm -f "$UNIT_DIR/$f"
    fi
  done
  for f in "${ENV_FILES[@]}" "$OFF_FILE" "$OPT/VERSION"; do
    if [ -f "$BACKUP/${f##*/}" ]; then cp -p "$BACKUP/${f##*/}" "$f" || ok=0; else rm -f "$f"; fi
  done
  rm -rf "$OPT/map.new" "$OPT/map.old"
  for f in "$OPT/map" "$OPT/licenses" "$MLAT_DIR"; do
    rm -rf "$f"
    if [ -d "$BACKUP/${f##*/}" ]; then cp -a "$BACKUP/${f##*/}" "$f" || ok=0; fi
  done
  if [ -f "$BACKUP/install.sh" ]; then cp -p "$BACKUP/install.sh" "$SELF_COPY" || ok=0; fi
  systemctl daemon-reload
  for f in "${UNITS[@]}"; do
    if [ ! -e "$UNIT_DIR/$f" ]; then
      systemctl reset-failed "$f" >/dev/null 2>&1 # a new service that failed leaves no trace
    elif grep -qx "$f" "$BACKUP/enabled"; then # what starts at boot, as it was
      systemctl enable "$f" 2>/dev/null || ok=0
    else
      systemctl disable "$f" >/dev/null 2>&1
    fi
  done
  running_units
  systemctl restart "${RUN_UNITS[@]}" || ok=0
  if [ "$ok" = 1 ] && wait_active; then
    stop "the upgrade failed; the version that was here before is back and running." \
      "The messages above say what went wrong. Fix that, then run the script again."
  fi
  stop "the upgrade failed, and putting the earlier version back didn't fully work." \
    "See its state with: sudo $SELF_COPY --status" \
    "Or remove it with: sudo $SELF_COPY --uninstall   then install again."
}

# The installed version, kept to put back if the upgrade fails. Making it changes nothing.
make_backup() {
  local u
  BACKUP=$TMP/backup
  backup_files || stop "couldn't keep a copy of the installed version to fall back on (see above). Nothing was changed." \
    "Check that there is free space in $TMP, then run the script again."
  for u in "${UNITS[@]}"; do
    if [ -e "$UNIT_DIR/$u" ] && systemctl is-enabled --quiet "$u" 2>/dev/null; then printf '%s\n' "$u" >>"$BACKUP/enabled"; fi
  done
}
# The programs and the first two services with their settings must be there; the rest is copied where it is.
backup_files() {
  local f program=$BIN/oceania-feeder
  [ -e "$program" ] || program=$OLD_PROGRAM
  mkdir "$BACKUP" && : >"$BACKUP/enabled" &&
    cp -p "$program" "$BIN/readsb" "$UNIT_DIR/$HELPER_UNIT" "$UNIT_DIR/$READSB_UNIT" "$READSB_ENV" "$BACKUP/" || return 1
  for f in "$BIN/ais-catcher" "${UNITS[@]/#/$UNIT_DIR/}" "${ENV_FILES[@]}" "$OFF_FILE" "$OPT/VERSION" "$SELF_COPY" \
    "$OPT/map" "$OPT/licenses" "$MLAT_DIR"; do
    [ ! -e "$f" ] || cp -a "$f" "$BACKUP/" || return 1
  done
  [ ! -f "$UDEV_RULE" ] || cp -p "$UDEV_RULE" "$BACKUP/udev.rules"
}

# unit_up <unit>: active, with a main process.
unit_up() {
  local state pid
  state=$(systemctl show -p ActiveState --value "$1" 2>/dev/null || true)
  pid=$(systemctl show -p MainPID --value "$1" 2>/dev/null || true)
  [ "$state" = active ] && [ -n "$pid" ] && [ "$pid" != 0 ]
}
# unit_mark <unit>: its restart count and main process, which a crash loop changes.
unit_mark() { systemctl show -p NRestarts -p MainPID "$1" 2>/dev/null | sort | tr '\n' ' ' || true; }

# Each service that should run is up, and still up with the same process and no restart 8
# seconds later (longer than RestartSec=5, so a service that exits and is restarted shows).
wait_active() {
  local u i marks=() bad=()
  running_units
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    marks=() bad=()
    for u in "${RUN_UNITS[@]}"; do
      unit_up "$u" || bad+=("$u")
      marks+=("$(unit_mark "$u")")
    done
    if [ ${#bad[@]} -gt 0 ]; then sleep 2; continue; fi
    sleep 8
    for i in "${!RUN_UNITS[@]}"; do
      u=${RUN_UNITS[$i]}
      if ! unit_up "$u" || [ "$(unit_mark "$u")" != "${marks[$i]}" ]; then bad+=("$u"); fi
    done
    [ ${#bad[@]} -gt 0 ] || return 0
  done
  for u in "${bad[@]}"; do
    say "The service $u didn't start, or keeps restarting. Its last messages:" >&2
    journalctl -u "$u" -n 15 --no-pager >&2 2>/dev/null || true
  done
  return 1
}

# The promise: our readsb and MLAT listen on nothing, the receiver we set up only on
# 127.0.0.1, oceania-feeder on 127.0.0.1 and, for the local map, its TCP port (map_port, 8504 unless
# set; 0 is off) on every address.
check_listeners() {
  # A lookup of the server's name opens a port for a moment: only one that stays counts.
  for _ in 1 2 3 4 5; do
    if listeners_ok 2>/dev/null; then return 0; fi
    sleep 1
  done
  listeners_ok
}
listeners_ok() {
  local pid found u
  for u in "$READSB_UNIT" "$MLAT_UNIT"; do
    pid=$(systemctl show -p MainPID --value "$u" 2>/dev/null || true)
    if [ -n "$pid" ] && [ "$pid" != 0 ]; then
      found=$(listening_sockets "$pid")
      if [ -n "$found" ]; then say "Our ${u%.service} listens on: $found" >&2; return 1; fi
    fi
  done
  local map
  map=$(config_number map_port); map=${map:-8504}
  [ "$map" != 0 ] || map=none
  for u in "$HELPER_UNIT" "$RECEIVER_UNIT" "$AERO_UNIT" "$AIS_UNIT"; do
    pid=$(systemctl show -p MainPID --value "$u" 2>/dev/null || true)
    if [ -n "$pid" ] && [ "$pid" != 0 ]; then
      found=$(listening_sockets "$pid" | grep -v ' 127\.0\.0\.1:' || true)
      if [ "$u" = "$HELPER_UNIT" ]; then
        found=$(printf '%s\n' "$found" | grep -Ev "^tcp6? (0\.0\.0\.0|::):$map\$" || true)
      fi
      if [ -n "$found" ]; then say "${u%.service} listens on more than 127.0.0.1: $found" >&2; return 1; fi
    fi
  done
}

summary() {
  say ""
  if [ "$FRESH" = 1 ]; then
    say "This will:"
    say "  - add the system user and group \"$SVC_USER\" (no password, no shell, no home folder)"
    say "  - put $NEW_HELPER_VERSION and $NEW_READSB_VERSION in $OPT"
    say "  - keep its settings in $ETC and its status in $STATE"
    say "  - add three services: $HELPER_UNIT and $READSB_UNIT, started now,"
    say "    and $MLAT_UNIT, started once this receiver is linked; they run as $SVC_USER"
    say "    without privileges and accept no connections from the network, except the local map:"
    say "    http://<this computer's address>:8504/ shows the aircraft here and the network around"
    say "    (it only shows; nothing on it can change the feeder; map_port = 0 in feeder.toml turns it off)"
  else
    say "This will upgrade the feeder installed here (version $(cat "$OPT/VERSION" 2>/dev/null || echo unknown)) to $VERSION:"
    say "  - replace the programs in $OPT with $NEW_HELPER_VERSION and $NEW_READSB_VERSION"
    say "  - update the services and restart them; this feeder keeps its identity and account"
    if [ "$MLAT_WAS_HERE" = 0 ]; then say "  - add the MLAT service, $MLAT_UNIT (new in this version)"; fi
  fi
  if [ "$RECEIVER" = new ]; then
    say "  - set up the receiver, as there is none here: $RECEIVER_UNIT runs readsb with the"
    say "    RTL-SDR dongle ($DONGLE_NAME), for this computer only"
    say "  - let that service use the dongle ($UDEV_RULE)"
  fi
  if [ -z "$RECEIVER" ] && ! aero_only; then say "  - read your receiver's Beast data from $SOURCE_HOST:$SOURCE_PORT"; fi
  case $AERO_SET in
    off) say "  - stop reading aircraft from the serial receiver" ;;
    "") ;;
    *) say "  - read aircraft from the serial receiver at $AERO_SET ($AERO_UNIT). An Aerobits"
      say "    on its factory settings is set to send raw messages at 921600 baud, and keeps that" ;;
  esac
  case $CATCHER_SET in
    on) say "  - feed ships from the AIS-catcher installed here, on 127.0.0.1:$RADIO_PORT; it isn't changed" ;;
    off) if catcher_on; then say "  - stop feeding ships from the AIS-catcher installed here"; fi ;;
  esac
  case $RADIO_SET in
    off) say "  - stop feeding ships from the RTL-SDR dongle" ;;
    "") ;;
    *) say "  - feed ships from the RTL-SDR dongle $RADIO_SET ($RADIO_UNIT, AIS-catcher), and let"
      say "    that service use the dongle ($UDEV_RULE)" ;;
  esac
  case $AIS_PORT in
    off) say "  - stop feeding ships (AIS)" ;;
    "") ;;
    *) say "  - feed ships from the AIS receiver at $AIS_PORT ($AIS_UNIT; once this receiver is linked)" ;;
  esac
  case $ANTSDR_IP in
    off) say "  - stop feeding drones" ;;
    "") ;;
    *) say "  - feed drones from the ANTSDR at $ANTSDR_IP, which sends to this computer's port $ANTSDR_PORT"
      say "    ($DRONES_UNIT; it listens on that port, for that address only)" ;;
  esac
  case $RID_SET in
    on) say "  - feed drones' Remote ID heard on this computer's Bluetooth ($RID_UNIT; listen-only;"
      say "    Bluetooth keeps working as before; --rid off stops it)" ;;
    off) say "  - stop feeding Remote ID from this computer's Bluetooth" ;;
  esac
  if aero_only; then
    say "  - no MLAT: the serial receiver gives no exact times"
  elif [[ $SOURCE_HOST == *:* ]]; then
    say "  - no MLAT: it can't read from an IPv6 address (give --source as a name or an IPv4 address)"
  else
    say "  - take part in MLAT, using the location you set for this feeder on the website"
  fi
  if ! is_linked && [ "$NO_LINK" = 0 ]; then say "  - then show a link and a code to link this receiver to an account (approve it on the website)"; fi
  if [ -z "$RECEIVER" ] && ! aero_only; then
    say "Nothing else changes: your receiver, its services and its settings stay as they are, and no"
    say "packages are installed. To remove all of this later: sudo $SELF_COPY --uninstall"
  else
    say "Nothing else on this computer changes, and no packages are installed."
    say "To remove all of this later: sudo $SELF_COPY --uninstall"
  fi
  say ""
  if [ "$YES" = 0 ]; then
    have_tty || stop "there is no terminal to ask whether to go ahead. Nothing was changed." \
      "Run it again with --yes to agree to the changes above."
    case $(ask "Go ahead? [y/N]" n) in
      [Yy]*) ;;
      *) stop "you chose not to go ahead. Nothing was changed." ;;
    esac
  fi
}

# Runs oceania-feeder link: it shows a link and a code, waits until they are approved on the website
# (or Ctrl-C), and writes the settings. It reads nothing from standard input, so it works the same
# without a terminal. A receiver with a feeder ID asks to keep it: the page offers Replace for it
# (oceania-feeder links as a new feeder when the file turns out to have no usable one).
do_link() {
  local args=(link --config-group "$SVC_USER") uuid
  [ -z "$SERVER" ] || args+=(--server "$SERVER")
  uuid=$(config_value uuid)
  say ""
  if [ -n "$uuid" ]; then
    args+=(--replace)
    if is_linked; then
      say "This receiver is linked already as feeder $uuid. The page offers to keep it (Replace): it keeps"
      say "its feeder ID and its old link stops working. Choose New feeder there to add it as another one."
    else
      say "This receiver has a feeder ID ($uuid) but no link. The page offers to keep that ID (Replace);"
      say "choose New feeder there to start as another one."
    fi
  else
    say "Now link this receiver to an account."
  fi
  # 9>&-: oceania-feeder doesn't hold the install lock (only this script does).
  helper "${args[@]}" </dev/null 9>&-
}

# The feeder ID comes with the link: give it to readsb and to MLAT, which is restarted
# with it. The MLAT service is enabled when its settings are new (the first link); after that
# whether it starts at boot stays as the owner set it.
after_link() {
  local had_mlat=0
  [ ! -f "$MLAT_ENV" ] || had_mlat=1
  write_readsb_env
  write_mlat_env
  systemctl restart "$READSB_UNIT"
  if mlat_on; then
    if [ "$had_mlat" = 0 ]; then systemctl enable "$MLAT_UNIT" 2>/dev/null; fi
    systemctl restart "$MLAT_UNIT"
  else
    systemctl stop "$MLAT_UNIT" 2>/dev/null || true
  fi
}

# link_field <beast|mlat> <state|message>: that field of oceania-feeder's status (empty if unknown).
link_field() {
  helper status --json 2>/dev/null | awk -v link="\"$1\":" -v field="\"$2\":" '
    $1 == link { on = 1; next }
    on && $1 == field { sub(/^[^:]*:[[:space:]]*/, ""); sub(/,$/, ""); gsub(/^"|"$/, ""); print; exit }
    on && /^[[:space:]]*}/ { exit }' || true
}
mlat_waits_for_location() { [[ $(link_field mlat message) == *"waiting for this feeder's location"* ]]; }

# One line on MLAT's synchronisation, from the statistics it keeps while connected.
mlat_sync_line() {
  local peers="" aside="" state
  state=$(link_field mlat state)
  if [ "$state" = connected ] && [ -r "$MLAT_STATS" ]; then
    peers=$(sed -n 's/.*"peer_count":[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$MLAT_STATS" 2>/dev/null | head -n1)
    aside=$(sed -n 's/.*"bad_sync_timeout":[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$MLAT_STATS" 2>/dev/null | head -n1)
  fi
  if [ "$state" != connected ]; then
    say "  MLAT sync: not yet (see the MLAT line below)"
  elif [ -n "$aside" ] && [ "$aside" -gt 0 ]; then
    say "  MLAT sync: the server has set this receiver's timing aside for $aside more seconds (it didn't agree with the others)"
  elif [ -n "$peers" ] && [ "$peers" -gt 0 ]; then
    say "  MLAT sync: synchronised with $peers nearby receivers"
  elif [ -n "$peers" ]; then
    say "  MLAT sync: connected; no nearby receivers to synchronise with yet"
  else
    say "  MLAT sync: connected; no figures from the server yet"
  fi
}

link_later_message() {
  say "To link it to an account later, run:"
  say "  sudo $SELF_COPY --link"
}

report_connection() {
  local state=""
  is_linked || return 0
  for _ in $(seq 1 15); do
    state=$(link_field beast state)
    [ "$state" != connected ] || break
    sleep 1
  done
  if mlat_on; then # it connects a few seconds after it starts: give it that
    local steady=0 # connected for 3 seconds running: the server kept it (a refusal comes at once)
    for _ in $(seq 1 20); do
      case $(link_field mlat state) in
        waiting) break ;;
        connected) steady=$((steady + 1)) ;;
        *) steady=0 ;;
      esac
      [ "$steady" -lt 3 ] || break
      sleep 1
    done
  fi
  say ""
  helper status 2>&1 | sed 's/^/  /' || true
  if [ "$state" != connected ]; then
    say "The feeder isn't connected yet: the Beast line above says why. It keeps trying by itself."
  fi
  if mlat_on && mlat_waits_for_location; then
    say ""
    say "$POSITION_LINE"
    say "MLAT starts within a few minutes of that; your aircraft data is sent either way."
  fi
}

do_install() {
  local u busy rc
  need_root
  check_commands
  take_lock
  TMP=$(mktemp -d)
  [ -z "$SERVER" ] || check_server "$SERVER"
  SOURCE_GIVEN=$SOURCE
  check_os
  check_arch
  check_clock
  check_power
  find_bundle
  check_space
  verify_bundle

  case $(install_state) in
    none) FRESH=1 ;;
    ours) FRESH=0 ;;
    *) stop "parts of an earlier oceania-feeder install are here, but not all of it (or there is a user or group $SVC_USER this script didn't make). Nothing was changed." \
      "Remove the rest with: sudo $ME --uninstall   then run the install again." ;;
  esac
  if [ "$FRESH" = 1 ]; then
    for u in "${UNITS[@]}"; do
      if unit_exists "$u"; then
        stop "a service named $u exists already, but not from this script. Nothing was changed." "Remove or rename it, then try again."
      fi
    done
    busy=$(port_listeners "$HELPER_PORT" | tr '\n' ' ')
    [ -z "$busy" ] || stop "another program (process ${busy% }) uses port $HELPER_PORT on this computer, which oceania-feeder needs. Nothing was changed." \
      "See which program it is with: sudo ss -ltnp 'sport = :$HELPER_PORT'" \
      "If it is this feeder in Docker, use one of the two: stop that one first (docker compose down)."
  fi
  if [ -z "$SOURCE" ] && [ "$FRESH" = 0 ]; then # a re-run keeps the source
    SOURCE=$(env_value "$READSB_ENV" READSB_SOURCE)
    if [ -n "$SOURCE" ]; then
      SOURCE="${SOURCE%,*}:${SOURCE##*,}"
      case $SOURCE in *:*:*) SOURCE="[${SOURCE%:*}]:${SOURCE##*:}" ;; esac
    fi
  fi
  choose_catcher
  find_serial
  choose_aero
  choose_radio
  choose_receiver
  choose_extras
  parse_source "${SOURCE:-$DEFAULT_SOURCE}"
  if aero_only && [ -z "$AERO_NOW" ]; then
    stop "aircraft came only from the serial receiver, so it can't be turned off alone. Nothing was changed." \
      "Plug in an RTL-SDR dongle or give another receiver with --source, or remove the feeder: sudo $ME --uninstall"
  fi
  [ -n "$RECEIVER" ] || aero_only || check_source
  [ ! -e "$UNIT_DIR/$MLAT_UNIT" ] || MLAT_WAS_HERE=1
  [ ! -f "$MLAT_ENV" ] || MLAT_WAS_ON=1
  summary
  [ "$FRESH" = 1 ] || make_backup

  # From here on, a failure undoes what was done.
  APPLYING=1
  trap apply_failed ERR INT TERM HUP
  if [ "$FRESH" = 1 ]; then
    say "Adding the user $SVC_USER..."
    keep_shadow_backups useradd --system --user-group --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin \
      --comment "$USER_COMMENT" "$SVC_USER"
    install -d -o root -g root -m 0755 "$OPT" "$BIN"
    install -d -o root -g "$SVC_USER" -m 0750 "$ETC"
    install -d -o "$SVC_USER" -g "$SVC_USER" -m 0750 "$STATE"
  fi
  say "Installing the programs in $BIN..."
  install_file "$BUNDLE_DIR/bin/oceania-feeder-linux-$ARCH" "$BIN/oceania-feeder" 0755
  install_file "$BUNDLE_DIR/bin/readsb-linux-$ARCH" "$BIN/readsb" 0755
  install_file "$BUNDLE_DIR/bin/ais-catcher-linux-$ARCH" "$BIN/ais-catcher" 0755
  rm -rf "$MLAT_DIR" # the Python program that did MLAT in old installs
  rm -f "$OLD_PROGRAM"
  rm -rf "$OPT/licenses"
  if [ -d "$BUNDLE_DIR/licenses" ]; then
    cp -r "$BUNDLE_DIR/licenses" "$OPT/licenses"
    chown -R root:root "$OPT/licenses"
    chmod -R u=rwX,go=rX "$OPT/licenses"
  fi
  # The local map (oceania-feeder serves it on map_port, 8504 unless set), swapped in whole too.
  rm -rf "$OPT/map.new" "$OPT/map.old"
  cp -r "$BUNDLE_DIR/map" "$OPT/map.new"
  chown -R root:root "$OPT/map.new"
  chmod -R u=rwX,go=rX "$OPT/map.new"
  if [ -e "$OPT/map" ]; then mv "$OPT/map" "$OPT/map.old"; fi
  mv "$OPT/map.new" "$OPT/map"
  rm -rf "$OPT/map.old"
  printf '%s\n' "$VERSION" >"$OPT/VERSION"
  install_file "$BUNDLE_DIR/install.sh" "$SELF_COPY" 0755

  if [ ! -e "$CONFIG" ]; then
    {
      say "# oceania-feeder settings. \`sudo $SELF_COPY --link\` fills them in."
      if [ -n "$SERVER" ]; then say "server = \"$SERVER\""; fi
    } >"$CONFIG"
  fi
  chown root:"$SVC_USER" "$CONFIG" # readable by the service, whatever wrote it last
  chmod 0640 "$CONFIG"

  say "Adding and starting the services..."
  for u in "${UNITS[@]}"; do # the receiver's only where this script sets it up, below
    [ "$u" = "$RECEIVER_UNIT" ] || install_file "$BUNDLE_DIR/units/$u" "$UNIT_DIR/$u" 0644
  done
  write_extras_env
  write_readsb_env
  write_udev_rule
  if [ -n "$RECEIVER" ]; then
    if [ "$RECEIVER" = new ] || [ -n "$DEVICE" ]; then write_receiver_env; fi
    install_file "$BUNDLE_DIR/units/$RECEIVER_UNIT" "$UNIT_DIR/$RECEIVER_UNIT" 0644
  fi
  write_mlat_env
  systemctl daemon-reload
  # A fresh install starts at boot; an upgrade keeps what the owner chose. The MLAT service is
  # enabled when it is new to this receiver (linked, or given a source MLAT can use, just now).
  if [ "$FRESH" = 1 ]; then systemctl enable "$HELPER_UNIT" "$READSB_UNIT" 2>/dev/null; fi
  if [ "$RECEIVER" = new ]; then systemctl enable "$RECEIVER_UNIT" 2>/dev/null; fi
  if mlat_on && [ "$MLAT_WAS_ON" = 0 ]; then systemctl enable "$MLAT_UNIT" 2>/dev/null; fi
  test_ais
  enable_extras
  running_units
  systemctl restart "${RUN_UNITS[@]}"
  if ! mlat_on; then systemctl stop "$MLAT_UNIT" 2>/dev/null || true; fi
  if radio_on && ! radio_plugged; then
    say "The RTL-SDR dongle for ships isn't plugged in: ships from it start again once it is."
    systemctl restart --no-block "$RADIO_UNIT" 2>/dev/null || true
  fi
  wait_active
  if ! check_listeners; then
    say "The feeder must not accept connections from the network, so the install is undone." >&2
    false
  fi
  APPLYING=0
  trap - ERR INT TERM HUP
  if [ "$FRESH" = 1 ]; then say "Installed oceania-feeder $VERSION."; else say "Upgraded to oceania-feeder $VERSION."; fi

  if [ -n "$RECEIVER" ] || aero_only; then hear_aircraft; fi
  if is_linked; then
    say "This receiver is linked already (feeder ID $(config_value uuid)); it keeps that identity."
  elif [ "$NO_LINK" = 1 ]; then
    link_later_message
  else
    rc=0
    do_link || rc=$?
    if [ "$rc" = 0 ] && is_linked; then
      after_link
    else
      say ""
      say "Linking didn't finish (see above). Everything else is installed; the feeder waits until it is linked."
      link_later_message
    fi
  fi
  report_connection
  if [ "$CATCHER_SET" = on ]; then say ""; catcher_help; fi
  say ""
  say "Status:     sudo $SELF_COPY --status"
  say "Uninstall:  sudo $SELF_COPY --uninstall"
}

do_link_action() {
  local rc=0 s was=""
  need_root
  check_commands
  take_lock
  [ -z "$SERVER" ] || check_server "$SERVER"
  [ "$(install_state)" = ours ] || stop "oceania-feeder isn't installed here (or only partly)." \
    "Install it first: sudo ./install.sh --bundle FILE (the files of a release)"
  if is_linked; then was=$(config_value uuid); fi
  do_link || rc=$?
  if [ "$rc" != 0 ] && [ -n "$was" ] && is_linked && [ "$(config_value uuid)" = "$was" ]; then
    say "" >&2
    say "Linking didn't finish. This receiver is still linked as $was and keeps feeding." >&2
    exit 1
  fi
  if [ "$rc" != 0 ] || ! is_linked; then
    stop "linking didn't finish (see above)." "Run it again for a new code: sudo $SELF_COPY --link"
  fi
  s=$(env_value "$READSB_ENV" READSB_SOURCE)
  SOURCE_HOST=${s%,*} SOURCE_PORT=${s##*,}
  after_link
  report_connection
}

do_status() {
  local u state since s
  need_root
  if [ ! -x "$BIN/oceania-feeder" ]; then
    say "oceania-feeder is not installed on this computer."
    exit 1
  fi
  say "oceania-feeder $(cat "$OPT/VERSION" 2>/dev/null || echo "(version unknown)")"
  for u in "${UNITS[@]}"; do
    if [ "$u" = "$RECEIVER_UNIT" ]; then
      receiver_here || continue
      if [ -z "$(dongles)" ]; then say "  The RTL-SDR dongle isn't plugged in (or its power is off)."; fi
    fi
    if [ "$u" = "$MLAT_UNIT" ] && ! mlat_on; then
      if [ ! -e "$UNIT_DIR/$MLAT_UNIT" ]; then
        say "  $u: not installed (this version came before MLAT; install the current release)"
      elif ! is_linked; then
        say "  $u: not started (it starts once this receiver is linked)"
      elif [[ $(env_value "$READSB_ENV" READSB_SOURCE) == "127.0.0.1,$AERO_LISTEN" ]]; then
        say "  $u: not used (the serial receiver gives no exact times, which MLAT needs)"
      else
        say "  $u: not used (MLAT can't read from an IPv6 address; install again with --source as a name or an IPv4 address)"
      fi
      continue
    fi
    if { [ "$u" = "$AERO_UNIT" ] && ! aero_on; } || { [ "$u" = "$RADIO_UNIT" ] && ! radio_on; }; then
      continue # only shown where there is one
    fi
    if { [ "$u" = "$AIS_UNIT" ] && ! ais_on; } || { [ "$u" = "$DRONES_UNIT" ] && ! drones_on; } ||
      { [ "$u" = "$RID_UNIT" ] && ! rid_on; }; then
      if [ "$u" = "$AIS_UNIT" ]; then
        say "  $u: not set up (for a dAISy, run the install again with --ais DEVICE; for an RTL-SDR dongle, --ais-radio SERIAL)"
      elif [ "$u" = "$RID_UNIT" ]; then
        say "  $u: off (no Bluetooth, or --rid off)"
      else
        say "  $u: not set up (for an ANTSDR, run the install again with --antsdr IP)"
      fi
      continue
    fi
    state=$(systemctl is-active "$u" 2>/dev/null || true)
    since=$(systemctl show -p ActiveEnterTimestamp --value "$u" 2>/dev/null || true)
    case $state in
      active) say "  $u: running${since:+ since $since}" ;;
      activating) say "  $u: starting, or restarting after a problem (its messages: sudo journalctl -u $u -n 20)" ;;
      *) say "  $u: not running ($state). Its messages: sudo journalctl -u $u -n 20" ;;
    esac
  done
  s=$(env_value "$READSB_ENV" READSB_SOURCE)
  [ -z "$s" ] || say "  Reads Beast data from ${s%,*}:${s##*,}"
  if mlat_on; then mlat_sync_line; fi
  if aero_on; then say "  Aircraft from the serial receiver at $(env_value "$AERO_ENV" AIRCRAFT_PORT)"; fi
  if ais_on && [ -n "$(ais_port_now)" ]; then say "  Ships from $(ais_port_now)"; fi
  if catcher_on; then say "  Ships from the AIS-catcher installed here, if it sends to 127.0.0.1:$RADIO_PORT (UDP)"; fi
  if radio_on; then say "  Ships from the RTL-SDR dongle $(env_value "$RADIO_ENV" AIS_DEVICE)"; fi
  if drones_on; then say "  Drones from the ANTSDR at $(env_value "$DRONES_ENV" ANTSDR), port $(env_value "$DRONES_ENV" ANTSDR_PORT | grep . || echo 52002)"; fi
  say ""
  helper status || true
}

do_uninstall() {
  need_root
  check_commands
  take_lock
  if [ "$(install_state)" = none ]; then
    say "oceania-feeder is not installed on this computer; there is nothing to remove."
    exit 0
  fi
  if getent passwd "$SVC_USER" >/dev/null && ! user_is_ours; then
    warn "there is a user named $SVC_USER that this script didn't make; it will be left alone."
  fi
  say "This removes oceania-feeder: its services, $OPT, $ETC (with this feeder's link),"
  if receiver_here; then
    say "$STATE, the user $SVC_USER and the receiver it set up: this computer"
    say "then no longer receives aircraft. Everything else stays as it is."
  else
    say "$STATE and the user $SVC_USER. Your receiver and everything else stay as they are."
  fi
  say "The feeder stays on your account on the website; remove it there if you no longer want it."
  if [ "$YES" = 0 ]; then
    have_tty || stop "there is no terminal to ask whether to go ahead. Nothing was changed." \
      "Run it again with --yes to remove it."
    case $(ask "Remove it? [y/N]" n) in
      [Yy]*) ;;
      *) stop "you chose not to remove it. Nothing was changed." ;;
    esac
  fi
  remove_all || stop "some parts couldn't be removed (listed above)." "Remove them by hand, or run this again."
  say "oceania-feeder is removed. Only its old messages in the system journal remain."
}

# In one function, read whole before it runs: a download of this script that was cut off does
# nothing, and what it runs can't swallow the rest of a script that arrives on standard input.
main() {
  case $ACTION in
    install) do_install ;;
    status) do_status ;;
    link) do_link_action ;;
    uninstall) do_uninstall ;;
  esac
}
main </dev/null
