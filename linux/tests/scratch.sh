#!/usr/bin/env bash
# Tests of the receiver the install script sets up on a computer without one, run as root inside a
# booted throwaway test system (see run.sh). The dongle is made up: folders like the kernel's under a
# bind mount on /sys/bus/usb/devices, and a file as its device node. Where the receiver has to
# work, a drop-in runs receiver_sim.py in its service instead of readsb.
# Usage: scratch.sh <name>
# shellcheck disable=SC2016 # the single-quoted scripts run in their own shells
set -uo pipefail
name=$1
out=/tl/out/$name
mkdir -p "$out"
# shellcheck source=linux/tests/lib.sh
. /tl/lib.sh

RECEIVER=oceania-feeder-receiver RADIO=oceania-feeder-ais-radio AERO=oceania-feeder-aircraft-serial
RULE=/etc/udev/rules.d/90-oceania-feeder-rtlsdr.rules
NODE=/dev/bus/usb/099/005 NODE2=/dev/bus/usb/099/006
USB=/var/tmp/usb
plug() { # plug <folder> <device number> <product id> <serial>
  mkdir -p "$USB/$1"
  echo 0bda >"$USB/$1/idVendor"
  echo "$3" >"$USB/$1/idProduct"
  echo 99 >"$USB/$1/busnum"
  echo "$2" >"$USB/$1/devnum"
  echo "$4" >"$USB/$1/serial"
  echo "RTL2838UHIDIR" >"$USB/$1/product"
}
node_is() { [ "$(stat -c '%U %G %a' "$1")" = "$2" ]; }

echo "=== $name: from scratch"
systemctl is-system-running --wait >/dev/null 2>&1 || true
for _ in $(seq 1 60); do systemctl is-active --quiet tl-standin.service && break; sleep 1; done
cp /etc/systemd/system/readsb.service /var/tmp/readsb.service
systemctl disable --now readsb.service >/dev/null 2>&1 # no receiver on this computer
rm -f /etc/systemd/system/readsb.service
systemctl daemon-reload
mkdir -p "$USB" "${NODE%/*}"
if [ ! -d /sys/bus/usb/devices ]; then # a kernel without USB: an empty /sys/bus with that folder
  mount -t tmpfs tmpfs /sys/bus
  mkdir -p /sys/bus/usb/devices
fi
mount --bind "$USB" /sys/bus/usb/devices || exit 1
for n in "$NODE" "$NODE2"; do echo >"$n"; chmod 0664 "$n"; done
snapshot before

run_install no-dongle "$V1/install.sh" --bundle "$B1" --yes
check "no receiver, no dongle: refused" [ $? = 1 ]
check "no receiver, no dongle: says to plug one in" stopped_has "$out/no-dongle.log" "Plug in an RTL-SDR dongle"
check "no receiver, no dongle: nothing changed" same_as_before no-dongle

plug 1-1 5 2838 00000001
echo 1d6b >"$USB/idVendor" # (not a device folder: ignored)

cp /var/tmp/readsb.service /etc/systemd/system/readsb.service
systemctl daemon-reload
run_install stopped-receiver "$V1/install.sh" --bundle "$B1" --yes
check "a stopped receiver program: refused, not replaced" [ $? = 1 ]
check "a stopped receiver program: is named" has "$out/stopped-receiver.log" "readsb is installed here"
rm -f /etc/systemd/system/readsb.service
systemctl daemon-reload
check "a stopped receiver program: nothing changed" same_as_before stopped-receiver
for u in fr24feed rbfeeder ultrafeeder; do
  sed 's/^Description=.*/Description=test/' /var/tmp/readsb.service >"/etc/systemd/system/$u.service"
  systemctl daemon-reload
  run_install "only-$u" "$V1/install.sh" --bundle "$B1" --yes
  check "only $u here: refused" [ $? = 1 ]
  check "only $u here: is named, not called missing" bash -c "grep -q '$u.* is installed here' $out/only-$u.log && ! grep -q 'No receiver program' $out/only-$u.log"
  rm -f "/etc/systemd/system/$u.service"
  systemctl daemon-reload
  check "only $u here: nothing changed" same_as_before "only-$u"
done

# An AIS-catcher of the owner's, installed but stopped: the only dongle may be its, so it isn't taken.
printf '[Unit]\nDescription=test\n[Service]\nExecStart=/bin/true\n' >/etc/systemd/system/ais-catcher.service
systemctl daemon-reload
run_install catcher-dongle "$V1/install.sh" --bundle "$B1" --yes
check "AIS-catcher installed: its possible dongle isn't taken" stopped_has "$out/catcher-dongle.log" "may be the one it uses for ships"
echo AIS162 >"$USB/1-1/serial"
run_install catcher-ships "$V1/install.sh" --bundle "$B1" --yes
check "AIS-catcher installed: a dongle for ships is left to it" bash -c "grep -q 'left as they are' $out/catcher-ships.log && ! grep -q 'feed ships from the RTL' $out/catcher-ships.log"
echo 00000001 >"$USB/1-1/serial"
run_install catcher-on "$V1/install.sh" --bundle "$B1" --device 00000001 --ais-catcher on
check "AIS-catcher installed, --ais-catcher on: says it feeds from it" has "$out/catcher-on.log" "feed ships from the AIS-catcher installed here"
rm -f /etc/systemd/system/ais-catcher.service
systemctl daemon-reload
run_install catcher-none "$V1/install.sh" --bundle "$B1" --device 00000001 --ais-catcher on
check "no AIS-catcher, --ais-catcher on: refused" stopped_has "$out/catcher-none.log" "there is no AIS-catcher on this computer"
check "AIS-catcher installed: nothing changed" same_as_before catcher

tail -f "$NODE" >/dev/null &
holder=$!
run_install busy-dongle "$V1/install.sh" --bundle "$B1" --yes
check "dongle in use: refused" [ $? = 1 ]
check "dongle in use: names the program" stopped_has "$out/busy-dongle.log" "in use by tail (process $holder)"
kill "$holder"
check "dongle in use: nothing changed" same_as_before busy-dongle

run_install no-yes "$V1/install.sh" --bundle "$B1"
check "without --yes or a terminal: refused" [ $? = 1 ]
check "without --yes: says what it would set up" has "$out/no-yes.log" "set up the receiver, as there is none here"
check "without --yes: nothing changed" same_as_before no-yes

# The real readsb: the made-up dongle can't be opened, so the install fails and is undone.
run_install real-readsb "$V1/install.sh" --bundle "$B1" --yes --no-link
check "dongle can't be opened: fails" [ $? = 1 ]
check "dongle can't be opened: names the receiver service" has "$out/real-readsb.log" "$RECEIVER.service didn't start, or keeps restarting"
check "dongle can't be opened: readsb looked for an RTL-SDR" grep -qiE "rtlsdr|supported devices" "$out/real-readsb.log"
check "dongle can't be opened: undone" has "$out/real-readsb.log" "this computer is as it was before"
check "dongle can't be opened: everything as before" same_as_before real-readsb
check "dongle can't be opened: the node as before" node_is "$NODE" "root root 664"

mkdir -p "/etc/systemd/system/$RECEIVER.service.d"
printf '[Service]\nExecStart=\nExecStart=/usr/bin/python3 /usr/local/lib/tl/receiver_sim.py --listen 127.0.0.1:30005 $RECEIVER_ARGS\n' \
  >"/etc/systemd/system/$RECEIVER.service.d/tl-fake.conf"
systemctl daemon-reload
snapshot before

plug 1-2 6 2832 00000002
run_install two-dongles "$V1/install.sh" --bundle "$B1" --yes
check "two unlabelled dongles: refused" [ $? = 1 ]
check "two unlabelled dongles: lists their serials" bash -c "grep -q 'serial 00000001' $out/two-dongles.log && grep -q 'serial 00000002' $out/two-dongles.log"
echo ADSB1090 >"$USB/1-2/serial"
run_install labelled "$V1/install.sh" --bundle "$B1"
check "two dongles, one labelled 1090: that one is for aircraft" has "$out/labelled.log" "serial ADSB1090)"
check "two dongles, one labelled 1090: the other isn't taken for ships unasked" bash -c "! grep -q 'feed ships from the RTL' $out/labelled.log"
run_install wrong-serial "$V1/install.sh" --bundle "$B1" --yes --device nope
check "unknown serial: refused" stopped_has "$out/wrong-serial.log" "no RTL-SDR dongle has the serial nope"
echo ADSB1090 >"$USB/1-1/serial"
run_install same-serial "$V1/install.sh" --bundle "$B1" --yes --device ADSB1090
check "two dongles with that serial: refused" stopped_has "$out/same-serial.log" "more than one dongle has the serial ADSB1090"
echo 00000001 >"$USB/1-1/serial"
check "two dongles: nothing changed" same_as_before two-dongles

# The whole thing as the one-line command does it: the script on standard input, the bundle downloaded
# (a stand-in for curl hands it over), no terminal.
sed "s|^BUNDLE_URL=.*|BUNDLE_URL=\"https://downloads.test/v1/${B1##*/}\"|" "$V1/install.sh" >/var/tmp/install-url.sh
fc=$(fakebin curl '#!/bin/bash
while [ $# -gt 1 ]; do [ "$1" = -o ] && o=$2; shift; done
echo "$1" >>/var/tmp/curl-asked
[ ! -e /var/tmp/curl-fails ] || { echo "curl: (6) Could not resolve host" >&2; exit 6; }
cp "/tl/v1/${1##*/}" "$o"' curl)
touch /var/tmp/curl-fails
run_install download-fails env PATH="$fc:$PATH" bash -s -- --yes --no-link --device ADSB1090 </var/tmp/install-url.sh
check "download fails: refused" [ $? = 1 ]
check "download fails: says so" stopped_has "$out/download-fails.log" "the download failed"
check "download fails: nothing changed" same_as_before download-fails
rm -f /var/tmp/curl-fails
head -c 30000 /var/tmp/install-url.sh >/var/tmp/install-cut.sh
run_install cut-off env PATH="$fc:$PATH" bash -s -- --yes --no-link --device ADSB1090 </var/tmp/install-cut.sh
check "a script cut off while downloading: changes nothing" same_as_before cut-off
run_install install env PATH="$fc:$PATH" bash -s -- --yes --no-link --rid on --device ADSB1090 </var/tmp/install-url.sh
check "install: succeeds" [ $? = 0 ]
check "install: downloaded the release's bundle" grep -qx "https://downloads.test/v1/${B1##*/}" /var/tmp/curl-asked
check "install: says the receiver hears aircraft" grep -q '^The receiver works: [0-9]* messages' "$out/install.log"
check "install: the receiver runs, and starts at boot" bash -c "systemctl is-active --quiet $RECEIVER && systemctl is-enabled --quiet $RECEIVER"
rp=$(systemctl show -p MainPID --value $RECEIVER)
check "install: as oceania-feeder, with the chosen dongle" bash -c "[ \"\$(ps -o user= -p $rp | tr -d ' ')\" = oceania-feeder ] && tr '\0' ' ' </proc/$rp/cmdline | grep -q -- '--device ADSB1090'"
ss -Hltnp >"$out/listeners.txt"
check "install: the receiver listens on 127.0.0.1:30005 only" [ "$(grep "pid=$rp," "$out/listeners.txt" | awk '{print $4}' | sort -u | tr '\n' ' ')" = "127.0.0.1:30005 " ]
check "install: the udev rule" bash -c "grep -q 'ATTR{serial}==\"ADSB1090\", GROUP:=\"oceania-feeder\", MODE:=\"0660\"' $RULE && [ \"\$(stat -c '%U %G %a' $RULE)\" = 'root root 644' ]"
if command -v udevadm >/dev/null && udevadm verify --help >/dev/null 2>&1; then
  check "install: udev accepts the rule" udevadm verify --no-style "$RULE"
fi
check "install: the dongle's node is the group's" node_is "$NODE2" "root oceania-feeder 660"
check "install: another dongle stays as it was" node_is "$NODE" "root root 664"
check "install: Remote ID waits for the link, and doesn't undo the install" systemctl is-active --quiet oceania-feeder-rid
check "install: the receiver can't read the feeder's settings" bash -c "! nsenter -t $rp -m -- cat $CONFIG >/dev/null 2>&1"
check "the unit file is valid" bash -c "! systemd-analyze verify /etc/systemd/system/$RECEIVER.service 2>&1 | grep -i $RECEIVER"

start_bg link /opt/oceania-feeder/install.sh --link --server feed.test:8443
code=$(shown_code "$out/link.log")
check "link: shows a code" [ -n "$code" ]
approve --code "$code" --account scratch
finish_bg link
check "link: succeeds" [ $? = 0 ]
uuid=$(sed -n 's/^uuid = "\(.*\)"/\1/p' $CONFIG)
check "aircraft data arrives at the server" wait_growth "$(beast_file)" 0 60
check "MLAT reaches the server with the feeder's ID" wait_mlat_handshake "$uuid" 0 60
run_install status /opt/oceania-feeder/install.sh --status
check "--status: shows the receiver running" grep -q "$RECEIVER.service: running" "$out/status.log"

run_install other-source "$V2/install.sh" --bundle "$B2" --yes --source 127.0.0.1:30999
check "--source with our receiver: refused" stopped_has "$out/other-source.log" "was set up by this script"

our_tree >"$out/tree-v1"
mkdir -p "$DROPIN"
printf '[Service]\nExecStart=\nExecStart=/bin/sh -c "grep -qx %s /opt/oceania-feeder/VERSION && exit 3; exec /opt/oceania-feeder/bin/oceania-feeder --config /etc/oceania-feeder/feeder.toml --state-dir /var/lib/oceania-feeder run"\n' \
  "$(cat "$V2"/VERSION)" >"$DROPIN/tl-crash.conf"
systemctl daemon-reload
run_install bad-upgrade "$V2/install.sh" --bundle "$B2" --yes
check "failed upgrade: fails" [ $? = 1 ]
check "failed upgrade: the earlier version is back" has "$out/bad-upgrade.log" "the version that was here before is back and running"
our_tree >"$out/tree-bad-upgrade"
check "failed upgrade: everything as it was" diff -u "$out/tree-v1" "$out/tree-bad-upgrade"
check "failed upgrade: the receiver runs" systemctl is-active --quiet $RECEIVER
rm -rf "$DROPIN"
systemctl daemon-reload

# The connection to the computer is lost in the middle of an upgrade.
"$V2/install.sh" --bundle "$B2" --yes >"$out/hangup.log" 2>&1 </dev/null &
up=$!
for _ in $(seq 1200); do grep -q '^Adding and starting' "$out/hangup.log" && break; sleep 0.05; done
kill -HUP "$up"
wait "$up"
check "upgrade cut off by a lost connection: fails" [ $? = 1 ]
check "upgrade cut off by a lost connection: the earlier version is back" has "$out/hangup.log" "the version that was here before is back and running"
our_tree >"$out/tree-hangup"
check "upgrade cut off by a lost connection: everything as it was" diff -u "$out/tree-v1" "$out/tree-hangup"

mkdir -p "$USB.off" && mv "$USB"/1-* "$USB.off/"
run_install unplugged "$V2/install.sh" --bundle "$B2" --yes
check "upgrade with the dongle unplugged: refused" stopped_has "$out/unplugged.log" "isn't plugged in"
run_install status-unplugged /opt/oceania-feeder/install.sh --status
check "--status: says the dongle isn't plugged in" has "$out/status-unplugged.log" "The RTL-SDR dongle isn't plugged in"
mv "$USB.off"/1-* "$USB/"

run_install upgrade "$V2/install.sh" --bundle "$B2" --yes
check "upgrade: succeeds" [ $? = 0 ]
check "upgrade: same feeder, same dongle" bash -c "grep -q '^uuid = \"$uuid\"' $CONFIG && grep -qx 'RECEIVER_ARGS=--device ADSB1090' /etc/oceania-feeder/receiver.env"
check "upgrade: the receiver runs" systemctl is-active --quiet $RECEIVER

# A dongle labelled for ships is found and fed from; the aircraft one stays the receiver's.
plug 1-1 5 2838 AIS162
mkdir -p "/etc/systemd/system/$RADIO.service.d"
printf '[Service]\nExecStart=\nExecStart=/usr/bin/python3 -c "import socket,sys,time; s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM); m=bytes.fromhex(sys.argv[1]); [(s.sendto(m,(chr(49)+chr(50)+chr(55)+\\x27.0.0.1\\x27,30662)),time.sleep(1)) for _ in iter(int,1)]" %s\n' \
  "$(printf '!AIVDM,1,1,,B,177KQJ5000G?tO`K>RA1wUbN0TKH,0*5C\r\n' | od -An -v -tx1 | tr -d ' \n')" >"/etc/systemd/system/$RADIO.service.d/tl-fake.conf"
systemctl daemon-reload
run_install radio "$V2/install.sh" --bundle "$B2" --yes
check "a dongle for ships: succeeds" [ $? = 0 ]
check "a dongle for ships: its service runs, and starts at boot" bash -c "systemctl is-active --quiet $RADIO && systemctl is-enabled --quiet $RADIO"
check "a dongle for ships: by its serial" grep -qx 'AIS_DEVICE=AIS162' /etc/oceania-feeder/ais-radio.env
check "a dongle for ships: the ships service takes its messages" grep -qx 'AIS_ARGS=--udp 30662' /etc/oceania-feeder/ais.env
check "a dongle for ships: the receiver keeps its own" grep -qx 'RECEIVER_ARGS=--device ADSB1090' /etc/oceania-feeder/receiver.env
ss -Hlunp >"$out/udp.txt"
check "a dongle for ships: only this computer can send to it" bash -c "grep -q '127.0.0.1:30662 ' $out/udp.txt && ! grep ':30662 ' $out/udp.txt | grep -qv '127.0.0.1:30662 '"
check "a dongle for ships: the unit files are valid" bash -c "! systemd-analyze verify /etc/systemd/system/oceania-feeder-ais*.service /etc/systemd/system/$AERO.service 2>&1 | grep -i oceania"
# The real AIS-catcher takes these options: it looks for the made-up dongle, which can't be opened.
timeout 10 /opt/oceania-feeder/bin/ais-catcher -d AIS162 -X OFF -q -u 127.0.0.1 30662 >"$out/ais-catcher.txt" 2>&1
check "AIS-catcher: only the dongle is missing" bash -c "grep -qi 'AIS162\|device' $out/ais-catcher.txt && ! grep -qi 'syntax\|unknown\|requires' $out/ais-catcher.txt"
run_install same-dongle "$V2/install.sh" --bundle "$B2" --yes --device AIS162
check "the ships' dongle for aircraft: refused" stopped_has "$out/same-dongle.log" "feeds ships here"

sed -i 's/^AIS_RADIO_ARGS=.*/AIS_RADIO_ARGS=-p 5/' /etc/oceania-feeder/ais-radio.env
mkdir -p "$USB.ships" && mv "$USB/1-1" "$USB.ships/"
run_install radio-unplugged "$V2/install.sh" --bundle "$B2" --yes
check "the ships' dongle unplugged: an upgrade still succeeds, and says so" bash -c "[ $? = 0 ] && grep -q 'dongle for ships isn.t plugged in' $out/radio-unplugged.log"
mv "$USB.ships/1-1" "$USB/"
run_install radio-again "$V2/install.sh" --bundle "$B2" --yes --ais-radio AIS162
check "the ships' dongle again: the owner's options stay" bash -c "[ $? = 0 ] && grep -qx 'AIS_RADIO_ARGS=-p 5' /etc/oceania-feeder/ais-radio.env"
run_install one-dongle "$V2/install.sh" --bundle "$B2" --yes --ais-radio ADSB1090
check "the receiver's own dongle for ships: refused" stopped_has "$out/one-dongle.log" "is the one for aircraft"

# An Aerobits on a serial port, factory settings: found, set up and read beside the dongle.
mkdir -p /dev/serial/by-id /var/tmp/tty/ttyUSB9/usb /var/tmp/tty/ttyACM9/usb
PORT=/dev/serial/by-id/usb-FTDI_FT232R_USB_UART_TL01-if00-port0 GPS=/dev/serial/by-id/usb-u-blox_AG_-_www.u-blox.com_u-blox_7-if00
plug_aero() { # an Aerobits as new
  python3 /tl/aero_sim.py /var/tmp/aero new >"$out/aero-sim.txt" 2>&1 &
  sim=$!
  for _ in $(seq 50); do [ -e /var/tmp/aero ] && break; sleep 0.1; done
  local pts
  pts=$(readlink -f /var/tmp/aero)
  chgrp dialout "$pts" && chmod 0660 "$pts"
  ln -sf "$pts" "$PORT"
  mkdir -p "/var/tmp/tty/${pts##*/}/device"
  echo 0403 >"/var/tmp/tty/${pts##*/}/device/idVendor"
}
plug_aero
ln -sf /dev/null "$GPS" # a GPS: must stay closed
mkdir -p /var/tmp/tty/null/device
echo 1546 >/var/tmp/tty/null/device/idVendor
mount --bind /var/tmp/tty /sys/class/tty || fail "couldn't make up the serial ports"
mkdir -p "/etc/systemd/system/$AERO.service.d"
printf '[Service]\nDeviceAllow=char-pts rw\n' >"/etc/systemd/system/$AERO.service.d/tl-pts.conf"
systemctl daemon-reload
run_install aero-hint "$V2/install.sh" --bundle "$B2" --yes
check "a serial port on a re-run: not opened unasked, says how to use it" bash -c "[ $? = 0 ] && grep -qF -- '--aircraft-serial $PORT' $out/aero-hint.log && ! grep -q 'Listening to /dev' $out/aero-hint.log && [ ! -s $out/aero-sim.txt ]"
run_install aero "$V2/install.sh" --bundle "$B2" --yes --aircraft-serial "$PORT"
check "an Aerobits plugged in: succeeds" [ $? = 0 ]
check "an Aerobits plugged in: says its settings change" has "$out/aero.log" "set to send raw messages at 921600 baud"
check "an Aerobits plugged in: its service runs, and starts at boot" bash -c "systemctl is-active --quiet $AERO && systemctl is-enabled --quiet $AERO"
check "an Aerobits plugged in: read beside the dongle" bash -c "grep -qx 'READSB_SOURCE=127.0.0.1,30005' /etc/oceania-feeder/readsb.env && grep -qx 'READSB_ALSO=--net-connector 127.0.0.1,30606,beast_in' /etc/oceania-feeder/readsb.env"
check "an Aerobits plugged in: MLAT still reads the dongle" grep -qx 'MLAT_SOURCE=127.0.0.1:30005' /etc/oceania-feeder/mlat.env
aero_heard() { for _ in $(seq 40); do grep -qi '"hex": *"7c1234"' /run/oceania-feeder-map/aircraft.json 2>/dev/null && return 0; sleep 1; done; return 1; }
check "an Aerobits plugged in: its aircraft arrives" aero_heard
run_install status-all /opt/oceania-feeder/install.sh --status
check "--status: names all receivers" bash -c "grep -q 'Aircraft from the serial receiver at $PORT' $out/status-all.log && grep -q 'Ships from the RTL-SDR dongle AIS162' $out/status-all.log"
our_tree >"$out/tree-all"
mkdir -p "$DROPIN"
printf '[Service]\nExecStart=\nExecStart=/bin/false\n' >"$DROPIN/tl-crash.conf"
systemctl daemon-reload
run_install bad-off "$V2/install.sh" --bundle "$B2" --yes --ais-radio off --aircraft-serial off
check "failed change of receivers: fails" [ $? = 1 ]
our_tree >"$out/tree-bad-off"
check "failed change of receivers: everything as it was" diff -u "$out/tree-all" "$out/tree-bad-off"
check "failed change of receivers: they still start at boot" bash -c "systemctl is-enabled --quiet $RADIO && systemctl is-enabled --quiet $AERO"
rm -rf "$DROPIN"
systemctl daemon-reload
printf '[Unit]\nDescription=test\n[Service]\nExecStart=/bin/true\n' >/etc/systemd/system/ais-catcher.service
systemctl daemon-reload
run_install catcher "$V2/install.sh" --bundle "$B2" --yes --ais-radio off --ais-catcher on
check "ships from an installed AIS-catcher: succeeds, and says what to add" bash -c "[ $? = 0 ] && grep -q -- '-u 127.0.0.1 30662' $out/catcher.log"
check "ships from an installed AIS-catcher: the ships service listens, ours is off" bash -c "grep -qx 'AIS_ARGS=--udp 30662' /etc/oceania-feeder/ais.env && systemctl is-active --quiet oceania-feeder-ais && ! systemctl is-active --quiet $RADIO"
rm -f /etc/systemd/system/ais-catcher.service
systemctl daemon-reload
run_install off "$V2/install.sh" --bundle "$B2" --yes --ais-catcher off --ais-radio off --aircraft-serial off
check "both off: succeeds" [ $? = 0 ]
check "both off: their services stopped, their settings gone" bash -c "! systemctl is-active --quiet $RADIO && ! systemctl is-active --quiet $AERO && [ ! -e /etc/oceania-feeder/ais-radio.env ] && [ ! -e /etc/oceania-feeder/ais.env ] && [ ! -e /etc/oceania-feeder/aircraft-serial.env ]"
run_install still-off "$V2/install.sh" --bundle "$B2" --yes
check "both off: a re-run leaves them off, though the dongle for ships is there" bash -c "[ $? = 0 ] && [ ! -e /etc/oceania-feeder/ais-radio.env ] && ! systemctl is-active --quiet $RADIO"
run_install uninstall-1 /opt/oceania-feeder/install.sh --uninstall --yes
check "uninstall before the next: succeeds" [ $? = 0 ]

# The Aerobits as the only receiver.
mv "$USB"/1-* "$USB.off/"
kill "$sim"; wait "$sim" 2>/dev/null; rm -f /var/tmp/aero
plug_aero
run_install aero-only "$V2/install.sh" --bundle "$B2" --yes --no-link
check "only an Aerobits: succeeds" [ $? = 0 ]
check "only an Aerobits: is recognised" has "$out/aero-only.log" "It is a receiver for aircraft (aerobits)"
check "a GPS plugged in: isn't opened" bash -c "! grep -q 'Listening to .*u-blox' $out/aero-only.log"
check "only an Aerobits: hears its aircraft" has "$out/aero-only.log" "The receiver works:"
check "only an Aerobits: is the source, without MLAT" bash -c "grep -qx 'READSB_SOURCE=127.0.0.1,30606' /etc/oceania-feeder/readsb.env && [ ! -e /etc/oceania-feeder/mlat.env ] && [ ! -e /etc/systemd/system/$RECEIVER.service ]"
# ... with ships set up as old installs did, at the owner's own speed (the service is made up: there is no such port).
mkdir -p /etc/systemd/system/oceania-feeder-ais.service.d
printf '[Service]\nExecStart=\nExecStart=/bin/sleep infinity\n' >/etc/systemd/system/oceania-feeder-ais.service.d/tl.conf
printf 'AIS_PORT=/dev/null\nAIS_BAUD=9600\n' >/etc/oceania-feeder/ais.env
systemctl daemon-reload
plug 1-3 5 2838 00000005 # and a dongle another program uses
tail -f "$NODE" >/dev/null &
holder=$!
run_install aero-again "$V2/install.sh" --bundle "$B2" --yes --no-link
check "only an Aerobits, again: succeeds and keeps it" bash -c "[ $? = 0 ] && grep -qx 'AIRCRAFT_PORT=$PORT' /etc/oceania-feeder/aircraft-serial.env"
check "only an Aerobits, again: another program's dongle is left alone" bash -c "[ ! -e /etc/systemd/system/$RECEIVER.service ] && grep -qx 'READSB_SOURCE=127.0.0.1,30606' /etc/oceania-feeder/readsb.env"
kill "$holder"; rm -rf "$USB/1-3"
check "ships set up by an old install: the port and the speed stay" grep -qx 'AIS_ARGS=--serial /dev/null --baud 9600' /etc/oceania-feeder/ais.env
rm -rf /etc/systemd/system/oceania-feeder-ais.service.d
systemctl daemon-reload
run_install aero-off "$V2/install.sh" --bundle "$B2" --yes --no-link --aircraft-serial off
check "only an Aerobits, turned off: refused" [ $? = 1 ]
mv "$USB.off"/1-* "$USB/"

run_install uninstall /opt/oceania-feeder/install.sh --uninstall --yes
check "uninstall: succeeds" [ $? = 0 ]
check "uninstall: says the receiver goes too" has "$out/uninstall-1.log" "the receiver it set up"
kill "$sim" 2>/dev/null
rm -rf "/etc/systemd/system/$RADIO.service.d" "/etc/systemd/system/$AERO.service.d"
systemctl daemon-reload
check "uninstall: everything as before" same_as_before uninstall
check "uninstall: the dongle's node as before" node_is "$NODE2" "root root 664"

echo "=== $name: $PASS passed, $FAIL failed"
echo "$PASS $FAIL" >"$out/result"
[ "$FAIL" = 0 ]
